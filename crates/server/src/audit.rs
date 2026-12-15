//! Append-only audit log of admin actions.

use anyhow::Result;
use serde_json::Value;
use sqlx::PgExecutor;

/// Append one entry to the audit log.
///
/// # Errors
///
/// Returns an error if the insert fails.
pub async fn record(
    executor: impl PgExecutor<'_>,
    actor: &str,
    action: &str,
    target: &str,
    details: Value,
) -> Result<()> {
    sqlx::query("INSERT INTO audit_log (actor, action, target, details) VALUES ($1, $2, $3, $4)")
        .bind(actor)
        .bind(action)
        .bind(target)
        .bind(details)
        .execute(executor)
        .await?;
    Ok(())
}
