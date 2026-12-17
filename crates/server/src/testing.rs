//! Test harness: spawns a real server against a Postgres database, with a
//! mock upstream for the bootstrapped `crates-io` repo and, when asked, a mock
//! GitHub. Enabled by the `testing` feature so other crates' tests can reuse it.

use std::{
    collections::HashMap,
    future::IntoFuture,
    io::Write,
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};

use chrono::{DateTime, Duration as ChronoDuration, Utc};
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
    state::{AppState, Clock},
};
use curator_core::{api::Me, name::index_path, scope::Scope};
use reqwest::{StatusCode, header};
use serde_json::json;
use sqlx::PgPool;
use tempfile::TempDir;
use tokio::net::TcpListener;
use wiremock::{
    Mock, MockServer, Request, ResponseTemplate,
    matchers::{any, body_string_contains, method, path, path_regex},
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
    /// Canonical authority string of the configured GitHub App, if enabled.
    pub github_authority: Option<String>,
    /// The mock standing in for the `RustSec` advisory database. Serves
    /// `/advisory-db/tar.gz`; unmatched requests get a 404.
    pub advisory_db: MockServer,
    /// The same state the server runs with, for tests that call library functions directly.
    pub state: AppState,
    /// The time the app's clock reads, when the app was spawned with
    /// [`spawn_with_clock`]. `None` means the real clock.
    pub clock_handle: Option<Arc<Mutex<DateTime<Utc>>>>,
}

impl TestApp {
    /// Moves the app's clock to `at`. Takes effect on the next policy evaluation.
    ///
    /// # Panics
    ///
    /// Panics when the app was not spawned with [`spawn_with_clock`].
    pub fn set_clock(&self, at: DateTime<Utc>) {
        let handle = self
            .clock_handle
            .as_ref()
            .expect("app was spawned with the real clock; use spawn_with_clock");
        *handle.lock().expect("clock lock") = at;
    }
}

impl Drop for TestApp {
    /// Forgets the mock GitHub account, so a later server on a reused port
    /// starts clean.
    fn drop(&mut self) {
        if let Some(github) = &self.github {
            MOCK_ACCOUNTS
                .lock()
                .expect("mock accounts")
                .remove(&github.uri());
        }
    }
}

pub async fn spawn(pool: PgPool) -> TestApp {
    spawn_with(pool, |_| {}).await
}

pub async fn spawn_with(pool: PgPool, customize: impl FnOnce(&mut Config)) -> TestApp {
    spawn_inner(pool, None, |config, _base| customize(config)).await
}

/// Like [`spawn`], with the app's clock held at `start` until the test moves
/// it with [`TestApp::set_clock`].
pub async fn spawn_with_clock(pool: PgPool, start: DateTime<Utc>) -> TestApp {
    let handle = Arc::new(Mutex::new(start));
    spawn_inner(pool, Some(handle), |_, _| {}).await
}

/// Like [`spawn`], with GitHub sign-in configured for `org`. The App's web and
/// API URLs point at a mock (see [`mock_github_user`]), and the public URL is
/// the test server's own base URL, so the redirect URI matches it.
pub async fn spawn_with_github(pool: PgPool, org: &str) -> TestApp {
    spawn_with_github_config(pool, org, |_| {}).await
}

/// Like [`spawn_with_github`], letting the caller customize the
/// [`GithubConfig`] before starting the server.
pub async fn spawn_with_github_config(
    pool: PgPool,
    org: &str,
    customize: impl FnOnce(&mut GithubConfig),
) -> TestApp {
    let github = MockServer::start().await;
    let github_url = Url::parse(&github.uri()).expect("mock URL");
    let mut github_config = test_github_config(org, &github_url);
    customize(&mut github_config);
    let mut app = spawn_inner(pool, None, move |config, base| {
        config.public_url = Some(Url::parse(base).expect("test base URL"));
        config.github = Some(github_config);
    })
    .await;
    app.github = Some(github);
    app
}

