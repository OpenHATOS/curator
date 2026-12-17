//! The five policy rules and CVE relaxation, as pure functions.
//!
//! Nothing here touches the database or the clock. The caller passes every
//! fact the rules need in [`Facts`], including the current time.

use chrono::{DateTime, TimeDelta, Utc};
use semver::Version;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use super::advisory::{Advisory, AdvisoryKind};
use super::{ImmatureParams, Mode, Reason, RuleConfig, RuleId, StaleParams, VulnerableParams};

/// One month of the stale window, as 30.44 days in seconds.
const MONTH_SECONDS: i64 = 2_630_016;

/// One cached version of a crate, as the rules see it.
#[derive(Debug, Clone, PartialEq)]
pub struct VersionFact {
    pub version: Version,
    /// The effective yank state: the yank override when set, else upstream's.
    pub yanked: bool,
    pub published_at: Option<DateTime<Utc>>,
    pub first_seen_at: DateTime<Utc>,
}

/// Everything the rules need to decide about one crate.
#[derive(Debug, Clone, PartialEq)]
pub struct Facts {
    pub crate_name: String,
    pub versions: Vec<VersionFact>,
    pub advisories: Vec<Advisory>,
    pub now: DateTime<Utc>,
}

/// Evaluates every enabled rule against `target` and returns the rules that
/// fire, each with its mode. A rule fires at most once per target.
#[must_use]
pub fn evaluate_rules(
    facts: &Facts,
    target: &Version,
    configs: &[RuleConfig],
) -> Vec<(RuleId, Mode, Reason)> {
    // CVE relaxation counts unsound advisories only when the enabled
    // `vulnerable` rule includes them.
    let include_unsound = configs.iter().any(|config| {
        config.enabled
            && config.rule == RuleId::Vulnerable
            && decode::<VulnerableParams>(&config.params).include_unsound
    });
    configs
        .iter()
        .filter(|config| config.enabled)
        .filter_map(|config| {
            let reason = match config.rule {
                RuleId::Vulnerable => vulnerable(facts, target, &decode(&config.params)),
                RuleId::Unmaintained => unmaintained(facts, target),
                RuleId::Stale => stale(facts, target, &decode(&config.params)),
                RuleId::SingleVersion => single_version(facts),
                RuleId::Immature => {
                    immature(facts, target, &decode(&config.params), include_unsound)
                }
            }?;
            Some((config.rule, config.mode, reason))
        })
        .collect()
}

/// Decodes a rule's stored parameters. Null and `{}` mean the defaults, and so
/// does a value that does not decode.
fn decode<T: DeserializeOwned + Default>(params: &Value) -> T {
    if params.is_null() || params.as_object().is_some_and(Map::is_empty) {
        return T::default();
    }
    serde_json::from_value(params.clone()).unwrap_or_default()
}

/// `vulnerable`: an affecting vulnerability, or an unsound one when the rule
/// includes unsound advisories. The lowest advisory id is reported.
fn vulnerable(facts: &Facts, target: &Version, params: &VulnerableParams) -> Option<Reason> {
    let advisory = facts
        .advisories
        .iter()
        .filter(|advisory| counts_as_vulnerability(advisory, params.include_unsound))
        .filter(|advisory| advisory.affects(target))
        .min_by(|a, b| a.id.cmp(&b.id))?;
    Some(advisory_reason(
        RuleId::Vulnerable,
        advisory,
        format!(
            "{} {target} is affected: {}",
            facts.crate_name, advisory.title
        ),
    ))
}

/// Whether `advisory` is a vulnerability for the `vulnerable` rule and for CVE
/// relaxation: a vulnerability always, an unsound one only when `include_unsound`.
fn counts_as_vulnerability(advisory: &Advisory, include_unsound: bool) -> bool {
    match advisory.kind {
        AdvisoryKind::Vulnerability => true,
        AdvisoryKind::Unsound => include_unsound,
        AdvisoryKind::Unmaintained | AdvisoryKind::Notice => false,
    }
}

/// `unmaintained`: an affecting unmaintained advisory.
fn unmaintained(facts: &Facts, target: &Version) -> Option<Reason> {
    let advisory = facts
        .advisories
        .iter()
        .filter(|advisory| advisory.kind == AdvisoryKind::Unmaintained)
        .filter(|advisory| advisory.affects(target))
        .min_by(|a, b| a.id.cmp(&b.id))?;
    Some(advisory_reason(
        RuleId::Unmaintained,
        advisory,
        format!("{} is unmaintained: {}", facts.crate_name, advisory.title),
    ))
}

