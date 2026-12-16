//! What a GitHub user may do right now. The org role is stored and re-checked
//! with GitHub on a timer: a stale role is served while a check runs in the
//! background, and a request waits only when the stored role can no longer be
//! used. The rules are in the spec's "Keeping roles current".

use std::time::Duration;

use anyhow::Result;
use chrono::{DateTime, TimeDelta, Utc};
use curator_core::scope::Scope;
use sqlx::PgConnection;
use tokio::task::JoinHandle;

use super::{
    Principal, Role,
    tokens::Verified,
    users::{self, SealedPair, UserRow},
};
use crate::{
    config::GithubConfig,
    error::AppError,
    github::{Answer, Client, OrgRole, TokenPair, crypto::Sealer},
    state::AppState,
};

/// The single-flight key of a role check, after the user id.
const ROLE_KEY: &str = "role";
/// A stored role this old is never served without a check.
const VERY_STALE: TimeDelta = TimeDelta::hours(24);
/// An access token this close to expiry is refreshed before use.
const REFRESH_MARGIN: TimeDelta = TimeDelta::seconds(300);
/// How long a request waits for a check it cannot do without.
const WAIT: Duration = Duration::from_secs(5);
/// The retry delay after GitHub could not be reached.
const RETRY_BACKOFF: TimeDelta = TimeDelta::seconds(60);
/// Longest accepted interval or grace, so that date arithmetic cannot overflow.
const TEN_YEARS_SECS: u64 = 10 * 365 * 24 * 60 * 60;
const ACTION_LOST: &str = "auth.role_lost";
const ACTION_REAUTH: &str = "auth.reauth_required";
const REAUTH_REASON: &str = "stored GitHub tokens cannot be read; sign in again";

/// What a user may do now. `ReadOnlyDuringOutage` is an owner whose elevated
/// access has lapsed because GitHub has not confirmed the role in time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectiveRole {
    Owner,
    Member,
    ReadOnlyDuringOutage,
    None,
}

impl EffectiveRole {
    /// The scopes this role grants.
    #[must_use]
    pub const fn scopes(self) -> &'static [Scope] {
        match self {
            Self::Owner => Role::Owner.allowed_scopes(),
            Self::Member | Self::ReadOnlyDuringOutage => Role::Member.allowed_scopes(),
            Self::None => &[],
        }
    }

    /// The role a principal carries, or `None` when there is no access.
    const fn role(self) -> Option<Role> {
        match self {
            Self::Owner => Some(Role::Owner),
            Self::Member | Self::ReadOnlyDuringOutage => Some(Role::Member),
            Self::None => None,
        }
    }
}

/// The access of a GitHub user now. A stale role may start a background check;
/// a role that can no longer be used waits for one (at most 5 s). When
/// `need_elevated` is false, an expired elevated grant does not block usable
/// read access behind a GitHub wait, while checks older than 24 h still wait.
///
/// # Errors
///
/// Returns `Internal` when the user row cannot be read.
pub async fn effective(
    state: &AppState,
    user_id: i64,
    need_elevated: bool,
) -> Result<EffectiveRole, AppError> {
    // Without GitHub configured no check can run, so GitHub users have no
    // access (ruling R11).
    let (Some(_), Some(cfg)) = (state.github.as_ref(), state.config.enabled_github()) else {
        return Ok(EffectiveRole::None);
    };
    let authority = cfg.authority();
    let interval = secs(cfg.role_check_interval_secs).min(VERY_STALE);
    let grace = secs(cfg.outage_grace_secs).min(VERY_STALE);
    let backoff = RETRY_BACKOFF.min(interval);
    let mut row = load(state, user_id).await?;
    let mut unconfirmed = false;
    let now = Utc::now();
    if let Some(stored) = row.as_ref()
        && stored.role != "none"
    {
        let authority_matches = stored.role_authority.as_deref() == Some(authority.as_str());
        let in_attempt_backoff = !authority_matches
            && stored.attempted_authority.as_deref() == Some(authority.as_str())
            && stored.attempted_at.is_some_and(|at| at > now - backoff);
        if (!authority_matches && !in_attempt_backoff)
            || (authority_matches && stored.role_checked_at <= now - interval)
        {
            let very_stale = stored.role_checked_at <= now - VERY_STALE;
            let elevated_lapsed =
                need_elevated && stored.role == "owner" && stored.last_ok_check_at <= now - grace;
            if !authority_matches || very_stale || elevated_lapsed {
                wait_for_check(state, user_id).await;
                row = load(state, user_id).await?;
                // Still a day old after the wait: the role cannot be confirmed.
                unconfirmed = row
                    .as_ref()
                    .is_some_and(|r| r.role_checked_at <= Utc::now() - VERY_STALE);
            } else {
                spawn_check(state, user_id);
            }
        }
    }
    Ok(classify(
        row.as_ref(),
        Utc::now(),
        grace,
        unconfirmed,
        &authority,
    ))
}

