//! Authentication and authorization: API tokens, web sessions (the password
//! admin and GitHub users) and the scope checks every route uses.

pub mod access;
pub mod extract;
pub mod github_login;
pub mod session;
pub mod tokens;
pub mod users;

use std::fmt::Write as _;

use curator_core::scope::Scope;
use sha2::{Digest, Sha256};

use crate::{error::AppError, settings, state::AppState};

pub use extract::{MaybePrincipal, ReadPrincipal};

/// A GitHub org role that maps to curator permissions. Accounts with no
/// usable role (`none` in the database) have no principal at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Owner,
    Member,
}

impl Role {
    /// The scopes a principal with this role holds.
    #[must_use]
    pub const fn allowed_scopes(self) -> &'static [Scope] {
        match self {
            Self::Owner => &[Scope::Read, Scope::Publish, Scope::Admin],
            Self::Member => &[Scope::Read],
        }
    }

    /// The name used in the database and the API: `owner` or `member`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Member => "member",
        }
    }

    /// Parses a stored role. `none` and unknown values give `None`.
    #[must_use]
    pub fn from_db(value: &str) -> Option<Self> {
        match value {
            "owner" => Some(Self::Owner),
            "member" => Some(Self::Member),
            _ => None,
        }
    }
}

/// How the caller signed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrincipalKind {
    Github,
    Password,
    Token,
}

impl PrincipalKind {
    /// The name used in the API: `github`, `password` or `token`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Github => "github",
            Self::Password => "password",
            Self::Token => "token",
        }
    }
}

/// Who is making a request, and what they are allowed to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Principal {
    /// `github:<login>` for a GitHub user, `admin` for the password admin,
    /// `token:<name>` for an API token.
    pub actor: String,
    /// The scopes held now: for a GitHub user the current org role, for a
    /// token its own scopes capped by its creator (see [`access`]).
    pub scopes: Vec<Scope>,
    /// The `users` row of a GitHub user. `None` for the password admin and
    /// for tokens.
    pub user_id: Option<i64>,
    /// For a token, the `users` row of the GitHub user who created it. `None`
    /// for a token with no creator. Kept apart from `user_id`, which stays
    /// `None` for tokens.
    pub token_creator: Option<i64>,
    pub role: Role,
    pub kind: PrincipalKind,
}

impl Principal {
    /// The password admin: an owner.
    #[must_use]
    pub fn password_admin() -> Self {
        Self {
            actor: "admin".to_owned(),
            scopes: Role::Owner.allowed_scopes().to_vec(),
            user_id: None,
            token_creator: None,
            role: Role::Owner,
            kind: PrincipalKind::Password,
        }
    }

    /// The name shown to the user: the bare login for a GitHub user, the
    /// actor name otherwise (`admin`, `token:<name>`).
    #[must_use]
    pub fn username(&self) -> &str {
        match self.kind {
            PrincipalKind::Github => self.actor.strip_prefix("github:").unwrap_or(&self.actor),
            PrincipalKind::Password | PrincipalKind::Token => &self.actor,
        }
    }

    /// A signed-in GitHub user with a usable role.
    #[must_use]
    pub fn github(user_id: i64, login: &str, role: Role) -> Self {
        Self {
            actor: format!("github:{login}"),
            scopes: role.allowed_scopes().to_vec(),
            user_id: Some(user_id),
            token_creator: None,
            role,
            kind: PrincipalKind::Github,
        }
    }

    /// An API token with its own scopes. Tokens are treated as owned by an
    /// owner until they are capped by their creator's role.
    #[must_use]
    pub fn token(name: &str, scopes: Vec<Scope>) -> Self {
        Self {
            actor: format!("token:{name}"),
            scopes,
            user_id: None,
            token_creator: None,
            role: Role::Owner,
            kind: PrincipalKind::Token,
        }
    }

    /// The `users` row that tokens made by this caller are recorded under: the
    /// caller's own row for a GitHub user, the token's creator for a token, and
    /// none for the password admin.
    #[must_use]
    pub const fn creator_user_id(&self) -> Option<i64> {
        match self.kind {
            PrincipalKind::Token => self.token_creator,
            PrincipalKind::Github | PrincipalKind::Password => self.user_id,
        }
    }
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
