//! Token scopes and their implication rules.
//!
//! `admin` implies `publish` and `read`. `publish` implies `read`.

use serde::{Deserialize, Serialize};

/// A permission carried by an API token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum Scope {
    Read,
    Publish,
    Admin,
}

impl Scope {
    /// Returns true when one of the `have` scopes grants the `need` scope.
    #[must_use]
    pub fn satisfies(have: &[Scope], need: Scope) -> bool {
        have.iter().any(|held| held.implies(need))
    }

    fn implies(self, need: Scope) -> bool {
        matches!(
            (self, need),
            (Scope::Admin, _)
                | (Scope::Publish, Scope::Publish | Scope::Read)
                | (Scope::Read, Scope::Read)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admin_satisfies_publish() {
        assert!(Scope::satisfies(&[Scope::Admin], Scope::Publish));
    }

    #[test]
    fn publish_satisfies_read() {
        assert!(Scope::satisfies(&[Scope::Publish], Scope::Read));
    }

    #[test]
    fn read_does_not_satisfy_publish() {
        assert!(!Scope::satisfies(&[Scope::Read], Scope::Publish));
    }
}
