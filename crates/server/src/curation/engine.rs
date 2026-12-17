//! The policy engine: loads the facts for a crate, runs the rules, applies
//! waivers and dry-run mode, and records decisions.

use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, Utc};
use semver::Version;
use serde_json::json;
use sqlx::{FromRow, Postgres, Transaction};

use super::{
    Mode, Reason, RuleId, Verdict,
    advisory::{Advisory, AdvisoryKind, normalize_crate_name},
    rules::{self, Facts, VersionFact},
    settings,
    waivers::{self, Waiver},
};
use crate::{audit, repos::model::RepoRow, state::AppState};

/// One cached version as stored, with its effective yank state.
#[derive(Debug, FromRow)]
struct VersionRow {
    version: String,
    version_key: String,
    yanked: bool,
    published_at: Option<DateTime<Utc>>,
    first_seen_at: DateTime<Utc>,
    crate_name: String,
    crate_name_lower: String,
}

/// One advisory as stored.
#[derive(Debug, FromRow)]
struct AdvisoryRow {
    id: String,
    crate_name_lower: String,
    normalized_name: String,
    kind: String,
    aliases: Vec<String>,
    title: String,
    description: String,
    date: String,
    withdrawn: bool,
    cvss: Option<String>,
    cvss_score: Option<f32>,
    patched: Vec<String>,
    unaffected: Vec<String>,
    url: Option<String>,
}

