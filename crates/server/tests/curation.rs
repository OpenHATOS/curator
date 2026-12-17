//! Curation schema and rule settings, against a fresh migrated database.

use std::{io::Write, time::Duration};

use chrono::{DateTime, Utc};
use curator_core::name::index_path;
use curator_server::{
    curation::{
        ImmatureParams, Mode, RuleConfig, RuleId, StaleParams, VulnerableParams, dates, settings,
        sync::{self, SyncOutcome},
        waivers::{self, NewWaiver, WaiverError},
    },
    repos::model::{RepoRow, get_repo},
    testing,
};
use reqwest::StatusCode;
use serde_json::json;
use sqlx::PgPool;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{header, method, path},
};

const MIGRATION: &str = include_str!("../migrations/0005_curation.sql");
const ADVISORY_DB_PATH: &str = "/advisory-db/tar.gz";

/// Inserts a repo, a crate and one version, and returns the version id.
async fn insert_version(pool: &PgPool) -> i64 {
    let (repo_id,): (i64,) = sqlx::query_as(
        "INSERT INTO repositories (name, kind) VALUES ('crates-io', 'remote') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .expect("insert repo");
    let (crate_id,): (i64,) = sqlx::query_as(
        "INSERT INTO crates (repo_id, name, name_lower, normalized_name) \
         VALUES ($1, 'serde', 'serde', 'serde') RETURNING id",
    )
    .bind(repo_id)
    .fetch_one(pool)
    .await
    .expect("insert crate");
    sqlx::query_scalar(
        "INSERT INTO crate_versions (crate_id, version, version_key, index_line, cksum) \
         VALUES ($1, '1.0.0', '1.0.0', '{}'::jsonb, 'deadbeef') RETURNING id",
    )
    .bind(crate_id)
    .fetch_one(pool)
    .await
    .expect("insert version")
}

#[sqlx::test]
async fn migration_seeds_five_enabled_rules(pool: PgPool) {
    let rules = settings::load_all(&pool).await.expect("load rules");
    assert_eq!(rules.len(), 5, "{rules:?}");
    for rule in &rules {
        assert!(rule.enabled, "{:?} should be enabled", rule.rule);
        assert_eq!(rule.mode, Mode::Enforce, "{:?}", rule.rule);
    }
}

#[sqlx::test]
async fn seeded_params_match_typed_defaults(pool: PgPool) {
    let rules = settings::load_all(&pool).await.expect("load rules");
    let params = |id: RuleId| {
        rules
            .iter()
            .find(|rule| rule.rule == id)
            .expect("rule is seeded")
            .params
            .clone()
    };
    assert_eq!(
        params(RuleId::Immature),
        serde_json::to_value(ImmatureParams::default()).expect("serialize")
    );
    assert_eq!(
        params(RuleId::Stale),
        serde_json::to_value(StaleParams::default()).expect("serialize")
    );
    assert_eq!(
        params(RuleId::Vulnerable),
        serde_json::to_value(VulnerableParams::default()).expect("serialize")
    );
}

#[sqlx::test]
async fn new_versions_get_recent_first_seen(pool: PgPool) {
    let version_id = insert_version(&pool).await;
    let first_seen: DateTime<Utc> =
        sqlx::query_scalar("SELECT first_seen_at FROM crate_versions WHERE id = $1")
            .bind(version_id)
            .fetch_one(&pool)
            .await
            .expect("read first_seen_at");
    let age = Utc::now() - first_seen;
    assert!(
        age.abs() < chrono::Duration::minutes(1),
        "first_seen_at {first_seen} is not recent"
    );
}

#[test]
fn migration_backfills_existing_rows_to_epoch() {
    // `#[sqlx::test]` applies migrations before the test body runs, so rows
    // that predate the migration cannot be inserted in a test. The backfill
    // is checked in the migration text instead.
    assert!(
        MIGRATION.contains("UPDATE crate_versions SET first_seen_at = 'epoch'"),
        "migration must backfill existing versions to epoch"
    );
}

#[sqlx::test]
async fn save_upserts_one_rule(pool: PgPool) {
    let updated = RuleConfig {
        rule: RuleId::Immature,
        enabled: false,
        mode: Mode::DryRun,
        params: json!({ "min_age_days": 5, "relax_cve": false, "relax_min_cvss": 7.5 }),
    };
    settings::save(&pool, &updated).await.expect("save rule");

    let rules = settings::load_all(&pool).await.expect("load rules");
    assert_eq!(
        rules.len(),
        5,
        "save must update the seeded row, not add one"
    );
    let stored = rules
        .iter()
        .find(|rule| rule.rule == RuleId::Immature)
        .expect("immature rule");
    assert_eq!(stored, &updated);
}

/// A minimal advisory file: a front matter block, a title and a body.
fn advisory(id: &str, package: &str) -> String {
    format!(
        "```toml\n[advisory]\nid = \"{id}\"\npackage = \"{package}\"\ndate = \"2024-03-25\"\n\n\
         [versions]\npatched = [\">=1.0.0\"]\n```\n\n# Problem in {package}\n\nSomething is wrong.\n"
    )
}

/// An advisory-db snapshot as a `tar.gz`. Each entry is `(path under crates/, body)`,
/// below the top-level directory GitHub puts in every tarball.
fn snapshot(files: &[(&str, String)]) -> Vec<u8> {
    let mut archive = tar::Builder::new(Vec::new());
    for (name, body) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(u64::try_from(body.len()).expect("body length fits u64"));
        header.set_mode(0o644);
        archive
            .append_data(
                &mut header,
                format!("advisory-db-main/crates/{name}"),
                body.as_bytes(),
            )
            .expect("append entry");
    }
    let tar_bytes = archive.into_inner().expect("finish tar");
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gzip.write_all(&tar_bytes).expect("gzip tar");
    gzip.finish().expect("finish gzip")
}

