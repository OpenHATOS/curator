//! Curation schema and rule settings, against a fresh migrated database.

use std::{io::Write, time::Duration};

use chrono::{DateTime, TimeZone, Utc};
use curator_core::{api::RepoKind, name::index_path};
use curator_server::{
    curation::{
        ImmatureParams, Mode, RuleConfig, RuleId, StaleParams, VulnerableParams,
        advisory::normalize_crate_name,
        dates, engine, settings,
        sync::{self, SyncOutcome},
        waivers::{self, NewWaiver, WaiverError},
    },
    repos::model::{self, RepoRow, get_repo},
    testing,
};
use reqwest::StatusCode;
use serde_json::json;
use sha2::{Digest, Sha256};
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

// Policy engine

/// A cached version for the engine tests: its version string, whether upstream
/// yanked it, and its publish age in days (`None` leaves the date unknown).
struct Cached<'a> {
    version: &'a str,
    yanked: bool,
    age_days: Option<i64>,
}

/// Inserts crate `name` under `repo_id`, with one row per entry of `versions`,
/// aged relative to `now`.
async fn insert_crate(
    pool: &PgPool,
    repo_id: i64,
    name: &str,
    now: DateTime<Utc>,
    versions: &[Cached<'_>],
) -> i64 {
    let crate_id: i64 = sqlx::query_scalar(
        "INSERT INTO crates (repo_id, name, name_lower, normalized_name) \
         VALUES ($1, $2, $3, $4) RETURNING id",
    )
    .bind(repo_id)
    .bind(name)
    .bind(name.to_lowercase())
    .bind(normalize_crate_name(name))
    .fetch_one(pool)
    .await
    .expect("insert crate");
    for version in versions {
        let published_at = version
            .age_days
            .map(|days| now - chrono::Duration::days(days));
        sqlx::query(
            "INSERT INTO crate_versions \
             (crate_id, version, version_key, index_line, cksum, upstream_yanked, published_at, first_seen_at) \
             VALUES ($1, $2, $2, '{}'::jsonb, 'deadbeef', $3, $4, $5)",
        )
        .bind(crate_id)
        .bind(version.version)
        .bind(version.yanked)
        .bind(published_at)
        .bind(now)
        .execute(pool)
        .await
        .expect("insert version");
    }
    crate_id
}

/// Inserts a vulnerability or unmaintained advisory for `crate_name` that is
/// not fixed by the versions matching `patched`.
async fn insert_advisory(pool: &PgPool, id: &str, crate_name: &str, kind: &str, patched: &[&str]) {
    let patched: Vec<String> = patched.iter().map(|req| (*req).to_owned()).collect();
    sqlx::query(
        "INSERT INTO advisories \
         (id, crate_name_lower, normalized_name, kind, title, date, patched) \
         VALUES ($1, $2, $3, $4, $5, '2026-01-01', $6)",
    )
    .bind(id)
    .bind(crate_name.to_lowercase())
    .bind(normalize_crate_name(crate_name))
    .bind(kind)
    .bind(format!("{id} test advisory"))
    .bind(patched)
    .execute(pool)
    .await
    .expect("insert advisory");
}

/// Two serde versions, both over a year old, with an advisory that affects 0.9.34.
async fn serde_with_vulnerable_old_version(app: &testing::TestApp) -> RepoRow {
    let repo = crates_io(&app.pool).await;
    let now = app.state.clock.now();
    insert_crate(
        &app.pool,
        repo.id,
        "serde",
        now,
        &[
            Cached {
                version: "0.9.34",
                yanked: false,
                age_days: Some(400),
            },
            Cached {
                version: "1.0.0",
                yanked: false,
                age_days: Some(400),
            },
        ],
    )
    .await;
    insert_advisory(
        &app.pool,
        "RUSTSEC-2099-0001",
        "serde",
        "vulnerability",
        &[">=1.0.0"],
    )
    .await;
    repo
}

#[sqlx::test]
async fn evaluate_blocks_version_with_vulnerability_advisory(pool: PgPool) {
    let app = testing::spawn(pool).await;
    let repo = serde_with_vulnerable_old_version(&app).await;

    let verdict = engine::evaluate(&app.state, &repo, "serde", "0.9.34")
        .await
        .expect("evaluate")
        .expect("0.9.34 is cached");
    assert!(verdict.is_blocked(), "{verdict:?}");
    assert_eq!(verdict.blocked.len(), 1, "{verdict:?}");
    assert_eq!(verdict.blocked[0].rule, RuleId::Vulnerable);
    assert_eq!(
        verdict.detail("serde", "0.9.34"),
        "curator: serde 0.9.34 blocked: vulnerable (RUSTSEC-2099-0001)"
    );

    let fixed = engine::evaluate(&app.state, &repo, "serde", "1.0.0")
        .await
        .expect("evaluate")
        .expect("1.0.0 is cached");
    assert!(!fixed.is_blocked(), "{fixed:?}");
}

#[sqlx::test]
async fn evaluate_applies_waiver_and_lists_it_under_waived(pool: PgPool) {
    let app = testing::spawn(pool).await;
    let repo = serde_with_vulnerable_old_version(&app).await;
    waivers::create(
        &app.pool,
        NewWaiver {
            repo_id: repo.id,
            crate_name_lower: "serde".into(),
            version_req: None,
            rule: Some(RuleId::Vulnerable),
            reason: "vetted by the team".into(),
            expires_at: None,
        },
        "alice",
    )
    .await
    .expect("create waiver");

    let verdict = engine::evaluate(&app.state, &repo, "serde", "0.9.34")
        .await
        .expect("evaluate")
        .expect("0.9.34 is cached");
    assert!(!verdict.is_blocked(), "{verdict:?}");
    assert!(verdict.blocked.is_empty(), "{verdict:?}");
    assert_eq!(verdict.waived.len(), 1, "{verdict:?}");
    assert_eq!(verdict.waived[0].rule, RuleId::Vulnerable);
}

#[sqlx::test]
async fn dry_run_rule_reports_hit_but_does_not_block(pool: PgPool) {
    let app = testing::spawn(pool).await;
    let repo = serde_with_vulnerable_old_version(&app).await;
    sqlx::query("UPDATE policy_rules SET mode = 'dry_run' WHERE rule = 'vulnerable'")
        .execute(&app.pool)
        .await
        .expect("set dry run");

    let verdict = engine::evaluate(&app.state, &repo, "serde", "0.9.34")
        .await
        .expect("evaluate")
        .expect("0.9.34 is cached");
    assert!(!verdict.is_blocked(), "{verdict:?}");
    assert_eq!(verdict.dry_run.len(), 1, "{verdict:?}");
    assert_eq!(verdict.dry_run[0].rule, RuleId::Vulnerable);
}

#[sqlx::test]
async fn evaluate_crate_loads_all_versions_in_one_pass(pool: PgPool) {
    let app = testing::spawn(pool).await;
    let repo = serde_with_vulnerable_old_version(&app).await;
    let now = app.state.clock.now();
    insert_crate(
        &app.pool,
        repo.id,
        "anyhow",
        now,
        &[Cached {
            version: "1.0.0",
            yanked: false,
            age_days: Some(400),
        }],
    )
    .await;

    let verdicts = engine::evaluate_crate(&app.state, &repo, "serde")
        .await
        .expect("evaluate crate");
    let versions: Vec<&str> = verdicts
        .iter()
        .map(|(version, _)| version.as_str())
        .collect();
    assert_eq!(
        versions,
        ["0.9.34", "1.0.0"],
        "one verdict per serde version"
    );
}

#[sqlx::test]
async fn unknown_version_returns_none(pool: PgPool) {
    let app = testing::spawn(pool).await;
    let repo = serde_with_vulnerable_old_version(&app).await;

    let verdict = engine::evaluate(&app.state, &repo, "serde", "9.9.9")
        .await
        .expect("evaluate");
    assert!(verdict.is_none(), "{verdict:?}");

    let missing = engine::evaluate_crate(&app.state, &repo, "no-such-crate")
        .await
        .expect("evaluate missing crate");
    assert!(missing.is_empty(), "{missing:?}");
}

#[sqlx::test]
async fn record_changes_writes_one_audit_row_per_transition(pool: PgPool) {
    let app = testing::spawn(pool).await;
    let repo = serde_with_vulnerable_old_version(&app).await;

    let blocked = engine::evaluate_crate(&app.state, &repo, "serde")
        .await
        .expect("evaluate");
    engine::record_changes(&app.state, &repo, "serde", &blocked)
        .await
        .expect("record first");
    engine::record_changes(&app.state, &repo, "serde", &blocked)
        .await
        .expect("record same verdict again");

    let transitions = |app: &testing::TestApp| {
        let pool = app.pool.clone();
        async move {
            sqlx::query_as::<_, (String, i64)>(
                "SELECT action, count(*) FROM audit_log \
                 WHERE action IN ('curation.block', 'curation.unblock') \
                 GROUP BY action ORDER BY action",
            )
            .fetch_all(&pool)
            .await
            .expect("count transitions")
        }
    };
    assert_eq!(
        transitions(&app).await,
        [("curation.block".to_owned(), 1)],
        "same verdict twice writes nothing new"
    );

    waivers::create(
        &app.pool,
        NewWaiver {
            repo_id: repo.id,
            crate_name_lower: "serde".into(),
            version_req: None,
            rule: None,
            reason: "vetted by the team".into(),
            expires_at: None,
        },
        "alice",
    )
    .await
    .expect("create waiver");
    let waived = engine::evaluate_crate(&app.state, &repo, "serde")
        .await
        .expect("evaluate after waiver");
    engine::record_changes(&app.state, &repo, "serde", &waived)
        .await
        .expect("record after waiver");

    assert_eq!(
        transitions(&app).await,
        [
            ("curation.block".to_owned(), 1),
            ("curation.unblock".to_owned(), 1),
        ],
        "the waiver is one more transition"
    );
}

#[sqlx::test]
async fn database_error_is_returned_not_swallowed(pool: PgPool) {
    let app = testing::spawn(pool).await;
    let repo = serde_with_vulnerable_old_version(&app).await;
    sqlx::query("DROP TABLE advisories")
        .execute(&app.pool)
        .await
        .expect("drop advisories");

    let result = engine::evaluate_crate(&app.state, &repo, "serde").await;
    assert!(
        result.is_err(),
        "a failed read must not allow the crate: {result:?}"
    );
}

#[sqlx::test]
async fn malformed_rule_params_are_an_error(pool: PgPool) {
    let app = testing::spawn(pool).await;
    let repo = serde_with_vulnerable_old_version(&app).await;
    sqlx::query(
        r#"UPDATE policy_rules SET params = '{"min_age_days": "two"}' WHERE rule = 'immature'"#,
    )
    .execute(&app.pool)
    .await
    .expect("store malformed params");

    let result = engine::evaluate_crate(&app.state, &repo, "serde").await;
    assert!(
        result.is_err(),
        "malformed params must not silently fall back to defaults: {result:?}"
    );
}

#[sqlx::test]
async fn clock_seam_moves_immature_verdict_past_min_age(pool: PgPool) {
    let start = Utc
        .with_ymd_and_hms(2026, 12, 16, 12, 0, 0)
        .single()
        .expect("start");
    let app = testing::spawn_with_clock(pool, start).await;
    let repo = crates_io(&app.pool).await;
    insert_crate(
        &app.pool,
        repo.id,
        "serde",
        start,
        &[
            Cached {
                version: "0.9.0",
                yanked: false,
                age_days: Some(400),
            },
            Cached {
                version: "1.0.0",
                yanked: false,
                age_days: Some(0),
            },
        ],
    )
    .await;

    let young = engine::evaluate(&app.state, &repo, "serde", "1.0.0")
        .await
        .expect("evaluate young")
        .expect("1.0.0 is cached");
    assert!(young.is_blocked(), "published now, so immature: {young:?}");
    assert_eq!(young.blocked[0].rule, RuleId::Immature);

    app.set_clock(start + chrono::Duration::days(3));
    let aged = engine::evaluate(&app.state, &repo, "serde", "1.0.0")
        .await
        .expect("evaluate aged")
        .expect("1.0.0 is cached");
    assert!(
        !aged.is_blocked(),
        "three days later it is past the minimum age: {aged:?}"
    );
}

// Enforcement on download and index

/// Sets exactly the rules in `enabled` to enforce and disables the rest, so a
/// test sees only the rules it is about.
async fn enable_only(pool: &PgPool, enabled: &[RuleId]) {
    for rule in RuleId::ALL {
        let config = RuleConfig {
            rule,
            enabled: enabled.contains(&rule),
            mode: Mode::Enforce,
            params: json!({}),
        };
        settings::save(pool, &config).await.expect("save rule");
    }
}

/// Serves `serde` from the mock upstream: one index line per version, each with
/// the checksum of the `.crate` that is served for it.
async fn mount_serde_upstream(upstream: &MockServer, versions: &[&str]) {
    Mock::given(method("GET"))
        .and(path("/config.json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "dl": format!("{}/dl", upstream.uri()),
        })))
        .mount(upstream)
        .await;
    let mut lines = Vec::new();
    for vers in versions {
        let bytes = testing::crate_bytes("serde", vers);
        lines.push(
            json!({
                "name": "serde",
                "vers": vers,
                "deps": [],
                "cksum": hex::encode(Sha256::digest(&bytes)),
                "features": {},
                "yanked": false,
            })
            .to_string(),
        );
        Mock::given(method("GET"))
            .and(path(format!("/dl/serde/{vers}/download")))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(bytes))
            .mount(upstream)
            .await;
    }
    let body = format!("{}\n", lines.join("\n"));
    Mock::given(method("GET"))
        .and(path(format!("/{}", index_path("serde"))))
        .respond_with(ResponseTemplate::new(200).set_body_string(body))
        .mount(upstream)
        .await;
}