/// The principal of a GitHub session: its scopes are the user's current ones.
/// `None` when the user has no access, so the session gets a 401.
///
/// # Errors
///
/// Returns `Internal` when the user row cannot be read.
pub async fn session_principal(
    state: &AppState,
    principal: Principal,
    need_elevated: bool,
) -> Result<Option<Principal>, AppError> {
    let Some(user_id) = principal.user_id else {
        return Ok(Some(principal));
    };
    let access = effective(state, user_id, need_elevated).await?;
    Ok(access.role().map(|role| Principal {
        scopes: access.scopes().to_vec(),
        role,
        ..principal
    }))
}

/// The principal of an API token. Its scopes are capped by what the user who
/// created it may do now. Scopes are compared by implication (`admin` implies
/// `publish` and `read`), so a scope is kept only when both hold it. A token
/// with no creator keeps its scopes.
///
/// # Errors
///
/// Returns `Internal` when the creator's row cannot be read.
pub async fn token_principal(
    state: &AppState,
    verified: Verified,
    need_elevated: bool,
) -> Result<Principal, AppError> {
    let Verified {
        principal,
        created_by_user_id,
    } = verified;
    let principal = Principal {
        token_creator: created_by_user_id,
        ..principal
    };
    let Some(user_id) = created_by_user_id else {
        return Ok(principal);
    };
    // A read-only token never grants elevated access, so it need not wait for
    // an expired elevated grant.
    let need_elevated = need_elevated && Scope::satisfies(&principal.scopes, Scope::Publish);
    let creator = effective(state, user_id, need_elevated).await?;
    let scopes = [Scope::Read, Scope::Publish, Scope::Admin]
        .into_iter()
        .filter(|scope| {
            Scope::satisfies(&principal.scopes, *scope)
                && Scope::satisfies(creator.scopes(), *scope)
        })
        .collect();
    Ok(Principal {
        scopes,
        role: creator.role().unwrap_or(Role::Member),
        ..principal
    })
}

/// Runs a role check for `user_id` now, single-flight per user. Waiting callers
/// find the role fresh once the first one has finished, so they make no call.
///
/// # Errors
///
/// Returns an error if the database fails. Token-free by construction: no
/// error carries a GitHub token.
pub async fn check(state: &AppState, user_id: i64) -> Result<()> {
    state
        .role_checks
        .run((user_id, ROLE_KEY.to_owned()), round(state, user_id))
        .await
}

/// The stored user row, if any.
async fn load(state: &AppState, user_id: i64) -> Result<Option<UserRow>, AppError> {
    users::get(&state.pool, user_id)
        .await
        .map_err(AppError::Internal)
}

/// The role as stored, with the authority check and outage rule applied. An
/// unconfirmed authority or org change grants nothing; an owner is read-only
/// once elevated access has lapsed.
fn classify(
    row: Option<&UserRow>,
    now: DateTime<Utc>,
    grace: TimeDelta,
    unconfirmed: bool,
    authority: &str,
) -> EffectiveRole {
    match row {
        Some(row) if row.role_authority.as_deref() != Some(authority) => EffectiveRole::None,
        Some(row) if row.role == "owner" => {
            if unconfirmed || row.last_ok_check_at <= now - grace {
                EffectiveRole::ReadOnlyDuringOutage
            } else {
                EffectiveRole::Owner
            }
        }
        Some(row) if row.role == "member" => EffectiveRole::Member,
        _ => EffectiveRole::None,
    }
}

fn secs(value: u64) -> TimeDelta {
    let clamped = i64::try_from(value.min(TEN_YEARS_SECS)).expect("clamped to ten years");
    TimeDelta::seconds(clamped)
}

/// Starts a check on its own task. The task is not cancelled if nobody waits.
fn spawn_check(state: &AppState, user_id: i64) -> JoinHandle<()> {
    let state = state.clone();
    tokio::spawn(async move {
        if let Err(err) = check(&state, user_id).await {
            tracing::warn!(user_id, error = %err, "GitHub role check failed");
        }
    })
}