/// Serves `files` as one snapshot with `etag`. The mock answers one request, so
/// the next mounted mock answers the one after.
async fn serve_snapshot(advisory_db: &MockServer, etag: &str, files: &[(&str, String)]) {
    Mock::given(method("GET"))
        .and(path(ADVISORY_DB_PATH))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("ETag", etag)
                .set_body_bytes(snapshot(files)),
        )
        .up_to_n_times(1)
        .mount(advisory_db)
        .await;
}

fn two_advisories() -> Vec<(&'static str, String)> {
    vec![
        (
            "serde_yaml/RUSTSEC-2024-0001.md",
            advisory("RUSTSEC-2024-0001", "serde_yaml"),
        ),
        (
            "hyper/RUSTSEC-2024-0002.md",
            advisory("RUSTSEC-2024-0002", "hyper"),
        ),
    ]
}

#[sqlx::test]
async fn sync_stores_advisories(pool: PgPool) {
    let app = testing::spawn(pool).await;
    serve_snapshot(&app.advisory_db, "\"v1\"", &two_advisories()).await;

    let outcome = sync::sync_once(&app.state).await.expect("sync");
    assert_eq!(
        outcome,
        SyncOutcome {
            advisories: 2,
            changed: true
        }
    );
    let stored = sync::status(&app.pool)
        .await
        .expect("read status")
        .expect("sync recorded a status");
    assert_eq!(stored.status, "ok");
    assert_eq!(stored.error, None);
    assert_eq!(stored.advisory_count, 2);
}

#[sqlx::test]
async fn sync_removes_advisories_missing_from_next_snapshot(pool: PgPool) {
    let app = testing::spawn(pool).await;
    serve_snapshot(&app.advisory_db, "\"v1\"", &two_advisories()).await;
    sync::sync_once(&app.state).await.expect("first sync");

    let kept = [two_advisories().remove(0)];
    serve_snapshot(&app.advisory_db, "\"v2\"", &kept).await;
    let outcome = sync::sync_once(&app.state).await.expect("second sync");
    assert!(outcome.changed);

    let ids: Vec<String> = sqlx::query_scalar("SELECT id FROM advisories ORDER BY id")
        .fetch_all(&app.pool)
        .await
        .expect("read ids");
    assert_eq!(ids, ["RUSTSEC-2024-0001"]);
}

#[sqlx::test]
async fn sync_keeps_data_when_upstream_fails(pool: PgPool) {
    let app = testing::spawn(pool).await;
    serve_snapshot(&app.advisory_db, "\"v1\"", &two_advisories()).await;
    sync::sync_once(&app.state).await.expect("first sync");

    Mock::given(method("GET"))
        .and(path(ADVISORY_DB_PATH))
        .respond_with(ResponseTemplate::new(500))
        .mount(&app.advisory_db)
        .await;
    let result = sync::sync_once(&app.state).await;
    assert!(result.is_err(), "a 500 must fail the sync");

    let stored = sync::status(&app.pool)
        .await
        .expect("read status")
        .expect("sync recorded a status");
    assert_eq!(stored.status, "error");
    assert!(stored.error.is_some(), "the failure is recorded");
    assert_eq!(stored.advisory_count, 2, "the previous rows stay");
}