/// `stale`: the target is the latest stable, non-yanked release, its publish
/// date is known, and that date is older than the window.
fn stale(facts: &Facts, target: &Version, params: &StaleParams) -> Option<Reason> {
    let latest = facts
        .versions
        .iter()
        .filter(|fact| !fact.yanked && fact.version.pre.is_empty())
        .map(|fact| &fact.version)
        .max()?;
    if latest != target {
        return None;
    }
    let published = facts
        .versions
        .iter()
        .find(|fact| fact.version == *target)?
        .published_at?;
    let window = months(params.max_age_months);
    if facts.now - published <= window {
        return None;
    }
    Some(plain_reason(
        RuleId::Stale,
        format!(
            "{} {target} is the latest release and is older than {} months",
            facts.crate_name, params.max_age_months
        ),
    ))
}

/// `single_version`: the crate has exactly one cached version, yanked or not.
fn single_version(facts: &Facts) -> Option<Reason> {
    (facts.versions.len() == 1).then(|| {
        plain_reason(
            RuleId::SingleVersion,
            format!("{} has only one version", facts.crate_name),
        )
    })
}

/// `immature`: the target is younger than the minimum age, unless a CVE
/// relaxation lifts the block. Uses the first-seen time when the publish date
/// is unknown, and says so in the reason.
fn immature(
    facts: &Facts,
    target: &Version,
    params: &ImmatureParams,
    include_unsound: bool,
) -> Option<Reason> {
    let fact = facts.versions.iter().find(|fact| fact.version == *target)?;
    let (date, used_fallback_date) = match fact.published_at {
        Some(published) => (published, false),
        None => (fact.first_seen_at, true),
    };
    let min_age = TimeDelta::try_days(params.min_age_days).unwrap_or(TimeDelta::MAX);
    if facts.now - date >= min_age {
        return None;
    }
    if params.relax_cve && cve_relaxes(facts, target, params.relax_min_cvss, include_unsound) {
        return None;
    }
    Some(Reason {
        used_fallback_date,
        ..plain_reason(
            RuleId::Immature,
            format!(
                "{} {target} was published less than {} days ago",
                facts.crate_name, params.min_age_days
            ),
        )
    })
}

/// True when `target` is the first cached version that fixes a vulnerability
/// (see [`counts_as_vulnerability`]) which also affects another cached version,
/// and that advisory reaches `min_cvss` when a minimum is set. A later fixing
/// release is not relaxed: an earlier cached version already fixes the advisory.
fn cve_relaxes(
    facts: &Facts,
    target: &Version,
    min_cvss: Option<f32>,
    include_unsound: bool,
) -> bool {
    facts.advisories.iter().any(|advisory| {
        counts_as_vulnerability(advisory, include_unsound)
            && advisory.fixes(target)
            && min_cvss.is_none_or(|min| advisory.cvss_score.is_some_and(|score| score >= min))
            && facts
                .versions
                .iter()
                .any(|other| other.version != *target && advisory.affects(&other.version))
            && !facts
                .versions
                .iter()
                .any(|earlier| earlier.version < *target && advisory.fixes(&earlier.version))
    })
}

/// A stored-month window: `months` of 30.44 days. A window too large to
/// represent is treated as unbounded.
fn months(months: i64) -> TimeDelta {
    TimeDelta::try_seconds(months.saturating_mul(MONTH_SECONDS)).unwrap_or(TimeDelta::MAX)
}

fn advisory_reason(rule: RuleId, advisory: &Advisory, message: String) -> Reason {
    Reason {
        rule,
        message,
        advisory_id: Some(advisory.id.clone()),
        url: advisory.url.clone(),
        used_fallback_date: false,
    }
}

