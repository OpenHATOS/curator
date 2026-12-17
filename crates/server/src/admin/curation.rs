//! Curation policy admin API: rule settings, waivers, the blocked list, policy
//! evaluation and the `RustSec` advisory database. Reads need the read scope;
//! writes need the admin scope and are audited under the caller's actor name.
//!
//! Policies apply to remote repos only. A virtual repo answers through the
//! member that owns the crate, so every route here takes a repo name and
//! resolves virtual repos the same way.

#![allow(clippy::missing_errors_doc)]
// Each handler's failure responses are listed in its utoipa `responses`.

use std::collections::HashMap;

use anyhow::anyhow;
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use chrono::{DateTime, Utc};
use curator_core::{
    api::{
        AdvisoryView, BlockedVersionView, CreateWaiver, Page, ReasonView, RepoKind, RuleView,
        SyncOutcomeView, SyncStatusView, UpdateRule, VerdictView, WaiverView,
    },
    name::CrateName,
};
use serde::Deserialize;
use serde_json::json;
use sqlx::{FromRow, PgPool};

use super::{admin_actor, crate_name_lower, internal, reader, repo_by_name, window};
use crate::{
    audit,
    auth::{MaybePrincipal, ReadPrincipal},
    curation::{
        Mode, Reason, RuleConfig, RuleId, Verdict,
        advisory::normalize_crate_name,
        engine, graph,
        graph::{DependencyNode, DependentNode, ImpactNode},
        settings, sync,
        waivers::{self, NewWaiver, Waiver, WaiverError},
    },
    error::AppError,
    repos::model::{self, RepoRow},
    state::AppState,
};

/// The API view of one rule's stored settings.
fn rule_view(config: &RuleConfig) -> RuleView {
    RuleView {
        rule: config.rule.as_str().to_owned(),
        enabled: config.enabled,
        mode: config.mode.as_str().to_owned(),
        params: config.params.clone(),
    }
}

/// `GET /api/v1/admin/curation/rules`: the five rules, ordered by name.
#[utoipa::path(
    get,
    path = "/api/v1/admin/curation/rules",
    tag = "curation",
    responses(
        (status = 200, description = "Every rule's stored settings", body = Vec<RuleView>),
        (status = 401, description = "No credentials"),
        (status = 403, description = "The caller lacks the read scope"),
    )
)]
pub async fn list_rules(
    State(state): State<AppState>,
    principal: ReadPrincipal,
) -> Result<Json<Vec<RuleView>>, AppError> {
    reader(&principal)?;
    let configs = settings::load_all(&state.pool).await.map_err(internal)?;
    Ok(Json(configs.iter().map(rule_view).collect()))
}

/// `PUT /api/v1/admin/curation/rules/{rule}`: replaces a rule's enabled flag,
/// mode and parameters. The parameters must decode as the rule's own settings
/// and be in range, so a negative age or an unknown key is refused.
#[utoipa::path(
    put,
    path = "/api/v1/admin/curation/rules/{rule}",
    tag = "curation",
    params(("rule" = String, Path, description = "vulnerable, unmaintained, stale, single_version or immature")),
    request_body = UpdateRule,
    responses(
        (status = 200, description = "The saved rule", body = RuleView),
        (status = 400, description = "Unknown mode, or parameters that do not decode or are out of range"),
        (status = 403, description = "The caller lacks the admin scope"),
        (status = 404, description = "No such rule"),
    )
)]
pub async fn update_rule(
    State(state): State<AppState>,
    principal: MaybePrincipal,
    Path(name): Path<String>,
    Json(body): Json<UpdateRule>,
) -> Result<Json<RuleView>, AppError> {
    let actor = admin_actor(&principal)?;
    let rule = RuleId::parse(&name)
        .ok_or_else(|| AppError::NotFound(format!("policy rule {name:?} not found")))?;
    let mode = Mode::parse(&body.mode).ok_or_else(|| {
        AppError::BadRequest(format!(
            "mode {:?} must be \"enforce\" or \"dry_run\"",
            body.mode
        ))
    })?;
    let params = if body.params.is_null() {
        json!({})
    } else {
        body.params
    };
    settings::validate_params(rule, &params)
        .map_err(|err| AppError::BadRequest(format!("{err:#}")))?;

    let before = settings::load_all(&state.pool)
        .await
        .map_err(internal)?
        .into_iter()
        .find(|config| config.rule == rule)
        .ok_or_else(|| internal(anyhow!("policy rule {} is not seeded", rule.as_str())))?;
    let after = RuleConfig {
        rule,
        enabled: body.enabled,
        mode,
        params,
    };
    settings::save(&state.pool, &after)
        .await
        .map_err(internal)?;
    audit::record(
        &state.pool,
        &actor,
        "curation.rule.update",
        rule.as_str(),
        json!({ "before": rule_view(&before), "after": rule_view(&after) }),
    )
    .await
    .map_err(internal)?;
    Ok(Json(rule_view(&after)))
}