/// One verdict per cached version of `name_lower` in `repo`, keyed by the
/// version string. Loads the rule settings, the crate's versions, its
/// advisories and its active waivers once, then evaluates every version.
///
/// # Errors
///
/// Returns an error if a query fails, a stored rule has malformed parameters,
/// or a stored version or advisory is malformed. Never allows by default.
pub async fn evaluate_crate(
    state: &AppState,
    repo: &RepoRow,
    name_lower: &str,
) -> Result<Vec<(String, Verdict)>> {
    let now = state.clock.now();
    let configs = settings::load_all(&state.pool).await?;
    for config in &configs {
        settings::validate_params(config.rule, &config.params)?;
    }

    let normalized = normalize_crate_name(name_lower);
    let rows: Vec<VersionRow> = sqlx::query_as(
        "SELECT cv.version, cv.version_key, \
                COALESCE(cv.yank_override, cv.upstream_yanked) AS yanked, \
                cv.published_at, cv.first_seen_at, c.name AS crate_name, \
                c.name_lower AS crate_name_lower \
         FROM crate_versions cv JOIN crates c ON c.id = cv.crate_id \
         WHERE c.repo_id = $1 AND c.normalized_name = $2 \
         ORDER BY cv.id",
    )
    .bind(repo.id)
    .bind(&normalized)
    .fetch_all(&state.pool)
    .await?;
    // Waivers and the audit log use the spelling the crate was stored under,
    // not the spelling of this request.
    let Some((crate_name, crate_name_lower)) = rows
        .first()
        .map(|row| (row.crate_name.clone(), row.crate_name_lower.clone()))
    else {
        return Ok(Vec::new());
    };

    let advisory_rows: Vec<AdvisoryRow> = sqlx::query_as(
        "SELECT id, crate_name_lower, normalized_name, kind, aliases, title, description, date, \
                withdrawn, cvss, cvss_score, patched, unaffected, url \
         FROM advisories WHERE normalized_name = $1 ORDER BY id",
    )
    .bind(&normalized)
    .fetch_all(&state.pool)
    .await?;
    let advisories = advisory_rows
        .into_iter()
        .map(advisory_from_row)
        .collect::<Result<Vec<_>>>()?;

    let versions = rows
        .iter()
        .map(|row| {
            Ok(VersionFact {
                version: parse_version(&row.version_key)?,
                yanked: row.yanked,
                published_at: row.published_at,
                first_seen_at: row.first_seen_at,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let facts = Facts {
        crate_name,
        versions,
        advisories,
        now,
    };
    let active = waivers::active_for(&state.pool, repo.id, &crate_name_lower, now).await?;

    Ok(rows
        .iter()
        .zip(&facts.versions)
        .map(|(row, fact)| {
            let fired = rules::evaluate_rules(&facts, &fact.version, &configs);
            (row.version.clone(), judge(fired, &active, &fact.version))
        })
        .collect())
}

/// The verdict for one cached version, or `None` when the version is unknown.
///
/// # Errors
///
/// Returns an error if evaluation fails. See [`evaluate_crate`].
pub async fn evaluate(
    state: &AppState,
    repo: &RepoRow,
    name_lower: &str,
    version: &str,
) -> Result<Option<Verdict>> {
    let verdicts = evaluate_crate(state, repo, name_lower).await?;
    Ok(verdicts
        .into_iter()
        .find(|(known, _)| known.as_str() == version)
        .map(|(_, verdict)| verdict))
}

/// Stores the latest decision per version and rule, and writes one audit row
/// per version whose blocked state changed since the stored decision.
///
/// # Errors
///
/// Returns an error if the decision log cannot be read or written. Nothing is
/// written when any step fails.
pub async fn record_changes(
    state: &AppState,
    repo: &RepoRow,
    name_lower: &str,
    verdicts: &[(String, Verdict)],
) -> Result<()> {
    if verdicts.is_empty() {
        return Ok(());
    }
    let normalized = normalize_crate_name(name_lower);
    let modes: HashMap<RuleId, Mode> = settings::load_all(&state.pool)
        .await?
        .into_iter()
        .map(|config| (config.rule, config.mode))
        .collect();

    let mut tx = state.pool.begin().await?;
    // Locking the crate's version rows serialises concurrent writers, so the
    // blocked-state check below cannot race another request into a duplicate audit row.
    let version_rows: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT cv.id, cv.version, c.name_lower FROM crate_versions cv \
         JOIN crates c ON c.id = cv.crate_id \
         WHERE c.repo_id = $1 AND c.normalized_name = $2 \
         ORDER BY cv.id FOR UPDATE OF cv",
    )
    .bind(repo.id)
    .bind(&normalized)
    .fetch_all(&mut *tx)
    .await?;
    // One crate owns all of these rows, so its stored spelling is shared.
    let stored_name = version_rows
        .first()
        .map_or_else(|| name_lower.to_owned(), |(_, _, stored)| stored.clone());
    let version_ids: HashMap<String, i64> = version_rows
        .into_iter()
        .map(|(id, version, _)| (version, id))
        .collect();
    let targets: Vec<i64> = verdicts
        .iter()
        .filter_map(|(version, _)| version_ids.get(version).copied())
        .collect();

    let was_blocked: HashSet<i64> = sqlx::query_scalar::<_, i64>(
        "SELECT DISTINCT version_id FROM policy_decisions \
         WHERE version_id = ANY($1) AND outcome = 'blocked'",
    )
    .bind(&targets)
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .collect();

    let mut decisions: BTreeMap<(i64, &'static str), (&'static str, &'static str)> =
        BTreeMap::new();
    for (version, verdict) in verdicts {
        let Some(&version_id) = version_ids.get(version) else {
            continue;
        };
        let blocked_now = verdict.is_blocked();
        if was_blocked.contains(&version_id) != blocked_now {
            let action = if blocked_now {
                "curation.block"
            } else {
                "curation.unblock"
            };
            let blocked_rules: Vec<&str> = verdict
                .blocked
                .iter()
                .map(|reason| reason.rule.as_str())
                .collect();
            audit::record(
                &mut *tx,
                "curator",
                action,
                &format!("{stored_name}@{version}"),
                json!({ "repo": repo.name, "blocked_rules": blocked_rules }),
            )
            .await?;
        }
        collect_decisions(&mut decisions, version_id, verdict, &modes)?;
    }

    write_decisions(&mut tx, &targets, &decisions).await?;
    tx.commit().await?;
    Ok(())
}

/// Adds one row per reason of `verdict` to `decisions`, keyed by version and rule.
fn collect_decisions(
    decisions: &mut BTreeMap<(i64, &'static str), (&'static str, &'static str)>,
    version_id: i64,
    verdict: &Verdict,
    modes: &HashMap<RuleId, Mode>,
) -> Result<()> {
    for reason in &verdict.blocked {
        decisions.insert(
            (version_id, reason.rule.as_str()),
            ("blocked", Mode::Enforce.as_str()),
        );
    }
    for reason in &verdict.dry_run {
        decisions.insert(
            (version_id, reason.rule.as_str()),
            ("dry_run", Mode::DryRun.as_str()),
        );
    }
    for reason in &verdict.waived {
        let mode = modes
            .get(&reason.rule)
            .copied()
            .ok_or_else(|| anyhow!("no stored mode for policy rule {}", reason.rule.as_str()))?;
        decisions.insert(
            (version_id, reason.rule.as_str()),
            ("waived", mode.as_str()),
        );
    }
    Ok(())
}

/// Replaces the stored decisions of `version_ids` with `decisions`. Rows for
/// rules that no longer fire are removed. Unchanged rows are not rewritten.
async fn write_decisions(
    tx: &mut Transaction<'_, Postgres>,
    version_ids: &[i64],
    decisions: &BTreeMap<(i64, &'static str), (&'static str, &'static str)>,
) -> Result<()> {
    let mut ids = Vec::with_capacity(decisions.len());
    let mut rule_names = Vec::with_capacity(decisions.len());
    let mut outcomes = Vec::with_capacity(decisions.len());
    let mut modes = Vec::with_capacity(decisions.len());
    for ((version_id, rule), (outcome, mode)) in decisions {
        ids.push(*version_id);
        rule_names.push((*rule).to_owned());
        outcomes.push((*outcome).to_owned());
        modes.push((*mode).to_owned());
    }

    sqlx::query(
        "DELETE FROM policy_decisions pd WHERE pd.version_id = ANY($1) \
         AND NOT EXISTS (SELECT 1 FROM unnest($2::bigint[], $3::text[]) AS keep(version_id, rule) \
                         WHERE keep.version_id = pd.version_id AND keep.rule = pd.rule)",
    )
    .bind(version_ids)
    .bind(&ids)
    .bind(&rule_names)
    .execute(&mut **tx)
    .await?;

    if !ids.is_empty() {
        sqlx::query(
            "INSERT INTO policy_decisions (version_id, rule, outcome, mode) \
             SELECT * FROM unnest($1::bigint[], $2::text[], $3::text[], $4::text[]) \
             ON CONFLICT (version_id, rule) DO UPDATE \
             SET outcome = EXCLUDED.outcome, mode = EXCLUDED.mode, at = now() \
             WHERE policy_decisions.outcome IS DISTINCT FROM EXCLUDED.outcome \
                OR policy_decisions.mode IS DISTINCT FROM EXCLUDED.mode",
        )
        .bind(&ids)
        .bind(&rule_names)
        .bind(&outcomes)
        .bind(&modes)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

/// Sorts the rules that fired for one version into blocked, dry-run and
/// waived. A waiver that covers a firing rule moves it to `waived`, whatever
/// the rule's mode.
fn judge(fired: Vec<(RuleId, Mode, Reason)>, waivers: &[Waiver], version: &Version) -> Verdict {
    let mut verdict = Verdict::default();
    for (rule, mode, reason) in fired {
        if waivers.iter().any(|waiver| waiver.covers(rule, version)) {
            verdict.waived.push(reason);
        } else {
            match mode {
                Mode::Enforce => verdict.blocked.push(reason),
                Mode::DryRun => verdict.dry_run.push(reason),
            }
        }
    }
    verdict
}

fn parse_version(version_key: &str) -> Result<Version> {
    Version::parse(version_key)
        .with_context(|| format!("stored version {version_key:?} is not semver"))
}

fn advisory_from_row(row: AdvisoryRow) -> Result<Advisory> {
    Ok(Advisory {
        id: row.id,
        crate_name_lower: row.crate_name_lower,
        normalized_name: row.normalized_name,
        kind: parse_kind(&row.kind)?,
        aliases: row.aliases,
        title: row.title,
        description: row.description,
        date: row.date,
        withdrawn: row.withdrawn,
        cvss: row.cvss,
        cvss_score: row.cvss_score,
        patched: row.patched,
        unaffected: row.unaffected,
        url: row.url,
    })
}

fn parse_kind(kind: &str) -> Result<AdvisoryKind> {
    match kind {
        "vulnerability" => Ok(AdvisoryKind::Vulnerability),
        "unmaintained" => Ok(AdvisoryKind::Unmaintained),
        "unsound" => Ok(AdvisoryKind::Unsound),
        "notice" => Ok(AdvisoryKind::Notice),
        other => bail!("unknown advisory kind {other:?} in advisories"),
    }
}