/// Downloads `serde` `vers` through `repo`, with the admin token.
async fn get_crate(app: &testing::TestApp, repo: &str, vers: &str) -> reqwest::Response {
    reqwest::Client::new()
        .get(format!(
            "{}/r/{repo}/api/v1/crates/serde/{vers}/download",
            app.base
        ))
        .bearer_auth(&app.admin_token)
        .send()
        .await
        .expect("download request")
}

/// The raw index file of `serde` through `repo`. Asserts a 200.
async fn index_text(app: &testing::TestApp, repo: &str) -> String {
    let (status, text) = testing::get_index(app, repo, "serde", Some(&app.admin_token)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    text
}

/// The `(version, yanked)` pairs of the served index of `serde` through `repo`.
async fn served_yanked(app: &testing::TestApp, repo: &str) -> Vec<(String, bool)> {
    index_text(app, repo)
        .await
        .lines()
        .map(|line| {
            let value: serde_json::Value = serde_json::from_str(line).expect("index JSON");
            (
                value["vers"].as_str().expect("vers").to_owned(),
                value["yanked"].as_bool().expect("yanked"),
            )
        })
        .collect()
}

/// The `ETag` of the served index of `serde` through `repo`.
async fn index_etag(app: &testing::TestApp, repo: &str) -> String {
    let response = reqwest::Client::new()
        .get(format!("{}/r/{repo}/index/se/rd/serde", app.base))
        .bearer_auth(&app.admin_token)
        .send()
        .await
        .expect("index request");
    response
        .headers()
        .get(reqwest::header::ETAG)
        .expect("ETag header")
        .to_str()
        .expect("ascii ETag")
        .to_owned()
}

/// The stored blob digest of `serde` `version`, when one was fetched.
async fn stored_blob(pool: &PgPool, version: &str) -> Option<String> {
    sqlx::query_scalar::<_, Option<String>>(
        "SELECT cv.blob_sha256 FROM crate_versions cv JOIN crates c ON c.id = cv.crate_id \
         WHERE c.name_lower = 'serde' AND cv.version = $1",
    )
    .bind(version)
    .fetch_one(pool)
    .await
    .expect("read blob digest")
}

/// A waiver for every rule of `serde` in the `crates-io` repo.
async fn waive_serde(pool: &PgPool) {
    let repo = crates_io(pool).await;
    waivers::create(
        pool,
        NewWaiver {
            repo_id: repo.id,
            crate_name_lower: "serde".into(),
            version_req: None,
            rule: None,
            reason: "vetted by the team".into(),
            expires_at: None,
        },
        "alice",
    )
    .await
    .expect("create waiver");
}

#[sqlx::test]
async fn blocked_download_returns_403_with_reason_and_header(pool: PgPool) {
    let app = testing::spawn(pool).await;
    enable_only(&app.pool, &[RuleId::Vulnerable]).await;
    mount_serde_upstream(&app.upstream, &["1.0.0", "1.0.1"]).await;
    insert_advisory(
        &app.pool,
        "RUSTSEC-2099-0001",
        "serde",
        "vulnerability",
        &[">=1.0.1"],
    )
    .await;

    let response = get_crate(&app, "crates-io", "1.0.0").await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response.headers()["x-curator-policy"]
            .to_str()
            .expect("ascii header"),
        "vulnerable"
    );
    let body = response.text().await.expect("body");
    assert!(
        body.contains("blocked: vulnerable (RUSTSEC-2099-0001)"),
        "{body}"
    );
    assert!(stored_blob(&app.pool, "1.0.0").await.is_none());

    let fixed = get_crate(&app, "crates-io", "1.0.1").await;
    assert_eq!(fixed.status(), StatusCode::OK);
}

