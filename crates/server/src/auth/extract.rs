//! Request extractor that resolves who is calling.

use axum::{
    extract::FromRequestParts,
    http::{header, request::Parts},
};

use super::{Principal, session, tokens};
use crate::{error::AppError, state::AppState};

/// The caller, if any. Extraction never rejects an unauthenticated request;
/// routes decide with [`super::require`] whether a missing principal is an error.
#[derive(Debug, Clone)]
pub struct MaybePrincipal(pub Option<Principal>);

impl FromRequestParts<AppState> for MaybePrincipal {
    type Rejection = AppError;

    /// Reads the `Authorization` header (a raw token or `Bearer <token>`) and
    /// falls back to the session cookie.
    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, AppError> {
        if let Some(raw) = authorization_token(parts) {
            let principal = tokens::verify(&state.pool, raw)
                .await
                .map_err(AppError::Internal)?;
            if principal.is_some() {
                return Ok(Self(principal));
            }
        }
        if let Some(cookie) = session::cookie_value(&parts.headers) {
            let principal = session::principal(&state.pool, cookie)
                .await
                .map_err(AppError::Internal)?;
            return Ok(Self(principal));
        }
        Ok(Self(None))
    }
}

fn authorization_token(parts: &Parts) -> Option<&str> {
    let value = parts.headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let token = value.strip_prefix("Bearer ").unwrap_or(value).trim();
    (!token.is_empty()).then_some(token)
}
