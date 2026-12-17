//! Curation policies: rules that decide whether a cached crate version may be
//! served by a remote repository. The design is in
//! `docs/superpowers/specs/2026-12-16-curation-policies-design.md`.

pub mod advisory;
pub mod dates;
pub mod engine;
pub mod graph;
pub mod rules;
pub mod settings;
pub mod sync;
pub mod waivers;

use serde::{Deserialize, Serialize};

/// The five built-in rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RuleId {
    Vulnerable,
    Unmaintained,
    Stale,
    SingleVersion,
    Immature,
}

impl RuleId {
    /// Every rule, in the order the spec lists them.
    pub const ALL: [Self; 5] = [
        Self::Vulnerable,
        Self::Unmaintained,
        Self::Stale,
        Self::SingleVersion,
        Self::Immature,
    ];

    /// The name used in the database, the API and the 403 detail.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Vulnerable => "vulnerable",
            Self::Unmaintained => "unmaintained",
            Self::Stale => "stale",
            Self::SingleVersion => "single_version",
            Self::Immature => "immature",
        }
    }

    /// Parses a rule name. `None` for anything that is not one of the five.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|rule| rule.as_str() == value)
    }
}

/// Whether a firing rule blocks or only reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Enforce,
    DryRun,
}

impl Mode {
    /// The name used in the database and the API.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Enforce => "enforce",
            Self::DryRun => "dry_run",
        }
    }

    /// Parses a mode name. `None` for anything that is not a mode.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "enforce" => Some(Self::Enforce),
            "dry_run" => Some(Self::DryRun),
            _ => None,
        }
    }
}

/// The stored settings of one rule.
#[derive(Debug, Clone, PartialEq)]
pub struct RuleConfig {
    pub rule: RuleId,
    pub enabled: bool,
    pub mode: Mode,
    /// Rule parameters as stored. Decode them with the rule's params struct.
    pub params: serde_json::Value,
}

/// One rule's reason for a verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reason {
    pub rule: RuleId,
    pub message: String,
    pub advisory_id: Option<String>,
    pub url: Option<String>,
    /// True when the publish date was unknown and first-seen time stood in for it.
    pub used_fallback_date: bool,
}

impl Reason {
    /// `<rule>`, or `<rule> (<advisory id>)` when an advisory is attached.
    fn label(&self) -> String {
        match &self.advisory_id {
            Some(id) => format!("{} ({id})", self.rule.as_str()),
            None => self.rule.as_str().to_owned(),
        }
    }
}

/// The outcome of evaluating one crate version.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Verdict {
    /// Reasons that block the version.
    pub blocked: Vec<Reason>,
    /// Reasons from dry-run rules. They never block.
    pub dry_run: Vec<Reason>,
    /// Reasons that a waiver lifted.
    pub waived: Vec<Reason>,
}

impl Verdict {
    /// True when at least one enforcing rule blocks the version.
    #[must_use]
    pub fn is_blocked(&self) -> bool {
        !self.blocked.is_empty()
    }

    /// The text of the 403 response, naming every blocking reason.
    #[must_use]
    pub fn detail(&self, crate_name: &str, version: &str) -> String {
        let reasons: Vec<String> = self.blocked.iter().map(Reason::label).collect();
        format!(
            "curator: {crate_name} {version} blocked: {}",
            reasons.join("; ")
        )
    }
}

/// Parameters of `immature`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ImmatureParams {
    /// Versions published fewer than this many days ago are blocked.
    pub min_age_days: i64,
    /// Lift the block for a version that fixes a vulnerable cached version.
    pub relax_cve: bool,
    /// When set, only advisories at or above this CVSS score relax the block.
    pub relax_min_cvss: Option<f32>,
}

impl Default for ImmatureParams {
    fn default() -> Self {
        Self {
            min_age_days: 2,
            relax_cve: true,
            relax_min_cvss: None,
        }
    }
}

/// Parameters of `stale`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StaleParams {
    /// The latest version is stale once it is older than this many months.
    pub max_age_months: i64,
}

impl Default for StaleParams {
    fn default() -> Self {
        Self { max_age_months: 18 }
    }
}

/// Parameters of `vulnerable`. The default (`false`) is the derived `bool` default.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VulnerableParams {
    /// Whether `unsound` advisories count as vulnerabilities.
    pub include_unsound: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_id_round_trips_strings() {
        for rule in RuleId::ALL {
            assert_eq!(RuleId::parse(rule.as_str()), Some(rule));
        }
        assert_eq!(RuleId::parse("not_a_rule"), None);
    }

    #[test]
    fn mode_round_trips_strings() {
        for mode in [Mode::Enforce, Mode::DryRun] {
            assert_eq!(Mode::parse(mode.as_str()), Some(mode));
        }
        assert_eq!(Mode::parse("warn"), None);
    }

    #[test]
    fn defaults_match_spec() {
        assert_eq!(ImmatureParams::default().min_age_days, 2);
        assert!(ImmatureParams::default().relax_cve);
        assert_eq!(ImmatureParams::default().relax_min_cvss, None);
        assert_eq!(StaleParams::default().max_age_months, 18);
        assert!(!VulnerableParams::default().include_unsound);
    }

    #[test]
    fn verdict_detail_names_all_reasons() {
        let verdict = Verdict {
            blocked: vec![
                Reason {
                    rule: RuleId::Unmaintained,
                    message: "serde_yaml is unmaintained".into(),
                    advisory_id: Some("RUSTSEC-2024-0320".into()),
                    url: None,
                    used_fallback_date: false,
                },
                Reason {
                    rule: RuleId::SingleVersion,
                    message: "only one version".into(),
                    advisory_id: None,
                    url: None,
                    used_fallback_date: false,
                },
            ],
            ..Verdict::default()
        };
        assert_eq!(
            verdict.detail("serde_yaml", "0.9.34"),
            "curator: serde_yaml 0.9.34 blocked: unmaintained (RUSTSEC-2024-0320); single_version"
        );
    }

    #[test]
    fn only_blocked_reasons_make_a_verdict_blocked() {
        let dry_run = Verdict {
            dry_run: vec![Reason {
                rule: RuleId::Immature,
                message: "young".into(),
                advisory_id: None,
                url: None,
                used_fallback_date: false,
            }],
            ..Verdict::default()
        };
        assert!(!dry_run.is_blocked());
        assert!(!Verdict::default().is_blocked());
    }
}