/// Waits for a check for at most [`WAIT`]. On timeout the check carries on in
/// the background and the caller uses the stored role.
async fn wait_for_check(state: &AppState, user_id: i64) {
    if tokio::time::timeout(WAIT, spawn_check(state, user_id))
        .await
        .is_err()
    {
        tracing::warn!(user_id, "GitHub role check is still running after 5 s");
    }
}

/// What one check concluded.
enum Verdict {
    Role(Role),
    /// Access is gone. `action` is the audit entry.
    Lost {
        action: &'static str,
        reason: String,
    },
    Unreachable(String),
}

fn lost(reason: String) -> Verdict {
    Verdict::Lost {
        action: ACTION_LOST,
        reason,
    }
}

fn reauth() -> Verdict {
    Verdict::Lost {
        action: ACTION_REAUTH,
        reason: REAUTH_REASON.into(),
    }
}

/// The result of a transaction that may rotate the token pair.
enum Rotation {
    /// Nothing to do: the role is fresh, or the user is gone.
    Skip,
    /// The check ended here, and its verdict is already written.
    Ended,
    /// An access token to check with. `refreshed` is true when this check
    /// rotated the pair. `auth_version` is the row's version when observed.
    Token {
        access: String,
        refreshed: bool,
        auth_version: i64,
    },
}

/// One check of a user. Each GitHub token pair is committed as soon as GitHub
/// returns it, so a later failure cannot lose the rotated refresh token. The
/// verdict is written afterwards in its own transaction, provided `auth_version`
/// has not been bumped by a newer sign-in. Single-flight keeps two rounds for
/// one user from running at once.
async fn round(state: &AppState, user_id: i64) -> Result<()> {
    let (Some(github), Some(sealer), Some(cfg)) = (
        state.github.as_ref(),
        state.sealer.as_deref(),
        state.config.enabled_github(),
    ) else {
        return Ok(());
    };
    let authority = cfg.authority();
    let interval = secs(cfg.role_check_interval_secs).min(VERY_STALE);
    let (mut access, refreshed, mut observed_version) = match rotate(
        state, github, sealer, user_id, &authority, interval, false, None,
    )
    .await?
    {
        Rotation::Token {
            access,
            refreshed,
            auth_version,
        } => (access, refreshed, auth_version),
        Rotation::Skip | Rotation::Ended => return Ok(()),
    };

    let mut answer = github.membership(&access).await;
    if matches!(answer, Answer::Unauthorized(_)) && !refreshed {
        match rotate(
            state,
            github,
            sealer,
            user_id,
            &authority,
            interval,
            true,
            Some(observed_version),
        )
        .await?
        {
            Rotation::Token {
                access: fresh,
                auth_version,
                ..
            } => {
                access = fresh;
                observed_version = auth_version;
                answer = github.membership(&access).await;
            }
            Rotation::Skip | Rotation::Ended => return Ok(()),
        }
    }
    let verdict = match answer {
        Answer::Ok(OrgRole::Owner) => Verdict::Role(Role::Owner),
        Answer::Ok(OrgRole::Member) => Verdict::Role(Role::Member),
        Answer::Lost(reason) | Answer::Unauthorized(reason) => lost(reason),
        Answer::Unreachable(reason) => Verdict::Unreachable(reason),
    };

    // Transaction B: the verdict. A newer sign-in bumps `auth_version`, so a
    // delayed check discards its superseded result instead of overwriting it.
    let mut tx = state.pool.begin().await?;
    if let Some(row) = users::get_locked(&mut tx, user_id).await? {
        if row.auth_version == observed_version {
            let authority_matches = row.role_authority.as_deref() == Some(authority.as_str());
            write_verdict(
                &mut tx,
                user_id,
                verdict,
                Utc::now(),
                interval,
                &authority,
                authority_matches,
            )
            .await?;
        } else {
            tracing::debug!(
                user_id,
                observed_version,
                current_version = row.auth_version,
                "discarding superseded role check verdict"
            );
        }
    }
    tx.commit().await?;
    Ok(())
}