fn plain_reason(rule: RuleId, message: String) -> Reason {
    Reason {
        rule,
        message,
        advisory_id: None,
        url: None,
        used_fallback_date: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::curation::advisory::parse_advisory;
    use chrono::{TimeDelta, TimeZone};
    use serde_json::{Value, json};

    const ADVISORY_ID: &str = "RUSTSEC-2026-0001";

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 16, 0, 0, 0).unwrap()
    }

    fn days_ago(days: i64) -> DateTime<Utc> {
        now() - TimeDelta::days(days)
    }

    fn v(num: &str) -> Version {
        Version::parse(num).unwrap()
    }

    /// A stable, non-yanked version published `days_old` days ago.
    fn release(num: &str, days_old: i64) -> VersionFact {
        VersionFact {
            version: v(num),
            yanked: false,
            published_at: Some(days_ago(days_old)),
            first_seen_at: days_ago(days_old),
        }
    }

    /// Builds a `RustSec` advisory for `serde_yaml` by parsing a real fixture.
    /// `informational` is `None` for a vulnerability; `extra` adds `[advisory]`
    /// keys and `versions` is the body of the `[versions]` table.
    fn advisory(informational: Option<&str>, extra: &str, versions: &str) -> Advisory {
        let kind = informational.map_or_else(String::new, |k| format!("informational = \"{k}\"\n"));
        let front = format!(
            "[advisory]\nid = \"{ADVISORY_ID}\"\npackage = \"serde_yaml\"\n\
             date = \"2026-01-01\"\n{kind}{extra}\n[versions]\n{versions}\n"
        );
        parse_advisory(&format!(
            "```toml\n{front}```\n\n# Advisory title\n\nBody.\n"
        ))
        .expect("fixture advisory parses")
    }

    fn facts(versions: Vec<VersionFact>, advisories: Vec<Advisory>) -> Facts {
        Facts {
            crate_name: "serde_yaml".into(),
            versions,
            advisories,
            now: now(),
        }
    }

    fn rule(rule: RuleId) -> RuleConfig {
        RuleConfig {
            rule,
            enabled: true,
            mode: Mode::Enforce,
            params: Value::Null,
        }
    }

    fn rule_with(rule: RuleId, params: Value) -> RuleConfig {
        RuleConfig {
            params,
            ..self::rule(rule)
        }
    }

    /// Evaluates one rule against `target` and returns whatever fires.
    fn fires(facts: &Facts, target: &str, config: RuleConfig) -> Vec<(RuleId, Mode, Reason)> {
        evaluate_rules(facts, &v(target), &[config])
    }

    #[test]
    fn vulnerable_blocks_affected_version_only() {
        let advisories = vec![advisory(None, "", "patched = [\">=0.9.4\"]")];
        let facts = facts(
            vec![release("0.9.3", 400), release("0.9.4", 400)],
            advisories,
        );

        let hits = fires(&facts, "0.9.3", rule(RuleId::Vulnerable));
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, RuleId::Vulnerable);
        assert_eq!(hits[0].2.advisory_id.as_deref(), Some(ADVISORY_ID));

        assert_eq!(fires(&facts, "0.9.4", rule(RuleId::Vulnerable)).len(), 0);
    }

    #[test]
    fn vulnerable_ignores_unsound_by_default() {
        let advisories = vec![advisory(Some("unsound"), "", "")];
        let facts = facts(vec![release("0.9.3", 400)], advisories);

        assert_eq!(fires(&facts, "0.9.3", rule(RuleId::Vulnerable)).len(), 0);
    }

    #[test]
    fn vulnerable_includes_unsound_when_param_set() {
        let advisories = vec![advisory(Some("unsound"), "", "")];
        let facts = facts(vec![release("0.9.3", 400)], advisories);
        let config = rule_with(RuleId::Vulnerable, json!({"include_unsound": true}));

        assert_eq!(fires(&facts, "0.9.3", config).len(), 1);
    }

    #[test]
    fn withdrawn_does_not_fire() {
        let advisories = vec![advisory(None, "withdrawn = \"2026-02-01\"", "")];
        let facts = facts(vec![release("0.9.3", 400)], advisories);

        assert_eq!(fires(&facts, "0.9.3", rule(RuleId::Vulnerable)).len(), 0);
    }

    #[test]
    fn unmaintained_fires_on_unmaintained_advisory() {
        let advisories = vec![advisory(Some("unmaintained"), "", "")];
        let facts = facts(vec![release("0.9.34", 400)], advisories);

        let hits = fires(&facts, "0.9.34", rule(RuleId::Unmaintained));
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, RuleId::Unmaintained);
        assert_eq!(hits[0].2.advisory_id.as_deref(), Some(ADVISORY_ID));
    }

    #[test]
    fn stale_fires_only_for_latest_stable_version_older_than_18_months() {
        let facts = facts(vec![release("1.0.0", 700), release("1.1.0", 600)], vec![]);

        assert_eq!(fires(&facts, "1.1.0", rule(RuleId::Stale)).len(), 1);
        assert_eq!(fires(&facts, "1.0.0", rule(RuleId::Stale)).len(), 0);
    }

    #[test]
    fn stale_does_not_fire_for_older_versions_of_active_crate() {
        let facts = facts(vec![release("1.0.0", 700), release("1.1.0", 10)], vec![]);

        assert_eq!(fires(&facts, "1.0.0", rule(RuleId::Stale)).len(), 0);
    }

    #[test]
    fn stale_ignores_prerelease_as_latest() {
        let facts = facts(
            vec![release("1.0.0", 700), release("2.0.0-rc.1", 1)],
            vec![],
        );

        assert_eq!(fires(&facts, "1.0.0", rule(RuleId::Stale)).len(), 1);
    }

    #[test]
    fn stale_ignores_yanked_latest() {
        let yanked_latest = VersionFact {
            yanked: true,
            ..release("1.1.0", 700)
        };
        let facts = facts(vec![release("1.0.0", 700), yanked_latest], vec![]);

        assert_eq!(fires(&facts, "1.0.0", rule(RuleId::Stale)).len(), 1);
    }

    #[test]
    fn stale_does_not_fire_with_unknown_date() {
        let unknown = VersionFact {
            published_at: None,
            ..release("1.0.0", 700)
        };
        let facts = facts(vec![unknown], vec![]);

        assert_eq!(fires(&facts, "1.0.0", rule(RuleId::Stale)).len(), 0);
    }

    #[test]
    fn single_version_fires_for_one_version_crate_even_if_yanked() {
        let yanked = VersionFact {
            yanked: true,
            ..release("1.0.0", 400)
        };
        let facts = facts(vec![yanked], vec![]);

        let hits = fires(&facts, "1.0.0", rule(RuleId::SingleVersion));
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, RuleId::SingleVersion);
    }

    #[test]
    fn immature_fires_within_two_days() {
        let facts = facts(vec![release("1.0.0", 1)], vec![]);

        let hits = fires(&facts, "1.0.0", rule(RuleId::Immature));
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, RuleId::Immature);
    }

    #[test]
    fn immature_uses_first_seen_when_date_unknown_and_flags_fallback() {
        let unknown = VersionFact {
            published_at: None,
            first_seen_at: days_ago(1),
            ..release("1.0.0", 400)
        };
        let facts = facts(vec![unknown], vec![]);

        let hits = fires(&facts, "1.0.0", rule(RuleId::Immature));
        assert_eq!(hits.len(), 1);
        assert!(hits[0].2.used_fallback_date);
    }

    #[test]
    fn immature_not_fired_after_two_days() {
        let facts = facts(vec![release("1.0.0", 3)], vec![]);

        assert_eq!(fires(&facts, "1.0.0", rule(RuleId::Immature)).len(), 0);
    }

    /// A vulnerability that is fixed in 1.0.1 and affects the cached 1.0.0.
    fn fixed_in_1_0_1(extra: &str) -> Vec<Advisory> {
        vec![advisory(None, extra, "patched = [\">=1.0.1\"]")]
    }

    #[test]
    fn cve_relaxation_lifts_immature_when_new_version_fixes_cached_vulnerable_version() {
        let facts = facts(
            vec![release("1.0.0", 100), release("1.0.1", 1)],
            fixed_in_1_0_1(""),
        );

        assert_eq!(fires(&facts, "1.0.1", rule(RuleId::Immature)).len(), 0);
    }

    #[test]
    fn cve_relaxation_respects_min_cvss() {
        // CVSS 3.1 AV:N/AC:L/PR:N/UI:N/S:U/C:H/I:H/A:H scores 9.8.
        let cvss = "cvss = \"CVSS:3.1/AV:N/AC:L/PR:N/UI:N/S:U/C:H/I:H/A:H\"";
        let facts = facts(
            vec![release("1.0.0", 100), release("1.0.1", 1)],
            fixed_in_1_0_1(cvss),
        );

        let relaxed = rule_with(RuleId::Immature, json!({"relax_min_cvss": 9.0}));
        assert_eq!(fires(&facts, "1.0.1", relaxed).len(), 0);

        let too_high = rule_with(RuleId::Immature, json!({"relax_min_cvss": 9.9}));
        assert_eq!(fires(&facts, "1.0.1", too_high).len(), 1);
    }

    #[test]
    fn cve_relaxation_off_when_param_false() {
        let facts = facts(
            vec![release("1.0.0", 100), release("1.0.1", 1)],
            fixed_in_1_0_1(""),
        );
        let config = rule_with(RuleId::Immature, json!({"relax_cve": false}));

        assert_eq!(fires(&facts, "1.0.1", config).len(), 1);
    }

    #[test]
    fn relaxation_does_not_apply_without_a_cached_affected_version() {
        // 1.0.0 is not cached, so nothing that 1.0.1 fixes is in the cache.
        let facts = facts(vec![release("1.0.1", 1)], fixed_in_1_0_1(""));

        assert_eq!(fires(&facts, "1.0.1", rule(RuleId::Immature)).len(), 1);
    }

    #[test]
    fn disabled_rule_never_fires() {
        let advisories = vec![advisory(None, "", "patched = [\">=0.9.4\"]")];
        let facts = facts(vec![release("0.9.3", 400)], advisories);
        let disabled = RuleConfig {
            enabled: false,
            ..rule(RuleId::Vulnerable)
        };

        assert_eq!(fires(&facts, "0.9.3", disabled).len(), 0);
    }

    #[test]
    fn reports_the_rule_mode() {
        let facts = facts(vec![release("1.0.0", 1)], vec![]);
        let dry_run = RuleConfig {
            mode: Mode::DryRun,
            ..rule(RuleId::Immature)
        };

        let hits = fires(&facts, "1.0.0", dry_run);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].1, Mode::DryRun);
    }

    #[test]
    fn empty_params_decode_to_defaults() {
        // Null and {} both mean "use the defaults": a 1-day-old version is
        // still immature under the default two-day window.
        let facts = facts(vec![release("1.0.0", 1)], vec![]);
        let empty = rule_with(RuleId::Immature, json!({}));

        assert_eq!(fires(&facts, "1.0.0", empty).len(), 1);
    }

    /// How many times `immature` fires for `target` under `configs`.
    fn immature_hits(facts: &Facts, target: &str, configs: &[RuleConfig]) -> usize {
        evaluate_rules(facts, &v(target), configs)
            .iter()
            .filter(|(rule, _, _)| *rule == RuleId::Immature)
            .count()
    }

    /// Versions 1.0.0 (cached and old) and 1.0.1 (young), with `advisory`
    /// fixed in 1.0.1 and affecting 1.0.0.
    fn young_fix_over_old_release(advisory: Advisory) -> Facts {
        facts(
            vec![release("1.0.0", 100), release("1.0.1", 1)],
            vec![advisory],
        )
    }

    #[test]
    fn unsound_advisory_does_not_relax_immature() {
        let facts =
            young_fix_over_old_release(advisory(Some("unsound"), "", "patched = [\">=1.0.1\"]"));

        assert_eq!(immature_hits(&facts, "1.0.1", &[rule(RuleId::Immature)]), 1);
    }

    #[test]
    fn notice_advisory_does_not_relax_immature() {
        let facts =
            young_fix_over_old_release(advisory(Some("notice"), "", "patched = [\">=1.0.1\"]"));

        assert_eq!(immature_hits(&facts, "1.0.1", &[rule(RuleId::Immature)]), 1);
    }

    #[test]
    fn unmaintained_advisory_does_not_relax_immature() {
        let facts = young_fix_over_old_release(advisory(
            Some("unmaintained"),
            "",
            "patched = [\">=1.0.1\"]",
        ));

        assert_eq!(immature_hits(&facts, "1.0.1", &[rule(RuleId::Immature)]), 1);
    }

    #[test]
    fn unsound_advisory_relaxes_immature_when_vulnerable_includes_unsound() {
        let facts =
            young_fix_over_old_release(advisory(Some("unsound"), "", "patched = [\">=1.0.1\"]"));
        let vulnerable = rule_with(RuleId::Vulnerable, json!({"include_unsound": true}));

        assert_eq!(
            immature_hits(&facts, "1.0.1", &[vulnerable, rule(RuleId::Immature)]),
            0
        );
    }

    #[test]
    fn unsound_advisory_does_not_relax_when_vulnerable_rule_is_disabled() {
        let facts =
            young_fix_over_old_release(advisory(Some("unsound"), "", "patched = [\">=1.0.1\"]"));
        let disabled = RuleConfig {
            enabled: false,
            ..rule_with(RuleId::Vulnerable, json!({"include_unsound": true}))
        };

        assert_eq!(
            immature_hits(&facts, "1.0.1", &[disabled, rule(RuleId::Immature)]),
            1
        );
    }

    #[test]
    fn first_fixing_release_is_relaxed() {
        let facts = facts(
            vec![release("1.0.0", 100), release("1.0.1", 1)],
            fixed_in_1_0_1(""),
        );

        assert_eq!(immature_hits(&facts, "1.0.1", &[rule(RuleId::Immature)]), 0);
    }

    #[test]
    fn second_fixing_release_is_not_relaxed() {
        // 1.0.1 already fixes the advisory and is cached, so 1.0.2 is an ordinary
        // young release again.
        let facts = facts(
            vec![
                release("1.0.0", 100),
                release("1.0.1", 1),
                release("1.0.2", 1),
            ],
            fixed_in_1_0_1(""),
        );

        assert_eq!(immature_hits(&facts, "1.0.1", &[rule(RuleId::Immature)]), 0);
        assert_eq!(immature_hits(&facts, "1.0.2", &[rule(RuleId::Immature)]), 1);
    }
}
