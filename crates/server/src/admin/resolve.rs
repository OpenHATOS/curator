//! `GET /api/v1/admin/resolve/{virtual}/{crate}`: how each member of a virtual
//! repo answers for one crate name.

#![allow(clippy::missing_errors_doc)]
// Each handler's failure responses are listed in its utoipa `responses`.

use axum::{
    Json,
    extract::{Path, State},
};
use curator_core::api::{RepoKind, ResolveResult};

use super::{admin_actor, crate_name_lower, internal, repo_by_name};
use crate::{auth::MaybePrincipal, error::AppError, repos::virtual_, state::AppState};

/// Asks every member of a virtual repo, so the members after the decisive one
/// are reported too.
#[utoipa::path(
    get,
    path = "/api/v1/admin/resolve/{virtual}/{crate}",
    tag = "resolve",
    params(
        ("virtual" = String, Path, description = "Virtual repo name"),
        ("crate" = String, Path, description = "Crate name"),
    ),
    responses(
        (status = 200, description = "Each member's state and the owner", body = ResolveResult),
        (status = 400, description = "The repo is not virtual"),
        (status = 404, description = "No such repo"),
    )
)]
pub async fn resolve(
    State(state): State<AppState>,
    principal: MaybePrincipal,
    Path((virtual_name, crate_name)): Path<(String, String)>,
) -> Result<Json<ResolveResult>, AppError> {
    admin_actor(&principal)?;
    let repo = repo_by_name(&state, &virtual_name).await?;
    if repo.kind != RepoKind::Virtual {
        return Err(AppError::BadRequest(format!(
            "repository {virtual_name:?} is not virtual"
        )));
    }
    let name_lower = crate_name_lower(&crate_name)?;
    let result = virtual_::explain(&state, &repo, &name_lower)
        .await
        .map_err(internal)?;
    Ok(Json(result))
}