/// Maps a waiver failure to the HTTP status its cause deserves: bad input is
/// 400, a database or audit failure is 500.
fn waiver_failure(err: WaiverError) -> AppError {
    match err {
        WaiverError::InvalidReason | WaiverError::InvalidVersionReq(_) => {
            AppError::BadRequest(err.to_string())
        }
        other => internal(anyhow::Error::from(other)),
    }
}

/// The API view of a waiver. `now` decides whether it is still active.
fn waiver_view(waiver: &Waiver, repo: String, now: DateTime<Utc>) -> WaiverView {
    let active = waiver.revoked_at.is_none() && waiver.expires_at.is_none_or(|at| at > now);
    WaiverView {
        id: waiver.id,
        repo,
        crate_name: waiver.crate_name_lower.clone(),
        version_req: waiver.version_req.clone(),
        rule: waiver.rule.map(|rule| rule.as_str().to_owned()),
        reason: waiver.reason.clone(),
        created_by: waiver.created_by.clone(),
        created_at: waiver.created_at,
        expires_at: waiver.expires_at,
        revoked_at: waiver.revoked_at,
        active,
    }
}

/// The repo that owns `name_lower` when it is asked for through `repo`, with
/// the spelling the crate is cached under there.
///
/// A local or remote repo owns its own cache. A virtual repo's owner is its
/// first member, in precedence order, that caches the crate. The answer comes
/// from the database only: no upstream is contacted, so an admin request
/// never fetches an index. `None` means no member caches the crate.
async fn owning_member(
    pool: &PgPool,
    repo: &RepoRow,
    name_lower: &str,
) -> Result<Option<(RepoRow, String)>, AppError> {
    let normalized = normalize_crate_name(name_lower);
    let candidates = match repo.kind {
        RepoKind::Virtual => model::members(pool, repo.id).await.map_err(internal)?,
        RepoKind::Local | RepoKind::Remote => vec![repo.clone()],
    };
    for member in candidates {
        let stored: Option<String> = sqlx::query_scalar(
            "SELECT name_lower FROM crates WHERE repo_id = $1 AND normalized_name = $2",
        )
        .bind(member.id)
        .bind(&normalized)
        .fetch_optional(pool)
        .await
        .map_err(internal)?;
        if let Some(stored) = stored {
            return Ok(Some((member, stored)));
        }
    }
    Ok(None)
}

#[derive(Debug, Deserialize)]
pub struct ListWaiversParams {
    repo: Option<String>,
    include_inactive: Option<bool>,
}

/// `GET /api/v1/admin/curation/waivers?repo=&include_inactive=`: waivers,
/// oldest first. Revoked and expired waivers are left out unless
/// `include_inactive` is `true`.
#[utoipa::path(
    get,
    path = "/api/v1/admin/curation/waivers",
    tag = "curation",
    params(
        ("repo" = Option<String>, Query, description = "Only waivers of this remote repo"),
        ("include_inactive" = Option<bool>, Query, description = "Include revoked and expired waivers, default false"),
    ),
    responses(
        (status = 200, description = "The waivers", body = Vec<WaiverView>),
        (status = 403, description = "The caller lacks the read scope"),
        (status = 404, description = "The repo filter names no repo"),
    )
)]
pub async fn list_waivers(
    State(state): State<AppState>,
    principal: ReadPrincipal,
    Query(params): Query<ListWaiversParams>,
) -> Result<Json<Vec<WaiverView>>, AppError> {
    reader(&principal)?;
    let repo_id = match &params.repo {
        Some(name) => Some(repo_by_name(&state, name).await?.id),
        None => None,
    };
    let waivers = waivers::list(
        &state.pool,
        repo_id,
        params.include_inactive.unwrap_or(false),
    )
    .await
    .map_err(waiver_failure)?;
    let names: HashMap<i64, String> = model::list_repos(&state.pool)
        .await
        .map_err(internal)?
        .into_iter()
        .map(|row| (row.id, row.name))
        .collect();
    let now = state.clock.now();
    Ok(Json(
        waivers
            .iter()
            .map(|waiver| {
                let repo = names.get(&waiver.repo_id).cloned().unwrap_or_default();
                waiver_view(waiver, repo, now)
            })
            .collect(),
    ))
}

