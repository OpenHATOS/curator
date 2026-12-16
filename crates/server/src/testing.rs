//! Test harness: spawns a real server against a Postgres database, with a
//! mock upstream for the bootstrapped `crates-io` repo and, when asked, a mock
//! GitHub. Enabled by the `testing` feature so other crates' tests can reuse it.

use std::{future::IntoFuture, io::Write};

use chrono::{Duration as ChronoDuration, Utc};
use url::Url;

use crate::{
    auth::{
        Role, session, tokens,
        users::{self, SealedPair},
    },
    build_router,
    config::{Config, GithubConfig},
    github::crypto::Sealer,
    repos::model::{default_remote_settings, get_repo, update_settings},
    state::AppState,
};
use curator_core::{api::Me, name::index_path, scope::Scope};
use reqwest::{StatusCode, header};
use serde_json::json;
use sqlx::PgPool;
use tempfile::TempDir;
use tokio::net::TcpListener;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{any, method, path, path_regex},
};

#[derive(Debug)]
pub struct TestApp {
    pub base: String,
    pub pool: PgPool,
    pub admin_token: String,
    pub data_dir: TempDir,
    /// The mock standing in for the upstream of the bootstrapped `crates-io`
    /// repo. Unmatched requests get a 404, so no test reaches a real registry.
    pub upstream: MockServer,
    /// The mock standing in for GitHub, when the app was made with
    /// [`spawn_with_github`].
    pub github: Option<MockServer>,
}

pub async fn spawn(pool: PgPool) -> TestApp {
    spawn_with(pool, |_| {}).await
}

pub async fn spawn_with(pool: PgPool, customize: impl FnOnce(&mut Config)) -> TestApp {
    spawn_inner(pool, |config, _base| customize(config)).await
}

/// Like [`spawn`], with GitHub sign-in configured for `org`. The App's web and
/// API URLs point at a mock (see [`mock_github_user`]), and the public URL is
/// the test server's own base URL, so the redirect URI matches it.
pub async fn spawn_with_github(pool: PgPool, org: &str) -> TestApp {
    let github = MockServer::start().await;
    let github_url = Url::parse(&github.uri()).expect("mock URL");
    let org = org.to_owned();
    let mut app = spawn_inner(pool, move |config, base| {
        config.public_url = Some(Url::parse(base).expect("test base URL"));
        config.github = Some(test_github_config(&org, &github_url));
    })
    .await;
    app.github = Some(github);
    app
}

/// A `[github]` section that talks to `mock`, with the test App credentials.
pub fn test_github_config(org: &str, mock: &Url) -> GithubConfig {
    GithubConfig {
        client_id: "test-client".into(),
        client_secret: "test-secret".into(),
        org: org.into(),
        role_check_interval_secs: 3600,
        outage_grace_secs: 86400,
        web_url: mock.clone(),
        api_url: mock.clone(),
    }
}

/// Binds the listener first, so the config can name the base URL, then
/// bootstraps and serves. `customize` gets the config and the base URL.
async fn spawn_inner(pool: PgPool, customize: impl FnOnce(&mut Config, &str)) -> TestApp {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local addr");
    let base = format!("http://{addr}");
    let data_dir = tempfile::tempdir().expect("temp data dir");
    let database_url = std::env::var("DATABASE_URL").unwrap_or_default();
    let mut config = Config {
        database_url,
        listen_addr: "127.0.0.1:0".parse().expect("listen addr"),
        public_url: None,
        data_dir: data_dir.path().to_path_buf(),
        static_dir: None,
        max_publish_bytes: 10 * 1024 * 1024,
        upstream_timeout_secs: 30,
        admin_password: Some("test-pass".into()),
        github: None,
    };
    customize(&mut config, &base);
    crate::bootstrap::run(&pool, &config)
        .await
        .expect("bootstrap");
    let upstream = MockServer::start().await;
    // Lowest-priority catch-all: anything a test does not mount is a 404.
    Mock::given(any())
        .respond_with(ResponseTemplate::new(404))
        .with_priority(u8::MAX)
        .mount(&upstream)
        .await;
    point_crates_io_at(&pool, &upstream).await;

    let (_, admin_token) = tokens::create(&pool, "test-admin", &[Scope::Admin], None)
        .await
        .expect("admin token");

    let state = AppState::new(pool.clone(), config).expect("app state");
    tokio::spawn(axum::serve(listener, build_router(state)).into_future());

    TestApp {
        base,
        pool,
        admin_token,
        data_dir,
        upstream,
        github: None,
    }
}

