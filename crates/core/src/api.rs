//! Admin API request and response types.
//!
//! These are plain serde types shared by the server, the client and the CLI.
//! With the `openapi` feature they also derive `utoipa::ToSchema`.
//! Secret fields (`Login::password`, `CreatedToken::token`) are redacted in
//! `Debug` output so they cannot leak into logs.

use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::scope::Scope;

/// The kind of a repo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum RepoKind {
    Remote,
    Local,
    Virtual,
}

/// Settings for a remote (pull-through cache) repo.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct RemoteSettings {
    pub upstream_index_url: String,
    pub metadata_ttl_secs: u64,
    pub negative_ttl_secs: u64,
    pub mirror_upstream_yanks: bool,
}

/// Settings for a virtual repo.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct VirtualSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_publish_target: Option<String>,
}

/// A repo as returned by the admin API.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Repo {
    pub name: String,
    pub kind: RepoKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<RemoteSettings>,
    #[serde(default, rename = "virtual", skip_serializing_if = "Option::is_none")]
    pub virtual_: Option<VirtualSettings>,
    pub members: Vec<String>,
    pub created_at: DateTime<Utc>,
}

/// Request body to create a repo.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CreateRepo {
    pub name: String,
    pub kind: RepoKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<RemoteSettings>,
    #[serde(default, rename = "virtual", skip_serializing_if = "Option::is_none")]
    pub virtual_: Option<VirtualSettings>,
}

/// Request body to update a repo's settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct UpdateRepo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<RemoteSettings>,
    #[serde(default, rename = "virtual", skip_serializing_if = "Option::is_none")]
    pub virtual_: Option<VirtualSettings>,
}

/// Request body to replace a virtual repo's ordered member list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct SetMembers {
    pub members: Vec<String>,
}

/// One crate name within a repo, with a version count.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CrateSummary {
    pub repo: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest: Option<String>,
    pub versions: u32,
}

/// One version of a crate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CrateVersion {
    pub version: String,
    pub cksum: String,
    pub yanked: bool,
    pub upstream_yanked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yank_override: Option<bool>,
    pub cached: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetched_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_at: Option<DateTime<Utc>>,
}

/// A crate with all of its versions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CrateDetail {
    pub repo: String,
    pub name: String,
    pub versions: Vec<CrateVersion>,
    pub tombstone: bool,
}

/// Request body to set or clear a yank override.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct YankOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yanked: Option<bool>,
}

/// What one member of a virtual repo reported for a crate name.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct MemberResolution {
    pub member: String,
    pub kind: RepoKind,
    /// One of `"owns"`, `"absent"`, `"unavailable"` or `"not_checked"`.
    pub state: String,
}

/// The result of resolving a crate name through a virtual repo.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ResolveResult {
    pub virtual_repo: String,
    pub crate_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    pub fail_closed: bool,
    pub members: Vec<MemberResolution>,
    pub multiple_members_have_name: bool,
}

/// An API token as listed. The secret is never included.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct TokenInfo {
    pub id: i64,
    pub name: String,
    pub scopes: Vec<Scope>,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
    /// The GitHub login of the user who created the token, or `admin` for a
    /// token made by the password admin.
    #[serde(default)]
    pub created_by: Option<String>,
}

/// Request body to create a token.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CreateToken {
    pub name: String,
    pub scopes: Vec<Scope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
}

/// A newly created token. `token` is the only time the secret is returned.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CreatedToken {
    pub info: TokenInfo,
    pub token: String,
}

impl fmt::Debug for CreatedToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CreatedToken")
            .field("info", &self.info)
            .field("token", &"<redacted>")
            .finish()
    }
}

/// Server-wide runtime settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Settings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_url: Option<String>,
    pub require_auth_for_read: bool,
}

/// Health of one remote repo's upstream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct UpstreamHealth {
    pub repo: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// `None` for a repo that has never been checked.
    pub last_checked_at: Option<DateTime<Utc>>,
}

/// Counts and upstream health for the admin dashboard.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Stats {
    pub repos: u64,
    pub crates: u64,
    pub versions: u64,
    pub cached_blobs: u64,
    pub blob_bytes: u64,
    pub upstreams: Vec<UpstreamHealth>,
}

/// One row of the audit log.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct AuditEntry {
    pub id: i64,
    pub at: DateTime<Utc>,
    pub actor: String,
    pub action: String,
    pub target: String,
    #[cfg_attr(feature = "openapi", schema(value_type = Object))]
    pub details: serde_json::Value,
}

/// One page of a list endpoint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Page<T> {
    pub items: Vec<T>,
    pub total: u64,
}

/// Request body for admin login.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Login {
    pub username: String,
    pub password: String,
}

impl fmt::Debug for Login {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Login")
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .finish()
    }
}

/// The signed-in user.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Me {
    /// The bare GitHub login for a GitHub user, `admin` for the password
    /// admin, or `token:<name>` for an API token.
    pub username: String,
    /// `owner` or `member`.
    pub role: String,
    /// `github`, `password` or `token`.
    pub kind: String,
}

/// The sign-in methods the server offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct AuthMethods {
    pub github: bool,
    pub password: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn virtual_settings_serialize_under_virtual_key() {
        let repo = Repo {
            name: "rust".into(),
            kind: RepoKind::Virtual,
            remote: None,
            virtual_: Some(VirtualSettings {
                default_publish_target: Some("private".into()),
            }),
            members: vec!["private".into(), "crates-io".into()],
            created_at: chrono::DateTime::UNIX_EPOCH,
        };
        let value = serde_json::to_value(&repo).unwrap();
        assert!(value.get("virtual").is_some());
        assert!(value.get("virtual_").is_none());
    }

    #[test]
    fn secrets_are_redacted_in_debug() {
        let login = Login {
            username: "admin".into(),
            password: "hunter2".into(),
        };
        assert!(!format!("{login:?}").contains("hunter2"));
    }
}