#[sqlx::test]
async fn sync_skips_malformed_file(pool: PgPool) {
    let app = testing::spawn(pool).await;
    let mut files = two_advisories();
    files.insert(
        1,
        (
            "broken/RUSTSEC-2024-0009.md",
            "no front matter in this file\n".to_owned(),
        ),
    );
    serve_snapshot(&app.advisory_db, "\"v1\"", &files).await;

    let outcome = sync::sync_once(&app.state).await.expect("sync");
    assert_eq!(outcome.advisories, 2);
    let stored = sync::status(&app.pool)
        .await
        .expect("read status")
        .expect("sync recorded a status");
    assert_eq!(stored.status, "ok");
    assert_eq!(stored.advisory_count, 2);
}

#[sqlx::test]
async fn sync_uses_etag(pool: PgPool) {
    let app = testing::spawn(pool).await;
    serve_snapshot(&app.advisory_db, "\"v1\"", &two_advisories()).await;
    let first = sync::sync_once(&app.state).await.expect("first sync");
    assert!(first.changed);

    Mock::given(method("GET"))
        .and(path(ADVISORY_DB_PATH))
        .and(header("if-none-match", "\"v1\""))
        .respond_with(ResponseTemplate::new(304))
        .mount(&app.advisory_db)
        .await;
    let second = sync::sync_once(&app.state).await.expect("second sync");
    assert_eq!(
        second,
        SyncOutcome {
            advisories: 2,
            changed: false
        }
    );
}

#[sqlx::test]
async fn sync_keeps_data_when_snapshot_has_no_advisories(pool: PgPool) {
    let app = testing::spawn(pool).await;
    serve_snapshot(&app.advisory_db, "\"v1\"", &two_advisories()).await;
    sync::sync_once(&app.state).await.expect("first sync");

    // A valid tarball with no advisory files: a layout change or an empty database.
    serve_snapshot(
        &app.advisory_db,
        "\"v2\"",
        &[("serde_yaml/README.md", "not an advisory\n".to_owned())],
    )
    .await;
    let result = sync::sync_once(&app.state).await;
    assert!(result.is_err(), "an empty snapshot must fail the sync");

    let stored = sync::status(&app.pool)
        .await
        .expect("read status")
        .expect("sync recorded a status");
    assert_eq!(stored.status, "error");
    assert!(stored.error.is_some(), "the failure is recorded");
    let ids: Vec<String> = sqlx::query_scalar("SELECT id FROM advisories ORDER BY id")
        .fetch_all(&app.pool)
        .await
        .expect("read ids");
    assert_eq!(ids, ["RUSTSEC-2024-0001", "RUSTSEC-2024-0002"]);
}

#[sqlx::test]
async fn first_failed_sync_records_error_without_prior_state(pool: PgPool) {
    let app = testing::spawn(pool).await;
    Mock::given(method("GET"))
        .and(path(ADVISORY_DB_PATH))
        .respond_with(ResponseTemplate::new(500))
        .mount(&app.advisory_db)
        .await;

    let result = sync::sync_once(&app.state).await;
    assert!(result.is_err(), "a 500 must fail the sync");

    let stored = sync::status(&app.pool)
        .await
        .expect("read status")
        .expect("failed sync recorded a status row");
    assert_eq!(stored.status, "error");
    assert!(stored.error.is_some(), "the failure is recorded");
    assert_eq!(stored.synced_at, None, "no sync has ever succeeded");
    assert_eq!(stored.advisory_count, 0);
}

// Publish dates

/// The `crates-io` repo that `testing::spawn` bootstraps.
async fn crates_io(pool: &PgPool) -> RepoRow {
    get_repo(pool, "crates-io")
        .await
        .expect("repo query")
        .expect("crates-io exists")
}

/// The mock crates.io API, as a base URL for `Config::crates_io_api_url`.
fn api_base(api: &MockServer) -> url::Url {
    url::Url::parse(&api.uri()).expect("mock API URL")
}

