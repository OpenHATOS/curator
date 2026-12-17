//! `GET /r/{repo}/api/v1/crates/{name}/{version}/download`: stream one `.crate`.

use axum::{
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use curator_core::{api::RepoKind, name::CrateName};

use super::{repo_named, require_read_cargo, settings_and_base};
use crate::{
    auth::ReadPrincipal,
    error::AppError,
    repos::{Download, local, remote, virtual_},
    state::AppState,
};

pub async fn download(
    State(state): State<AppState>,
    Path((repo_name, name, version)): Path<(String, String, String)>,
    headers: HeaderMap,
    principal: ReadPrincipal,
) -> Result<Response, AppError> {
    let (settings, base) = settings_and_base(&state, &headers).await?;
    require_read_cargo(&settings, &principal, &base)?;
    let repo = repo_named(&state, &repo_name).await?;
    let Ok(name) = CrateName::parse(&name) else {
        return Err(AppError::NotFound("crate not found".into()));
    };

    let answer = match repo.kind {
        RepoKind::Local => local::download(&state.pool, &repo, &name.lower(), &version)
            .await
            .map_err(AppError::Internal)?,
        RepoKind::Remote => remote::download(&state, &repo, &name.lower(), &version)
            .await
            .map_err(AppError::Internal)?,
        // Boxed: the nested member download makes this future large.
        RepoKind::Virtual => Box::pin(virtual_::download(&state, &repo, &name.lower(), &version))
            .await
            .map_err(AppError::Internal)?,
    };
    match answer {
        Download::Blob { sha256 } => {
            let Some((len, stream)) = state
                .blobs
                .open(&sha256)
                .await
                .map_err(AppError::Internal)?
            else {
                return Err(AppError::Internal(anyhow::anyhow!(
                    "blob {sha256} is recorded but missing from storage"
                )));
            };
            Ok((
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, "application/x-tar".to_owned()),
                    (header::CONTENT_LENGTH, len.to_string()),
                ],
                Body::from_stream(stream),
            )
                .into_response())
        }
        Download::NotFound => Err(AppError::NotFound("version not found".into())),
        Download::Blocked(verdict) => Err(AppError::PolicyBlocked {
            detail: verdict.detail(name.as_str(), &version),
            rules: verdict
                .blocked
                .iter()
                .map(|reason| reason.rule.as_str())
                .collect(),
        }),
        Download::BadGateway(message) => Err(AppError::BadGateway(message)),
        Download::Unavailable(message) => Err(AppError::Unavailable(message)),
    }
}