/// `POST /api/v1/admin/curation/waivers`: exempts a crate, or some of its
/// versions, from one rule or from every rule.
///
/// `repo` may be a remote repo or a virtual repo. A virtual repo resolves to
/// the member that caches the crate; the waiver is stored against that member.
/// The crate name may be spelled differently from the cached one. A blank
/// `version_req` is the same as omitting it, and covers every version.
#[utoipa::path(
    post,
    path = "/api/v1/admin/curation/waivers",
    tag = "curation",
    request_body = CreateWaiver,
    responses(
        (status = 201, description = "The waiver was created", body = WaiverView),
        (status = 400, description = "Blank reason, unparsable version_req, unknown rule, invalid crate name, unknown repo, expires_at not in the future, or a repo whose owner for the crate is local"),
        (status = 403, description = "The caller lacks the admin scope"),
        (status = 404, description = "The crate is not cached in the owning repo"),
    )
)]
pub async fn create_waiver(
    State(state): State<AppState>,
    principal: MaybePrincipal,
    Json(body): Json<CreateWaiver>,
) -> Result<(StatusCode, Json<WaiverView>), AppError> {
    let actor = admin_actor(&principal)?;
    let now = state.clock.now();
    if body.expires_at.is_some_and(|at| at <= now) {
        return Err(AppError::BadRequest(
            "expires_at must be in the future".into(),
        ));
    }
    let rule = match body.rule.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(text) => Some(
            RuleId::parse(text)
                .ok_or_else(|| AppError::BadRequest(format!("unknown policy rule {text:?}")))?,
        ),
    };
    let crate_name = CrateName::parse(&body.crate_name)
        .map(|name| name.lower())
        .map_err(|_| AppError::BadRequest(format!("invalid crate name {:?}", body.crate_name)))?;
    let repo = model::get_repo(&state.pool, &body.repo)
        .await
        .map_err(internal)?
        .ok_or_else(|| AppError::BadRequest(format!("repository {:?} not found", body.repo)))?;

    let (owner, stored_name) = owning_member(&state.pool, &repo, &crate_name)
        .await?
        .ok_or_else(|| {
            AppError::NotFound(format!(
                "crate {crate_name:?} is not cached in {:?}",
                repo.name
            ))
        })?;
    if owner.kind != RepoKind::Remote {
        return Err(AppError::BadRequest(
            "waivers apply to remote repositories".into(),
        ));
    }

    let waiver = waivers::create(
        &state.pool,
        NewWaiver {
            repo_id: owner.id,
            crate_name_lower: stored_name,
            version_req: body.version_req,
            rule,
            reason: body.reason,
            expires_at: body.expires_at,
        },
        &actor,
    )
    .await
    .map_err(waiver_failure)?;
    Ok((
        StatusCode::CREATED,
        Json(waiver_view(&waiver, owner.name, now)),
    ))
}

/// `DELETE /api/v1/admin/curation/waivers/{id}`: revokes a waiver. It stops
/// applying at once; the row stays for the record.
#[utoipa::path(
    delete,
    path = "/api/v1/admin/curation/waivers/{id}",
    tag = "curation",
    params(("id" = i64, Path, description = "Waiver id")),
    responses(
        (status = 204, description = "The waiver was revoked"),
        (status = 403, description = "The caller lacks the admin scope"),
        (status = 404, description = "No active waiver has this id"),
    )
)]
pub async fn revoke_waiver(
    State(state): State<AppState>,
    principal: MaybePrincipal,
    Path(id): Path<i64>,
) -> Result<StatusCode, AppError> {
    let actor = admin_actor(&principal)?;
    if waivers::revoke(&state.pool, id, &actor)
        .await
        .map_err(waiver_failure)?
    {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(AppError::NotFound("active waiver not found".into()))
    }
}

#[derive(Debug, Deserialize)]
pub struct EvaluateParams {
    repo: String,
    #[serde(rename = "crate")]
    crate_name: String,
    version: String,
}

