//! `GET /api/v1/admin/stats`: counts and upstream health for the dashboard.

#![allow(clippy::missing_errors_doc)]
// Each handler's failure responses are listed in its utoipa `responses`.

use axum::{Json, extract::State};
use chrono::{DateTime, Utc};
use curator_core::api::{Stats, UpstreamHealth};
use sqlx::PgPool;

use super::{internal, reader};
use crate::{auth::MaybePrincipal, error::AppError, state::AppState};

/// Counts, plus one upstream entry per remote repo taken from its most recent
/// index-state row. A remote repo with no rows yet is healthy and unchecked.
#[utoipa::path(
    get,
    path = "/api/v1/admin/stats",
    tag = "stats",
    responses(
        (status = 200, description = "Counts and upstream health", body = Stats),
        (status = 403, description = "The caller lacks the read scope"),
    )
)]
pub async fn stats(
    State(state): State<AppState>,
    principal: MaybePrincipal,
) -> Result<Json<Stats>, AppError> {
    reader(&principal)?;
    let pool = &state.pool;
    Ok(Json(Stats {
        repos: count(pool, "SELECT count(*) FROM repositories").await?,
        crates: count(pool, "SELECT count(*) FROM crates").await?,
        versions: count(pool, "SELECT count(*) FROM crate_versions").await?,
        cached_blobs: count(pool, "SELECT count(*) FROM blobs").await?,
        blob_bytes: count(pool, "SELECT COALESCE(SUM(size), 0)::bigint FROM blobs").await?,
        upstreams: upstreams(pool).await?,
    }))
}

async fn count(pool: &PgPool, sql: &'static str) -> Result<u64, AppError> {
    let value: i64 = sqlx::query_scalar(sql)
        .fetch_one(pool)
        .await
        .map_err(internal)?;
    Ok(u64::try_from(value).unwrap_or(0))
}

/// One remote repo with its latest index-state row, if any.
type UpstreamRow = (
    String,
    Option<String>,
    Option<String>,
    Option<DateTime<Utc>>,
);

async fn upstreams(pool: &PgPool) -> Result<Vec<UpstreamHealth>, AppError> {
    let rows: Vec<UpstreamRow> = sqlx::query_as(
        "SELECT r.name, s.status, s.last_error, s.last_checked_at \
             FROM repositories r \
             LEFT JOIN LATERAL ( \
                 SELECT status, last_error, last_checked_at FROM remote_index_state \
                 WHERE repo_id = r.id ORDER BY last_checked_at DESC LIMIT 1 \
             ) s ON true \
             WHERE r.kind = 'remote' ORDER BY r.name",
    )
    .fetch_all(pool)
    .await
    .map_err(internal)?;
    Ok(rows
        .into_iter()
        .map(
            |(repo, status, last_error, last_checked_at)| UpstreamHealth {
                repo,
                ok: status.as_deref() != Some("error"),
                last_error: last_error.map(|err| super::repos::scrub_url_credentials(&err)),
                last_checked_at,
            },
        )
        .collect())
}
