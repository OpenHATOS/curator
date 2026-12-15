//! `GET /api/v1/admin/audit`: the audit log, newest first.

#![allow(clippy::missing_errors_doc)]
// Each handler's failure responses are listed in its utoipa `responses`.

use axum::{
    Json,
    extract::{Query, State},
};
use chrono::{DateTime, Utc};
use curator_core::api::{AuditEntry, Page};
use serde::Deserialize;
use serde_json::Value;

use super::{admin_actor, internal, window};
use crate::{auth::MaybePrincipal, error::AppError, state::AppState};

#[derive(Debug, Deserialize)]
pub struct AuditParams {
    page: Option<u32>,
    per_page: Option<u32>,
    action: Option<String>,
}

/// One page of audit entries, newest first, optionally only one action.
#[utoipa::path(
    get,
    path = "/api/v1/admin/audit",
    tag = "audit",
    params(
        ("page" = Option<u32>, Query, description = "1-based page, default 1"),
        ("per_page" = Option<u32>, Query, description = "Items per page, 1 to 100, default 20"),
        ("action" = Option<String>, Query, description = "Only entries with this action"),
    ),
    responses(
        (status = 200, description = "One page of audit entries", body = Page<AuditEntry>),
        (status = 403, description = "The caller lacks the admin scope"),
    )
)]
pub async fn list_audit(
    State(state): State<AppState>,
    principal: MaybePrincipal,
    Query(params): Query<AuditParams>,
) -> Result<Json<Page<AuditEntry>>, AppError> {
    admin_actor(&principal)?;
    let (limit, offset) = window(params.page, params.per_page);
    let total: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_log WHERE ($1::text IS NULL OR action = $1)",
    )
    .bind(params.action.clone())
    .fetch_one(&state.pool)
    .await
    .map_err(internal)?;
    let rows: Vec<(i64, DateTime<Utc>, String, String, String, Value)> = sqlx::query_as(
        "SELECT id, at, actor, action, target, details FROM audit_log \
         WHERE ($1::text IS NULL OR action = $1) \
         ORDER BY at DESC, id DESC LIMIT $2 OFFSET $3",
    )
    .bind(params.action)
    .bind(limit)
    .bind(offset)
    .fetch_all(&state.pool)
    .await
    .map_err(internal)?;

    let items = rows
        .into_iter()
        .map(|(id, at, actor, action, target, details)| AuditEntry {
            id,
            at,
            actor,
            action,
            target,
            details,
        })
        .collect();
    Ok(Json(Page {
        items,
        total: u64::try_from(total).unwrap_or(0),
    }))
}
