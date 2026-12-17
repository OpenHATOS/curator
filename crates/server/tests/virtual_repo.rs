mod common;

use curator_core::{api::RepoKind, name::index_path, scope::Scope};
use curator_server::{
    auth::tokens,
    config::Config,
    curation::{RuleId, settings},
    repos::{
        local,
        model::{self, RepoRow, get_repo},
        virtual_,
    },
    state::AppState,
};
use reqwest::StatusCode;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{method, path},
};

use common::{TestApp, crate_bytes, get_index, publish, spawn};

const VIRTUAL: &str = "rust";
const PRIVATE: &str = "private";
const CRATES_IO: &str = "crates-io";
const NO_DEPS: &str = "[]";
const ACTOR: &str = "test-admin";
const CRATE_BYTES: &[u8] = b"pretend this is a .crate file";

fn cksum_of(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// One index line in upstream form.
fn line(name: &str, vers: &str, cksum: &str) -> String {
    json!({
        "name": name,
        "vers": vers,
        "deps": [],
        "cksum": cksum,
        "features": {},
        "yanked": false,
    })
    .to_string()
}

fn index_body(lines: &[String]) -> String {
    let mut out = lines.join("\n");
    out.push('\n');
    out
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

/// Serve the upstream index file of one crate.
async fn mount_upstream_index(upstream: &MockServer, name: &str, body: String) {
    Mock::given(method("GET"))
        .and(path(format!("/{}", index_path(name))))
        .respond_with(ResponseTemplate::new(200).set_body_string(body))
        .mount(upstream)
        .await;
}

/// Points the bootstrap `crates-io` repo at the mock upstream.
async fn point_crates_io(pool: &PgPool, upstream: &MockServer, negative_ttl_secs: u64) {
    let crates_io = repo(pool, CRATES_IO).await;
    model::update_settings(
        pool,
        crates_io.id,
        json!({
            "upstream_index_url": format!("{}/", upstream.uri()),
            "metadata_ttl_secs": 600,
            "negative_ttl_secs": negative_ttl_secs,
            "mirror_upstream_yanks": true,
        }),
    )
    .await
    .expect("crates-io settings");
}

async fn repo(pool: &PgPool, name: &str) -> RepoRow {
    get_repo(pool, name)
        .await
        .expect("repo query")
        .expect("repo exists")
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

/// Sets the precedence order of the bootstrap `rust` virtual repo.
async fn set_order(pool: &PgPool, members: &[&str]) {
    let virtual_repo = repo(pool, VIRTUAL).await;
    let mut ids = Vec::new();
    for name in members {
        ids.push(repo(pool, name).await.id);
    }
    model::set_members(pool, virtual_repo.id, &ids)
        .await
        .expect("set members");
}

async fn virtual_index(app: &TestApp, name: &str) -> (StatusCode, String) {
    get_index(app, VIRTUAL, name, Some(&app.admin_token)).await
}

fn served_lines(index: &str) -> Vec<Value> {
    index
        .lines()
        .map(|text| serde_json::from_str(text).expect("index JSON"))
        .collect()
}

/// The `detail` of a cargo-format error body.
fn detail(body: &str) -> String {
    let value: Value = serde_json::from_str(body).expect("error JSON");
    value["errors"][0]["detail"]
        .as_str()
        .expect("detail string")
        .to_owned()
}

async fn audit_count(pool: &PgPool, action: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE action = $1")
        .bind(action)
        .fetch_one(pool)
        .await
        .expect("audit count")
}

/// An `AppState` for calling the library directly, without HTTP.
fn state_for(pool: &PgPool) -> AppState {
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
    AppState::new(pool.clone(), config).expect("app state")
}

#[sqlx::test]
async fn local_first_owns_name(pool: PgPool) {
    let upstream = MockServer::start().await;
    mount_config(&upstream).await;
    mount_upstream_index(
        &upstream,
        "demo",
        index_body(&[line("demo", "0.1.0", "aa")]),
    )
    .await;
    let app = spawn(pool.clone()).await;
    point_crates_io(&pool, &upstream, 300).await;

    let response = publish(&app, PRIVATE, "demo", "0.1.0", NO_DEPS, &app.admin_token).await;
    assert_eq!(response.status(), StatusCode::OK);

    let (status, index) = virtual_index(&app, "demo").await;
    assert_eq!(status, StatusCode::OK, "{index}");
    let lines = served_lines(&index);
    assert_eq!(lines.len(), 1, "{index}");
    assert_eq!(
        lines[0]["cksum"],
        json!(cksum_of(&crate_bytes("demo", "0.1.0")))
    );
}

#[sqlx::test]
async fn falls_through_to_remote(pool: PgPool) {
    let upstream = MockServer::start().await;
    mount_config(&upstream).await;
    let cksum = cksum_of(CRATE_BYTES);
    mount_upstream_index(
        &upstream,
        "serde",
        index_body(&[line("serde", "1.0.0", &cksum)]),
    )
    .await;
    Mock::given(method("GET"))
        .and(path("/dl/serde/1.0.0/download"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(CRATE_BYTES))
        .mount(&upstream)
        .await;
    let app = spawn(pool.clone()).await;
    point_crates_io(&pool, &upstream, 300).await;
    disable_fixture_blocking_rules(&pool).await;

    let (status, index) = virtual_index(&app, "serde").await;
    assert_eq!(status, StatusCode::OK, "{index}");
    let lines = served_lines(&index);
    assert_eq!(lines.len(), 1, "{index}");
    assert_eq!(lines[0]["vers"], json!("1.0.0"));

    let response = reqwest::Client::new()
        .get(format!(
            "{}/r/{VIRTUAL}/api/v1/crates/serde/1.0.0/download",
            app.base
        ))
        .bearer_auth(&app.admin_token)
        .send()
        .await
        .expect("download request");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.bytes().await.expect("body").as_ref(), CRATE_BYTES);
}

#[sqlx::test]
async fn remote_first_owns_name(pool: PgPool) {
    let upstream = MockServer::start().await;
    mount_config(&upstream).await;
    mount_upstream_index(
        &upstream,
        "demo",
        index_body(&[line("demo", "1.0.0", "aa")]),
    )
    .await;
    let app = spawn(pool.clone()).await;
    point_crates_io(&pool, &upstream, 300).await;
    // Published while private is ranked first, so the publish is allowed.
    let response = publish(&app, PRIVATE, "demo", "0.1.0", NO_DEPS, &app.admin_token).await;
    assert_eq!(response.status(), StatusCode::OK);

    set_order(&pool, &[CRATES_IO, PRIVATE]).await;
    let (status, index) = virtual_index(&app, "demo").await;
    assert_eq!(status, StatusCode::OK, "{index}");
    let lines = served_lines(&index);
    assert_eq!(lines.len(), 1, "{index}");
    assert_eq!(lines[0]["vers"], json!("1.0.0"));
    assert_eq!(lines[0]["cksum"], json!("aa"));
}

#[sqlx::test]
async fn fail_closed_when_higher_remote_unavailable(pool: PgPool) {
    let upstream = MockServer::start().await;
    mount_config(&upstream).await;
    Mock::given(method("GET"))
        .and(path(format!("/{}", index_path("demo"))))
        .respond_with(ResponseTemplate::new(500))
        .mount(&upstream)
        .await;
    let app = spawn(pool.clone()).await;
    point_crates_io(&pool, &upstream, 300).await;
    let response = publish(&app, PRIVATE, "demo", "0.1.0", NO_DEPS, &app.admin_token).await;
    assert_eq!(response.status(), StatusCode::OK);

    set_order(&pool, &[CRATES_IO, PRIVATE]).await;
    let (status, body) = virtual_index(&app, "demo").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(
        detail(&body),
        r#"upstream for "crates-io" unavailable and "demo" not cached"#
    );
}

#[sqlx::test]
async fn stale_negative_falls_through_during_outage(pool: PgPool) {
    let upstream = MockServer::start().await;
    mount_config(&upstream).await;
    // The first upstream answer for `secret` is a 404; every later one fails.
    Mock::given(method("GET"))
        .and(path(format!("/{}", index_path("secret"))))
        .respond_with(ResponseTemplate::new(404))
        .up_to_n_times(1)
        .mount(&upstream)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/{}", index_path("secret"))))
        .respond_with(ResponseTemplate::new(500))
        .mount(&upstream)
        .await;
    let app = spawn(pool.clone()).await;
    point_crates_io(&pool, &upstream, 0).await;
    // Publishing with crates-io ranked above caches the upstream 404.
    set_order(&pool, &[CRATES_IO, PRIVATE]).await;
    let response = publish(&app, PRIVATE, "secret", "0.1.0", NO_DEPS, &app.admin_token).await;
    assert_eq!(response.status(), StatusCode::OK);

    let (status, index) = virtual_index(&app, "secret").await;
    assert_eq!(status, StatusCode::OK, "{index}");
    let lines = served_lines(&index);
    assert_eq!(lines.len(), 1, "{index}");
    assert_eq!(lines[0]["vers"], json!("0.1.0"));
}

#[sqlx::test]
async fn publish_via_virtual_goes_to_target(pool: PgPool) {
    let upstream = MockServer::start().await;
    mount_config(&upstream).await;
    let app = spawn(pool.clone()).await;
    point_crates_io(&pool, &upstream, 300).await;

    let response = publish(&app, VIRTUAL, "demo", "0.1.0", NO_DEPS, &app.admin_token).await;
    assert_eq!(response.status(), StatusCode::OK);
    let (status, index) = get_index(&app, PRIVATE, "demo", Some(&app.admin_token)).await;
    assert_eq!(status, StatusCode::OK, "{index}");
    assert_eq!(served_lines(&index).len(), 1);
}

#[sqlx::test]
async fn publish_refused_when_higher_member_owns(pool: PgPool) {
    let upstream = MockServer::start().await;
    mount_config(&upstream).await;
    mount_upstream_index(
        &upstream,
        "demo",
        index_body(&[line("demo", "1.0.0", "aa")]),
    )
    .await;
    let app = spawn(pool.clone()).await;
    point_crates_io(&pool, &upstream, 300).await;
    set_order(&pool, &[CRATES_IO, PRIVATE]).await;

    let response = publish(&app, PRIVATE, "demo", "0.1.0", NO_DEPS, &app.admin_token).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body = response.text().await.expect("error body");
    assert_eq!(
        detail(&body),
        r#""demo" is owned by higher-precedence repository "crates-io" in virtual "rust""#
    );
    let (status, _) = get_index(&app, PRIVATE, "demo", Some(&app.admin_token)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "nothing may be stored");
}

#[sqlx::test]
async fn publish_refused_when_higher_member_unavailable(pool: PgPool) {
    let upstream = MockServer::start().await;
    mount_config(&upstream).await;
    Mock::given(method("GET"))
        .and(path(format!("/{}", index_path("demo"))))
        .respond_with(ResponseTemplate::new(500))
        .mount(&upstream)
        .await;
    let app = spawn(pool.clone()).await;
    point_crates_io(&pool, &upstream, 300).await;
    set_order(&pool, &[CRATES_IO, PRIVATE]).await;

    let response = publish(&app, PRIVATE, "demo", "0.1.0", NO_DEPS, &app.admin_token).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body = response.text().await.expect("error body");
    assert_eq!(
        detail(&body),
        r#"cannot verify name ownership: upstream "crates-io" unavailable"#
    );
    let (status, _) = get_index(&app, PRIVATE, "demo", Some(&app.admin_token)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "nothing may be stored");
}

#[sqlx::test]
async fn publish_shadow_warning_when_lower_member_has_name(pool: PgPool) {
    let upstream = MockServer::start().await;
    mount_config(&upstream).await;
    mount_upstream_index(
        &upstream,
        "demo",
        index_body(&[line("demo", "1.0.0", "aa")]),
    )
    .await;
    let app = spawn(pool.clone()).await;
    point_crates_io(&pool, &upstream, 300).await;

    let response = publish(&app, VIRTUAL, "demo", "0.1.0", NO_DEPS, &app.admin_token).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = response.json().await.expect("publish JSON");
    assert_eq!(
        body["warnings"]["other"],
        json!([r#""demo" also exists in "crates-io"; this publish shadows it in virtual "rust""#])
    );
}

#[sqlx::test]
async fn tombstone_keeps_ownership(pool: PgPool) {
    let upstream = MockServer::start().await;
    mount_config(&upstream).await;
    mount_upstream_index(
        &upstream,
        "demo",
        index_body(&[line("demo", "1.0.0", "aa")]),
    )
    .await;
    let app = spawn(pool.clone()).await;
    point_crates_io(&pool, &upstream, 300).await;
    let response = publish(&app, PRIVATE, "demo", "0.1.0", NO_DEPS, &app.admin_token).await;
    assert_eq!(response.status(), StatusCode::OK);

    let private = repo(&pool, PRIVATE).await;
    assert!(
        local::delete_version(&pool, &private, "demo", "0.1.0", ACTOR)
            .await
            .expect("delete version")
    );
    // The empty crate still owns the name, so the upstream copy is hidden.
    let (status, body) = virtual_index(&app, "demo").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(audit_count(&pool, "crate.delete_version").await, 1);

    assert!(
        local::release_name(&pool, &private, "demo", ACTOR)
            .await
            .expect("release name")
    );
    let (status, index) = virtual_index(&app, "demo").await;
    assert_eq!(status, StatusCode::OK, "{index}");
    let lines = served_lines(&index);
    assert_eq!(lines[0]["vers"], json!("1.0.0"));
    assert_eq!(audit_count(&pool, "crate.release_name").await, 1);
}

#[sqlx::test]
async fn yank_via_virtual_routes_to_local_owner(pool: PgPool) {
    let upstream = MockServer::start().await;
    mount_config(&upstream).await;
    let app = spawn(pool.clone()).await;
    point_crates_io(&pool, &upstream, 300).await;
    let response = publish(&app, PRIVATE, "demo", "0.1.0", NO_DEPS, &app.admin_token).await;
    assert_eq!(response.status(), StatusCode::OK);

    let response = reqwest::Client::new()
        .delete(format!(
            "{}/r/{VIRTUAL}/api/v1/crates/demo/0.1.0/yank",
            app.base
        ))
        .bearer_auth(&app.admin_token)
        .send()
        .await
        .expect("yank request");
    assert_eq!(response.status(), StatusCode::OK);

    let (_, index) = virtual_index(&app, "demo").await;
    assert_eq!(served_lines(&index)[0]["yanked"], json!(true));
    let (_, index) = get_index(&app, PRIVATE, "demo", Some(&app.admin_token)).await;
    assert_eq!(served_lines(&index)[0]["yanked"], json!(true));
    assert_eq!(audit_count(&pool, "crate.yank").await, 1);
}

#[sqlx::test]
async fn yank_via_virtual_remote_owner_requires_admin(pool: PgPool) {
    let upstream = MockServer::start().await;
    mount_config(&upstream).await;
    let cksum = cksum_of(CRATE_BYTES);
    mount_upstream_index(
        &upstream,
        "demo",
        index_body(&[line("demo", "1.0.0", &cksum)]),
    )
    .await;
    let app = spawn(pool.clone()).await;
    point_crates_io(&pool, &upstream, 300).await;
    set_order(&pool, &[CRATES_IO, PRIVATE]).await;
    let (_, publish_token) = tokens::create(&pool, None, "pusher", &[Scope::Publish], None)
        .await
        .expect("publish token");

    let url = format!("{}/r/{VIRTUAL}/api/v1/crates/demo/1.0.0/yank", app.base);
    let forbidden = reqwest::Client::new()
        .delete(&url)
        .bearer_auth(&publish_token)
        .send()
        .await
        .expect("yank request");
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);

    let allowed = reqwest::Client::new()
        .delete(&url)
        .bearer_auth(&app.admin_token)
        .send()
        .await
        .expect("yank request");
    assert_eq!(allowed.status(), StatusCode::OK);
    let (_, index) = virtual_index(&app, "demo").await;
    assert_eq!(served_lines(&index)[0]["yanked"], json!(true));
}

#[sqlx::test]
async fn explain_reports_all_members(pool: PgPool) {
    let upstream = MockServer::start().await;
    mount_config(&upstream).await;
    mount_upstream_index(
        &upstream,
        "demo",
        index_body(&[line("demo", "1.0.0", "aa")]),
    )
    .await;
    let app = spawn(pool.clone()).await;
    point_crates_io(&pool, &upstream, 300).await;
    let response = publish(&app, PRIVATE, "demo", "0.1.0", NO_DEPS, &app.admin_token).await;
    assert_eq!(response.status(), StatusCode::OK);

    let state = state_for(&pool);
    let rust = repo(&pool, VIRTUAL).await;
    let result = virtual_::explain(&state, &rust, "demo")
        .await
        .expect("explain");
    assert_eq!(result.owner.as_deref(), Some(PRIVATE));
    assert!(!result.fail_closed);
    assert!(result.multiple_members_have_name);
    assert_eq!(result.members.len(), 2, "{result:?}");
    assert_eq!(result.members[1].state, "owns");
}

#[sqlx::test]
async fn search_unions_members_first_member_wins(pool: PgPool) {
    let upstream = MockServer::start().await;
    mount_config(&upstream).await;
    mount_upstream_index(
        &upstream,
        "demo",
        index_body(&[line("demo", "1.0.0", "aa")]),
    )
    .await;
    mount_upstream_index(
        &upstream,
        "serde",
        index_body(&[line("serde", "1.0.0", "aa")]),
    )
    .await;
    let app = spawn(pool.clone()).await;
    point_crates_io(&pool, &upstream, 300).await;
    // Publishing demo caches crates-io's copy of it. Serde is cached by a lookup.
    let response = publish(&app, PRIVATE, "demo", "0.1.0", NO_DEPS, &app.admin_token).await;
    assert_eq!(response.status(), StatusCode::OK);
    let response = publish(&app, PRIVATE, "other", "1.0.0", NO_DEPS, &app.admin_token).await;
    assert_eq!(response.status(), StatusCode::OK);
    let (status, _) = virtual_index(&app, "serde").await;
    assert_eq!(status, StatusCode::OK);

    let body: Value = reqwest::Client::new()
        .get(format!("{}/r/{VIRTUAL}/api/v1/crates?q=", app.base))
        .bearer_auth(&app.admin_token)
        .send()
        .await
        .expect("search request")
        .json()
        .await
        .expect("search JSON");
    assert_eq!(body["meta"]["total"], json!(3), "{body}");
    let crates = body["crates"].as_array().expect("crates array");
    let found: Vec<(&str, &str)> = crates
        .iter()
        .map(|c| {
            (
                c["name"].as_str().expect("name"),
                c["max_version"].as_str().expect("max_version"),
            )
        })
        .collect();
    assert_eq!(
        found,
        vec![("demo", "0.1.0"), ("other", "1.0.0"), ("serde", "1.0.0")]
    );
}

/// Publishes `demo 0.1.0` to private, then ranks crates-io (answering 500 for
/// every index request) above private. Returns the app.
async fn fail_closed_fixture(pool: &PgPool) -> TestApp {
    let upstream = MockServer::start().await;
    mount_config(&upstream).await;
    Mock::given(method("GET"))
        .and(path(format!("/{}", index_path("demo"))))
        .respond_with(ResponseTemplate::new(500))
        .mount(&upstream)
        .await;
    let app = spawn(pool.clone()).await;
    point_crates_io(pool, &upstream, 300).await;
    let response = publish(&app, PRIVATE, "demo", "0.1.0", NO_DEPS, &app.admin_token).await;
    assert_eq!(response.status(), StatusCode::OK);
    set_order(pool, &[CRATES_IO, PRIVATE]).await;
    app
}

#[sqlx::test]
async fn download_fails_closed_without_serving_local_blob(pool: PgPool) {
    let app = fail_closed_fixture(&pool).await;

    let response = reqwest::Client::new()
        .get(format!(
            "{}/r/{VIRTUAL}/api/v1/crates/demo/0.1.0/download",
            app.base
        ))
        .bearer_auth(&app.admin_token)
        .send()
        .await
        .expect("download request");
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body = response.text().await.expect("body");
    assert_eq!(
        detail(&body),
        r#"upstream for "crates-io" unavailable and "demo" not cached"#
    );
    // The local copy exists, but the walk stopped at crates-io.
    let (_, index) = get_index(&app, PRIVATE, "demo", Some(&app.admin_token)).await;
    assert_eq!(served_lines(&index).len(), 1, "{index}");
}

#[sqlx::test]
async fn yank_and_unyank_fail_closed_leave_state_unchanged(pool: PgPool) {
    let app = fail_closed_fixture(&pool).await;
    let client = reqwest::Client::new();
    let virtual_url = format!("{}/r/{VIRTUAL}/api/v1/crates/demo/0.1.0", app.base);

    let yank = client
        .delete(format!("{virtual_url}/yank"))
        .bearer_auth(&app.admin_token)
        .send()
        .await
        .expect("yank request");
    assert_eq!(yank.status(), StatusCode::SERVICE_UNAVAILABLE);
    let (_, index) = get_index(&app, PRIVATE, "demo", Some(&app.admin_token)).await;
    assert_eq!(served_lines(&index)[0]["yanked"], json!(false));

    // Yank directly on the local repo, then try to unyank through the virtual.
    let direct = client
        .delete(format!(
            "{}/r/{PRIVATE}/api/v1/crates/demo/0.1.0/yank",
            app.base
        ))
        .bearer_auth(&app.admin_token)
        .send()
        .await
        .expect("direct yank request");
    assert_eq!(direct.status(), StatusCode::OK);

    let unyank = client
        .put(format!("{virtual_url}/unyank"))
        .bearer_auth(&app.admin_token)
        .send()
        .await
        .expect("unyank request");
    assert_eq!(unyank.status(), StatusCode::SERVICE_UNAVAILABLE);
    let (_, index) = get_index(&app, PRIVATE, "demo", Some(&app.admin_token)).await;
    assert_eq!(served_lines(&index)[0]["yanked"], json!(true));
    assert_eq!(audit_count(&pool, "crate.yank").await, 1);
}

#[sqlx::test]
async fn owner_lacking_version_is_404_without_fallthrough(pool: PgPool) {
    let upstream = MockServer::start().await;
    mount_config(&upstream).await;
    mount_upstream_index(
        &upstream,
        "demo",
        index_body(&[line("demo", "0.2.0", "aa")]),
    )
    .await;
    let app = spawn(pool.clone()).await;
    point_crates_io(&pool, &upstream, 300).await;
    // Private owns demo (0.1.0) and ranks first; crates-io has 0.2.0 below it.
    let response = publish(&app, PRIVATE, "demo", "0.1.0", NO_DEPS, &app.admin_token).await;
    assert_eq!(response.status(), StatusCode::OK);
    set_order(&pool, &[PRIVATE, CRATES_IO]).await;

    let response = reqwest::Client::new()
        .get(format!(
            "{}/r/{VIRTUAL}/api/v1/crates/demo/0.2.0/download",
            app.base
        ))
        .bearer_auth(&app.admin_token)
        .send()
        .await
        .expect("download request");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let (_, index) = virtual_index(&app, "demo").await;
    let versions: Vec<Value> = served_lines(&index)
        .iter()
        .map(|l| l["vers"].clone())
        .collect();
    assert_eq!(versions, vec![json!("0.1.0")], "{index}");
}

#[sqlx::test]
async fn captive_portal_higher_member_fails_closed(pool: PgPool) {
    let upstream = MockServer::start().await;
    mount_config(&upstream).await;
    Mock::given(method("GET"))
        .and(path(format!("/{}", index_path("demo"))))
        .respond_with(ResponseTemplate::new(200).set_body_string("<html>captive portal</html>"))
        .mount(&upstream)
        .await;
    let app = spawn(pool.clone()).await;
    point_crates_io(&pool, &upstream, 300).await;
    let response = publish(&app, PRIVATE, "demo", "0.1.0", NO_DEPS, &app.admin_token).await;
    assert_eq!(response.status(), StatusCode::OK);

    set_order(&pool, &[CRATES_IO, PRIVATE]).await;
    let (status, body) = virtual_index(&app, "demo").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
}

#[sqlx::test]
async fn search_tombstone_hides_lower_member_name(pool: PgPool) {
    let upstream = MockServer::start().await;
    mount_config(&upstream).await;
    mount_upstream_index(
        &upstream,
        "demo",
        index_body(&[line("demo", "1.0.0", "aa")]),
    )
    .await;
    let app = spawn(pool.clone()).await;
    point_crates_io(&pool, &upstream, 300).await;
    let response = publish(&app, PRIVATE, "demo", "0.1.0", NO_DEPS, &app.admin_token).await;
    assert_eq!(response.status(), StatusCode::OK);
    // Private keeps the name as a tombstone with no versions.
    let private = repo(&pool, PRIVATE).await;
    assert!(
        local::delete_version(&pool, &private, "demo", "0.1.0", ACTOR)
            .await
            .expect("delete version")
    );
    // Cache crates-io's copy so that a search could list it.
    let (status, _) = get_index(&app, CRATES_IO, "demo", Some(&app.admin_token)).await;
    assert_eq!(status, StatusCode::OK);
    set_order(&pool, &[PRIVATE, CRATES_IO]).await;

    let body: Value = reqwest::Client::new()
        .get(format!("{}/r/{VIRTUAL}/api/v1/crates?q=demo", app.base))
        .bearer_auth(&app.admin_token)
        .send()
        .await
        .expect("search request")
        .json()
        .await
        .expect("search JSON");
    assert_eq!(body["meta"]["total"], json!(0), "{body}");
    assert_eq!(body["crates"], json!([]), "{body}");
}

#[sqlx::test]
async fn publish_target_must_be_a_member(pool: PgPool) {
    let upstream = MockServer::start().await;
    mount_config(&upstream).await;
    let app = spawn(pool.clone()).await;
    point_crates_io(&pool, &upstream, 300).await;
    // A local repo outside the virtual repo, set as the target by hand.
    model::create_repo(&pool, "outsider", RepoKind::Local, json!({}))
        .await
        .expect("local repo");
    let rust = repo(&pool, VIRTUAL).await;
    model::update_settings(
        &pool,
        rust.id,
        model::virtual_settings_json(Some("outsider")),
    )
    .await
    .expect("target settings");

    let response = publish(&app, VIRTUAL, "demo", "0.1.0", NO_DEPS, &app.admin_token).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body = response.text().await.expect("error body");
    assert_eq!(
        detail(&body),
        r#"publish target "outsider" is not a member of virtual "rust""#
    );
    let (status, _) = get_index(&app, "outsider", "demo", Some(&app.admin_token)).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "nothing may be stored");
}
