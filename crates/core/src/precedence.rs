//! Precedence for virtual repos: which member answers for a crate name.
//!
//! Members are checked in order. A member that owns the name wins. A member
//! that is absent is skipped. A member that is unavailable stops the search,
//! because a lower member could otherwise serve a name a higher member owns
//! but could not report. This is the security core of virtual repos: a
//! private name must never fall through to a lower repo.
//!
//! [`resolve_owner`] is defined through [`decide`], so the two can never
//! disagree.

/// What one member reports about a crate name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberState {
    /// The member has the name and answers for it.
    Owns,
    /// The member definitely does not have the name.
    Absent,
    /// The member could not be checked (down, timed out, errored).
    Unavailable,
}

/// What the search does with one member's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// This member owns the name; stop here.
    Own,
    /// Keep searching the lower members.
    Skip,
    /// Stop with no owner, because the answer is unknown.
    FailClosed,
}

/// Maps one member's state to the search decision.
#[must_use]
pub fn decide(state: MemberState) -> Decision {
    match state {
        MemberState::Owns => Decision::Own,
        MemberState::Absent => Decision::Skip,
        MemberState::Unavailable => Decision::FailClosed,
    }
}

/// The outcome of the precedence search over an ordered member list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    /// The member at this index owns the name.
    Owner(usize),
    /// No member owns the name, and every member was checked.
    NotFound,
    /// The member at this index could not be checked, so the search stopped.
    Unavailable(usize),
}

/// Finds the owner of a crate name among `states`, given in precedence order.
#[must_use]
pub fn resolve_owner(states: &[MemberState]) -> Resolution {
    for (index, state) in states.iter().enumerate() {
        match decide(*state) {
            Decision::Own => return Resolution::Owner(index),
            Decision::Skip => {}
            Decision::FailClosed => return Resolution::Unavailable(index),
        }
    }
    Resolution::NotFound
}

#[cfg(test)]
mod tests {
    use super::*;

    use MemberState::{Absent, Owns, Unavailable};

    #[test]
    fn resolve_owner_table() {
        let cases: &[(&[MemberState], Resolution)] = &[
            (&[Absent, Owns], Resolution::Owner(1)),
            (&[Owns, Unavailable], Resolution::Owner(0)),
            (&[Unavailable, Owns], Resolution::Unavailable(0)),
            (&[Absent, Absent], Resolution::NotFound),
            (&[], Resolution::NotFound),
        ];
        for (states, want) in cases {
            assert_eq!(resolve_owner(states), *want, "states: {states:?}");
        }
    }
}