/// Serves the upstream index of `name` with one unyanked line per version.
async fn mount_upstream_index(upstream: &MockServer, name: &str, versions: &[&str]) {
    let lines: Vec<String> = versions
        .iter()
        .map(|vers| {
            json!({
                "name": name,
                "vers": vers,
                "deps": [],
                "cksum": "0".repeat(64),
                "features": {},
                "yanked": false,
            })
            .to_string()
        })
        .collect();
    let body = format!("{}\n", lines.join("\n"));
    Mock::given(method("GET"))
        .and(path(format!("/{}", index_path(name))))
        .respond_with(ResponseTemplate::new(200).set_body_string(body))
        .mount(upstream)
        .await;
}

/// Serves the crates.io API entry of `name` with a `created_at` for 1.0.0 and
/// 1.0.1, after `delay`, expecting `expected` requests.
async fn mount_crates_io_api(api: &MockServer, name: &str, delay: Duration, expected: u64) {
    Mock::given(method("GET"))
        .and(path(format!("/api/v1/crates/{name}")))
        .and(header("user-agent", "curator"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(delay)
                .set_body_json(json!({
                    "versions": [
                        {"num": "1.0.0", "created_at": "2024-01-01T00:00:00.000000+00:00"},
                        {"num": "1.0.1", "created_at": "2024-02-01T00:00:00.000000+00:00"},
                    ]
                })),
        )
        .expect(expected)
        .mount(api)
        .await;
}

/// Caches `name` in the `crates-io` repo with `versions`, none of them dated.
async fn cache_undated_crate(pool: &PgPool, name: &str, versions: &[&str]) {
    let (repo_id,): (i64,) = sqlx::query_as("SELECT id FROM repositories WHERE name = 'crates-io'")
        .fetch_one(pool)
        .await
        .expect("crates-io repo");
    let (crate_id,): (i64,) = sqlx::query_as(
        "INSERT INTO crates (repo_id, name, name_lower, normalized_name) \
         VALUES ($1, $2, $2, $2) RETURNING id",
    )
    .bind(repo_id)
    .bind(name)
    .fetch_one(pool)
    .await
    .expect("insert crate");
    for version in versions {
        sqlx::query(
            "INSERT INTO crate_versions (crate_id, version, version_key, index_line, cksum) \
             VALUES ($1, $2, $2, '{}'::jsonb, 'deadbeef')",
        )
        .bind(crate_id)
        .bind(version)
        .execute(pool)
        .await
        .expect("insert version");
    }
}

/// The publish date and its source for each cached version of `name`.
async fn published(
    pool: &PgPool,
    name: &str,
) -> Vec<(String, Option<DateTime<Utc>>, Option<String>)> {
    sqlx::query_as(
        "SELECT cv.version, cv.published_at, cv.published_source \
         FROM crate_versions cv JOIN crates c ON c.id = cv.crate_id \
         WHERE c.name_lower = $1 ORDER BY cv.version",
    )
    .bind(name)
    .fetch_all(pool)
    .await
    .expect("read publish dates")
}

#[sqlx::test]
async fn fetches_dates_for_new_versions(pool: PgPool) {
    let api = MockServer::start().await;
    mount_crates_io_api(&api, "serde", Duration::ZERO, 1).await;
    let app = testing::spawn_with(pool, |config| {
        config.crates_io_api_url = Some(api_base(&api));
    })
    .await;
    mount_upstream_index(&app.upstream, "serde", &["1.0.0", "1.0.1"]).await;

    let (status, _) = testing::get_index(&app, "crates-io", "serde", Some(&app.admin_token)).await;
    assert_eq!(status, StatusCode::OK);

    let jan: DateTime<Utc> = "2024-01-01T00:00:00Z".parse().expect("date");
    let feb: DateTime<Utc> = "2024-02-01T00:00:00Z".parse().expect("date");
    assert_eq!(
        published(&app.pool, "serde").await,
        vec![
            ("1.0.0".to_owned(), Some(jan), Some("crates_io".to_owned())),
            ("1.0.1".to_owned(), Some(feb), Some("crates_io".to_owned())),
        ]
    );
    api.verify().await;
}

#[sqlx::test]
async fn api_failure_leaves_dates_null_and_returns_ok(pool: PgPool) {
    let api = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/crates/serde"))
        .respond_with(ResponseTemplate::new(500))
        .mount(&api)
        .await;
    let app = testing::spawn_with(pool, |config| {
        config.crates_io_api_url = Some(api_base(&api));
    })
    .await;
    cache_undated_crate(&app.pool, "serde", &["1.0.0", "1.0.1"]).await;

    dates::ensure_dates(&app.state, &crates_io(&app.pool).await, "serde")
        .await
        .expect("a failed lookup is logged, not returned");

    assert_eq!(
        published(&app.pool, "serde").await,
        vec![
            ("1.0.0".to_owned(), None, None),
            ("1.0.1".to_owned(), None, None),
        ]
    );
}

#[sqlx::test]
async fn api_is_called_once_for_concurrent_requests(pool: PgPool) {
    let api = MockServer::start().await;
    // The delay keeps the first lookup in flight while the second one arrives.
    mount_crates_io_api(&api, "serde", Duration::from_millis(200), 1).await;
    let app = testing::spawn_with(pool, |config| {
        config.crates_io_api_url = Some(api_base(&api));
    })
    .await;
    cache_undated_crate(&app.pool, "serde", &["1.0.0", "1.0.1"]).await;
    let repo = crates_io(&app.pool).await;

    let (first, second) = tokio::join!(
        dates::ensure_dates(&app.state, &repo, "serde"),
        dates::ensure_dates(&app.state, &repo, "serde"),
    );
    first.expect("first lookup");
    second.expect("second lookup");

    api.verify().await;
    let rows = published(&app.pool, "serde").await;
    assert!(
        rows.iter()
            .all(|(_, at, source)| at.is_some() && source.as_deref() == Some("crates_io")),
        "{rows:?}"
    );
}

#[sqlx::test]
async fn skips_lookup_for_non_crates_io_upstream(pool: PgPool) {
    // No `crates_io_api_url`, and the repo's upstream is a mock, not index.crates.io.
    let app = testing::spawn(pool).await;
    cache_undated_crate(&app.pool, "serde", &["1.0.0"]).await;

    dates::ensure_dates(&app.state, &crates_io(&app.pool).await, "serde")
        .await
        .expect("skipped lookup");

    assert_eq!(
        published(&app.pool, "serde").await,
        vec![("1.0.0".to_owned(), None, None)]
    );
}

#[sqlx::test]
async fn date_update_failure_after_index_store_still_serves_index(pool: PgPool) {
    let api = MockServer::start().await;
    mount_crates_io_api(&api, "serde", Duration::ZERO, 1).await;
    let app = testing::spawn_with(pool, |config| {
        config.crates_io_api_url = Some(api_base(&api));
    })
    .await;
    mount_upstream_index(&app.upstream, "serde", &["1.0.0", "1.0.1"]).await;
    // The index transaction commits before the lookup. The date update is the
    // only statement that sets `published_at` on an existing row, so refusing
    // that one statement makes the lookup fail after the index is stored.
    sqlx::query(
        "CREATE FUNCTION refuse_date_update() RETURNS trigger AS $$ \
         BEGIN RAISE EXCEPTION 'date update refused'; END $$ LANGUAGE plpgsql",
    )
    .execute(&app.pool)
    .await
    .expect("create refusing function");
    sqlx::query(
        "CREATE TRIGGER refuse_date_update BEFORE UPDATE OF published_at ON crate_versions \
         FOR EACH ROW EXECUTE FUNCTION refuse_date_update()",
    )
    .execute(&app.pool)
    .await
    .expect("create refusing trigger");

    let (status, body) =
        testing::get_index(&app, "crates-io", "serde", Some(&app.admin_token)).await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("1.0.0") && body.contains("1.0.1"), "{body}");
    api.verify().await;
    assert_eq!(
        published(&app.pool, "serde").await,
        vec![
            ("1.0.0".to_owned(), None, None),
            ("1.0.1".to_owned(), None, None),
        ]
    );
}

