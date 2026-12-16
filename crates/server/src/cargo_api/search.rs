//! `GET /r/{repo}/api/v1/crates?q=&per_page=`: search crate names.

use std::collections::{BTreeMap, HashSet};

use anyhow::bail;
use axum::{
    Json,
    extract::{Path, Query, State},
    http::HeaderMap,
};
use curator_core::api::RepoKind;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::{repo_named, require_read_cargo, settings_and_base};
use crate::{
    auth::MaybePrincipal,
    error::AppError,
    repos::model::{self, RepoRow},
    state::AppState,
};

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

    let hits = match repo.kind {
        // A remote repo searches only the crates already cached from upstream.
        RepoKind::Local | RepoKind::Remote => repo_hits(&state.pool, repo.id, &query)
            .await
            .map_err(AppError::Internal)?,
        RepoKind::Virtual => virtual_hits(&state.pool, &repo, &query)
            .await
            .map_err(AppError::Internal)?,
    };
    let total = hits.len();
    let crates: Vec<Value> = hits
        .iter()
        .take(usize::try_from(per_page).unwrap_or(usize::MAX))
        .map(|hit| json!({ "name": hit.name, "max_version": hit.max_version, "description": "" }))
        .collect();
    Ok(Json(json!({
        "crates": crates,
        "meta": { "total": total },
    })))
}

/// A crate a search matched, with the highest version held by the repo that
/// answers for it.
struct Hit {
    name_lower: String,
    name: String,
    max_version: String,
}

/// Every crate in one repo whose lowercased name contains `query`, sorted by
/// lowercased name. Crates with no versions and no parseable version are left
/// out.
async fn repo_hits(pool: &PgPool, repo_id: i64, query: &str) -> anyhow::Result<Vec<Hit>> {
    let candidates: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT c.id, c.name, c.name_lower FROM crates c \
         WHERE c.repo_id = $1 AND strpos(c.name_lower, $2) > 0 \
           AND EXISTS (SELECT 1 FROM crate_versions cv WHERE cv.crate_id = c.id) \
         ORDER BY c.name_lower",
    )
    .bind(repo_id)
    .bind(query)
    .fetch_all(pool)
    .await?;

    let ids: Vec<i64> = candidates.iter().map(|row| row.0).collect();
    let versions: Vec<(i64, String, bool)> = sqlx::query_as(
        "SELECT crate_id, version, COALESCE(yank_override, upstream_yanked) \
         FROM crate_versions WHERE crate_id = ANY($1)",
    )
    .bind(&ids)
    .fetch_all(pool)
    .await?;

    Ok(candidates
        .into_iter()
        .filter_map(|(id, name, name_lower)| {
            let max_version = max_version(versions.iter().filter(|v| v.0 == id))?;
            Some(Hit {
                name_lower,
                name,
                max_version,
            })
        })
        .collect())
}

/// The union of the matches of every member of a virtual repo, sorted by
/// lowercased name. A name held by several members appears once, with the
/// version of the first member in precedence order.
///
/// A member's name blocks lower members even when the member holds no
/// versions (a tombstone), as it does for downloads. Tombstones are not listed.
async fn virtual_hits(pool: &PgPool, v: &RepoRow, query: &str) -> anyhow::Result<Vec<Hit>> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut merged: BTreeMap<String, Hit> = BTreeMap::new();
    for member in model::members(pool, v.id).await? {
        if member.kind == RepoKind::Virtual {
            bail!(
                "virtual repository {:?} is a member of a virtual repository",
                member.name
            );
        }
        for hit in repo_hits(pool, member.id, query).await? {
            if !seen.contains(&hit.name_lower) {
                merged.insert(hit.name_lower.clone(), hit);
            }
        }
        seen.extend(repo_names(pool, member.id, query).await?);
    }
    Ok(merged.into_values().collect())
}

/// The lowercased names of every crate in one repo that contain `query`,
/// including crates with no versions.
async fn repo_names(pool: &PgPool, repo_id: i64, query: &str) -> anyhow::Result<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT name_lower FROM crates WHERE repo_id = $1 AND strpos(name_lower, $2) > 0",
    )
    .bind(repo_id)
    .bind(query)
    .fetch_all(pool)
    .await?)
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
