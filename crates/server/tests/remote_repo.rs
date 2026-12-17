mod common;

use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};

use curator_core::{api::RepoKind, scope::Scope};
use curator_server::{
    auth::tokens,
    config::Config,
    curation::{RuleId, settings},
    repos::{
        IndexAnswer,
        model::{RepoRow, create_repo},
        remote,
    },
    state::AppState,
};
use futures::future::join_all;
use reqwest::StatusCode;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{header as header_is, method, path},
};

use common::{TestApp, get_index, spawn, spawn_with};

const REPO: &str = "mirror";
const CRATE_BYTES: &[u8] = b"pretend this is a .crate file";

fn cksum_of(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// One index line in upstream form.
fn line(name: &str, vers: &str, cksum: &str, yanked: bool) -> String {
    json!({
        "name": name,
        "vers": vers,
        "deps": [],
        "cksum": cksum,
        "features": {},
        "yanked": yanked,
    })
    .to_string()
}

fn body(lines: &[String]) -> String {
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// The remote settings for a repo pointed at the mock upstream.
fn settings(upstream: &MockServer, metadata_ttl: u64, negative_ttl: u64, mirror: bool) -> Value {
    json!({
        "upstream_index_url": format!("{}/", upstream.uri()),
        "metadata_ttl_secs": metadata_ttl,
        "negative_ttl_secs": negative_ttl,
        "mirror_upstream_yanks": mirror,
    })
}

/// Serve `config.json` so that downloads go to `{upstream}/dl`.
async fn mount_config(upstream: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/config.json"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "dl": format!("{}/dl", upstream.uri()) })),
        )
        .mount(upstream)
        .await;
}

/// Serve the index file of `serde` with the given body and etag.
async fn mount_index(upstream: &MockServer, index: String, etag: &str, times: Option<u64>) {
    let mut mock = Mock::given(method("GET"))
        .and(path("/se/rd/serde"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(index)
                .insert_header("etag", etag),
        );
    if let Some(times) = times {
        mock = mock.up_to_n_times(times);
    }
    mock.mount(upstream).await;
}

async fn mount_status(upstream: &MockServer, status: u16, times: Option<u64>) {
    let mut mock = Mock::given(method("GET"))
        .and(path("/se/rd/serde"))
        .respond_with(ResponseTemplate::new(status));
    if let Some(times) = times {
        mock = mock.up_to_n_times(times);
    }
    mock.mount(upstream).await;
}

async fn create_mirror(pool: &PgPool, settings: Value) {
    create_repo(pool, REPO, RepoKind::Remote, settings)
        .await
        .expect("remote repo");
    disable_fixture_blocking_rules(pool).await;
}

/// Turns off `immature` and `single_version`. Every fixture here is a fresh,
/// single-version crate, so both would block it and hide what these tests
/// check. The curation tests cover those rules.
async fn disable_fixture_blocking_rules(pool: &PgPool) {
    for mut config in settings::load_all(pool).await.expect("load rules") {
        if matches!(config.rule, RuleId::Immature | RuleId::SingleVersion) {
            config.enabled = false;
            settings::save(pool, &config).await.expect("save rule");
        }
    }
}

async fn get_download(app: &TestApp, name: &str, vers: &str, token: &str) -> reqwest::Response {
    reqwest::Client::new()
        .get(format!(
            "{}/r/{REPO}/api/v1/crates/{name}/{vers}/download",
            app.base
        ))
        .bearer_auth(token)
        .send()
        .await
        .expect("download request")
}

/// Parsed index lines served for `serde`.
async fn served_lines(app: &TestApp) -> Vec<Value> {
    let (status, index) = get_index(app, REPO, "serde", Some(&app.admin_token)).await;
    assert_eq!(status, StatusCode::OK, "{index}");
    index
        .lines()
        .map(|text| serde_json::from_str(text).expect("index JSON"))
        .collect()
}

#[sqlx::test]
async fn miss_fetches_and_caches(pool: PgPool) {
    let upstream = MockServer::start().await;
    mount_config(&upstream).await;
    // The upstream is asked once. The second request is inside the TTL.
    Mock::given(method("GET"))
        .and(path("/se/rd/serde"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(body(&[line("serde", "1.0.0", "aa", false)])),
        )
        .expect(1)
        .mount(&upstream)
        .await;
    let app = spawn(pool.clone()).await;
    create_mirror(&pool, settings(&upstream, 600, 300, true)).await;

    for _ in 0..2 {
        let (status, index) = get_index(&app, REPO, "serde", Some(&app.admin_token)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(index.contains("\"vers\":\"1.0.0\""), "{index}");
    }
}

#[sqlx::test]
async fn revalidates_with_etag_after_ttl(pool: PgPool) {
    let upstream = MockServer::start().await;
    mount_config(&upstream).await;
    let index = body(&[line("serde", "1.0.0", "aa", false)]);
    Mock::given(method("GET"))
        .and(path("/se/rd/serde"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(index.clone())
                .insert_header("etag", "\"v1\""),
        )
        .up_to_n_times(1)
        .mount(&upstream)
        .await;
    Mock::given(method("GET"))
        .and(path("/se/rd/serde"))
        .and(header_is("if-none-match", "\"v1\""))
        .respond_with(ResponseTemplate::new(304))
        .expect(1)
        .mount(&upstream)
        .await;
    let app = spawn(pool.clone()).await;
    create_mirror(&pool, settings(&upstream, 0, 0, true)).await;

    let (_, first) = get_index(&app, REPO, "serde", Some(&app.admin_token)).await;
    let (status, second) = get_index(&app, REPO, "serde", Some(&app.admin_token)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(first, second);
}

#[sqlx::test]
async fn upstream_down_serves_stale(pool: PgPool) {
    let upstream = MockServer::start().await;
    mount_config(&upstream).await;
    mount_index(
        &upstream,
        body(&[line("serde", "1.0.0", "aa", false)]),
        "\"v1\"",
        Some(1),
    )
    .await;
    mount_status(&upstream, 500, None).await;
    let app = spawn(pool.clone()).await;
    create_mirror(&pool, settings(&upstream, 0, 0, true)).await;

    let (status, _) = get_index(&app, REPO, "serde", Some(&app.admin_token)).await;
    assert_eq!(status, StatusCode::OK);
    let (status, index) = get_index(&app, REPO, "serde", Some(&app.admin_token)).await;
    assert_eq!(status, StatusCode::OK);
    assert!(index.contains("\"vers\":\"1.0.0\""), "{index}");
}

#[sqlx::test]
async fn upstream_down_no_cache_returns_503(pool: PgPool) {
    let upstream = MockServer::start().await;
    mount_status(&upstream, 500, None).await;
    let app = spawn(pool.clone()).await;
    create_mirror(&pool, settings(&upstream, 600, 300, true)).await;

    let (status, _) = get_index(&app, REPO, "serde", Some(&app.admin_token)).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

#[sqlx::test]
async fn error_backoff_skips_upstream(pool: PgPool) {
    let upstream = MockServer::start().await;
    // One call only: the second request falls inside the 30 s backoff.
    Mock::given(method("GET"))
        .and(path("/se/rd/serde"))
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&upstream)
        .await;
    let app = spawn(pool.clone()).await;
    create_mirror(&pool, settings(&upstream, 0, 0, true)).await;

    let (first, _) = get_index(&app, REPO, "serde", Some(&app.admin_token)).await;
    let (second, _) = get_index(&app, REPO, "serde", Some(&app.admin_token)).await;
    assert_eq!(first, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(second, StatusCode::SERVICE_UNAVAILABLE);
    upstream.verify().await;
}

#[sqlx::test]
async fn stale_not_found_trusted_during_outage(pool: PgPool) {
    let upstream = MockServer::start().await;
    mount_status(&upstream, 404, Some(1)).await;
    mount_status(&upstream, 500, None).await;
    let config = Config {
        database_url: String::new(),
        listen_addr: "127.0.0.1:0".parse().expect("listen addr"),
        public_url: None,
        data_dir: tempfile::tempdir().expect("data dir").path().to_path_buf(),
        static_dir: None,
        max_publish_bytes: 10 * 1024 * 1024,
        upstream_timeout_secs: 5,
        advisory_db_url: url::Url::parse("https://advisory-db.invalid/tar.gz").expect("valid URL"),
        advisory_sync_interval_secs: 0,
        crates_io_api_url: None,
        publish_date_timeout_secs: 3,
        publish_date_min_interval_ms: 0,
        crates_io_user_agent: "curator".into(),
        admin_password: None,
        github: None,
    };
    let state = AppState::new(pool.clone(), config).expect("state");
    let repo: RepoRow = create_repo(
        &pool,
        REPO,
        RepoKind::Remote,
        settings(&upstream, 0, 0, true),
    )
    .await
    .expect("remote repo");

    let first = remote::index(&state, &repo, "serde")
        .await
        .expect("first index");
    assert_eq!(first, IndexAnswer::NotFound);
    let during_outage = remote::index(&state, &repo, "serde")
        .await
        .expect("outage index");
    assert_eq!(during_outage, IndexAnswer::NotFound);
}

#[sqlx::test]
async fn upstream_404_returns_404(pool: PgPool) {
    let upstream = MockServer::start().await;
    mount_status(&upstream, 404, None).await;
    let app = spawn(pool.clone()).await;
    create_mirror(&pool, settings(&upstream, 600, 300, true)).await;

    let (status, _) = get_index(&app, REPO, "serde", Some(&app.admin_token)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test]
async fn download_verifies_checksum(pool: PgPool) {
    let upstream = MockServer::start().await;
    mount_config(&upstream).await;
    let cksum = cksum_of(CRATE_BYTES);
    mount_index(
        &upstream,
        body(&[line("serde", "1.0.0", &cksum, false)]),
        "\"v1\"",
        None,
    )
    .await;
    Mock::given(method("GET"))
        .and(path("/dl/serde/1.0.0/download"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(CRATE_BYTES))
        .expect(1)
        .mount(&upstream)
        .await;
    let app = spawn(pool.clone()).await;
    create_mirror(&pool, settings(&upstream, 600, 300, true)).await;

    let first = get_download(&app, "serde", "1.0.0", &app.admin_token).await;
    assert_eq!(first.status(), StatusCode::OK);
    assert_eq!(first.bytes().await.expect("body").as_ref(), CRATE_BYTES);
    // The second download is served from the stored blob: the mock expects one hit.
    let second = get_download(&app, "serde", "1.0.0", &app.admin_token).await;
    assert_eq!(second.status(), StatusCode::OK);
    assert_eq!(second.bytes().await.expect("body").as_ref(), CRATE_BYTES);
}

#[sqlx::test]
async fn download_checksum_mismatch_502_and_nothing_stored(pool: PgPool) {
    let upstream = MockServer::start().await;
    mount_config(&upstream).await;
    let cksum = cksum_of(CRATE_BYTES);
    mount_index(
        &upstream,
        body(&[line("serde", "1.0.0", &cksum, false)]),
        "\"v1\"",
        None,
    )
    .await;
    Mock::given(method("GET"))
        .and(path("/dl/serde/1.0.0/download"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"tampered bytes".to_vec()))
        .mount(&upstream)
        .await;
    let app = spawn(pool.clone()).await;
    create_mirror(&pool, settings(&upstream, 600, 300, true)).await;

    let response = get_download(&app, "serde", "1.0.0", &app.admin_token).await;
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let error: Value = response.json().await.expect("error JSON");
    assert_eq!(
        error["errors"][0]["detail"],
        json!("checksum mismatch for serde 1.0.0")
    );

    let stored: Option<String> = sqlx::query_scalar(
        "SELECT cv.blob_sha256 FROM crate_versions cv JOIN crates c ON c.id = cv.crate_id \
         WHERE c.name_lower = 'serde' AND cv.version = '1.0.0'",
    )
    .fetch_one(&pool)
    .await
    .expect("version row");
    assert_eq!(stored, None);
    let blobs: i64 = sqlx::query_scalar("SELECT count(*) FROM blobs")
        .fetch_one(&pool)
        .await
        .expect("blob count");
    assert_eq!(blobs, 0);
}

#[sqlx::test]
async fn upstream_yank_mirrored(pool: PgPool) {
    let upstream = MockServer::start().await;
    let cksum = cksum_of(CRATE_BYTES);
    Mock::given(method("GET"))
        .and(path("/se/rd/serde"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(body(&[line("serde", "1.0.0", &cksum, false)])),
        )
        .up_to_n_times(1)
        .mount(&upstream)
        .await;
    Mock::given(method("GET"))
        .and(path("/se/rd/serde"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(body(&[line("serde", "1.0.0", &cksum, true)])),
        )
        .mount(&upstream)
        .await;
    let app = spawn(pool.clone()).await;
    create_mirror(&pool, settings(&upstream, 0, 0, true)).await;

    let first = served_lines(&app).await;
    assert_eq!(first[0]["yanked"], json!(false));
    let second = served_lines(&app).await;
    assert_eq!(second[0]["yanked"], json!(true));
}

#[sqlx::test]
async fn upstream_yank_not_mirrored_when_disabled(pool: PgPool) {
    let upstream = MockServer::start().await;
    let cksum = cksum_of(CRATE_BYTES);
    Mock::given(method("GET"))
        .and(path("/se/rd/serde"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(body(&[line("serde", "1.0.0", &cksum, false)])),
        )
        .up_to_n_times(1)
        .mount(&upstream)
        .await;
    Mock::given(method("GET"))
        .and(path("/se/rd/serde"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(body(&[line("serde", "1.0.0", &cksum, true)])),
        )
        .mount(&upstream)
        .await;
    let app = spawn(pool.clone()).await;
    create_mirror(&pool, settings(&upstream, 0, 0, false)).await;

    let first = served_lines(&app).await;
    assert_eq!(first[0]["yanked"], json!(false));
    let second = served_lines(&app).await;
    assert_eq!(second[0]["yanked"], json!(false));
}

#[sqlx::test]
async fn yank_override_wins(pool: PgPool) {
    let upstream = MockServer::start().await;
    let cksum = cksum_of(CRATE_BYTES);
    mount_index(
        &upstream,
        body(&[
            line("serde", "1.0.0", &cksum, true),
            line("serde", "1.1.0", &cksum, false),
        ]),
        "\"v1\"",
        None,
    )
    .await;
    let app = spawn(pool.clone()).await;
    create_mirror(&pool, settings(&upstream, 600, 300, true)).await;
    // Cache the crate first, so the override has rows to act on.
    let _ = served_lines(&app).await;

    let unyank = reqwest::Client::new()
        .put(format!(
            "{}/r/{REPO}/api/v1/crates/serde/1.0.0/unyank",
            app.base
        ))
        .bearer_auth(&app.admin_token)
        .send()
        .await
        .expect("unyank request");
    assert_eq!(unyank.status(), StatusCode::OK);
    let yank = reqwest::Client::new()
        .delete(format!(
            "{}/r/{REPO}/api/v1/crates/serde/1.1.0/yank",
            app.base
        ))
        .bearer_auth(&app.admin_token)
        .send()
        .await
        .expect("yank request");
    assert_eq!(yank.status(), StatusCode::OK);

    let served = served_lines(&app).await;
    let yanked: Vec<(String, bool)> = served
        .iter()
        .map(|line| {
            (
                line["vers"].as_str().expect("vers").to_owned(),
                line["yanked"].as_bool().expect("yanked"),
            )
        })
        .collect();
    assert_eq!(
        yanked,
        vec![("1.0.0".to_owned(), false), ("1.1.0".to_owned(), true)]
    );
}

#[sqlx::test]
async fn remote_yank_requires_admin(pool: PgPool) {
    let upstream = MockServer::start().await;
    let app = spawn(pool.clone()).await;
    create_mirror(&pool, settings(&upstream, 600, 300, true)).await;
    let (_, publish_token) = tokens::create(&pool, None, "pusher", &[Scope::Publish], None)
        .await
        .expect("publish token");

    let response = reqwest::Client::new()
        .delete(format!(
            "{}/r/{REPO}/api/v1/crates/serde/1.0.0/yank",
            app.base
        ))
        .bearer_auth(&publish_token)
        .send()
        .await
        .expect("yank request");
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[sqlx::test]
async fn remote_publish_is_405(pool: PgPool) {
    let upstream = MockServer::start().await;
    let app = spawn(pool.clone()).await;
    create_mirror(&pool, settings(&upstream, 600, 300, true)).await;

    let response = common::publish(&app, REPO, "serde", "1.0.0", "[]", &app.admin_token).await;
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    let error: Value = response.json().await.expect("error JSON");
    assert!(error["errors"][0]["detail"].is_string(), "{error}");
}

#[sqlx::test]
async fn upstream_removed_version_kept(pool: PgPool) {
    let upstream = MockServer::start().await;
    let cksum = cksum_of(CRATE_BYTES);
    Mock::given(method("GET"))
        .and(path("/se/rd/serde"))
        .respond_with(ResponseTemplate::new(200).set_body_string(body(&[
            line("serde", "1.0.0", &cksum, false),
            line("serde", "1.1.0", &cksum, false),
        ])))
        .up_to_n_times(1)
        .mount(&upstream)
        .await;
    Mock::given(method("GET"))
        .and(path("/se/rd/serde"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(body(&[line("serde", "1.1.0", &cksum, false)])),
        )
        .mount(&upstream)
        .await;
    let app = spawn(pool.clone()).await;
    create_mirror(&pool, settings(&upstream, 0, 0, true)).await;

    let _ = served_lines(&app).await;
    let versions: Vec<String> = served_lines(&app)
        .await
        .iter()
        .map(|line| line["vers"].as_str().expect("vers").to_owned())
        .collect();
    assert_eq!(versions, vec!["1.0.0", "1.1.0"]);
}

#[sqlx::test]
async fn malformed_upstream_line_is_skipped(pool: PgPool) {
    let upstream = MockServer::start().await;
    let cksum = cksum_of(CRATE_BYTES);
    let future_line = json!({
        "name": "serde", "vers": "1.1.0", "deps": [], "cksum": cksum,
        "features": {}, "yanked": false, "v": 2,
        "features2": {"x": ["dep:y"]}, "future_key": {"a": 1},
    })
    .to_string();
    mount_index(
        &upstream,
        body(&[
            line("serde", "1.0.0", &cksum, false),
            "this line is not json".to_owned(),
            future_line,
        ]),
        "\"v1\"",
        None,
    )
    .await;
    let app = spawn(pool.clone()).await;
    create_mirror(&pool, settings(&upstream, 600, 300, true)).await;

    let served = served_lines(&app).await;
    assert_eq!(served.len(), 2, "{served:?}");
    assert_eq!(served[1]["future_key"], json!({"a": 1}));
    assert_eq!(served[1]["v"], json!(2));
}

#[sqlx::test]
async fn concurrent_misses_fetch_upstream_once(pool: PgPool) {
    let upstream = MockServer::start().await;
    let cksum = cksum_of(CRATE_BYTES);
    Mock::given(method("GET"))
        .and(path("/se/rd/serde"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(body(&[line("serde", "1.0.0", &cksum, false)]))
                .set_delay(Duration::from_millis(200)),
        )
        .expect(1)
        .mount(&upstream)
        .await;
    let app = spawn(pool.clone()).await;
    create_mirror(&pool, settings(&upstream, 600, 300, true)).await;

    let requests = (0..20).map(|_| get_index(&app, REPO, "serde", Some(&app.admin_token)));
    for (status, index) in join_all(requests).await {
        assert_eq!(status, StatusCode::OK);
        assert!(index.contains("\"vers\":\"1.0.0\""), "{index}");
    }
}

#[sqlx::test]
async fn download_of_unknown_version_is_404(pool: PgPool) {
    let upstream = MockServer::start().await;
    mount_config(&upstream).await;
    let cksum = cksum_of(CRATE_BYTES);
    mount_index(
        &upstream,
        body(&[line("serde", "1.0.0", &cksum, false)]),
        "\"v1\"",
        None,
    )
    .await;
    let app = spawn(pool.clone()).await;
    create_mirror(&pool, settings(&upstream, 600, 300, true)).await;

    let response = get_download(&app, "serde", "9.9.9", &app.admin_token).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[sqlx::test]
async fn timed_out_upstream_stamps_error_after_fetch(pool: PgPool) {
    let upstream = MockServer::start().await;
    // The upstream answers after the 1 s client timeout, so every fetch fails.
    Mock::given(method("GET"))
        .and(path("/se/rd/serde"))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(3)))
        .expect(1)
        .mount(&upstream)
        .await;
    let app = spawn_with(pool.clone(), |cfg| cfg.upstream_timeout_secs = 1).await;
    create_mirror(&pool, settings(&upstream, 600, 300, true)).await;

    let started: DateTime<Utc> = Utc::now();
    let requests = (0..5).map(|_| get_index(&app, REPO, "serde", Some(&app.admin_token)));
    for (status, _) in join_all(requests).await {
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    }
    // Exactly one upstream hit: the waiters are held by the error backoff.
    upstream.verify().await;

    // The error must be stamped after the timeout, not when the fetch began.
    let stamped: DateTime<Utc> = sqlx::query_scalar(
        "SELECT last_checked_at FROM remote_index_state WHERE name_lower = 'serde'",
    )
    .fetch_one(&pool)
    .await
    .expect("state row");
    assert!(
        stamped - started >= TimeDelta::milliseconds(900),
        "error stamped {} ms after the request started",
        (stamped - started).num_milliseconds()
    );
}

/// A 200 whose body has content but no index line is an upstream error, not a
/// cached answer: a captive portal must not be recorded as the crate's index.
#[sqlx::test]
async fn captive_portal_200_is_upstream_error(pool: PgPool) {
    let upstream = MockServer::start().await;
    // One call only: a recorded `ok` would answer the second request as 404.
    Mock::given(method("GET"))
        .and(path("/se/rd/serde"))
        .respond_with(ResponseTemplate::new(200).set_body_string("<html>captive portal</html>"))
        .expect(1)
        .mount(&upstream)
        .await;
    let app = spawn(pool.clone()).await;
    create_mirror(&pool, settings(&upstream, 600, 300, true)).await;

    let (first, body) = get_index(&app, REPO, "serde", Some(&app.admin_token)).await;
    assert_eq!(first, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    let (second, body) = get_index(&app, REPO, "serde", Some(&app.admin_token)).await;
    assert_eq!(second, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    upstream.verify().await;
}

/// A captive-portal 200 after a good fetch serves the cached rows as stale and
/// keeps the last good validators and status.
#[sqlx::test]
async fn captive_portal_after_good_fetch_serves_stale(pool: PgPool) {
    let upstream = MockServer::start().await;
    let cksum = cksum_of(CRATE_BYTES);
    mount_index(
        &upstream,
        body(&[line("serde", "1.0.0", &cksum, false)]),
        "\"v1\"",
        Some(1),
    )
    .await;
    Mock::given(method("GET"))
        .and(path("/se/rd/serde"))
        .respond_with(ResponseTemplate::new(200).set_body_string("<html>captive portal</html>"))
        .mount(&upstream)
        .await;
    let app = spawn(pool.clone()).await;
    // A zero TTL makes the second request revalidate.
    create_mirror(&pool, settings(&upstream, 0, 0, true)).await;

    // The first request caches the good index. The second revalidates.
    let first = served_lines(&app).await;
    assert_eq!(first.len(), 1, "{first:?}");
    let served = served_lines(&app).await;
    assert_eq!(served.len(), 1, "{served:?}");
    assert_eq!(served[0]["vers"], json!("1.0.0"));
}