#[sqlx::test]
async fn blocked_version_is_yanked_in_index_but_still_listed(pool: PgPool) {
    let app = testing::spawn(pool).await;
    enable_only(&app.pool, &[RuleId::Vulnerable]).await;
    mount_serde_upstream(&app.upstream, &["1.0.0", "1.0.1"]).await;
    insert_advisory(
        &app.pool,
        "RUSTSEC-2099-0001",
        "serde",
        "vulnerability",
        &[">=1.0.1"],
    )
    .await;

    assert_eq!(
        served_yanked(&app, "crates-io").await,
        [("1.0.0".to_owned(), true), ("1.0.1".to_owned(), false)],
    );
    let stored: Option<String> = sqlx::query_scalar(
        "SELECT cv.index_line->>'yanked' FROM crate_versions cv JOIN crates c ON c.id = cv.crate_id \
         WHERE c.name_lower = 'serde' AND cv.version = '1.0.0'",
    )
    .fetch_one(&app.pool)
    .await
    .expect("read stored line");
    assert_eq!(
        stored.as_deref(),
        Some("false"),
        "the stored line is never rewritten"
    );
}

#[sqlx::test]
async fn cached_blob_is_still_blocked(pool: PgPool) {
    let app = testing::spawn(pool).await;
    enable_only(&app.pool, &[RuleId::Vulnerable]).await;
    mount_serde_upstream(&app.upstream, &["1.0.0", "1.0.1"]).await;
    assert_eq!(
        get_crate(&app, "crates-io", "1.0.0").await.status(),
        StatusCode::OK
    );
    assert!(stored_blob(&app.pool, "1.0.0").await.is_some());

    insert_advisory(
        &app.pool,
        "RUSTSEC-2099-0001",
        "serde",
        "vulnerability",
        &[">=1.0.1"],
    )
    .await;
    assert_eq!(
        get_crate(&app, "crates-io", "1.0.0").await.status(),
        StatusCode::FORBIDDEN,
        "the blob is on disk, but the policy still refuses it"
    );
}

