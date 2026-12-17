//! `RustSec` advisories: parsing the advisory files and matching versions.
//!
//! An advisory file is Markdown. Its first fenced `toml` block holds the
//! `[advisory]` and `[versions]` tables. The text after that block is the
//! description, and the first `#` heading in it is the title.

use std::str::FromStr;

use anyhow::{Context, Result, anyhow, bail};
use cvss::Cvss;
use semver::{Version, VersionReq};
use serde::Deserialize;
use serde::de::IgnoredAny;

/// What kind of problem an advisory reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdvisoryKind {
    Vulnerability,
    Unmaintained,
    Unsound,
    Notice,
}

/// One parsed `RustSec` advisory.
#[derive(Debug, Clone, PartialEq)]
pub struct Advisory {
    pub id: String,
    /// The package name lowercased, as published.
    pub crate_name_lower: String,
    /// The package name as the index keys it. See [`normalize_crate_name`].
    pub normalized_name: String,
    pub kind: AdvisoryKind,
    pub aliases: Vec<String>,
    pub title: String,
    pub description: String,
    pub date: String,
    /// True when the file has a `withdrawn` key. A withdrawn advisory never affects a version.
    pub withdrawn: bool,
    /// The CVSS vector exactly as the file gives it.
    pub cvss: Option<String>,
    /// The base score of `cvss`. `None` when the vector is absent or does not parse.
    pub cvss_score: Option<f32>,
    /// Requirements for versions that fix the problem.
    pub patched: Vec<String>,
    /// Requirements for versions that were never affected.
    pub unaffected: Vec<String>,
    pub url: Option<String>,
}

impl Advisory {
    /// Whether `version` is affected. False when the advisory is withdrawn, or
    /// when a patched or unaffected requirement covers the version.
    #[must_use]
    pub fn affects(&self, version: &Version) -> bool {
        if self.withdrawn {
            return false;
        }
        !(self.fixes(version) || any_matches(&self.unaffected, version, &self.id))
    }

    /// Whether `version` fixes the problem: it satisfies a patched requirement.
    #[must_use]
    pub fn fixes(&self, version: &Version) -> bool {
        any_matches(&self.patched, version, &self.id)
    }
}

/// The front matter of an advisory file, as `RustSec` writes it.
#[derive(Deserialize)]
struct FrontMatter {
    advisory: RawAdvisory,
    #[serde(default)]
    versions: RawVersions,
}

#[derive(Deserialize)]
struct RawAdvisory {
    id: String,
    package: String,
    date: String,
    #[serde(default)]
    aliases: Vec<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    informational: Option<String>,
    #[serde(default)]
    cvss: Option<String>,
    /// Presence means withdrawn. The value (a date) is not needed.
    #[serde(default)]
    withdrawn: Option<IgnoredAny>,
}

#[derive(Default, Deserialize)]
struct RawVersions {
    #[serde(default)]
    patched: Vec<String>,
    #[serde(default)]
    unaffected: Vec<String>,
}

/// Parses one `RustSec` advisory file.
///
/// # Errors
///
/// Returns an error when the file has no `toml` block, when the block is not
/// valid advisory front matter, or when `informational` has an unknown value.
pub fn parse_advisory(text: &str) -> Result<Advisory> {
    let (front, rest) = split_front_matter(text)?;
    let front: FrontMatter = toml::from_str(front).context("invalid advisory front matter")?;
    let raw = front.advisory;
    let kind = match raw.informational.as_deref() {
        None => AdvisoryKind::Vulnerability,
        Some("unmaintained") => AdvisoryKind::Unmaintained,
        Some("unsound") => AdvisoryKind::Unsound,
        Some("notice") => AdvisoryKind::Notice,
        Some(other) => bail!("unknown informational value {other:?} in {}", raw.id),
    };
    let (title, description) = split_title(rest);
    let cvss_score = raw.cvss.as_deref().and_then(cvss_base_score);
    Ok(Advisory {
        normalized_name: normalize_crate_name(&raw.package),
        crate_name_lower: raw.package.to_lowercase(),
        id: raw.id,
        kind,
        aliases: raw.aliases,
        title,
        description,
        date: raw.date,
        withdrawn: raw.withdrawn.is_some(),
        cvss: raw.cvss,
        cvss_score,
        patched: front.versions.patched,
        unaffected: front.versions.unaffected,
        url: raw.url,
    })
}

/// The name as the crates table stores it in `normalized_name`: lowercase, with
/// `-` replaced by `_`. This must equal
/// [`curator_core::name::CrateName::normalized`]. It delegates to
/// [`curator_core::name::normalize`], the one place the rule lives.
#[must_use]
pub fn normalize_crate_name(name: &str) -> String {
    curator_core::name::normalize(name)
}

