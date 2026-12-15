//! `GET /r/{repo}/api/v1/crates?q=&per_page=`: search crate names.

use axum::{
    Json,
    extract::{Path, Query, State},
    http::HeaderMap,
};
use curator_core::api::RepoKind;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::{repo_named, require_read_cargo, settings_and_base, unsupported};
use crate::{auth::MaybePrincipal, error::AppError, repos::model::RepoRow, state::AppState};

const DEFAULT_PER_PAGE: u32 = 10;
const MAX_PER_PAGE: u32 = 100;

#[derive(Debug, Deserialize)]
pub struct SearchParams {
    q: Option<String>,
    per_page: Option<u32>,
}

pub async fn search(
    State(state): State<AppState>,
    Path(repo_name): Path<String>,
    Query(params): Query<SearchParams>,
    headers: HeaderMap,
    principal: MaybePrincipal,
) -> Result<Json<Value>, AppError> {
    let (settings, base) = settings_and_base(&state, &headers).await?;
    require_read_cargo(&settings, &principal, &base)?;
    let repo = repo_named(&state, &repo_name).await?;
    let query = params.q.unwrap_or_default().to_ascii_lowercase();
    let per_page = params
        .per_page
        .unwrap_or(DEFAULT_PER_PAGE)
        .clamp(1, MAX_PER_PAGE);

    let (crates, total) = match repo.kind {
        // A remote repo searches only the crates already cached from upstream.
        RepoKind::Local | RepoKind::Remote => local_search(&state.pool, &repo, &query, per_page)
            .await
            .map_err(AppError::Internal)?,
        RepoKind::Virtual => return Err(unsupported()),
    };
    Ok(Json(json!({
        "crates": crates,
        "meta": { "total": total },
    })))
}

/// Crates stored in a repo whose lowercased name contains `query`, with their
/// highest version. Also returns the total number of matches.
async fn local_search(
    pool: &PgPool,
    repo: &RepoRow,
    query: &str,
    per_page: u32,
) -> anyhow::Result<(Vec<Value>, i64)> {
    let candidates: Vec<(i64, String, i64)> = sqlx::query_as(
        "SELECT c.id, c.name, count(*) OVER () FROM crates c \
         WHERE c.repo_id = $1 AND strpos(c.name_lower, $2) > 0 \
           AND EXISTS (SELECT 1 FROM crate_versions cv WHERE cv.crate_id = c.id) \
         ORDER BY c.name_lower LIMIT $3",
    )
    .bind(repo.id)
    .bind(query)
    .bind(i64::from(per_page))
    .fetch_all(pool)
    .await?;
    let total = candidates.first().map_or(0, |row| row.2);

    let ids: Vec<i64> = candidates.iter().map(|row| row.0).collect();
    let versions: Vec<(i64, String, bool)> = sqlx::query_as(
        "SELECT crate_id, version, COALESCE(yank_override, upstream_yanked) \
         FROM crate_versions WHERE crate_id = ANY($1)",
    )
    .bind(&ids)
    .fetch_all(pool)
    .await?;

    let crates = candidates
        .into_iter()
        .filter_map(|(id, name, _)| {
            let max = max_version(versions.iter().filter(|v| v.0 == id))?;
            Some(json!({ "name": name, "max_version": max, "description": "" }))
        })
        .collect();
    Ok((crates, total))
}

/// The highest non-yanked version, or the highest of all when every version
/// is yanked. Versions that do not parse as semver are ignored.
fn max_version<'a>(versions: impl Iterator<Item = &'a (i64, String, bool)>) -> Option<String> {
    let parsed: Vec<(semver::Version, &str, bool)> = versions
        .filter_map(|(_, text, yanked)| {
            Some((semver::Version::parse(text).ok()?, text.as_str(), *yanked))
        })
        .collect();
    let live: Vec<_> = parsed.iter().filter(|(_, _, yanked)| !yanked).collect();
    let candidates = if live.is_empty() {
        parsed.iter().collect()
    } else {
        live
    };
    candidates
        .into_iter()
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, text, _)| (*text).to_owned())
}
