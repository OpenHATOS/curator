//! API token management. The secret is returned once, by `create_token`.
//!
//! Two kinds of caller manage tokens. An admin (any caller holding the admin
//! scope) sees and revokes every token and may create any scope. A member (a
//! GitHub user with only the read scope) sees and revokes its own tokens and
//! may create `read` tokens. Other callers are refused.

#![allow(clippy::missing_errors_doc)]
// Each handler's failure responses are listed in its utoipa `responses`.

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use curator_core::{
    api::{CreateToken, CreatedToken, TokenInfo},
    scope::Scope,
};
use serde_json::json;

use super::internal;
use crate::{
    audit,
    auth::{MaybePrincipal, PrincipalKind, tokens},
    error::AppError,
    state::AppState,
};

/// What the caller of a token route may do.
struct Manager {
    actor: String,
    /// `None` for an admin. For a member, its own `users.id`: it sees and
    /// revokes only the tokens that user created.
    own_only: Option<i64>,
    /// The `users.id` that a token made by this caller is recorded under.
    creator: Option<i64>,
}

/// The caller of a token route, by the scopes it holds now.
///
/// # Errors
///
/// `Unauthorized` without a principal. `Forbidden` for a caller that is not an
/// admin and not a GitHub user with the read scope, such as a read-only token.
fn manager(principal: &MaybePrincipal) -> Result<Manager, AppError> {
    let principal = principal.0.as_ref().ok_or(AppError::Unauthorized)?;
    let actor = principal.actor.clone();
    if Scope::satisfies(&principal.scopes, Scope::Admin) {
        return Ok(Manager {
            actor,
            own_only: None,
            creator: principal.creator_user_id(),
        });
    }
    match (principal.kind, principal.user_id) {
        (PrincipalKind::Github, Some(user_id))
            if Scope::satisfies(&principal.scopes, Scope::Read) =>
        {
            Ok(Manager {
                actor,
                own_only: Some(user_id),
                creator: Some(user_id),
            })
        }
        _ => Err(AppError::Forbidden),
    }
}

/// `GET /api/v1/admin/tokens`: active tokens. Secrets are never listed. A
/// member gets only the tokens it created.
#[utoipa::path(
    get,
    path = "/api/v1/admin/tokens",
    tag = "tokens",
    responses(
        (status = 200, description = "Active tokens; a member sees only its own", body = Vec<TokenInfo>),
        (status = 401, description = "No signed-in caller"),
        (status = 403, description = "The caller is neither an admin nor a member"),
    )
)]
pub async fn list_tokens(
    State(state): State<AppState>,
    principal: MaybePrincipal,
) -> Result<Json<Vec<TokenInfo>>, AppError> {
    let manager = manager(&principal)?;
    let tokens = tokens::list(&state.pool, manager.own_only)
        .await
        .map_err(internal)?;
    Ok(Json(tokens))
}

/// `POST /api/v1/admin/tokens`: create a token. The secret is in the response
/// only. A member may create only `read` tokens.
#[utoipa::path(
    post,
    path = "/api/v1/admin/tokens",
    tag = "tokens",
    request_body = CreateToken,
    responses(
        (status = 201, description = "The token and its one-time secret", body = CreatedToken),
        (status = 400, description = "Empty name or no scopes"),
        (status = 401, description = "No signed-in caller"),
        (status = 403, description = "The caller is neither an admin nor a member, or a member asked for a scope other than read"),
    )
)]
pub async fn create_token(
    State(state): State<AppState>,
    principal: MaybePrincipal,
    Json(body): Json<CreateToken>,
) -> Result<(StatusCode, Json<CreatedToken>), AppError> {
    let manager = manager(&principal)?;
    let name = body.name.trim();
    if name.is_empty() {
        return Err(AppError::BadRequest("token name must not be empty".into()));
    }
    if body.scopes.is_empty() {
        return Err(AppError::BadRequest(
            "a token needs at least one scope".into(),
        ));
    }
    if manager.own_only.is_some() && body.scopes.iter().any(|scope| *scope != Scope::Read) {
        return Err(AppError::ForbiddenWith(
            "members can only create read tokens".into(),
        ));
    }
    let (info, token) = tokens::create(
        &state.pool,
        manager.creator,
        name,
        &body.scopes,
        body.expires_at,
    )
    .await
    .map_err(internal)?;
    audit::record(
        &state.pool,
        &manager.actor,
        "token.create",
        &info.id.to_string(),
        json!({ "name": info.name, "scopes": info.scopes }),
    )
    .await
    .map_err(internal)?;
    Ok((StatusCode::CREATED, Json(CreatedToken { info, token })))
}

/// `DELETE /api/v1/admin/tokens/{id}`: revoke a token. A member may revoke only
/// its own; another user's token answers 404, so its existence stays hidden.
#[utoipa::path(
    delete,
    path = "/api/v1/admin/tokens/{id}",
    tag = "tokens",
    params(("id" = i64, Path, description = "Token id")),
    responses(
        (status = 204, description = "The token was revoked"),
        (status = 401, description = "No signed-in caller"),
        (status = 403, description = "The caller is neither an admin nor a member"),
        (status = 404, description = "No such active token, or not one the caller may revoke"),
    )
)]
pub async fn revoke_token(
    State(state): State<AppState>,
    principal: MaybePrincipal,
    Path(id): Path<i64>,
) -> Result<StatusCode, AppError> {
    let manager = manager(&principal)?;
    if !tokens::revoke(&state.pool, id, manager.own_only)
        .await
        .map_err(internal)?
    {
        return Err(AppError::NotFound("token not found".into()));
    }
    audit::record(
        &state.pool,
        &manager.actor,
        "token.revoke",
        &id.to_string(),
        json!({}),
    )
    .await
    .map_err(internal)?;
    Ok(StatusCode::NO_CONTENT)
}