/// Makes the mock GitHub answer as `login` (id `id`) with membership `role`.
/// `role` is `admin` or `member` (active), `pending`, `none` (404) or `sso`
/// (403 with `X-GitHub-SSO`). The token and user endpoints carry no login, so
/// the mock holds one user at a time: this replaces the previous one.
pub async fn mock_github_user(github: &MockServer, login: &str, id: i64, role: &str) {
    github.reset().await;
    let membership = match role {
        "admin" | "member" => {
            ResponseTemplate::new(200).set_body_json(json!({"state": "active", "role": role}))
        }
        "pending" => {
            ResponseTemplate::new(200).set_body_json(json!({"state": "pending", "role": "member"}))
        }
        "none" => ResponseTemplate::new(404),
        "sso" => ResponseTemplate::new(403).insert_header(
            "X-GitHub-SSO",
            "required; url=https://github.com/orgs/acme/sso",
        ),
        other => panic!("unknown mock GitHub role {other}"),
    };
    Mock::given(method("POST"))
        .and(path("/login/oauth/access_token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "ghu_mock_access",
            "expires_in": 28800,
            "refresh_token": "ghr_mock_refresh",
            "refresh_token_expires_in": 15_897_600,
            "token_type": "bearer",
        })))
        .mount(github)
        .await;
    Mock::given(method("GET"))
        .and(path("/user"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": id, "login": login})))
        .mount(github)
        .await;
    Mock::given(method("GET"))
        .and(path_regex(r"^/user/memberships/orgs/[^/]+$"))
        .respond_with(membership)
        .mount(github)
        .await;
}

/// Starts a sign-in with `next` (`/start`) without following redirects. Returns
/// the `curator_login` attempt value and the OAuth `state` from the redirect.
pub async fn start_sign_in(app: &TestApp, next: &str) -> (String, String) {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("client");
    let start = Url::parse_with_params(
        &format!("{}/api/v1/auth/github/start", app.base),
        &[("next", next)],
    )
    .expect("start URL");
    let response = client.get(start).send().await.expect("start request");
    assert_eq!(response.status(), StatusCode::FOUND, "start redirects");

    let location = response
        .headers()
        .get(header::LOCATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| Url::parse(value).ok())
        .expect("redirect to GitHub");
    let state = location
        .query_pairs()
        .find(|(key, _)| key == "state")
        .map(|(_, value)| value.into_owned())
        .expect("state in redirect");
    let attempt = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find_map(|cookie| cookie.strip_prefix("curator_login="))
        .and_then(|rest| rest.split(';').next())
        .expect("curator_login cookie")
        .to_owned();
    (attempt, state)
}

/// Completes a sign-in as GitHub would, with code `x`: the `/callback` request
/// carries the attempt cookie. Does not follow redirects.
pub async fn finish_sign_in(app: &TestApp, attempt: &str, state: &str) -> reqwest::Response {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("client");
    let callback = Url::parse_with_params(
        &format!("{}/api/v1/auth/github/callback", app.base),
        &[("code", "x"), ("state", state)],
    )
    .expect("callback URL");
    client
        .get(callback)
        .header(header::COOKIE, format!("curator_login={attempt}"))
        .send()
        .await
        .expect("callback request")
}

/// Signs `login` in through the mock GitHub and returns the session cookie
/// value. The mock must already answer as `login` (see [`mock_github_user`]).
/// Asserts that `/auth/me` reports the login.
pub async fn github_login(app: &TestApp, login: &str) -> String {
    let (attempt, state) = start_sign_in(app, "/").await;
    let response = finish_sign_in(app, &attempt, &state).await;
    assert_eq!(response.status(), StatusCode::OK, "sign-in for {login}");
    let session = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find_map(|cookie| cookie.strip_prefix("curator_session="))
        .and_then(|rest| rest.split(';').next())
        .expect("session cookie")
        .to_owned();

    let me: Me = reqwest::Client::new()
        .get(format!("{}/api/v1/auth/me", app.base))
        .header(header::COOKIE, format!("curator_session={session}"))
        .send()
        .await
        .expect("me request")
        .json()
        .await
        .expect("me body");
    assert_eq!(me.username, login, "signed in as the mocked user");
    session
}

/// The key the test sealer derives from. Any value works.
const TEST_CLIENT_SECRET: &str = "test-client-secret";

/// Creates a GitHub user with `role` and a live session, without calling
/// GitHub. Returns the user id and the session cookie value. Send it as
/// `Cookie: curator_session=<value>`.
pub async fn insert_github_user(pool: &PgPool, login: &str, role: Role) -> (i64, String) {
    let sealer = Sealer::new(TEST_CLIENT_SECRET);
    let now = Utc::now();
    let pair = SealedPair {
        access_token_enc: sealer.seal("gho_test_access"),
        access_expires_at: now + ChronoDuration::hours(8),
        refresh_token_enc: sealer.seal("ghr_test_refresh"),
        refresh_expires_at: now + ChronoDuration::days(180),
    };
    let github_id = i64::from(rand::random::<u32>());
    let user_id = users::upsert(pool, github_id, login, role, &pair)
        .await
        .expect("user row");
    let cookie = session::create_for_user(pool, user_id)
        .await
        .expect("user session");
    (user_id, cookie)
}

/// Repoints the bootstrapped `crates-io` repo at a mock upstream, keeping the
/// default remote settings otherwise.
async fn point_crates_io_at(pool: &PgPool, upstream: &MockServer) {
    let crates_io = get_repo(pool, "crates-io")
        .await
        .expect("repo query")
        .expect("crates-io exists");
    let mut settings = default_remote_settings();
    settings.upstream_index_url = format!("{}/", upstream.uri());
    update_settings(
        pool,
        crates_io.id,
        serde_json::to_value(settings).expect("settings JSON"),
    )
    .await
    .expect("crates-io settings");
}

/// Builds a `.crate` file: a gzipped tar holding `{name}-{vers}/Cargo.toml`.
pub fn crate_bytes(name: &str, vers: &str) -> Vec<u8> {
    let manifest = format!("[package]\nname = \"{name}\"\nversion = \"{vers}\"\n");
    let mut tar = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_size(manifest.len() as u64);
    header.set_mode(0o644);
    tar.append_data(
        &mut header,
        format!("{name}-{vers}/Cargo.toml"),
        manifest.as_bytes(),
    )
    .expect("append manifest");
    let tar_bytes = tar.into_inner().expect("finish tar");
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&tar_bytes).expect("gzip tar");
    gz.finish().expect("finish gzip")
}

