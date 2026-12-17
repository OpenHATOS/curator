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
    /// How the curation policy treats this version. Absent on local repos,
    /// which are never gated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<PolicyState>,
    /// Reasons the policy blocks this version. Empty when it is not blocked,
    /// and always empty on local repos.
    #[serde(default)]
    pub blocked_reasons: Vec<ReasonView>,
    /// Reasons from dry-run rules. They never block.
    #[serde(default)]
    pub dry_run_reasons: Vec<ReasonView>,
    /// Reasons that a waiver lifted.
    #[serde(default)]
    pub waived_reasons: Vec<ReasonView>,
}

/// How the curation policy treats one cached version. A blocking reason
/// outranks a dry-run hit, which outranks a waived one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum PolicyState {
    /// No rule fires for the version.
    Allowed,
    /// An enforcing rule blocks the version.
    Blocked,
    /// Only dry-run rules fire. Nothing is blocked.
    DryRun,
    /// Rules fire, and a waiver lifts every one of them.
    Waived,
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

/// One curation rule's stored settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct RuleView {
    /// One of `vulnerable`, `unmaintained`, `stale`, `single_version` or `immature`.
    pub rule: String,
    pub enabled: bool,
    /// `enforce` (blocks) or `dry_run` (reports only).
    pub mode: String,
    /// The rule's parameters, as stored.
    #[cfg_attr(feature = "openapi", schema(value_type = Object))]
    pub params: serde_json::Value,
}

/// Request body to replace one curation rule's settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct UpdateRule {
    pub enabled: bool,
    /// `enforce` or `dry_run`.
    pub mode: String,
    /// The rule's parameters. `null` stores `{}`, which means the defaults.
    #[serde(default)]
    #[cfg_attr(feature = "openapi", schema(value_type = Object))]
    pub params: serde_json::Value,
}

/// A waiver, which exempts a crate, or some of its versions, from a rule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct WaiverView {
    pub id: i64,
    /// The remote repo the waiver belongs to.
    pub repo: String,
    /// The crate's name as cached in `repo`.
    pub crate_name: String,
    /// A semver requirement such as `<1.0.0`. `null` covers every version.
    pub version_req: Option<String>,
    /// The rule this waiver lifts. `null` lifts every rule.
    pub rule: Option<String>,
    pub reason: String,
    pub created_by: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
    /// True when the waiver is neither revoked nor expired.
    pub active: bool,
}

/// Request body to create a waiver.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct CreateWaiver {
    /// A remote repo, or a virtual repo whose owner for the crate is remote.
    pub repo: String,
    /// The crate name. Spelling may differ from the cached one: `serde-yaml`
    /// matches `serde_yaml`.
    #[serde(rename = "crate")]
    pub crate_name: String,
    /// A semver requirement. Blank or omitted covers every version.
    #[serde(default)]
    pub version_req: Option<String>,
    /// A rule name. Omitted lifts every rule.
    #[serde(default)]
    pub rule: Option<String>,
    /// Why the exemption is granted. Must not be blank.
    pub reason: String,
    /// When the waiver stops applying. Must be in the future.
    #[serde(default)]
    pub expires_at: Option<DateTime<Utc>>,
}

/// One reason a rule gave for a verdict.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ReasonView {
    pub rule: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub advisory_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// True when the publish date was unknown and first-seen time stood in for it.
    pub used_fallback_date: bool,
}

/// The policy verdict for one crate version.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct VerdictView {
    /// The repo whose policy decided: the remote owner, or the local owner of
    /// a virtual repo's crate (never gated).
    pub repo: String,
    pub crate_name: String,
    pub version: String,
    /// True when at least one enforcing rule blocks the version.
    pub is_blocked: bool,
    /// Reasons that block the version.
    pub blocked: Vec<ReasonView>,
    /// Reasons from dry-run rules. They never block.
    pub dry_run: Vec<ReasonView>,
    /// Reasons that a waiver lifted.
    pub waived: Vec<ReasonView>,
}

/// A cached version that the policy blocks, with the rules that block it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct BlockedVersionView {
    pub repo: String,
    pub crate_name: String,
    pub version: String,
    /// The enforcing rules that block the version, by name.
    pub rules: Vec<String>,
    /// When the block was last recorded.
    pub blocked_at: DateTime<Utc>,
}

/// One `RustSec` advisory as stored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct AdvisoryView {
    pub id: String,
    /// The crate's name, lowercased, as the advisory names it.
    pub crate_name: String,
    /// `vulnerability`, `unmaintained`, `unsound` or `notice`.
    pub kind: String,
    pub title: String,
    pub date: String,
    /// Withdrawn advisories never block.
    pub withdrawn: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cvss_score: Option<f32>,
    pub patched: Vec<String>,
    pub unaffected: Vec<String>,
    pub aliases: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// What the last `RustSec` sync recorded.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct SyncStatusView {
    /// When the stored advisories were last confirmed current. `null` if no sync has succeeded.
    pub synced_at: Option<DateTime<Utc>>,
    /// `ok`, `error`, or `never` when no sync has run.
    pub status: String,
    /// The message of the last failure. Cleared by a successful sync.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub advisory_count: u64,
}

/// The outcome of a sync triggered through the API.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct SyncOutcomeView {
    /// Advisories stored after the sync.
    pub advisories: u64,
    /// False when upstream reported the snapshot unchanged.
    pub changed: bool,
}

/// A cached version that depends on the queried one, or on another dependent
/// one level closer to the query.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct DependentNode {
    pub depth: u8,
    pub crate_name: String,
    pub version: String,
    /// The requirement this version places on the node it depends on.
    pub req: String,
    pub kind: String,
    pub optional: bool,
    /// The node this version depends on, one level closer to the query.
    pub depends_on_crate: String,
    pub depends_on_version: Option<String>,
    /// Always true: a requirement resolves to the highest cached non-yanked
    /// version it matches, which is not a lockfile pick.
    pub approximate: bool,
}

/// One dependency edge of a cached version, with the version it resolves to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct DependencyNode {
    pub depth: u8,
    pub from_crate: String,
    pub from_version: String,
    /// The dependency's crate name, lowercased as the requirement names it.
    pub crate_name: String,
    pub req: String,
    pub kind: String,
    pub optional: bool,
    pub target: Option<String>,
    /// The highest cached non-yanked match, or `None` when the crate is not
    /// cached or no cached version matches.
    pub resolved_version: Option<String>,
    /// Always true: see [`DependentNode::approximate`].
    pub approximate: bool,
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
