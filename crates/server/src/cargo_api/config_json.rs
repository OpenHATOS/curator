//! `GET /r/{repo}/index/config.json`: the registry settings cargo reads first.

use axum::{
    Json,
    extract::{Path, State},
    http::HeaderMap,
};
use serde_json::{Value, json};

use super::{repo_named, settings_and_base};
use crate::{error::AppError, state::AppState};

/// Unauthenticated, because cargo reads it before it knows whether to send
/// credentials. `auth-required` tells cargo to send them on every request.
pub async fn config(
    State(state): State<AppState>,
    Path(repo_name): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, AppError> {
    let (settings, base) = settings_and_base(&state, &headers).await?;
    let repo = repo_named(&state, &repo_name).await?;
    Ok(Json(json!({
        "dl": format!("{base}/r/{}/api/v1/crates", repo.name),
        "api": format!("{base}/r/{}", repo.name),
        "auth-required": settings.require_auth_for_read,
    })))
}