/// Splits the first fenced `toml` block from the rest of the file.
fn split_front_matter(text: &str) -> Result<(&str, &str)> {
    const OPEN: &str = "```toml\n";
    const CLOSE: &str = "\n```";
    let open = text
        .find(OPEN)
        .ok_or_else(|| anyhow!("advisory has no ```toml front matter block"))?;
    let body_start = open + OPEN.len();
    let close = text[body_start..]
        .find(CLOSE)
        .ok_or_else(|| anyhow!("advisory front matter block is not closed"))?;
    let front = &text[body_start..body_start + close];
    let rest = &text[body_start + close + CLOSE.len()..];
    Ok((front, rest))
}

/// The first `# ` heading is the title. Every other line is description.
fn split_title(rest: &str) -> (String, String) {
    let mut title = String::new();
    let mut description = Vec::new();
    for line in rest.lines() {
        match line.strip_prefix("# ") {
            Some(heading) if title.is_empty() => heading.trim().clone_into(&mut title),
            _ => description.push(line),
        }
    }
    (title, description.join("\n").trim().to_owned())
}

/// The base score of a CVSS vector, or `None` when it does not parse.
#[allow(
    clippy::cast_possible_truncation,
    reason = "CVSS base scores are between 0.0 and 10.0, so narrowing to f32 is exact enough"
)]
fn cvss_base_score(vector: &str) -> Option<f32> {
    let parsed = Cvss::from_str(vector).ok()?;
    Some(parsed.score() as f32)
}