#[sqlx::test]
async fn all_versions_blocked_crate_still_has_index_with_all_yanked(pool: PgPool) {
    let app = testing::spawn(pool).await;
    enable_only(&app.pool, &[RuleId::Vulnerable]).await;
    mount_serde_upstream(&app.upstream, &["1.0.0", "1.0.1"]).await;
    insert_advisory(
        &app.pool,
        "RUSTSEC-2099-0002",
        "serde",
        "vulnerability",
        &[">=2.0.0"],
    )
    .await;

    assert_eq!(
        served_yanked(&app, "crates-io").await,
        [("1.0.0".to_owned(), true), ("1.0.1".to_owned(), true)],
    );
    for vers in ["1.0.0", "1.0.1"] {
        assert_eq!(
            get_crate(&app, "crates-io", vers).await.status(),
            StatusCode::FORBIDDEN,
            "{vers}"
        );
        assert!(
            stored_blob(&app.pool, vers).await.is_none(),
            "{vers} was fetched"
        );
    }
}

#[sqlx::test]
async fn waiver_unblocks_download_and_index(pool: PgPool) {
    let app = testing::spawn(pool).await;
    enable_only(&app.pool, &[RuleId::Vulnerable]).await;
    mount_serde_upstream(&app.upstream, &["1.0.0", "1.0.1"]).await;
    insert_advisory(
        &app.pool,
        "RUSTSEC-2099-0001",
        "serde",
        "vulnerability",
        &[">=1.0.1"],
    )
    .await;
    assert_eq!(
        get_crate(&app, "crates-io", "1.0.0").await.status(),
        StatusCode::FORBIDDEN
    );

    waive_serde(&app.pool).await;

    assert_eq!(
        get_crate(&app, "crates-io", "1.0.0").await.status(),
        StatusCode::OK
    );
    assert_eq!(
        served_yanked(&app, "crates-io").await,
        [("1.0.0".to_owned(), false), ("1.0.1".to_owned(), false)],
    );
}