/// Reason views for one verdict list.
pub(super) fn reason_views(reasons: &[Reason]) -> Vec<ReasonView> {
    reasons
        .iter()
        .map(|reason| ReasonView {
            rule: reason.rule.as_str().to_owned(),
            message: reason.message.clone(),
            advisory_id: reason.advisory_id.clone(),
            url: reason.url.clone(),
            used_fallback_date: reason.used_fallback_date,
        })
        .collect()
}

/// `GET /api/v1/admin/curation/evaluate?repo=&crate=&version=`: the full
/// verdict for one cached version, with its blocking, dry-run and waived
/// reasons. Read-only: it records nothing. It answers from the cache, so a
/// crate that has never been fetched is not found.
#[utoipa::path(
    get,
    path = "/api/v1/admin/curation/evaluate",
    tag = "curation",
    params(
        ("repo" = String, Query, description = "Remote or virtual repo name"),
        ("crate" = String, Query, description = "Crate name"),
        ("version" = String, Query, description = "Version to judge"),
    ),
    responses(
        (status = 200, description = "The verdict", body = VerdictView),
        (status = 403, description = "The caller lacks the read scope"),
        (status = 404, description = "No such repo, or the crate or version is not cached"),
    )
)]
pub async fn evaluate(
    State(state): State<AppState>,
    principal: ReadPrincipal,
    Query(params): Query<EvaluateParams>,
) -> Result<Json<VerdictView>, AppError> {
    reader(&principal)?;
    let repo = repo_by_name(&state, &params.repo).await?;
    let name_lower = crate_name_lower(&params.crate_name)?;
    let (owner, _) = owning_member(&state.pool, &repo, &name_lower)
        .await?
        .ok_or_else(|| AppError::NotFound("crate not found".into()))?;
    // Local repos are never gated, so a local owner has an empty verdict.
    let verdict = if owner.kind == RepoKind::Remote {
        engine::evaluate(&state, &owner, &name_lower, &params.version)
            .await
            .map_err(internal)?
            .ok_or_else(|| AppError::NotFound("version not cached".into()))?
    } else {
        Verdict::default()
    };
    Ok(Json(VerdictView {
        repo: owner.name,
        crate_name: name_lower,
        version: params.version,
        is_blocked: verdict.is_blocked(),
        blocked: reason_views(&verdict.blocked),
        dry_run: reason_views(&verdict.dry_run),
        waived: reason_views(&verdict.waived),
    }))
}

#[derive(Debug, Deserialize)]
pub struct BlockedParams {
    repo: Option<String>,
    page: Option<u32>,
    per_page: Option<u32>,
}

#[derive(Debug, FromRow)]
struct BlockedRow {
    repo: String,
    crate_name: String,
    version: String,
    rules: Vec<String>,
    blocked_at: DateTime<Utc>,
}

/// `GET /api/v1/admin/curation/blocked?repo=&page=&per_page=`: cached versions
/// that an enforcing rule blocks, most recently blocked first. Dry-run hits are
/// not listed. The `repo` filter names the repo that stores the decision, so a
/// virtual repo matches nothing; query its remote member instead.
#[utoipa::path(
    get,
    path = "/api/v1/admin/curation/blocked",
    tag = "curation",
    params(
        ("repo" = Option<String>, Query, description = "Only versions of this repo"),
        ("page" = Option<u32>, Query, description = "1-based page, default 1"),
        ("per_page" = Option<u32>, Query, description = "Items per page, 1 to 100, default 20"),
    ),
    responses(
        (status = 200, description = "One page of blocked versions", body = Page<BlockedVersionView>),
        (status = 403, description = "The caller lacks the read scope"),
        (status = 404, description = "The repo filter names no repo"),
    )
)]
pub async fn blocked(
    State(state): State<AppState>,
    principal: ReadPrincipal,
    Query(params): Query<BlockedParams>,
) -> Result<Json<Page<BlockedVersionView>>, AppError> {
    reader(&principal)?;
    if let Some(name) = &params.repo {
        repo_by_name(&state, name).await?;
    }
    let (limit, offset) = window(params.page, params.per_page);
    let total: i64 = sqlx::query_scalar(
        "SELECT count(DISTINCT cv.id) FROM policy_decisions pd \
         JOIN crate_versions cv ON cv.id = pd.version_id \
         JOIN crates c ON c.id = cv.crate_id \
         JOIN repositories r ON r.id = c.repo_id \
         WHERE pd.outcome = 'blocked' AND ($1::text IS NULL OR r.name = $1)",
    )
    .bind(params.repo.clone())
    .fetch_one(&state.pool)
    .await
    .map_err(internal)?;
    let rows: Vec<BlockedRow> = sqlx::query_as(
        "SELECT r.name AS repo, c.name AS crate_name, cv.version, \
                array_agg(pd.rule ORDER BY pd.rule) AS rules, max(pd.at) AS blocked_at \
         FROM policy_decisions pd \
         JOIN crate_versions cv ON cv.id = pd.version_id \
         JOIN crates c ON c.id = cv.crate_id \
         JOIN repositories r ON r.id = c.repo_id \
         WHERE pd.outcome = 'blocked' AND ($1::text IS NULL OR r.name = $1) \
         GROUP BY r.name, c.name, cv.id, cv.version \
         ORDER BY max(pd.at) DESC, r.name, c.name, cv.version \
         LIMIT $2 OFFSET $3",
    )
    .bind(params.repo)
    .bind(limit)
    .bind(offset)
    .fetch_all(&state.pool)
    .await
    .map_err(internal)?;
    Ok(Json(Page {
        items: rows
            .into_iter()
            .map(|row| BlockedVersionView {
                repo: row.repo,
                crate_name: row.crate_name,
                version: row.version,
                rules: row.rules,
                blocked_at: row.blocked_at,
            })
            .collect(),
        total: u64::try_from(total).unwrap_or(0),
    }))
}

