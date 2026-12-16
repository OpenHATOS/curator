//! Request extractor that resolves who is calling.

use axum::{
    extract::FromRequestParts,
    http::{header, request::Parts},
};

use super::{Principal, access, session, tokens};
use crate::{error::AppError, state::AppState};

/// The caller, if any. Extraction never rejects an unauthenticated request;
/// routes decide with [`super::require`] whether a missing principal is an error.
/// Use [`ReadPrincipal`] on read-only routes so an expired elevated grant does
/// not block usable reads behind a GitHub wait.
#[derive(Debug, Clone)]
pub struct MaybePrincipal(pub Option<Principal>);

/// Variant of [`MaybePrincipal`] for routes that only require `read` scope.
#[derive(Debug, Clone)]
pub struct ReadPrincipal(pub Option<Principal>);

impl FromRequestParts<AppState> for MaybePrincipal {
    type Rejection = AppError;

    /// Reads the `Authorization` header (a raw token or `Bearer <token>`) and
    /// falls back to the session cookie. The scopes returned are the ones the
    /// caller holds now (see [`access`]).
    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, AppError> {
        Ok(Self(extract_principal(parts, state, true).await?))
    }
}

impl FromRequestParts<AppState> for ReadPrincipal {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, AppError> {
        Ok(Self(extract_principal(parts, state, false).await?))
    }
}

async fn extract_principal(
    parts: &mut Parts,
    state: &AppState,
    need_elevated: bool,
) -> Result<Option<Principal>, AppError> {
    if let Some(raw) = authorization_token(parts) {
        let verified = tokens::verify(&state.pool, raw)
            .await
            .map_err(AppError::Internal)?;
        if let Some(verified) = verified {
            let principal = access::token_principal(state, verified, need_elevated).await?;
            return Ok(Some(principal));
        }
    }
    if let Some(cookie) = session::cookie_value(&parts.headers) {
        let password_login = state.config.admin_password.is_some();
        let principal = session::principal(&state.pool, cookie, password_login)
            .await
            .map_err(AppError::Internal)?;
        let principal = match principal {
            Some(principal) => access::session_principal(state, principal, need_elevated).await?,
            None => None,
        };
        return Ok(principal);
    }
    Ok(None)
}

/// The token in the `Authorization` header. The `Bearer` scheme is matched
/// case-insensitively. A value with no scheme is taken as the raw token.
fn authorization_token(parts: &Parts) -> Option<&str> {
    let value = parts
        .headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .trim();
    let token = match value.split_once(' ') {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("bearer") => rest.trim(),
        _ => value,
    };
    (!token.is_empty()).then_some(token)
}
