//! Waivers: exemptions from policy rules, stored against the remote repo that
//! owns the crate.

use chrono::{DateTime, Utc};
use semver::{Version, VersionReq};
use serde_json::json;
use sqlx::{FromRow, PgPool};

use super::RuleId;
use crate::audit;

/// An exemption from one rule, or from every rule, for one crate. It may be
/// limited to a version requirement, and it may expire or be revoked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waiver {
    pub id: i64,
    pub repo_id: i64,
    pub crate_name_lower: String,
    /// A semver requirement such as `<1.0.0`. `None` covers every version.
    pub version_req: Option<String>,
    /// The rule this waiver lifts. `None` lifts every rule.
    pub rule: Option<RuleId>,
    pub reason: String,
    pub created_by: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
}

impl Waiver {
    /// Whether this waiver lifts `rule` for version `v`. It does not check
    /// expiry or revocation; `active_for` filters those out.
    #[must_use]
    pub fn covers(&self, rule: RuleId, v: &Version) -> bool {
        if self.rule.is_some_and(|waived| waived != rule) {
            return false;
        }
        match &self.version_req {
            None => true,
            Some(req) => VersionReq::parse(req).is_ok_and(|req| req.matches(v)),
        }
    }
}

/// The fields a caller supplies to create a waiver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewWaiver {
    pub repo_id: i64,
    pub crate_name_lower: String,
    pub version_req: Option<String>,
    pub rule: Option<RuleId>,
    pub reason: String,
    pub expires_at: Option<DateTime<Utc>>,
}

/// Why a waiver operation failed. The admin API maps the two input errors to
/// HTTP 400 and everything else to 500.
#[derive(Debug, thiserror::Error)]
pub enum WaiverError {
    #[error("waiver reason must not be blank")]
    InvalidReason,
    #[error("invalid version requirement {0:?}")]
    InvalidVersionReq(String),
    #[error(transparent)]
    Db(#[from] sqlx::Error),
    #[error("audit log write failed: {0:#}")]
    Audit(anyhow::Error),
}

#[derive(Debug, FromRow)]
struct WaiverRow {
    id: i64,
    repo_id: i64,
    crate_name_lower: String,
    version_req: Option<String>,
    rule: Option<String>,
    reason: String,
    created_by: String,
    created_at: DateTime<Utc>,
    expires_at: Option<DateTime<Utc>>,
    revoked_at: Option<DateTime<Utc>>,
}

/// Converts a stored row. An unknown rule name is an error, never a waiver for
/// every rule: widening a waiver would silently lift more than was granted.
fn from_row(row: WaiverRow) -> Result<Waiver, sqlx::Error> {
    let rule = row
        .rule
        .map(|name| {
            RuleId::parse(&name)
                .ok_or_else(|| sqlx::Error::Decode(format!("unknown waiver rule {name:?}").into()))
        })
        .transpose()?;
    Ok(Waiver {
        id: row.id,
        repo_id: row.repo_id,
        crate_name_lower: row.crate_name_lower,
        version_req: row.version_req,
        rule,
        reason: row.reason,
        created_by: row.created_by,
        created_at: row.created_at,
        expires_at: row.expires_at,
        revoked_at: row.revoked_at,
    })
}

/// Stores a waiver and records it in the audit log, in one transaction.
///
/// A blank `reason` is rejected. A blank `version_req` means every version.
/// The crate name is stored lowercased, as `crates.name_lower` is.
///
/// # Errors
///
/// Returns `InvalidReason` for a blank reason, `InvalidVersionReq` for a
/// requirement that does not parse, and `Db` or `Audit` if storing fails.
pub async fn create(pool: &PgPool, new: NewWaiver, actor: &str) -> Result<Waiver, WaiverError> {
    let reason = new.reason.trim();
    if reason.is_empty() {
        return Err(WaiverError::InvalidReason);
    }
    let version_req = match new.version_req.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(text) => {
            VersionReq::parse(text).map_err(|_| WaiverError::InvalidVersionReq(text.to_owned()))?;
            Some(text.to_owned())
        }
    };
    let crate_name_lower = new.crate_name_lower.to_lowercase();
    let rule = new.rule.map(RuleId::as_str);

    let mut tx = pool.begin().await?;
    let row: WaiverRow = sqlx::query_as(
        "INSERT INTO policy_waivers \
         (repo_id, crate_name_lower, version_req, rule, reason, created_by, expires_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7) \
         RETURNING id, repo_id, crate_name_lower, version_req, rule, reason, created_by, \
                   created_at, expires_at, revoked_at",
    )
    .bind(new.repo_id)
    .bind(&crate_name_lower)
    .bind(&version_req)
    .bind(rule)
    .bind(reason)
    .bind(actor)
    .bind(new.expires_at)
    .fetch_one(&mut *tx)
    .await?;
    let waiver = from_row(row)?;