#[derive(Debug, Deserialize)]
pub struct ListAdvisoriesParams {
    #[serde(rename = "crate")]
    crate_name: Option<String>,
    page: Option<u32>,
    per_page: Option<u32>,
}

#[derive(Debug, FromRow)]
struct AdvisoryRow {
    id: String,
    crate_name_lower: String,
    kind: String,
    title: String,
    date: String,
    withdrawn: bool,
    cvss_score: Option<f32>,
    patched: Vec<String>,
    unaffected: Vec<String>,
    aliases: Vec<String>,
    url: Option<String>,
}

/// `GET /api/v1/admin/curation/advisories?crate=&page=&per_page=`: stored
/// `RustSec` advisories, newest first. `crate` matches the name as the index
/// spells it, so `serde-yaml` and `serde_yaml` are the same.
#[utoipa::path(
    get,
    path = "/api/v1/admin/curation/advisories",
    tag = "curation",
    params(
        ("crate" = Option<String>, Query, description = "Only advisories for this crate"),
        ("page" = Option<u32>, Query, description = "1-based page, default 1"),
        ("per_page" = Option<u32>, Query, description = "Items per page, 1 to 100, default 20"),
    ),
    responses(
        (status = 200, description = "One page of advisories", body = Page<AdvisoryView>),
        (status = 403, description = "The caller lacks the read scope"),
    )
)]
pub async fn list_advisories(
    State(state): State<AppState>,
    principal: ReadPrincipal,
    Query(params): Query<ListAdvisoriesParams>,
) -> Result<Json<Page<AdvisoryView>>, AppError> {
    reader(&principal)?;
    let (limit, offset) = window(params.page, params.per_page);
    let normalized = params
        .crate_name
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(normalize_crate_name);
    let total: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM advisories WHERE ($1::text IS NULL OR normalized_name = $1)",
    )
    .bind(normalized.clone())
    .fetch_one(&state.pool)
    .await
    .map_err(internal)?;
    let rows: Vec<AdvisoryRow> = sqlx::query_as(
        "SELECT id, crate_name_lower, kind, title, date, withdrawn, cvss_score, patched, \
                unaffected, aliases, url \
         FROM advisories WHERE ($1::text IS NULL OR normalized_name = $1) \
         ORDER BY date DESC, id LIMIT $2 OFFSET $3",
    )
    .bind(normalized)
    .bind(limit)
    .bind(offset)
    .fetch_all(&state.pool)
    .await
    .map_err(internal)?;
    Ok(Json(Page {
        items: rows
            .into_iter()
            .map(|row| AdvisoryView {
                id: row.id,
                crate_name: row.crate_name_lower,
                kind: row.kind,
                title: row.title,
                date: row.date,
                withdrawn: row.withdrawn,
                cvss_score: row.cvss_score,
                patched: row.patched,
                unaffected: row.unaffected,
                aliases: row.aliases,
                url: row.url,
            })
            .collect(),
        total: u64::try_from(total).unwrap_or(0),
    }))
}

