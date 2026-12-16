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
    config::{default_outage_grace_secs, default_role_check_interval_secs},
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
/// a role that can no longer be used waits for one (at most 5 s).
///
/// # Errors
///
/// Returns `Internal` when the user row cannot be read.
pub async fn effective(state: &AppState, user_id: i64) -> Result<EffectiveRole, AppError> {
    let (interval, grace) = windows(state);
    let mut row = load(state, user_id).await?;
    let now = Utc::now();
    if let Some(stored) = row.as_ref()
        && state.github.is_some()
        && stored.role != "none"
        && stored.role_checked_at <= now - interval
    {
        let very_stale = stored.role_checked_at <= now - VERY_STALE;
        let elevated_lapsed = stored.role == "owner" && stored.last_ok_check_at <= now - grace;
        if very_stale || elevated_lapsed {
            wait_for_check(state, user_id).await;
            row = load(state, user_id).await?;
        } else {
            spawn_check(state, user_id);
        }
    }
    Ok(classify(row.as_ref(), Utc::now(), grace))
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
) -> Result<Option<Principal>, AppError> {
    let Some(user_id) = principal.user_id else {
        return Ok(Some(principal));
    };
    let access = effective(state, user_id).await?;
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
pub async fn token_principal(state: &AppState, verified: Verified) -> Result<Principal, AppError> {
    let Verified {
        principal,
        created_by_user_id,
    } = verified;
    let Some(user_id) = created_by_user_id else {
        return Ok(principal);
    };
    let creator = effective(state, user_id).await?;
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

/// The role as stored, with the outage rule applied: an owner whose last
/// successful check is older than `grace` is read-only.
fn classify(row: Option<&UserRow>, now: DateTime<Utc>, grace: TimeDelta) -> EffectiveRole {
    match row {
        Some(row) if row.role == "owner" => {
            if row.last_ok_check_at <= now - grace {
                EffectiveRole::ReadOnlyDuringOutage
            } else {
                EffectiveRole::Owner
            }
        }
        Some(row) if row.role == "member" => EffectiveRole::Member,
        _ => EffectiveRole::None,
    }
}

/// The check interval and the outage grace, from the GitHub config or, when
/// GitHub is not configured, from the defaults.
fn windows(state: &AppState) -> (TimeDelta, TimeDelta) {
    let (interval, grace) = match state.config.github.as_ref() {
        Some(cfg) => (cfg.role_check_interval_secs, cfg.outage_grace_secs),
        None => (
            default_role_check_interval_secs(),
            default_outage_grace_secs(),
        ),
    };
    (secs(interval), secs(grace))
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

/// One check of a user, inside its own transaction. The row lock and the
/// final write share that transaction.
async fn round(state: &AppState, user_id: i64) -> Result<()> {
    let (Some(github), Some(sealer), Some(cfg)) = (
        state.github.as_ref(),
        state.sealer.as_deref(),
        state.config.github.as_ref(),
    ) else {
        return Ok(());
    };
    let interval = secs(cfg.role_check_interval_secs);
    let mut tx = state.pool.begin().await?;
    let Some(row) = users::get_locked(&mut tx, user_id).await? else {
        return Ok(());
    };
    let now = Utc::now();
    // Another round may have checked this user while this one waited.
    if row.role == "none" || row.role_checked_at > now - interval {
        return Ok(());
    }

    match judge(github, sealer, &row, now, &mut tx).await? {
        Verdict::Role(role) => users::set_role(&mut tx, user_id, role).await?,
        Verdict::Lost { action, reason } => {
            users::lose_access_in(&mut tx, user_id, action, &reason).await?;
        }
        Verdict::Unreachable(reason) => {
            tracing::warn!(user_id, %reason, "GitHub role check failed; retrying in 60 s");
            users::set_checked_at(&mut tx, user_id, now - interval + RETRY_BACKOFF).await?;
        }
    }
    tx.commit().await?;
    Ok(())
}

/// Calls GitHub for the user's membership. Refreshes the token pair first when
/// it is near expiry, and once more if GitHub rejects the access token.
async fn judge(
    github: &Client,
    sealer: &Sealer,
    row: &UserRow,
    now: DateTime<Utc>,
    conn: &mut PgConnection,
) -> Result<Verdict> {
    let refreshed = row.access_expires_at <= now + REFRESH_MARGIN;
    let mut access = if refreshed {
        match refresh(github, sealer, row, conn).await? {
            Ok(token) => token,
            Err(verdict) => return Ok(verdict),
        }
    } else {
        match sealer.open(&row.access_token_enc) {
            Ok(token) => token,
            Err(_) => return Ok(reauth()),
        }
    };

    let mut answer = github.membership(&access).await;
    if matches!(answer, Answer::Unauthorized(_)) && !refreshed {
        access = match refresh(github, sealer, row, conn).await? {
            Ok(token) => token,
            Err(verdict) => return Ok(verdict),
        };
        answer = github.membership(&access).await;
    }
    Ok(match answer {
        Answer::Ok(OrgRole::Owner) => Verdict::Role(Role::Owner),
        Answer::Ok(OrgRole::Member) => Verdict::Role(Role::Member),
        Answer::Lost(reason) | Answer::Unauthorized(reason) => lost(reason),
        Answer::Unreachable(reason) => Verdict::Unreachable(reason),
    })
}

/// Exchanges the stored refresh token for a new pair. The new pair is stored in
/// `conn`, so it commits with the check even if the membership call that
/// follows fails. Refresh tokens are single-use, so the old pair must not
/// survive. Returns the new access token.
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
