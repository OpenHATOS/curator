//! Crate listing and detail, yank overrides and local deletes.

#![allow(clippy::missing_errors_doc)]
// Each handler's failure responses are listed in its utoipa `responses`.

use std::collections::HashMap;

use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use chrono::{DateTime, Utc};
use curator_core::api::{
    CrateDetail, CrateSummary, CrateVersion, Page, PolicyState, RepoKind, YankOverride,
};
use serde::Deserialize;
use sqlx::FromRow;

use super::{
    admin_actor, crate_name_lower, curation::reason_views, internal, reader, repo_by_name, window,
};
use crate::{
    auth::{MaybePrincipal, ReadPrincipal},
    curation::{Verdict, engine},
    error::AppError,
    repos::{
        IndexAnswer, local, member_index,
        model::RepoRow,
        remote,
        virtual_::{self, fail_closed_message},
    },
    state::AppState,
};

#[derive(Debug, Deserialize)]
pub struct ListCratesParams {
    q: Option<String>,
    repo: Option<String>,
    page: Option<u32>,
    per_page: Option<u32>,
}

/// `GET /api/v1/admin/crates`: one summary per crate name in each local and
/// remote repo. `latest` is the highest non-yanked version.
#[utoipa::path(
    get,
    path = "/api/v1/admin/crates",
    tag = "crates",
    params(
        ("q" = Option<String>, Query, description = "Case-insensitive substring of the crate name"),
        ("repo" = Option<String>, Query, description = "Only crates of this repo"),
        ("page" = Option<u32>, Query, description = "1-based page, default 1"),
        ("per_page" = Option<u32>, Query, description = "Items per page, 1 to 100, default 20"),
    ),
    responses(
        (status = 200, description = "One page of crate summaries", body = Page<CrateSummary>),
        (status = 404, description = "The repo filter names no repo"),
    )
)]
pub async fn list_crates(
    State(state): State<AppState>,
    principal: ReadPrincipal,
    Query(params): Query<ListCratesParams>,
) -> Result<Json<Page<CrateSummary>>, AppError> {
    reader(&principal)?;
    if let Some(repo) = &params.repo {
        repo_by_name(&state, repo).await?;
    }
    let (limit, offset) = window(params.page, params.per_page);
    let query = params.q.unwrap_or_default().to_ascii_lowercase();
    let total: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM crates c JOIN repositories r ON r.id = c.repo_id \
         WHERE r.kind <> 'virtual' AND ($1::text IS NULL OR r.name = $1) \
           AND strpos(c.name_lower, $2) > 0",
    )
    .bind(params.repo.clone())
    .bind(&query)
    .fetch_one(&state.pool)
    .await
    .map_err(internal)?;

    let rows: Vec<(i64, String, String, i64)> = sqlx::query_as(
        "SELECT c.id, r.name, c.name, \
            (SELECT count(*) FROM crate_versions cv WHERE cv.crate_id = c.id) \
         FROM crates c JOIN repositories r ON r.id = c.repo_id \
         WHERE r.kind <> 'virtual' AND ($1::text IS NULL OR r.name = $1) \
           AND strpos(c.name_lower, $2) > 0 \
         ORDER BY r.name, c.name_lower LIMIT $3 OFFSET $4",
    )
    .bind(params.repo)
    .bind(&query)
    .bind(limit)
    .bind(offset)
    .fetch_all(&state.pool)
    .await
    .map_err(internal)?;

    let ids: Vec<i64> = rows.iter().map(|row| row.0).collect();
    let versions: Vec<(i64, String, bool)> = sqlx::query_as(
        "SELECT crate_id, version, COALESCE(yank_override, upstream_yanked) \
         FROM crate_versions WHERE crate_id = ANY($1)",
    )
    .bind(&ids)
    .fetch_all(&state.pool)
    .await
    .map_err(internal)?;
    let mut by_crate: HashMap<i64, Vec<(String, bool)>> = HashMap::new();
    for (crate_id, version, yanked) in versions {
        by_crate
            .entry(crate_id)
            .or_default()
            .push((version, yanked));
    }

    let items = rows
        .into_iter()
        .map(|(id, repo, name, count)| CrateSummary {
            latest: latest_live(by_crate.get(&id).map_or(&[][..], Vec::as_slice)),
            repo,
            name,
            versions: u32::try_from(count).unwrap_or(u32::MAX),
        })
        .collect();
    Ok(Json(Page {
        items,
        total: u64::try_from(total).unwrap_or(0),
    }))
}

/// The highest semver version that is not yanked.
fn latest_live(versions: &[(String, bool)]) -> Option<String> {
    versions
        .iter()
        .filter(|(_, yanked)| !yanked)
        .filter_map(|(text, _)| Some((semver::Version::parse(text).ok()?, text)))
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, text)| text.clone())
}

