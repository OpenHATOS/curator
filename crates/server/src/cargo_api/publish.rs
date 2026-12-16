//! `PUT /r/{repo}/api/v1/crates/new`: publish a `.crate`.

use axum::{
    Json,
    body::{Body, to_bytes},
    extract::{Path, State},
    http::HeaderMap,
};
use curator_core::{
    api::RepoKind,
    publish::{PublishRequest, parse_publish_body},
    scope::Scope,
};
use http_body_util::LengthLimitError;
use serde_json::{Value, json};

use super::{repo_named, require_cargo, settings_and_base};
use crate::{auth::MaybePrincipal, error::AppError, repos::local, state::AppState};

/// The body is read only after the caller is authorized, and then at most
/// `max_publish_bytes`. An over-limit body comes back as a cargo-format 413.
pub async fn publish(
    State(state): State<AppState>,
    Path(repo_name): Path<String>,
    headers: HeaderMap,
    principal: MaybePrincipal,
    body: Body,
) -> Result<Json<Value>, AppError> {
    let (_, base) = settings_and_base(&state, &headers).await?;
    let actor = require_cargo(&principal, Scope::Publish, &base)?
        .actor
        .clone();
    let repo = repo_named(&state, &repo_name).await?;
    // A virtual repo publishes only to its default target.
    let target = if repo.kind == RepoKind::Virtual {
        let Some(target) = repo.virtual_settings().default_publish_target else {
            return Err(AppError::MethodNotAllowed(format!(
                "virtual repository {:?} has no default publish target",
                repo.name
            )));
        };
        repo_named(&state, &target).await?
    } else {
        repo
    };

    let warnings = match target.kind {
        RepoKind::Local => {
            let req = publish_request(body, state.config.max_publish_bytes).await?;
            local::publish(&state, &target, &actor, req).await?
        }
        RepoKind::Remote | RepoKind::Virtual => {
            return Err(AppError::MethodNotAllowed(format!(
                "publishing to repository {:?} is not supported",
                target.name
            )));
        }
    };
    Ok(Json(json!({
        "warnings": {
            "invalid_categories": [],
            "invalid_badges": [],
            "other": warnings,
        }
    })))
}

async fn publish_request(body: Body, limit: usize) -> Result<PublishRequest, AppError> {
    let bytes = to_bytes(body, limit).await.map_err(|err| {
        if err.into_inner().downcast::<LengthLimitError>().is_ok() {
            AppError::PayloadTooLarge
        } else {
            AppError::BadRequest("unreadable publish body".into())
        }
    })?;
    parse_publish_body(&bytes).map_err(|err| AppError::BadRequest(err.to_string()))
}