/// Transaction A: under the row lock, refreshes the token pair when it is due
/// (always, when `force` is set), and commits before returning. A refusal or
/// an unreadable token ends the check here, and its verdict is written in the
/// same transaction.
#[allow(clippy::too_many_arguments)]
async fn rotate(
    state: &AppState,
    github: &Client,
    sealer: &Sealer,
    user_id: i64,
    authority: &str,
    interval: TimeDelta,
    force: bool,
    expected_version: Option<i64>,
) -> Result<Rotation> {
    let mut tx = state.pool.begin().await?;
    let Some(row) = users::get_locked(&mut tx, user_id).await? else {
        return Ok(Rotation::Skip);
    };
    if expected_version.is_some_and(|version| version != row.auth_version) {
        return Ok(Rotation::Skip);
    }
    let now = Utc::now();
    let backoff = RETRY_BACKOFF.min(interval);
    // Another round may have checked this user while this one waited.
    let authority_matches = row.role_authority.as_deref() == Some(authority);
    let in_attempt_backoff = !authority_matches
        && row.attempted_authority.as_deref() == Some(authority)
        && row.attempted_at.is_some_and(|at| at > now - backoff);
    if row.role == "none"
        || (!force && in_attempt_backoff)
        || (!force && authority_matches && row.role_checked_at > now - interval)
    {
        return Ok(Rotation::Skip);
    }
    // Changing the credential issuer (endpoints, client_id, or client_secret)
    // requires fresh sign-in without sending old tokens to the new endpoint.
    if let Some(stored_authority) = row.role_authority.as_deref()
        && !GithubConfig::same_issuer(stored_authority, authority)
    {
        write_verdict(
            &mut tx,
            user_id,
            reauth(),
            now,
            interval,
            authority,
            authority_matches,
        )
        .await?;
        tx.commit().await?;
        return Ok(Rotation::Ended);
    }
    let due = force || row.access_expires_at <= now + REFRESH_MARGIN;
    let outcome = if due {
        refresh(github, sealer, &row, &mut tx).await?
    } else {
        sealer.open(&row.access_token_enc).map_err(|_| reauth())
    };
    let access = match outcome {
        Ok(token) => token,
        Err(verdict) => {
            write_verdict(
                &mut tx,
                user_id,
                verdict,
                now,
                interval,
                authority,
                authority_matches,
            )
            .await?;
            tx.commit().await?;
            return Ok(Rotation::Ended);
        }
    };
    let auth_version = row.auth_version;
    tx.commit().await?;
    Ok(Rotation::Token {
        access,
        refreshed: due,
        auth_version,
    })
}

/// Writes a check's verdict. An unreachable GitHub only moves the next check
/// to 60 s after the failure, or to the interval if that is sooner. Unconfirmed
/// authorities track retry eligibility separately so confirmed timestamps are
/// preserved without granting access.
async fn write_verdict(
    conn: &mut PgConnection,
    user_id: i64,
    verdict: Verdict,
    now: DateTime<Utc>,
    interval: TimeDelta,
    authority: &str,
    authority_matches: bool,
) -> Result<()> {
    match verdict {
        Verdict::Role(role) => users::set_role(conn, user_id, role, authority).await?,
        Verdict::Lost { action, reason } => {
            users::lose_access_in(conn, user_id, action, &reason).await?;
        }
        Verdict::Unreachable(reason) => {
            tracing::warn!(user_id, %reason, "GitHub role check failed; will retry");
            let backoff = RETRY_BACKOFF.min(interval);
            if authority_matches {
                users::set_checked_at(conn, user_id, now - interval + backoff).await?;
            } else {
                users::set_attempted_authority(conn, user_id, authority, now).await?;
            }
        }
    }
    Ok(())
}

/// Exchanges the stored refresh token for a new pair and writes the pair to
/// `conn`. The caller commits that transaction before the next GitHub call.
/// Refresh tokens are single-use, so a pair that is not committed is lost.
/// Returns the new access token, or the verdict if the refresh failed.
async fn refresh(
    github: &Client,
    sealer: &Sealer,
    row: &UserRow,
    conn: &mut PgConnection,
) -> Result<Result<String, Verdict>> {
    let Ok(refresh_token) = sealer.open(&row.refresh_token_enc) else {
        return Ok(Err(reauth()));
    };
    Ok(match github.refresh(&refresh_token).await {
        Answer::Ok(pair) => {
            users::store_tokens(conn, row.id, &seal(sealer, &pair)).await?;
            Ok(pair.access_token)
        }
        Answer::Lost(reason) | Answer::Unauthorized(reason) => Err(lost(reason)),
        Answer::Unreachable(reason) => Err(Verdict::Unreachable(reason)),
    })
}

fn seal(sealer: &Sealer, pair: &TokenPair) -> SealedPair {
    SealedPair {
        access_token_enc: sealer.seal(&pair.access_token),
        access_expires_at: pair.access_expires_at,
        refresh_token_enc: sealer.seal(&pair.refresh_token),
        refresh_expires_at: pair.refresh_expires_at,
    }
}