/// The repo that answers for a crate name when asked through `repo`: the repo
/// itself, or the owner of a virtual repo. Asking a remote repo refreshes its
/// index, as cargo would.
async fn answering_repo(
    state: &AppState,
    repo: &RepoRow,
    name_lower: &str,
) -> Result<RepoRow, AppError> {
    let not_found = || AppError::NotFound("crate not found".into());
    match repo.kind {
        RepoKind::Virtual => {
            let walk = virtual_::resolve(state, repo, name_lower)
                .await
                .map_err(internal)?;
            match (walk.owner, walk.fail_closed_at) {
                (Some((owner, _)), _) => Ok(owner),
                (None, Some(member)) => Err(AppError::Unavailable(fail_closed_message(
                    &member, name_lower,
                ))),
                (None, None) => Err(not_found()),
            }
        }
        RepoKind::Local | RepoKind::Remote => {
            match member_index(state, repo, name_lower)
                .await
                .map_err(internal)?
            {
                IndexAnswer::Found { .. } => Ok(repo.clone()),
                IndexAnswer::NotFound => Err(not_found()),
                IndexAnswer::Unavailable(message) => Err(AppError::Unavailable(message)),
            }
        }
    }
}

#[derive(Debug, FromRow)]
struct VersionRow {
    version: String,
    cksum: String,
    upstream_yanked: bool,
    yank_override: Option<bool>,
    cached: bool,
    fetched_at: Option<DateTime<Utc>>,
    published_at: Option<DateTime<Utc>>,
}

/// `GET /api/v1/admin/repos/{name}/crates/{crate}`: every version with its
/// effective yank state. For a virtual repo, the owner's detail is returned.
#[utoipa::path(
    get,
    path = "/api/v1/admin/repos/{name}/crates/{crate}",
    tag = "crates",
    params(
        ("name" = String, Path, description = "Repo name"),
        ("crate" = String, Path, description = "Crate name"),
    ),
    responses(
        (status = 200, description = "The crate with all its versions", body = CrateDetail),
        (status = 404, description = "No such repo or crate"),
        (status = 503, description = "A member could not be checked"),
    )
)]
pub async fn crate_detail(
    State(state): State<AppState>,
    principal: ReadPrincipal,
    Path((name, crate_name)): Path<(String, String)>,
) -> Result<Json<CrateDetail>, AppError> {
    reader(&principal)?;
    let repo = repo_by_name(&state, &name).await?;
    let name_lower = crate_name_lower(&crate_name)?;
    let owner = answering_repo(&state, &repo, &name_lower).await?;

    let crate_row: Option<(i64, String)> =
        sqlx::query_as("SELECT id, name FROM crates WHERE repo_id = $1 AND name_lower = $2")
            .bind(owner.id)
            .bind(&name_lower)
            .fetch_optional(&state.pool)
            .await
            .map_err(internal)?;
    let Some((crate_id, crate_name)) = crate_row else {
        return Err(AppError::NotFound("crate not found".into()));
    };
    let rows: Vec<VersionRow> = sqlx::query_as(
        "SELECT version, cksum, upstream_yanked, yank_override, \
            blob_sha256 IS NOT NULL AS cached, fetched_at, published_at \
         FROM crate_versions WHERE crate_id = $1 ORDER BY id",
    )
    .bind(crate_id)
    .fetch_all(&state.pool)
    .await
    .map_err(internal)?;

    // Only remote repos are gated, so only their versions carry a policy.
    let gated = owner.kind == RepoKind::Remote;
    let mut verdicts: HashMap<String, Verdict> = if gated {
        engine::evaluate_crate(&state, &owner, &name_lower)
            .await
            .map_err(internal)?
            .into_iter()
            .collect()
    } else {
        HashMap::new()
    };

    let versions: Vec<CrateVersion> = rows
        .into_iter()
        .map(|row| {
            let verdict = if gated {
                verdicts.remove(&row.version).unwrap_or_default()
            } else {
                Verdict::default()
            };
            CrateVersion {
                yanked: row.yank_override.unwrap_or(row.upstream_yanked),
                cksum: row.cksum,
                upstream_yanked: row.upstream_yanked,
                yank_override: row.yank_override,
                cached: row.cached,
                fetched_at: row.fetched_at,
                published_at: row.published_at,
                policy: gated.then(|| policy_state(&verdict)),
                blocked_reasons: reason_views(&verdict.blocked),
                dry_run_reasons: reason_views(&verdict.dry_run),
                waived_reasons: reason_views(&verdict.waived),
                version: row.version,
            }
        })
        .collect();
    Ok(Json(CrateDetail {
        repo: owner.name,
        name: crate_name,
        tombstone: versions.is_empty(),
        versions,
    }))
}

