//! Authentication and authorization: API tokens, admin sessions and the scope
//! checks every route uses.

pub mod extract;
pub mod session;
pub mod tokens;

use std::fmt::Write as _;

use curator_core::scope::Scope;
use sha2::{Digest, Sha256};

use crate::{error::AppError, settings, state::AppState};

pub use extract::MaybePrincipal;

/// Who is making a request, and what they are allowed to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Principal {
    /// `"token:<name>"` for an API token, `"admin"` for a session.
    pub actor: String,
    pub scopes: Vec<Scope>,
}

/// Lowercase hex SHA-256 of `input`. Tokens and session cookies are stored
/// only in this form.
#[must_use]
pub fn sha256_hex(input: &str) -> String {
    let digest = Sha256::digest(input.as_bytes());
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Returns the principal when it holds the `need` scope.
///
/// # Errors
///
/// `Unauthorized` (401) when there is no principal, `Forbidden` (403) when the
/// principal lacks the scope.
pub fn require(principal: &Option<Principal>, need: Scope) -> Result<&Principal, AppError> {
    let principal = principal.as_ref().ok_or(AppError::Unauthorized)?;
    if Scope::satisfies(&principal.scopes, need) {
        Ok(principal)
    } else {
        Err(AppError::Forbidden)
    }
}

/// Checks read access. Passes when `require_auth_for_read` is off; otherwise
/// the caller needs the `read` scope.
///
/// # Errors
///
/// Returns an error if the settings cannot be loaded, or the same errors as
/// [`require`] when authentication is required.
pub async fn require_read(state: &AppState, principal: &MaybePrincipal) -> Result<(), AppError> {
    let settings = settings::get(&state.pool)
        .await
        .map_err(AppError::Internal)?;
    if !settings.require_auth_for_read {
        return Ok(());
    }
    require(&principal.0, Scope::Read)?;
    Ok(())
}