/// `GET /api/v1/admin/curation/advisories/status`: when the advisory database
/// was last synced, and whether that sync failed.
#[utoipa::path(
    get,
    path = "/api/v1/admin/curation/advisories/status",
    tag = "curation",
    responses(
        (status = 200, description = "The last sync's status", body = SyncStatusView),
        (status = 403, description = "The caller lacks the read scope"),
    )
)]
pub async fn advisory_status(
    State(state): State<AppState>,
    principal: ReadPrincipal,
) -> Result<Json<SyncStatusView>, AppError> {
    reader(&principal)?;
    let view = match sync::status(&state.pool).await.map_err(internal)? {
        Some(status) => SyncStatusView {
            synced_at: status.synced_at,
            status: status.status,
            error: status.error,
            advisory_count: u64::try_from(status.advisory_count).unwrap_or(0),
        },
        None => SyncStatusView {
            synced_at: None,
            status: "never".into(),
            error: None,
            advisory_count: 0,
        },
    };
    Ok(Json(view))
}

/// `POST /api/v1/admin/curation/advisories/sync`: fetches the `RustSec` advisory
/// database now. A failure keeps the stored advisories and enforcement, and
/// the failure is returned as 503 and recorded in the sync status.
#[utoipa::path(
    post,
    path = "/api/v1/admin/curation/advisories/sync",
    tag = "curation",
    responses(
        (status = 200, description = "The sync ran", body = SyncOutcomeView),
        (status = 403, description = "The caller lacks the admin scope"),
        (status = 503, description = "The advisory database could not be fetched or read; the stored advisories are kept"),
    )
)]
pub async fn sync_advisories(
    State(state): State<AppState>,
    principal: MaybePrincipal,
) -> Result<Json<SyncOutcomeView>, AppError> {
    let actor = admin_actor(&principal)?;
    match sync::sync_once(&state).await {
        Ok(outcome) => {
            audit::record(
                &state.pool,
                &actor,
                "curation.advisory.sync",
                "rustsec",
                json!({ "ok": true, "advisories": outcome.advisories, "changed": outcome.changed }),
            )
            .await
            .map_err(internal)?;
            Ok(Json(SyncOutcomeView {
                advisories: u64::try_from(outcome.advisories).unwrap_or(u64::MAX),
                changed: outcome.changed,
            }))
        }
        Err(err) => {
            let message = format!("{err:#}");
            audit::record(
                &state.pool,
                &actor,
                "curation.advisory.sync",
                "rustsec",
                json!({ "ok": false, "error": message }),
            )
            .await
            .map_err(internal)?;
            Err(AppError::Unavailable(format!(
                "advisory sync failed: {message}"
            )))
        }
    }
}

/// The `depth` query parameter of the graph routes. Missing means the default.
#[derive(Debug, Deserialize)]
pub struct DepthParams {
    depth: Option<u32>,
}

/// The owning member of a crate for a graph route, and the crate name as the
/// owner stores it. A virtual repo answers through the member that caches the
/// crate. `NotFound` when the repo or no member caches it.
async fn graph_owner(
    state: &AppState,
    repo: &str,
    crate_name: &str,
) -> Result<(RepoRow, String), AppError> {
    let repo = repo_by_name(state, repo).await?;
    let name_lower = crate_name_lower(crate_name)?;
    owning_member(&state.pool, &repo, &name_lower)
        .await?
        .ok_or_else(|| AppError::NotFound("crate not found".into()))
}

