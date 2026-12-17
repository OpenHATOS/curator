//! Curation schema and rule settings, against a fresh migrated database.

use chrono::{DateTime, Utc};
use curator_server::curation::{
    ImmatureParams, Mode, RuleConfig, RuleId, StaleParams, VulnerableParams, settings,
};
use serde_json::json;
use sqlx::PgPool;

const MIGRATION: &str = include_str!("../migrations/0005_curation.sql");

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
