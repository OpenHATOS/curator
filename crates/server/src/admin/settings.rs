//! Server-wide runtime settings.

#![allow(clippy::missing_errors_doc)]
// Each handler's failure responses are listed in its utoipa `responses`.

use axum::{Json, extract::State};
use curator_core::api::Settings;
use serde_json::json;
use url::Url;

use super::{admin_actor, internal};
use crate::{audit, auth::MaybePrincipal, error::AppError, settings, state::AppState};

/// `GET /api/v1/admin/settings`.
#[utoipa::path(
    get,
    path = "/api/v1/admin/settings",
    tag = "settings",
    responses(
        (status = 200, description = "The current settings", body = Settings),
        (status = 403, description = "The caller lacks the admin scope"),
    )
)]
pub async fn show_settings(
    State(state): State<AppState>,
    principal: MaybePrincipal,
) -> Result<Json<Settings>, AppError> {
    admin_actor(&principal)?;
    let current = settings::get(&state.pool).await.map_err(internal)?;
    Ok(Json(current))
}

/// `PUT /api/v1/admin/settings`. `public_url` is trimmed; an empty value clears
/// it, and a non-empty one must be an http or https URL.
#[utoipa::path(
    put,
    path = "/api/v1/admin/settings",
    tag = "settings",
    request_body = Settings,
    responses(
        (status = 200, description = "The saved settings", body = Settings),
        (status = 400, description = "public_url is not an http or https URL"),
    )
)]
pub async fn update_settings(
    State(state): State<AppState>,
    principal: MaybePrincipal,
    Json(body): Json<Settings>,
) -> Result<Json<Settings>, AppError> {
    let actor = admin_actor(&principal)?;
    let public_url = match body.public_url.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(text) => match Url::parse(text) {
            Ok(url) if matches!(url.scheme(), "http" | "https") => Some(text.to_owned()),
            _ => {
                return Err(AppError::BadRequest(format!(
                    "public_url {text:?} must be an http or https URL"
                )));
            }
        },
    };
    let before = settings::get(&state.pool).await.map_err(internal)?;
    let next = Settings {
        public_url,
        require_auth_for_read: body.require_auth_for_read,
    };
    settings::put(&state.pool, &next).await.map_err(internal)?;
    audit::record(
        &state.pool,
        &actor,
        "settings.update",
        "global",
        json!({ "before": before, "after": next }),
    )
    .await
    .map_err(internal)?;
    Ok(Json(next))
}