#[sqlx::test]
async fn dry_run_rule_changes_nothing_on_the_wire(pool: PgPool) {
    let app = testing::spawn(pool).await;
    mount_serde_upstream(&app.upstream, &["1.0.0", "1.0.1"]).await;
    insert_advisory(
        &app.pool,
        "RUSTSEC-2099-0001",
        "serde",
        "vulnerability",
        &[">=1.0.1"],
    )
    .await;

    enable_only(&app.pool, &[]).await;
    let without_rules = index_text(&app, "crates-io").await;
    settings::save(
        &app.pool,
        &RuleConfig {
            rule: RuleId::Vulnerable,
            enabled: true,
            mode: Mode::DryRun,
            params: json!({}),
        },
    )
    .await
    .expect("save dry run");

    assert_eq!(index_text(&app, "crates-io").await, without_rules);
    assert_eq!(
        get_crate(&app, "crates-io", "1.0.0").await.status(),
        StatusCode::OK
    );
}

#[sqlx::test]
async fn immature_version_blocked_then_allowed_after_clock_moves_past_two_days(pool: PgPool) {
    let start = Utc::now();
    let app = testing::spawn_with_clock(pool, start).await;
    enable_only(&app.pool, &[RuleId::Immature]).await;
    mount_serde_upstream(&app.upstream, &["1.0.0"]).await;

    let young = get_crate(&app, "crates-io", "1.0.0").await;
    assert_eq!(young.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        young.headers()["x-curator-policy"]
            .to_str()
            .expect("ascii header"),
        "immature"
    );

    app.set_clock(start + chrono::Duration::days(3));
    assert_eq!(
        get_crate(&app, "crates-io", "1.0.0").await.status(),
        StatusCode::OK
    );
}