// Waivers

/// Inserts a remote repo, the one that owns waivers, and returns its id.
async fn remote_repo_id(pool: &PgPool) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO repositories (name, kind) VALUES ('crates-io', 'remote') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .expect("insert repo")
}

/// A waiver for every rule and version of `serde_yaml` in `repo_id`.
fn new_waiver(repo_id: i64, reason: &str) -> NewWaiver {
    NewWaiver {
        repo_id,
        crate_name_lower: "serde_yaml".into(),
        version_req: None,
        rule: None,
        reason: reason.into(),
        expires_at: None,
    }
}

#[sqlx::test]
async fn expired_waiver_not_returned_by_active_for(pool: PgPool) {
    let repo_id = remote_repo_id(&pool).await;
    let expires_at = Utc::now() + chrono::Duration::hours(1);
    let mut new = new_waiver(repo_id, "temporary exemption");
    new.expires_at = Some(expires_at);
    waivers::create(&pool, new, "alice")
        .await
        .expect("create waiver");

    let before = waivers::active_for(
        &pool,
        repo_id,
        "serde_yaml",
        expires_at - chrono::Duration::minutes(1),
    )
    .await
    .expect("active before expiry");
    assert_eq!(before.len(), 1, "the waiver is active before it expires");

    let after = waivers::active_for(
        &pool,
        repo_id,
        "serde_yaml",
        expires_at + chrono::Duration::minutes(1),
    )
    .await
    .expect("active after expiry");
    assert!(after.is_empty(), "an expired waiver is not returned");
}

