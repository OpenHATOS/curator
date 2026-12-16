//! Test harness: spawns a real server against a Postgres database, with a
//! mock upstream for the bootstrapped `crates-io` repo. Enabled by the
//! `testing` feature so other crates' tests can reuse it.

use std::{future::IntoFuture, io::Write};

use chrono::{Duration as ChronoDuration, Utc};

use crate::{
    auth::{
        Role, session, tokens,
        users::{self, SealedPair},
    },
    build_router,
    config::Config,
    github::crypto::Sealer,
    repos::model::{default_remote_settings, get_repo, update_settings},
    state::AppState,
};
use curator_core::{name::index_path, scope::Scope};
use reqwest::StatusCode;
use sqlx::PgPool;
use tempfile::TempDir;
use tokio::net::TcpListener;
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::any};

#[derive(Debug)]
pub struct TestApp {
    pub base: String,
    pub pool: PgPool,
    pub admin_token: String,
    pub data_dir: TempDir,
    /// The mock standing in for the upstream of the bootstrapped `crates-io`
    /// repo. Unmatched requests get a 404, so no test reaches a real registry.
    pub upstream: MockServer,
}

pub async fn spawn(pool: PgPool) -> TestApp {
    spawn_with(pool, |_| {}).await
}

pub async fn spawn_with(pool: PgPool, customize: impl FnOnce(&mut Config)) -> TestApp {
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
    customize(&mut config);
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
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(axum::serve(listener, build_router(state)).into_future());

    TestApp {
        base: format!("http://{addr}"),
        pool,
        admin_token,
        data_dir,
        upstream,
    }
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
