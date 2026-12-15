//! API token management. The secret is returned once, by `create_token`.

#![allow(clippy::missing_errors_doc)]
// Each handler's failure responses are listed in its utoipa `responses`.

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use curator_core::api::{CreateToken, CreatedToken, TokenInfo};
use serde_json::json;

use super::{admin_actor, internal};
use crate::{audit, auth::MaybePrincipal, auth::tokens, error::AppError, state::AppState};

/// `GET /api/v1/admin/tokens`: active tokens. Secrets are never listed.
#[utoipa::path(
    get,
    path = "/api/v1/admin/tokens",
    tag = "tokens",
    responses(
        (status = 200, description = "Active tokens", body = Vec<TokenInfo>),
        (status = 403, description = "The caller lacks the admin scope"),
    )
)]
pub async fn list_tokens(
    State(state): State<AppState>,
    principal: MaybePrincipal,
) -> Result<Json<Vec<TokenInfo>>, AppError> {
    admin_actor(&principal)?;
    let tokens = tokens::list(&state.pool).await.map_err(internal)?;
    Ok(Json(tokens))
}

/// `POST /api/v1/admin/tokens`: create a token. The secret is in the response
/// only.
#[utoipa::path(
    post,
    path = "/api/v1/admin/tokens",
    tag = "tokens",
    request_body = CreateToken,
    responses(
        (status = 201, description = "The token and its one-time secret", body = CreatedToken),
        (status = 400, description = "Empty name or no scopes"),
    )
)]
pub async fn create_token(
    State(state): State<AppState>,
    principal: MaybePrincipal,
    Json(body): Json<CreateToken>,
) -> Result<(StatusCode, Json<CreatedToken>), AppError> {
    let actor = admin_actor(&principal)?;
    let name = body.name.trim();
    if name.is_empty() {
        return Err(AppError::BadRequest("token name must not be empty".into()));
    }
    if body.scopes.is_empty() {
        return Err(AppError::BadRequest(
            "a token needs at least one scope".into(),
        ));
    }
    let (info, token) = tokens::create(&state.pool, name, &body.scopes, body.expires_at)
        .await
        .map_err(internal)?;
    audit::record(
        &state.pool,
        &actor,
        "token.create",
        &info.id.to_string(),
        json!({ "name": info.name, "scopes": info.scopes }),
    )
    .await
    .map_err(internal)?;
    Ok((StatusCode::CREATED, Json(CreatedToken { info, token })))
}

/// `DELETE /api/v1/admin/tokens/{id}`: revoke a token.
#[utoipa::path(
    delete,
    path = "/api/v1/admin/tokens/{id}",
    tag = "tokens",
    params(("id" = i64, Path, description = "Token id")),
    responses(
        (status = 204, description = "The token was revoked"),
        (status = 404, description = "No such active token"),
    )
)]
pub async fn revoke_token(
    State(state): State<AppState>,
    principal: MaybePrincipal,
    Path(id): Path<i64>,
) -> Result<StatusCode, AppError> {
    let actor = admin_actor(&principal)?;
    if !tokens::revoke(&state.pool, id).await.map_err(internal)? {
        return Err(AppError::NotFound("token not found".into()));
    }
    audit::record(
        &state.pool,
        &actor,
        "token.revoke",
        &id.to_string(),
        json!({}),
    )
    .await
    .map_err(internal)?;
    Ok(StatusCode::NO_CONTENT)
}
