//! Cargo registry protocol routes, served under `/r/{repo}`.
//!
//! Every handler resolves the repo and matches on its kind. Virtual repos
//! delegate to their precedence walk in `repos::virtual_`.

mod config_json;
mod download;
mod index;
mod publish;
mod search;
mod yank;

use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, header},
    routing::{delete, get, put},
};
use curator_core::{
    api::{RepoKind, Settings},
    scope::Scope,
};
use serde_json::{Value, json};

use crate::{
    auth::{MaybePrincipal, Principal, ReadPrincipal, require},
    error::AppError,
    repos::model::{RepoRow, get_repo},
    settings,
    state::AppState,
};

/// Routes relative to `/r/{repo}`.
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/index/config.json", get(config_json::config))
        .route("/index/{*path}", get(index::index))
        .route("/api/v1/crates", get(search::search))
        .route("/api/v1/crates/new", put(publish::publish))
        .route("/api/v1/crates/{name}/owners", get(owners))
        .route(
            "/api/v1/crates/{name}/{version}/download",
            get(download::download),
        )
        .route("/api/v1/crates/{name}/{version}/yank", delete(yank::yank))
        .route("/api/v1/crates/{name}/{version}/unyank", put(yank::unyank))
}

/// Crate owners are not modelled yet, so every local crate has none.
async fn owners(
    State(state): State<AppState>,
    Path((repo_name, _name)): Path<(String, String)>,
    headers: HeaderMap,
    principal: ReadPrincipal,
) -> Result<Json<Value>, AppError> {
    let (settings, base) = settings_and_base(&state, &headers).await?;
    require_read_cargo(&settings, &principal, &base)?;
    let repo = repo_named(&state, &repo_name).await?;
    match repo.kind {
        RepoKind::Local => Ok(Json(json!({ "users": [] }))),
        RepoKind::Remote | RepoKind::Virtual => Err(unsupported()),
    }
}

/// The settings and the external base URL (no trailing slash) for a request.
pub(super) async fn settings_and_base(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<(Settings, String), AppError> {
    let settings = settings::get(&state.pool)
        .await
        .map_err(AppError::Internal)?;
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok());
    let base = settings::public_base(&settings, &state.config, host);
    Ok((settings, base))
}

/// The repo with this name, or 404.
pub(super) async fn repo_named(state: &AppState, name: &str) -> Result<RepoRow, AppError> {
    get_repo(&state.pool, name)
        .await
        .map_err(AppError::Internal)?
        .ok_or_else(|| AppError::NotFound(format!("repository {name:?} not found")))
}

/// The error for a repo kind that does not support the operation yet.
pub(super) fn unsupported() -> AppError {
    AppError::NotFound("repository kind does not support this operation".into())
}

/// Requires `need`. A missing caller gets the cargo 401 with its login
/// challenge, which plain [`require`] would not add.
pub(super) fn require_cargo<'a>(
    principal: &'a MaybePrincipal,
    need: Scope,
    base: &str,
) -> Result<&'a Principal, AppError> {
    require(&principal.0, need).map_err(|err| match err {
        AppError::Unauthorized => AppError::unauthorized_cargo(base),
        other => other,
    })
}

/// Read access, unless the server allows anonymous reads.
pub(super) fn require_read_cargo(
    settings: &Settings,
    principal: &ReadPrincipal,
    base: &str,
) -> Result<(), AppError> {
    if settings.require_auth_for_read {
        require(&principal.0, Scope::Read).map_err(|err| match err {
            AppError::Unauthorized => AppError::unauthorized_cargo(base),
            other => other,
        })?;
    }
    Ok(())
}