/// The policy state of one version. A blocking reason outranks a dry-run hit,
/// which outranks a waived one.
fn policy_state(verdict: &Verdict) -> PolicyState {
    if verdict.is_blocked() {
        PolicyState::Blocked
    } else if !verdict.dry_run.is_empty() {
        PolicyState::DryRun
    } else if !verdict.waived.is_empty() {
        PolicyState::Waived
    } else {
        PolicyState::Allowed
    }
}

/// `DELETE /api/v1/admin/repos/{name}/crates/{crate}`: release a crate name
/// from a local repo, deleting its versions. Blobs stay on disk.
#[utoipa::path(
    delete,
    path = "/api/v1/admin/repos/{name}/crates/{crate}",
    tag = "crates",
    params(
        ("name" = String, Path, description = "Repo name"),
        ("crate" = String, Path, description = "Crate name"),
    ),
    responses(
        (status = 204, description = "The name was released"),
        (status = 400, description = "The repo is not local"),
        (status = 404, description = "No such repo or crate"),
    )
)]
pub async fn delete_crate(
    State(state): State<AppState>,
    principal: MaybePrincipal,
    Path((name, crate_name)): Path<(String, String)>,
) -> Result<StatusCode, AppError> {
    let actor = admin_actor(&principal)?;
    let repo = repo_by_name(&state, &name).await?;
    require_local(&repo)?;
    let name_lower = crate_name_lower(&crate_name)?;
    if local::release_name(&state.pool, &repo, &name_lower, &actor)
        .await
        .map_err(internal)?
    {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(AppError::NotFound("crate not found".into()))
    }
}

/// `DELETE /api/v1/admin/repos/{name}/crates/{crate}/versions/{vers}`: delete
/// one version of a local crate. Blobs stay on disk.
#[utoipa::path(
    delete,
    path = "/api/v1/admin/repos/{name}/crates/{crate}/versions/{vers}",
    tag = "crates",
    params(
        ("name" = String, Path, description = "Repo name"),
        ("crate" = String, Path, description = "Crate name"),
        ("vers" = String, Path, description = "Version"),
    ),
    responses(
        (status = 204, description = "The version was deleted"),
        (status = 400, description = "The repo is not local"),
        (status = 404, description = "No such repo, crate or version"),
    )
)]
pub async fn delete_version(
    State(state): State<AppState>,
    principal: MaybePrincipal,
    Path((name, crate_name, vers)): Path<(String, String, String)>,
) -> Result<StatusCode, AppError> {
    let actor = admin_actor(&principal)?;
    let repo = repo_by_name(&state, &name).await?;
    require_local(&repo)?;
    let name_lower = crate_name_lower(&crate_name)?;
    if local::delete_version(&state.pool, &repo, &name_lower, &vers, &actor)
        .await
        .map_err(internal)?
    {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(AppError::NotFound("version not found".into()))
    }
}

/// `PUT /api/v1/admin/repos/{name}/crates/{crate}/versions/{vers}/yank-override`:
/// force a cached version yanked or not yanked. `yanked: null` follows the
/// upstream again.
#[utoipa::path(
    put,
    path = "/api/v1/admin/repos/{name}/crates/{crate}/versions/{vers}/yank-override",
    tag = "crates",
    params(
        ("name" = String, Path, description = "Remote repo name"),
        ("crate" = String, Path, description = "Crate name"),
        ("vers" = String, Path, description = "Version"),
    ),
    request_body = YankOverride,
    responses(
        (status = 204, description = "The override was set"),
        (status = 400, description = "The repo is not remote"),
        (status = 404, description = "No such repo, crate or cached version"),
    )
)]
pub async fn set_yank_override(
    State(state): State<AppState>,
    principal: MaybePrincipal,
    Path((name, crate_name, vers)): Path<(String, String, String)>,
    Json(body): Json<YankOverride>,
) -> Result<StatusCode, AppError> {
    let actor = admin_actor(&principal)?;
    let repo = repo_by_name(&state, &name).await?;
    if repo.kind != RepoKind::Remote {
        return Err(AppError::BadRequest(
            "yank overrides apply to remote repositories only".into(),
        ));
    }
    let name_lower = crate_name_lower(&crate_name)?;
    if remote::set_yank_override(&state.pool, &repo, &name_lower, &vers, body.yanked, &actor)
        .await
        .map_err(internal)?
    {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(AppError::NotFound("version not found".into()))
    }
}

fn require_local(repo: &RepoRow) -> Result<(), AppError> {
    if repo.kind == RepoKind::Local {
        Ok(())
    } else {
        Err(AppError::BadRequest(
            "this operation applies to local repositories only".into(),
        ))
    }
}