/// A `[github]` section that talks to `mock`, with the test App credentials.
pub fn test_github_config(org: &str, mock: &Url) -> GithubConfig {
    GithubConfig {
        client_id: "test-client".into(),
        client_secret: TEST_CLIENT_SECRET.into(),
        org: org.into(),
        role_check_interval_secs: 3600,
        outage_grace_secs: 86400,
        web_url: mock.clone(),
        api_url: mock.clone(),
    }
}

/// Binds the listener first, so the config can name the base URL, then
/// bootstraps and serves. `customize` gets the config and the base URL. A
/// `clock` replaces the real clock in the state the server runs with.
async fn spawn_inner(
    pool: PgPool,
    clock: Option<Arc<Mutex<DateTime<Utc>>>>,
    customize: impl FnOnce(&mut Config, &str),
) -> TestApp {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local addr");
    let base = format!("http://{addr}");
    let data_dir = tempfile::tempdir().expect("temp data dir");
    let database_url = std::env::var("DATABASE_URL").unwrap_or_default();
    let advisory_db = MockServer::start().await;
    let advisory_db_url = Url::parse(&format!("{}/advisory-db/tar.gz", advisory_db.uri()))
        .expect("advisory database URL");
    let mut config = Config {
        database_url,
        listen_addr: "127.0.0.1:0".parse().expect("listen addr"),
        public_url: None,
        data_dir: data_dir.path().to_path_buf(),
        static_dir: None,
        max_publish_bytes: 10 * 1024 * 1024,
        upstream_timeout_secs: 30,
        advisory_db_url,
        // The sync loop stays off in tests; tests call `sync_once` themselves.
        advisory_sync_interval_secs: 0,
        crates_io_api_url: None,
        publish_date_timeout_secs: 3,
        // No pacing in tests, so lookups run back to back. Tests that need the
        // gate's spacing or breaker set their own values.
        publish_date_min_interval_ms: 0,
        crates_io_user_agent: "curator".into(),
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

    let (_, admin_token) = tokens::create(&pool, None, "test-admin", &[Scope::Admin], None)
        .await
        .expect("admin token");

    let github_authority = config.enabled_github().map(GithubConfig::authority);
    let mut state = AppState::new(pool.clone(), config).expect("app state");
    if let Some(handle) = &clock {
        state.clock = Clock::fixed(handle.clone());
    }
    tokio::spawn(axum::serve(listener, build_router(state.clone())).into_future());

    TestApp {
        base,
        pool,
        admin_token,
        data_dir,
        upstream,
        github: None,
        github_authority,
        advisory_db,
        state,
        clock_handle: clock,
    }
}

/// What the mock GitHub answers, per mock server (keyed by its URI). The mocks
/// read it on every request, so a later call changes the answer without
/// re-mounting or resetting anything.
#[derive(Debug, Clone, Default)]
struct MockAccount {
    login: String,
    id: i64,
    /// The membership role for every org.
    role: String,
    /// Membership roles set for one org; they win over `role`.
    org_roles: HashMap<String, String>,
}

static MOCK_ACCOUNTS: LazyLock<Mutex<HashMap<String, MockAccount>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

const MOCK_ROLES: [&str; 5] = ["admin", "member", "pending", "none", "sso"];

/// Makes the mock GitHub answer as `login` (id `id`) with membership `role`.
/// `role` is `admin` or `member` (active), `pending`, `none` (404) or `sso`
/// (403 with `X-GitHub-SSO`). Calling it again replaces the account, and its
/// per-org roles, so the server holds one user at a time. The server is not
/// reset.
pub async fn mock_github_user(github: &MockServer, login: &str, id: i64, role: &str) {
    assert!(
        MOCK_ROLES.contains(&role),
        "unknown mock GitHub role {role}"
    );
    MOCK_ACCOUNTS.lock().expect("mock accounts").insert(
        github.uri(),
        MockAccount {
            login: login.into(),
            id,
            role: role.into(),
            org_roles: HashMap::new(),
        },
    );
    mount_github_routes(github).await;
}

/// Changes the membership answer for `org` only. Other orgs keep the role from
/// [`mock_github_user`]. Takes effect on the next request.
pub async fn mock_github_set_role(github: &MockServer, org: &str, role: &str) {
    assert!(
        MOCK_ROLES.contains(&role),
        "unknown mock GitHub role {role}"
    );
    MOCK_ACCOUNTS
        .lock()
        .expect("mock accounts")
        .entry(github.uri())
        .or_default()
        .org_roles
        .insert(org.into(), role.into());
    mount_github_routes(github).await;
}

/// The account the mock at `uri` answers as. Unknown servers answer as no one.
fn account(uri: &str) -> MockAccount {
    MOCK_ACCOUNTS
        .lock()
        .expect("mock accounts")
        .get(uri)
        .cloned()
        .unwrap_or_default()
}

/// Mounts the token, user and membership endpoints for the mock at its URI.
/// The mocks read the account on each request. Mounting again only adds copies
/// with the same answers.
async fn mount_github_routes(github: &MockServer) {
    let uri = github.uri();
    // The code exchange must carry the PKCE verifier, the redirect URI and the
    // code. A request missing any of them matches nothing and fails the test.
    Mock::given(method("POST"))
        .and(path("/login/oauth/access_token"))
        .and(body_string_contains("code="))
        .and(body_string_contains("code_verifier="))
        .and(body_string_contains("redirect_uri="))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(token_body("ghu_mock_access", "ghr_mock_refresh")),
        )
        .mount(github)
        .await;

    let user_uri = uri.clone();
    Mock::given(method("GET"))
        .and(path("/user"))
        .respond_with(move |_: &Request| {
            let account = account(&user_uri);
            ResponseTemplate::new(200)
                .set_body_json(json!({"id": account.id, "login": account.login}))
        })
        .mount(github)
        .await;

    Mock::given(method("GET"))
        .and(path_regex(r"^/user/memberships/orgs/[^/]+$"))
        .respond_with(move |request: &Request| {
            let org = request.url.path().rsplit('/').next().unwrap_or_default();
            let account = account(&uri);
            let role = account.org_roles.get(org).unwrap_or(&account.role);
            membership_reply(role)
        })
        .mount(github)
        .await;
}

