//! Admin JSON API under `/api/v1/admin`. Read routes need the `read` scope.
//! Writes, the audit log, settings and the token routes need `admin`. Every
//! mutation writes an audit entry under the caller's actor name.

pub mod audit;
pub mod crates;
pub mod curation;
pub mod openapi;
pub mod repos;
pub mod resolve;
pub mod settings;
pub mod stats;
pub mod tokens;

use curator_core::scope::Scope;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    auth::{MaybePrincipal, ReadPrincipal, require},
    error::AppError,
    repos::model::{self, RepoRow},
    state::AppState,
};

const DEFAULT_PER_PAGE: u32 = 20;
const MAX_PER_PAGE: u32 = 100;

/// Checks the admin scope and returns the caller's actor name for the audit log.
///
/// # Errors
///
/// `Unauthorized` without a principal, `Forbidden` without the admin scope.
pub(crate) fn admin_actor(principal: &MaybePrincipal) -> Result<String, AppError> {
    Ok(require(&principal.0, Scope::Admin)?.actor.clone())
}

/// Checks the read scope for the admin GET routes that members may use, and
/// returns the caller's actor name.
///
/// # Errors
///
/// `Unauthorized` without a principal, `Forbidden` without the read scope.
pub(crate) fn reader(principal: &ReadPrincipal) -> Result<String, AppError> {
    Ok(require(&principal.0, Scope::Read)?.actor.clone())
}

/// `LIMIT` and `OFFSET` for a 1-based page. `page` defaults to 1 and `per_page`
/// to 20, capped at 100.
pub(crate) fn window(page: Option<u32>, per_page: Option<u32>) -> (i64, i64) {
    let per_page = per_page.unwrap_or(DEFAULT_PER_PAGE).clamp(1, MAX_PER_PAGE);
    let page = page.unwrap_or(1).max(1);
    (
        i64::from(per_page),
        i64::from(page - 1) * i64::from(per_page),
    )
}

/// Maps an unexpected failure to a 500.
pub(crate) fn internal(err: impl Into<anyhow::Error>) -> AppError {
    AppError::Internal(err.into())
}

/// The repo with this name, or 404.
pub(crate) async fn repo_by_name(state: &AppState, name: &str) -> Result<RepoRow, AppError> {
    model::get_repo(&state.pool, name)
        .await
        .map_err(internal)?
        .ok_or_else(|| AppError::NotFound(format!("repository {name:?} not found")))
}

/// Parses a crate name from a path. An invalid name cannot exist, so it is a 404.
pub(crate) fn crate_name_lower(text: &str) -> Result<String, AppError> {
    curator_core::name::CrateName::parse(text)
        .map(|name| name.lower())
        .map_err(|_| AppError::NotFound("crate not found".into()))
}

/// Whether an error is a Postgres unique-constraint violation.
pub(crate) fn is_unique_violation(err: &anyhow::Error) -> bool {
    err.downcast_ref::<sqlx::Error>()
        .and_then(sqlx::Error::as_database_error)
        .is_some_and(|db| db.code().as_deref() == Some("23505"))
}

/// Every admin route, with its `OpenAPI` path entries.
pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(repos::list_repos, repos::create_repo))
        .routes(routes!(
            repos::show_repo,
            repos::update_repo,
            repos::delete_repo
        ))
        .routes(routes!(repos::set_members))
        .routes(routes!(crates::list_crates))
        .routes(routes!(crates::crate_detail, crates::delete_crate))
        .routes(routes!(crates::delete_version))
        .routes(routes!(crates::set_yank_override))
        .routes(routes!(resolve::resolve))
        .routes(routes!(tokens::list_tokens, tokens::create_token))
        .routes(routes!(tokens::revoke_token))
        .routes(routes!(settings::show_settings, settings::update_settings))
        .routes(routes!(stats::stats))
        .routes(routes!(audit::list_audit))
        .routes(routes!(curation::list_rules))
        .routes(routes!(curation::update_rule))
        .routes(routes!(curation::list_waivers, curation::create_waiver))
        .routes(routes!(curation::revoke_waiver))
        .routes(routes!(curation::evaluate))
        .routes(routes!(curation::blocked))
        .routes(routes!(curation::list_advisories))
        .routes(routes!(curation::advisory_status))
        .routes(routes!(curation::sync_advisories))
        .routes(routes!(curation::dependents))
        .routes(routes!(curation::dependencies))
        .routes(routes!(curation::impact))
}
