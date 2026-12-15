//! `DELETE .../yank` and `PUT .../unyank`: set or clear a version's yank state.

use axum::{
    Json,
    extract::{Path, State},
    http::HeaderMap,
};
use curator_core::{api::RepoKind, name::CrateName, scope::Scope};
use serde_json::{Value, json};

use super::{repo_named, require_cargo, settings_and_base, unsupported};
use crate::{
    auth::MaybePrincipal,
    error::AppError,
    repos::{
        local,
        model::RepoRow,
        remote,
        virtual_::{fail_closed_message, resolve},
    },
    state::AppState,
};

pub async fn yank(
    State(state): State<AppState>,
    Path((repo_name, name, version)): Path<(String, String, String)>,
    headers: HeaderMap,
    principal: MaybePrincipal,
) -> Result<Json<Value>, AppError> {
    set_state(
        &state, &repo_name, &name, &version, &headers, &principal, true,
    )
    .await
}

pub async fn unyank(
    State(state): State<AppState>,
    Path((repo_name, name, version)): Path<(String, String, String)>,
    headers: HeaderMap,
    principal: MaybePrincipal,
) -> Result<Json<Value>, AppError> {
    set_state(
        &state, &repo_name, &name, &version, &headers, &principal, false,
    )
    .await
}

async fn set_state(
    state: &AppState,
    repo_name: &str,
    name: &str,
    version: &str,
    headers: &HeaderMap,
    principal: &MaybePrincipal,
    yanked: bool,
) -> Result<Json<Value>, AppError> {
    let (_, base) = settings_and_base(state, headers).await?;
    let repo = repo_named(state, repo_name).await?;
    // A remote repo's yank state is an override of the upstream's, so only an
    // admin may change it. Local repos use the publish scope. A virtual repo
    // writes to its owner, so its scope depends on the owner (see below).
    let need = match repo.kind {
        RepoKind::Remote => Scope::Admin,
        RepoKind::Local | RepoKind::Virtual => Scope::Publish,
    };
    let actor = require_cargo(principal, need, &base)?.actor.clone();
    let Ok(name) = CrateName::parse(name) else {
        return Err(AppError::NotFound("crate not found".into()));
    };
    let name_lower = name.lower();

    let target = if repo.kind == RepoKind::Virtual {
        let owner = virtual_owner(state, &repo, &name_lower).await?;
        if owner.kind == RepoKind::Remote {
            require_cargo(principal, Scope::Admin, &base)?;
        }
        owner
    } else {
        repo
    };

    let found = match target.kind {
        RepoKind::Local => {
            local::set_yanked(&state.pool, &target, &name_lower, version, yanked, &actor)
                .await
                .map_err(AppError::Internal)?
        }
        RepoKind::Remote => {
            // Yanking forces the flag on, unyanking forces it off, both
            // regardless of what the upstream says.
            remote::set_yank_override(
                &state.pool,
                &target,
                &name_lower,
                version,
                Some(yanked),
                &actor,
            )
            .await
            .map_err(AppError::Internal)?
        }
        RepoKind::Virtual => return Err(unsupported()),
    };
    if !found {
        return Err(AppError::NotFound("version not found".into()));
    }
    Ok(Json(json!({ "ok": true })))
}

/// The member of a virtual repo that owns `name_lower`, the one a yank is
/// routed to. No owner is a 404, and a fail-closed walk is a 503.
async fn virtual_owner(
    state: &AppState,
    repo: &RepoRow,
    name_lower: &str,
) -> Result<RepoRow, AppError> {
    let walk = resolve(state, repo, name_lower)
        .await
        .map_err(AppError::Internal)?;
    match (walk.owner, walk.fail_closed_at) {
        (Some((owner, _)), _) => Ok(owner),
        (None, Some(member)) => Err(AppError::Unavailable(fail_closed_message(
            &member, name_lower,
        ))),
        (None, None) => Err(AppError::NotFound("crate not found".into())),
    }
}
