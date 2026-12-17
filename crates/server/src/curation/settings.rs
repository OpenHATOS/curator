//! Stored rule settings: one row per rule in `policy_rules`.

use anyhow::{Result, bail};
use sqlx::PgPool;

use super::{Mode, RuleConfig, RuleId};

/// Load the stored settings of every rule, ordered by rule name.
///
/// # Errors
///
/// Returns an error if the query fails or a row holds an unknown rule or mode.
pub async fn load_all(pool: &PgPool) -> Result<Vec<RuleConfig>> {
    let rows: Vec<(String, bool, String, serde_json::Value)> =
        sqlx::query_as("SELECT rule, enabled, mode, params FROM policy_rules ORDER BY rule")
            .fetch_all(pool)
            .await?;
    rows.into_iter()
        .map(|(rule_name, enabled, mode_name, params)| {
            let Some(rule) = RuleId::parse(&rule_name) else {
                bail!("unknown policy rule {rule_name:?} in policy_rules");
            };
            let Some(mode) = Mode::parse(&mode_name) else {
                bail!("unknown mode {mode_name:?} for policy rule {rule_name:?}");
            };
            Ok(RuleConfig {
                rule,
                enabled,
                mode,
                params,
            })
        })
        .collect()
}

/// Save one rule's settings, replacing the stored row for that rule.
///
/// # Errors
///
/// Returns an error if the upsert fails.
pub async fn save(pool: &PgPool, cfg: &RuleConfig) -> Result<()> {
    sqlx::query(
        "INSERT INTO policy_rules (rule, enabled, mode, params) VALUES ($1, $2, $3, $4) \
         ON CONFLICT (rule) DO UPDATE SET \
             enabled = EXCLUDED.enabled, mode = EXCLUDED.mode, params = EXCLUDED.params",
    )
    .bind(cfg.rule.as_str())
    .bind(cfg.enabled)
    .bind(cfg.mode.as_str())
    .bind(&cfg.params)
    .execute(pool)
    .await?;
    Ok(())
}
