//! `PUT /r/{repo}/api/v1/crates/new`: publish a `.crate`.

use axum::{
    Json,
    extract::{Path, State, rejection::BytesRejection},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};
use bytes::Bytes;
use curator_core::{
    api::RepoKind,
    publish::{PublishRequest, parse_publish_body},
    scope::Scope,
};
use serde_json::{Value, json};

use super::{repo_named, require_cargo, settings_and_base, unsupported};
use crate::{auth::MaybePrincipal, error::AppError, repos::local, state::AppState};

/// The body limit is applied by the router from `max_publish_bytes`. An
/// over-limit body comes back as a cargo-format 413.
pub async fn publish(
    State(state): State<AppState>,
    Path(repo_name): Path<String>,
    headers: HeaderMap,
    principal: MaybePrincipal,
    body: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, AppError> {
    let (_, base) = settings_and_base(&state, &headers).await?;
    let actor = require_cargo(&principal, Scope::Publish, &base)?
        .actor
        .clone();
    let repo = repo_named(&state, &repo_name).await?;

    let warnings = match repo.kind {
        RepoKind::Local => {
            let req = publish_request(body)?;
            local::publish(&state, &repo, &actor, req).await?
        }
        RepoKind::Remote => {
            return Err(AppError::MethodNotAllowed(format!(
                "publishing to remote repository {:?} is not supported",
                repo.name
            )));
        }
        RepoKind::Virtual => return Err(unsupported()),
    };
    Ok(Json(json!({
        "warnings": {
            "invalid_categories": [],
            "invalid_badges": [],
            "other": warnings,
        }
    })))
}

fn publish_request(body: Result<Bytes, BytesRejection>) -> Result<PublishRequest, AppError> {
    let bytes = body.map_err(|rejection| {
        let too_large = rejection.into_response().status() == StatusCode::PAYLOAD_TOO_LARGE;
        if too_large {
            AppError::PayloadTooLarge
        } else {
            AppError::BadRequest("unreadable publish body".into())
        }
    })?;
    parse_publish_body(&bytes).map_err(|err| AppError::BadRequest(err.to_string()))
}