#[sqlx::test]
async fn revoked_waiver_not_returned_by_active_for(pool: PgPool) {
    let repo_id = remote_repo_id(&pool).await;
    let created = waivers::create(&pool, new_waiver(repo_id, "vetted"), "alice")
        .await
        .expect("create waiver");
    assert!(
        waivers::revoke(&pool, created.id, "bob")
            .await
            .expect("revoke waiver"),
        "revoking an active waiver reports true"
    );

    let active = waivers::active_for(&pool, repo_id, "serde_yaml", Utc::now())
        .await
        .expect("active waivers");
    assert!(active.is_empty(), "a revoked waiver is not returned");
}

#[sqlx::test]
async fn create_rejects_blank_reason(pool: PgPool) {
    let repo_id = remote_repo_id(&pool).await;
    let err = waivers::create(&pool, new_waiver(repo_id, "   "), "alice")
        .await
        .expect_err("a blank reason is rejected");
    assert!(matches!(err, WaiverError::InvalidReason), "{err:?}");

    let (count,): (i64,) = sqlx::query_as("SELECT count(*) FROM policy_waivers")
        .fetch_one(&pool)
        .await
        .expect("count waivers");
    assert_eq!(count, 0, "a rejected waiver is not stored");
}

#[sqlx::test]
async fn create_rejects_unparsable_version_req(pool: PgPool) {
    let repo_id = remote_repo_id(&pool).await;
    let mut new = new_waiver(repo_id, "vetted");
    new.version_req = Some("not a version".into());
    let err = waivers::create(&pool, new, "alice")
        .await
        .expect_err("an unparsable version requirement is rejected");
    assert!(
        matches!(&err, WaiverError::InvalidVersionReq(text) if text == "not a version"),
        "{err:?}"
    );
}

#[sqlx::test]
async fn create_writes_audit_row(pool: PgPool) {
    let repo_id = remote_repo_id(&pool).await;
    let created = waivers::create(&pool, new_waiver(repo_id, "vetted"), "alice")
        .await
        .expect("create waiver");

    let rows: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT actor, action, target, details->>'id' FROM audit_log \
         WHERE action = 'curation.waiver.create'",
    )
    .fetch_all(&pool)
    .await
    .expect("read audit rows");
    assert_eq!(
        rows,
        [(
            "alice".to_owned(),
            "curation.waiver.create".to_owned(),
            "serde_yaml".to_owned(),
            created.id.to_string(),
        )]
    );
}

#[sqlx::test]
async fn list_filters_by_repo_and_hides_inactive_by_default(pool: PgPool) {
    let repo_id = remote_repo_id(&pool).await;
    let other_repo_id: i64 = sqlx::query_scalar(
        "INSERT INTO repositories (name, kind) VALUES ('other-remote', 'remote') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .expect("insert second repo");

    let active = waivers::create(&pool, new_waiver(repo_id, "vetted"), "alice")
        .await
        .expect("create active waiver");
    let revoked = waivers::create(&pool, new_waiver(repo_id, "withdrawn"), "alice")
        .await
        .expect("create waiver to revoke");
    waivers::revoke(&pool, revoked.id, "alice")
        .await
        .expect("revoke waiver");
    waivers::create(&pool, new_waiver(other_repo_id, "elsewhere"), "alice")
        .await
        .expect("create waiver in other repo");

    let ids = |listed: Vec<waivers::Waiver>| -> Vec<i64> {
        listed.into_iter().map(|waiver| waiver.id).collect()
    };
    let in_repo = waivers::list(&pool, Some(repo_id), false)
        .await
        .expect("list one repo");
    assert_eq!(ids(in_repo), [active.id]);

    let everything = waivers::list(&pool, Some(repo_id), true)
        .await
        .expect("list including inactive");
    assert_eq!(ids(everything), [active.id, revoked.id]);

    let all_repos = waivers::list(&pool, None, false)
        .await
        .expect("list all repos");
    assert_eq!(all_repos.len(), 2, "active waivers from both repos");
}