#[sqlx::test]
async fn virtual_repo_enforces_through_remote_owner(pool: PgPool) {
    let app = testing::spawn(pool).await;
    enable_only(&app.pool, &[RuleId::Vulnerable]).await;
    mount_serde_upstream(&app.upstream, &["1.0.0", "1.0.1"]).await;
    insert_advisory(
        &app.pool,
        "RUSTSEC-2099-0001",
        "serde",
        "vulnerability",
        &[">=1.0.1"],
    )
    .await;
    let upstream_repo = crates_io(&app.pool).await;
    let virtual_repo = model::create_repo(&app.pool, "all", RepoKind::Virtual, json!({}))
        .await
        .expect("virtual repo");
    model::set_members(&app.pool, virtual_repo.id, &[upstream_repo.id])
        .await
        .expect("set members");

    let response = get_crate(&app, "all", "1.0.0").await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response.headers()["x-curator-policy"]
            .to_str()
            .expect("ascii header"),
        "vulnerable"
    );
    assert_eq!(
        served_yanked(&app, "all").await,
        [("1.0.0".to_owned(), true), ("1.0.1".to_owned(), false)],
    );
}

#[sqlx::test]
async fn virtual_repo_with_local_owner_is_not_gated(pool: PgPool) {
    let app = testing::spawn(pool).await;
    enable_only(&app.pool, &[RuleId::Vulnerable]).await;
    let private = get_repo(&app.pool, "private")
        .await
        .expect("repo query")
        .expect("private exists");
    let published =
        testing::publish(&app, "private", "serde", "1.0.0", "[]", &app.admin_token).await;
    assert_eq!(published.status(), StatusCode::OK);
    insert_advisory(
        &app.pool,
        "RUSTSEC-2099-0001",
        "serde",
        "vulnerability",
        &[">=2.0.0"],
    )
    .await;
    let upstream_repo = crates_io(&app.pool).await;
    let virtual_repo = model::create_repo(&app.pool, "all", RepoKind::Virtual, json!({}))
        .await
        .expect("virtual repo");
    model::set_members(&app.pool, virtual_repo.id, &[private.id, upstream_repo.id])
        .await
        .expect("set members");

    assert_eq!(
        get_crate(&app, "all", "1.0.0").await.status(),
        StatusCode::OK,
        "local repos are never gated"
    );
    assert_eq!(
        served_yanked(&app, "all").await,
        [("1.0.0".to_owned(), false)],
    );
}