fn membership_reply(role: &str) -> ResponseTemplate {
    match role {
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
        _ => ResponseTemplate::new(500),
    }
}

/// A token endpoint body, as GitHub returns it for an exchange or a refresh.
#[must_use]
pub fn token_body(access: &str, refresh: &str) -> serde_json::Value {
    json!({
        "access_token": access,
        "expires_in": 28800,
        "refresh_token": refresh,
        "refresh_token_expires_in": 15_897_600,
        "token_type": "bearer",
    })
}

/// Polls `sql`, which must return one boolean, until it is true. Panics after
/// `timeout`. Tests use it to wait for a background role check.
pub async fn wait_until(pool: &PgPool, sql: &str, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        let done: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .fetch_one(pool)
            .await
            .expect("wait query");
        if done {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for a background condition"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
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

/// The App client secret the test server uses. Tokens are sealed with it, so
/// stored test tokens open in the server.
pub const TEST_CLIENT_SECRET: &str = "test-secret";

/// Creates a GitHub user with `role` and a live session bound to `app`'s
/// GitHub authority, without calling GitHub. Returns the user id and the
/// session cookie value. Send it as `Cookie: curator_session=<value>`.
pub async fn insert_github_user(app: &TestApp, login: &str, role: Role) -> (i64, String) {
    insert_github_user_with_authority(&app.pool, app.github_authority.as_deref(), login, role).await
}

/// Creates a GitHub user with an explicit `authority` string.
pub async fn insert_github_user_with_authority(
    pool: &PgPool,
    authority: Option<&str>,
    login: &str,
    role: Role,
) -> (i64, String) {
    let sealer = Sealer::new(TEST_CLIENT_SECRET);
    let now = Utc::now();
    let pair = SealedPair {
        access_token_enc: sealer.seal("gho_test_access"),
        access_expires_at: now + ChronoDuration::hours(8),
        refresh_token_enc: sealer.seal("ghr_test_refresh"),
        refresh_expires_at: now + ChronoDuration::days(180),
    };
    let github_id = i64::from(rand::random::<u32>());
    let user_id = users::upsert(pool, github_id, login, role, &pair, authority)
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
