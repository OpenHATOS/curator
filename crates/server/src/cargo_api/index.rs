//! `GET /r/{repo}/index/{*path}`: the sparse index file of one crate.

use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use curator_core::{api::RepoKind, index::render_index_file, name::parse_index_path};

use super::{repo_named, require_read_cargo, settings_and_base};
use crate::{
    auth::{MaybePrincipal, sha256_hex},
    error::AppError,
    repos::{IndexAnswer, local, remote, virtual_},
    state::AppState,
};

pub async fn index(
    State(state): State<AppState>,
    Path((repo_name, path)): Path<(String, String)>,
    headers: HeaderMap,
    principal: MaybePrincipal,
) -> Result<Response, AppError> {
    let (settings, base) = settings_and_base(&state, &headers).await?;
    let Some(name) = parse_index_path(&path) else {
        return Err(AppError::NotFound("crate not found".into()));
    };
    require_read_cargo(&settings, &principal, &base)?;
    let repo = repo_named(&state, &repo_name).await?;

    let answer = match repo.kind {
        RepoKind::Local => local::index(&state.pool, &repo, &name)
            .await
            .map_err(AppError::Internal)?,
        RepoKind::Remote => remote::index(&state, &repo, &name)
            .await
            .map_err(AppError::Internal)?,
        RepoKind::Virtual => virtual_::index(&state, &repo, &name)
            .await
            .map_err(AppError::Internal)?,
    };
    match answer {
        IndexAnswer::Found { lines, .. } if !lines.is_empty() => {
            let body = render_index_file(lines);
            let etag = etag_for(&body);
            if if_none_match(&headers, &etag) {
                return Ok((
                    StatusCode::NOT_MODIFIED,
                    [
                        (header::ETAG, etag),
                        (header::CACHE_CONTROL, "no-cache".to_owned()),
                    ],
                )
                    .into_response());
            }
            Ok((
                [
                    (header::ETAG, etag),
                    (header::CACHE_CONTROL, "no-cache".to_owned()),
                ],
                body,
            )
                .into_response())
        }
        IndexAnswer::Found { .. } | IndexAnswer::NotFound => {
            Err(AppError::NotFound("crate not found".into()))
        }
        IndexAnswer::Unavailable(message) => Err(AppError::Unavailable(message)),
    }
}

/// A strong `ETag`: the first 32 hex characters of the body's SHA-256, quoted.
fn etag_for(body: &str) -> String {
    format!("\"{}\"", &sha256_hex(body)[..32])
}

fn if_none_match(headers: &HeaderMap, etag: &str) -> bool {
    headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|candidate| candidate.trim() == etag)
}
