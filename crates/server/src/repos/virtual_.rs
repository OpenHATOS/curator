//! Virtual repos: an ordered list of members that answers as one registry.
//!
//! The first member that owns a crate name answers for it. A member that
//! cannot be checked stops the walk and fails closed, so a lower member never
//! serves a name that a higher member might own.

use anyhow::Result;
use curator_core::{
    api::{MemberResolution, ResolveResult},
    precedence::{Decision, MemberState, Resolution, decide, resolve_owner},
};

use super::{
    Download, IndexAnswer, member_download, member_index, member_state,
    model::{self, RepoRow},
};
use crate::state::AppState;

/// How the precedence walk of a virtual repo ended.
#[derive(Debug)]
pub struct VirtualResolution {
    /// The member that owns the name, with its answer.
    pub owner: Option<(RepoRow, IndexAnswer)>,
    /// The higher member that could not be checked, when the walk stopped there.
    pub fail_closed_at: Option<RepoRow>,
}

/// The detail of a fail-closed answer. Used by every cargo route that can meet
/// an unverifiable higher member.
#[must_use]
pub fn fail_closed_message(member: &RepoRow, name_lower: &str) -> String {
    format!(
        "upstream for \"{}\" unavailable and \"{name_lower}\" not cached",
        member.name
    )
}

/// Walks the members of `v` in precedence order until one decides the name.
///
/// # Errors
///
/// Returns an error for a database failure or a virtual member.
pub async fn resolve(state: &AppState, v: &RepoRow, name_lower: &str) -> Result<VirtualResolution> {
    let mut walk = VirtualResolution {
        owner: None,
        fail_closed_at: None,
    };
    for member in model::members(&state.pool, v.id).await? {
        let answer = member_index(state, &member, name_lower).await?;
        match decide(member_state(&answer)) {
            Decision::Own => {
                walk.owner = Some((member, answer));
                break;
            }
            Decision::Skip => {}
            Decision::FailClosed => {
                walk.fail_closed_at = Some(member);
                break;
            }
        }
    }
    Ok(walk)
}

/// The index answer of a virtual repo: the owner's answer, a fail-closed
/// answer, or not found.
///
/// # Errors
///
/// Returns an error for a database failure or a virtual member.
pub async fn index(state: &AppState, v: &RepoRow, name_lower: &str) -> Result<IndexAnswer> {
    let walk = resolve(state, v, name_lower).await?;
    Ok(match (walk.owner, walk.fail_closed_at) {
        (Some((_, answer)), _) => answer,
        (None, Some(member)) => IndexAnswer::Unavailable(fail_closed_message(&member, name_lower)),
        (None, None) => IndexAnswer::NotFound,
    })
}

/// A `.crate` download through a virtual repo: the owner serves it.
///
/// # Errors
///
/// Returns an error for a database or storage failure, or a virtual member.
pub async fn download(
    state: &AppState,
    v: &RepoRow,
    name_lower: &str,
    vers: &str,
) -> Result<Download> {
    let walk = resolve(state, v, name_lower).await?;
    Ok(match (walk.owner, walk.fail_closed_at) {
        (Some((member, _)), _) => member_download(state, &member, name_lower, vers).await?,
        (None, Some(member)) => Download::Unavailable(fail_closed_message(&member, name_lower)),
        (None, None) => Download::NotFound,
    })
}

/// Every member's state for a name, for diagnostics. Unlike [`resolve`], this
/// asks all members, so the members after the decisive one are reported too.
///
/// # Errors
///
/// Returns an error for a database failure or a virtual member.
pub async fn explain(state: &AppState, v: &RepoRow, name_lower: &str) -> Result<ResolveResult> {
    let mut members = Vec::new();
    let mut states: Vec<MemberState> = Vec::new();
    for member in model::members(&state.pool, v.id).await? {
        let answer = member_index(state, &member, name_lower).await?;
        let member_state = member_state(&answer);
        states.push(member_state);
        members.push(MemberResolution {
            member: member.name.clone(),
            kind: member.kind,
            state: state_label(member_state).to_owned(),
        });
    }
    let (owner, fail_closed) = match resolve_owner(&states) {
        Resolution::Owner(index) => (Some(members[index].member.clone()), false),
        Resolution::Unavailable(_) => (None, true),
        Resolution::NotFound => (None, false),
    };
    let owners = states
        .iter()
        .filter(|state| **state == MemberState::Owns)
        .count();
    Ok(ResolveResult {
        virtual_repo: v.name.clone(),
        crate_name: name_lower.to_owned(),
        owner,
        fail_closed,
        members,
        multiple_members_have_name: owners > 1,
    })
}

fn state_label(state: MemberState) -> &'static str {
    match state {
        MemberState::Owns => "owns",
        MemberState::Absent => "absent",
        MemberState::Unavailable => "unavailable",
    }
}