/// `GET /api/v1/admin/repos/{name}/crates/{crate}/versions/{vers}/dependents?depth=`:
/// cached versions that depend on this one, walking up to `depth` levels
/// (default 3, clamped to 1 to 10). An edge counts only when its requirement
/// resolves to this version, which is the highest cached non-yanked version it
/// matches. So a yanked version has no dependents. Dev dependencies are stored
/// but not followed, because Cargo does not build them for a consumer. The
/// answer is approximate.
#[utoipa::path(
    get,
    path = "/api/v1/admin/repos/{name}/crates/{crate}/versions/{vers}/dependents",
    tag = "curation",
    params(
        ("name" = String, Path, description = "Repo name. A virtual repo answers through its owning member"),
        ("crate" = String, Path, description = "Crate name"),
        ("vers" = String, Path, description = "Version"),
        ("depth" = Option<u32>, Query, description = "Levels to walk, 1 to 10, default 3"),
    ),
    responses(
        (status = 200, description = "The dependents, shallowest first", body = Vec<DependentNode>),
        (status = 403, description = "The caller lacks the read scope"),
        (status = 404, description = "No such repo, crate or cached version"),
    )
)]
pub async fn dependents(
    State(state): State<AppState>,
    principal: ReadPrincipal,
    Path((name, crate_name, vers)): Path<(String, String, String)>,
    Query(params): Query<DepthParams>,
) -> Result<Json<Vec<DependentNode>>, AppError> {
    reader(&principal)?;
    let (owner, stored) = graph_owner(&state, &name, &crate_name).await?;
    graph::version_id(&state.pool, owner.id, &stored, &vers)
        .await
        .map_err(internal)?
        .ok_or_else(|| AppError::NotFound("version not cached".into()))?;
    let depth = graph::clamp_depth(params.depth.unwrap_or(graph::DEFAULT_DEPTH));
    let nodes = graph::dependents(&state.pool, owner.id, &stored, Some(&vers), depth)
        .await
        .map_err(internal)?;
    Ok(Json(nodes))
}

/// `GET /api/v1/admin/repos/{name}/crates/{crate}/versions/{vers}/dependencies?depth=`:
/// the dependency tree of this version. Each requirement resolves to the
/// highest cached non-yanked version it matches, and is `null` when none does.
/// The result has one node per dependency edge, so a version with both a normal
/// and a build edge to one crate lists it twice. Dev dependencies are stored but
/// not followed, because Cargo does not build them for a consumer. Depth
/// defaults to 3 and is clamped to 1 to 10. The answer is approximate.
#[utoipa::path(
    get,
    path = "/api/v1/admin/repos/{name}/crates/{crate}/versions/{vers}/dependencies",
    tag = "curation",
    params(
        ("name" = String, Path, description = "Repo name. A virtual repo answers through its owning member"),
        ("crate" = String, Path, description = "Crate name"),
        ("vers" = String, Path, description = "Version"),
        ("depth" = Option<u32>, Query, description = "Levels to walk, 1 to 10, default 3"),
    ),
    responses(
        (status = 200, description = "The dependency edges, shallowest first", body = Vec<DependencyNode>),
        (status = 403, description = "The caller lacks the read scope"),
        (status = 404, description = "No such repo, crate or cached version"),
    )
)]
pub async fn dependencies(
    State(state): State<AppState>,
    principal: ReadPrincipal,
    Path((name, crate_name, vers)): Path<(String, String, String)>,
    Query(params): Query<DepthParams>,
) -> Result<Json<Vec<DependencyNode>>, AppError> {
    reader(&principal)?;
    let (owner, stored) = graph_owner(&state, &name, &crate_name).await?;
    graph::version_id(&state.pool, owner.id, &stored, &vers)
        .await
        .map_err(internal)?
        .ok_or_else(|| AppError::NotFound("version not cached".into()))?;
    let depth = graph::clamp_depth(params.depth.unwrap_or(graph::DEFAULT_DEPTH));
    let nodes = graph::dependencies(&state.pool, owner.id, &stored, &vers, depth)
        .await
        .map_err(internal)?;
    Ok(Json(nodes))
}

/// `GET /api/v1/admin/curation/advisories/{id}/impact`: every cached remote
/// version the advisory affects, with the versions that depend on each one
/// three levels deep. A withdrawn advisory affects nothing.
#[utoipa::path(
    get,
    path = "/api/v1/admin/curation/advisories/{id}/impact",
    tag = "curation",
    params(("id" = String, Path, description = "Advisory id, such as RUSTSEC-2024-0001")),
    responses(
        (status = 200, description = "The affected versions and their dependents", body = Vec<ImpactNode>),
        (status = 403, description = "The caller lacks the read scope"),
        (status = 404, description = "No such advisory"),
    )
)]
pub async fn impact(
    State(state): State<AppState>,
    principal: ReadPrincipal,
    Path(id): Path<String>,
) -> Result<Json<Vec<ImpactNode>>, AppError> {
    reader(&principal)?;
    if !graph::advisory_exists(&state.pool, &id)
        .await
        .map_err(internal)?
    {
        return Err(AppError::NotFound(format!("advisory {id:?} not found")));
    }
    let nodes = graph::impact(&state.pool, &id).await.map_err(internal)?;
    Ok(Json(nodes))
}