    audit::record(
        &mut *tx,
        actor,
        "curation.waiver.create",
        &waiver.crate_name_lower,
        json!({
            "id": waiver.id,
            "repo_id": waiver.repo_id,
            "version_req": waiver.version_req,
            "rule": waiver.rule.map(RuleId::as_str),
            "reason": waiver.reason,
            "expires_at": waiver.expires_at,
        }),
    )
    .await
    .map_err(WaiverError::Audit)?;
    tx.commit().await?;
    Ok(waiver)
}

/// Revokes a waiver and records it in the audit log. Returns `false` when no
/// active waiver has that id, in which case nothing is written.
///
/// # Errors
///
/// Returns `Db` or `Audit` if the update or the audit write fails.
pub async fn revoke(pool: &PgPool, id: i64, actor: &str) -> Result<bool, WaiverError> {
    let mut tx = pool.begin().await?;
    let revoked: Option<(String, i64)> = sqlx::query_as(
        "UPDATE policy_waivers SET revoked_at = now() \
         WHERE id = $1 AND revoked_at IS NULL \
         RETURNING crate_name_lower, repo_id",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((crate_name_lower, repo_id)) = revoked else {
        return Ok(false);
    };

    audit::record(
        &mut *tx,
        actor,
        "curation.waiver.revoke",
        &crate_name_lower,
        json!({ "id": id, "repo_id": repo_id }),
    )
    .await
    .map_err(WaiverError::Audit)?;
    tx.commit().await?;
    Ok(true)
}

/// Lists waivers, oldest first. `repo_id` limits the list to one remote repo.
/// Expired and revoked waivers are left out unless `include_inactive` is set.
///
/// # Errors
///
/// Returns `Db` if the query fails or a stored rule name is unknown.
pub async fn list(
    pool: &PgPool,
    repo_id: Option<i64>,
    include_inactive: bool,
) -> Result<Vec<Waiver>, WaiverError> {
    let rows: Vec<WaiverRow> = sqlx::query_as(
        "SELECT id, repo_id, crate_name_lower, version_req, rule, reason, created_by, \
                created_at, expires_at, revoked_at \
         FROM policy_waivers \
         WHERE ($1::bigint IS NULL OR repo_id = $1) \
           AND ($2 OR (revoked_at IS NULL AND (expires_at IS NULL OR expires_at > now()))) \
         ORDER BY id",
    )
    .bind(repo_id)
    .bind(include_inactive)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(from_row).collect::<Result<_, _>>()?)
}

/// The waivers that apply to `crate_name_lower` in `repo_id` at `now`: not
/// revoked, and not yet expired.
///
/// # Errors
///
/// Returns `Db` if the query fails or a stored rule name is unknown.
pub async fn active_for(
    pool: &PgPool,
    repo_id: i64,
    crate_name_lower: &str,
    now: DateTime<Utc>,
) -> Result<Vec<Waiver>, WaiverError> {
    let rows: Vec<WaiverRow> = sqlx::query_as(
        "SELECT id, repo_id, crate_name_lower, version_req, rule, reason, created_by, \
                created_at, expires_at, revoked_at \
         FROM policy_waivers \
         WHERE repo_id = $1 AND crate_name_lower = $2 AND revoked_at IS NULL \
           AND (expires_at IS NULL OR expires_at > $3) \
         ORDER BY id",
    )
    .bind(repo_id)
    .bind(crate_name_lower.to_lowercase())
    .bind(now)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(from_row).collect::<Result<_, _>>()?)
}

#[cfg(test)]
mod tests {
    use chrono::{TimeZone, Utc};
    use semver::Version;

    use super::*;
    use crate::curation::RuleId;

    fn waiver(rule: Option<RuleId>, version_req: Option<&str>) -> Waiver {
        Waiver {
            id: 1,
            repo_id: 1,
            crate_name_lower: "serde_yaml".into(),
            version_req: version_req.map(str::to_owned),
            rule,
            reason: "vetted by the team".into(),
            created_by: "alice".into(),
            created_at: Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).unwrap(),
            expires_at: None,
            revoked_at: None,
        }
    }

    #[test]
    fn covers_matches_rule_and_version_req() {
        let waiver = waiver(Some(RuleId::Vulnerable), Some("<1.0.0"));
        let old = Version::parse("0.9.34").expect("version");
        let new = Version::parse("1.0.0").expect("version");

        assert!(waiver.covers(RuleId::Vulnerable, &old));
        assert!(
            !waiver.covers(RuleId::Unmaintained, &old),
            "a waiver for one rule does not cover another"
        );
        assert!(
            !waiver.covers(RuleId::Vulnerable, &new),
            "a version outside the requirement is not covered"
        );
    }

    #[test]
    fn null_rule_covers_every_rule() {
        let waiver = waiver(None, None);
        let version = Version::parse("0.9.34").expect("version");
        for rule in RuleId::ALL {
            assert!(waiver.covers(rule, &version), "{rule:?} should be covered");
        }
    }
}
