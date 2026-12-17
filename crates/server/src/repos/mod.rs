//! Repository storage and lookup.

pub mod local;
pub mod model;
pub mod remote;
pub mod singleflight;
pub mod upstream;
pub mod virtual_;

use anyhow::{Result, bail};
use curator_core::{api::RepoKind, precedence::MemberState};
use serde_json::Value;

use crate::{curation::Verdict, state::AppState};
use model::RepoRow;

/// What a repo knows about one crate's sparse index file.
#[derive(Debug, Clone, PartialEq)]
pub enum IndexAnswer {
    /// The index lines, effective `yanked` already applied. `stale` marks an
    /// answer served from cache after the upstream could not be reached.
    /// Empty `lines` means the crate is known but has no versions here.
    Found { lines: Vec<Value>, stale: bool },
    /// The repo has no such crate.
    NotFound,
    /// The repo could not answer, with a reason for the client.
    Unavailable(String),
}

/// What a repo knows about one `.crate` download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Download {
    /// The file is stored locally under this SHA-256.
    Blob { sha256: String },
    /// The repo has no such version.
    NotFound,
    /// The curation policy blocks this version. Nothing is served or fetched.
    Blocked(Verdict),
    /// The upstream sent bytes that fail their checksum. Nothing was stored.
    BadGateway(String),
    /// The repo could not answer, with a reason for the client.
    Unavailable(String),
}

/// Maps a member's answer to the precedence state used by [`decide`].
///
/// A found crate counts as owned even when it has no versions: a tombstone
/// still blocks lower members.
///
/// [`decide`]: curator_core::precedence::decide
#[must_use]
pub fn member_state(answer: &IndexAnswer) -> MemberState {
    match answer {
        IndexAnswer::Found { .. } => MemberState::Owns,
        IndexAnswer::NotFound => MemberState::Absent,
        IndexAnswer::Unavailable(_) => MemberState::Unavailable,
    }
}

/// The index answer of one member repo for a crate name.
///
/// # Errors
///
/// Returns an error for a database failure, or when the member is itself a
/// virtual repo, which the admin API must never allow.
pub async fn member_index(
    state: &AppState,
    member: &RepoRow,
    name_lower: &str,
) -> Result<IndexAnswer> {
    match member.kind {
        RepoKind::Local => local::index(&state.pool, member, name_lower).await,
        RepoKind::Remote => remote::index(state, member, name_lower).await,
        RepoKind::Virtual => bail!(
            "virtual repository {:?} is a member of a virtual repository",
            member.name
        ),
    }
}

/// The download answer of one member repo for a `.crate`.
///
/// # Errors
///
/// Returns an error for a database or storage failure, or when the member is
/// a virtual repo.
pub async fn member_download(
    state: &AppState,
    member: &RepoRow,
    name_lower: &str,
    vers: &str,
) -> Result<Download> {
    match member.kind {
        RepoKind::Local => local::download(&state.pool, member, name_lower, vers).await,
        RepoKind::Remote => remote::download(state, member, name_lower, vers).await,
        RepoKind::Virtual => bail!(
            "virtual repository {:?} is a member of a virtual repository",
            member.name
        ),
    }
}