#[sqlx::test]
async fn index_etag_changes_when_a_waiver_is_added(pool: PgPool) {
    let app = testing::spawn(pool).await;
    enable_only(&app.pool, &[RuleId::Vulnerable]).await;
    mount_serde_upstream(&app.upstream, &["1.0.0", "1.0.1"]).await;
    insert_advisory(
        &app.pool,
        "RUSTSEC-2099-0001",
        "serde",
        "vulnerability",
        &[">=1.0.1"],
    )
    .await;
    let blocked = index_etag(&app, "crates-io").await;

    waive_serde(&app.pool).await;

    assert_ne!(index_etag(&app, "crates-io").await, blocked);
}

#[sqlx::test]
async fn cold_download_with_failed_upstream_index_returns_503(pool: PgPool) {
    let app = testing::spawn(pool).await;
    enable_only(&app.pool, &[RuleId::Vulnerable]).await;
    Mock::given(method("GET"))
        .and(path(format!("/{}", index_path("serde"))))
        .respond_with(ResponseTemplate::new(500))
        .mount(&app.upstream)
        .await;

    assert_eq!(
        get_crate(&app, "crates-io", "1.0.0").await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
}

#[sqlx::test]
async fn waiver_applies_to_crate_spelled_differently_in_request(pool: PgPool) {
    let app = testing::spawn(pool).await;
    enable_only(&app.pool, &[RuleId::Vulnerable]).await;
    let repo = crates_io(&app.pool).await;
    insert_crate(
        &app.pool,
        repo.id,
        "serde_yaml",
        app.state.clock.now(),
        &[Cached {
            version: "0.9.34",
            yanked: false,
            age_days: Some(400),
        }],
    )
    .await;
    insert_advisory(
        &app.pool,
        "RUSTSEC-2099-0003",
        "serde_yaml",
        "vulnerability",
        &[">=1.0.0"],
    )
    .await;

    let blocked = engine::evaluate_crate(&app.state, &repo, "serde-yaml")
        .await
        .expect("evaluate");
    engine::record_changes(&app.state, &repo, "serde-yaml", &blocked)
        .await
        .expect("record");
    let targets: Vec<String> = sqlx::query_scalar(
        "SELECT target FROM audit_log WHERE action = 'curation.block' ORDER BY target",
    )
    .fetch_all(&app.pool)
    .await
    .expect("read audit targets");
    assert_eq!(
        targets,
        ["serde_yaml@0.9.34"],
        "audit uses the stored spelling"
    );

    waivers::create(
        &app.pool,
        NewWaiver {
            repo_id: repo.id,
            crate_name_lower: "serde_yaml".into(),
            version_req: None,
            rule: Some(RuleId::Vulnerable),
            reason: "vetted by the team".into(),
            expires_at: None,
        },
        "alice",
    )
    .await
    .expect("create waiver");
    let verdict = engine::evaluate(&app.state, &repo, "serde-yaml", "0.9.34")
        .await
        .expect("evaluate")
        .expect("0.9.34 is cached");
    assert!(!verdict.is_blocked(), "{verdict:?}");
    assert_eq!(verdict.waived.len(), 1, "{verdict:?}");
}