/// Encodes a publish body the way cargo does: a `u32` LE length and the JSON
/// metadata, then a `u32` LE length and the `.crate` bytes. `deps_json` is a
/// JSON array of dependencies in publish-metadata form.
pub fn publish_body(name: &str, vers: &str, deps_json: &str, crate_file: &[u8]) -> Vec<u8> {
    let meta = format!(
        r#"{{"name":"{name}","vers":"{vers}","deps":{deps_json},"features":{{}},"authors":[],"description":null,"license":null,"links":null,"rust_version":null,"badges":{{}},"readme":null,"keywords":[],"categories":[]}}"#
    );
    let mut body = Vec::new();
    body.extend(
        u32::try_from(meta.len())
            .expect("meta length")
            .to_le_bytes(),
    );
    body.extend(meta.as_bytes());
    body.extend(
        u32::try_from(crate_file.len())
            .expect("crate length")
            .to_le_bytes(),
    );
    body.extend(crate_file);
    body
}

/// Publishes a generated crate to `repo` with the given bearer token.
pub async fn publish(
    app: &TestApp,
    repo: &str,
    name: &str,
    vers: &str,
    deps_json: &str,
    token: &str,
) -> reqwest::Response {
    let body = publish_body(name, vers, deps_json, &crate_bytes(name, vers));
    raw_publish(app, repo, body, token).await
}

/// Sends an already-encoded publish body to `repo`.
pub async fn raw_publish(
    app: &TestApp,
    repo: &str,
    body: Vec<u8>,
    token: &str,
) -> reqwest::Response {
    reqwest::Client::new()
        .put(format!("{}/r/{repo}/api/v1/crates/new", app.base))
        .bearer_auth(token)
        .body(body)
        .send()
        .await
        .expect("publish request")
}

/// Fetches the sparse index file of a crate. The path is derived from the
/// lowercased name, as cargo does.
pub async fn get_index(
    app: &TestApp,
    repo: &str,
    name: &str,
    token: Option<&str>,
) -> (StatusCode, String) {
    let path = index_path(&name.to_ascii_lowercase());
    let mut request = reqwest::Client::new().get(format!("{}/r/{repo}/index/{path}", app.base));
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    let response = request.send().await.expect("index request");
    let status = response.status();
    let text = response.text().await.expect("index body");
    (status, text)
}