/// Whether any requirement matches. A requirement that does not parse is
/// logged and treated as not matching.
fn any_matches(requirements: &[String], version: &Version, advisory_id: &str) -> bool {
    requirements.iter().any(|text| match VersionReq::parse(text) {
        Ok(requirement) => requirement.matches(version),
        Err(err) => {
            tracing::warn!(advisory = advisory_id, requirement = %text, error = %err, "skipping unparsable advisory version requirement");
            false
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const VULNERABILITY: &str = r#"Some intro text before the front matter is not expected.

```toml
[advisory]
id = "RUSTSEC-2024-0001"
package = "serde_yaml"
date = "2024-03-25"
url = "https://example.com/advisory"
aliases = ["CVE-2024-0001"]
cvss = "CVSS:3.1/AV:N/AC:L/PR:N/UI:N/S:U/C:H/I:H/A:H"

[versions]
patched = [">=0.9.4"]
```

# Heap overflow in serde_yaml

Long description of the problem.
"#;

    fn with_front_matter(front: &str) -> String {
        format!("```toml\n{front}\n```\n\n# A title\n\nBody text.\n")
    }

    #[test]
    fn parses_vulnerability_without_informational() {
        let advisory = parse_advisory(VULNERABILITY).unwrap();
        assert_eq!(advisory.id, "RUSTSEC-2024-0001");
        assert_eq!(advisory.kind, AdvisoryKind::Vulnerability);
        assert_eq!(advisory.crate_name_lower, "serde_yaml");
        assert_eq!(advisory.normalized_name, "serde_yaml");
        assert_eq!(advisory.date, "2024-03-25");
        assert_eq!(advisory.title, "Heap overflow in serde_yaml");
        assert_eq!(advisory.description, "Long description of the problem.");
        assert_eq!(advisory.aliases, ["CVE-2024-0001"]);
        assert_eq!(
            advisory.url.as_deref(),
            Some("https://example.com/advisory")
        );
        assert!(!advisory.withdrawn);
        assert_eq!(advisory.patched, [">=0.9.4"]);
        assert_eq!(advisory.unaffected, Vec::<String>::new());
    }

    #[test]
    fn parses_cvss_vector_and_score() {
        let advisory = parse_advisory(VULNERABILITY).unwrap();
        assert_eq!(
            advisory.cvss.as_deref(),
            Some("CVSS:3.1/AV:N/AC:L/PR:N/UI:N/S:U/C:H/I:H/A:H")
        );
        let score = advisory.cvss_score.unwrap();
        assert!((score - 9.8).abs() < 0.05, "score was {score}");
    }

    #[test]
    fn unparsable_cvss_has_no_score() {
        let text = with_front_matter(
            "[advisory]\nid = \"RUSTSEC-2024-0002\"\npackage = \"x\"\ndate = \"2024-01-01\"\ncvss = \"not a vector\"",
        );
        let advisory = parse_advisory(&text).unwrap();
        assert_eq!(advisory.cvss.as_deref(), Some("not a vector"));
        assert_eq!(advisory.cvss_score, None);
    }

    #[test]
    fn parses_unmaintained() {
        let text = with_front_matter(
            "[advisory]\nid = \"RUSTSEC-2024-0320\"\npackage = \"serde_yaml\"\ndate = \"2024-03-25\"\ninformational = \"unmaintained\"",
        );
        let advisory = parse_advisory(&text).unwrap();
        assert_eq!(advisory.kind, AdvisoryKind::Unmaintained);
    }

    #[test]
    fn parses_unsound() {
        let text = with_front_matter(
            "[advisory]\nid = \"RUSTSEC-2024-0003\"\npackage = \"x\"\ndate = \"2024-01-01\"\ninformational = \"unsound\"",
        );
        let advisory = parse_advisory(&text).unwrap();
        assert_eq!(advisory.kind, AdvisoryKind::Unsound);
    }

    #[test]
    fn parses_notice() {
        let text = with_front_matter(
            "[advisory]\nid = \"RUSTSEC-2024-0004\"\npackage = \"x\"\ndate = \"2024-01-01\"\ninformational = \"notice\"",
        );
        let advisory = parse_advisory(&text).unwrap();
        assert_eq!(advisory.kind, AdvisoryKind::Notice);
    }

    #[test]
    fn rejects_text_without_toml_block() {
        assert!(parse_advisory("# Just a heading\n\nNo front matter.\n").is_err());
    }

    #[test]
    fn withdrawn_advisory_never_affects() {
        let text = with_front_matter(
            "[advisory]\nid = \"RUSTSEC-2024-0005\"\npackage = \"x\"\ndate = \"2024-01-01\"\nwithdrawn = \"2024-02-01\"\n\n[versions]\npatched = []",
        );
        let advisory = parse_advisory(&text).unwrap();
        assert!(advisory.withdrawn);
        assert!(!advisory.affects(&semver::Version::new(0, 1, 0)));
        assert!(!advisory.affects(&semver::Version::new(9, 9, 9)));
    }

    #[test]
    fn affects_respects_patched() {
        let advisory = parse_advisory(VULNERABILITY).unwrap();
        assert!(advisory.affects(&semver::Version::new(0, 9, 3)));
        assert!(!advisory.affects(&semver::Version::new(0, 9, 4)));
    }

    #[test]
    fn affects_respects_unaffected() {
        let text = with_front_matter(
            "[advisory]\nid = \"RUSTSEC-2024-0006\"\npackage = \"x\"\ndate = \"2024-01-01\"\n\n[versions]\nunaffected = [\"<0.5.0\"]",
        );
        let advisory = parse_advisory(&text).unwrap();
        assert!(!advisory.affects(&semver::Version::new(0, 4, 9)));
        assert!(advisory.affects(&semver::Version::new(0, 5, 0)));
    }

    #[test]
    fn prerelease_below_patched_is_affected() {
        let text = with_front_matter(
            "[advisory]\nid = \"RUSTSEC-2024-0007\"\npackage = \"x\"\ndate = \"2024-01-01\"\n\n[versions]\npatched = [\">=1.0.0\"]",
        );
        let advisory = parse_advisory(&text).unwrap();
        let rc = semver::Version::parse("1.0.0-rc.1").unwrap();
        assert!(advisory.affects(&rc));
        assert!(!advisory.fixes(&rc));
    }

    #[test]
    fn unparsable_requirement_never_matches() {
        let text = with_front_matter(
            "[advisory]\nid = \"RUSTSEC-2024-0008\"\npackage = \"x\"\ndate = \"2024-01-01\"\n\n[versions]\npatched = [\"not a requirement\"]",
        );
        let advisory = parse_advisory(&text).unwrap();
        assert!(advisory.affects(&semver::Version::new(1, 0, 0)));
        assert!(!advisory.fixes(&semver::Version::new(1, 0, 0)));
    }

    #[test]
    fn name_normalization_matches_dash_and_underscore() {
        let underscored = parse_advisory(VULNERABILITY).unwrap();
        let dashed =
            parse_advisory(&VULNERABILITY.replace("serde_yaml\"", "serde-yaml\"")).unwrap();
        assert_eq!(underscored.normalized_name, dashed.normalized_name);
        assert_eq!(normalize_crate_name("Serde_YAML"), "serde_yaml");
        assert_eq!(dashed.crate_name_lower, "serde-yaml");
    }

    #[test]
    fn normalize_crate_name_equals_crate_name_normalized() {
        use curator_core::name::CrateName;
        for name in ["Serde_YAML", "serde-yaml", "serde_json", "a-b_c"] {
            let expected = CrateName::parse(name).unwrap().normalized();
            assert_eq!(normalize_crate_name(name), expected, "{name}");
        }
    }

    #[test]
    fn fixes_true_only_for_patched_versions() {
        let text = with_front_matter(
            "[advisory]\nid = \"RUSTSEC-2024-0009\"\npackage = \"x\"\ndate = \"2024-01-01\"\n\n[versions]\npatched = [\">=0.9.4\"]\nunaffected = [\"<0.5.0\"]",
        );
        let advisory = parse_advisory(&text).unwrap();
        assert!(advisory.fixes(&semver::Version::new(0, 9, 4)));
        assert!(advisory.fixes(&semver::Version::new(0, 9, 5)));
        assert!(!advisory.fixes(&semver::Version::new(0, 9, 3)));
        assert!(!advisory.fixes(&semver::Version::new(0, 4, 9)));
    }
}
