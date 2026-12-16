//! `curator token`: list, create and revoke API tokens.

use anyhow::{Result, anyhow};
use chrono::{DateTime, TimeDelta, Utc};
use clap::{Subcommand, ValueEnum};
use curator_core::{api::CreateToken, scope::Scope};

use crate::{config::Ctx, output};

#[derive(Subcommand, Debug)]
pub enum Command {
    /// List tokens. Secrets are not shown.
    List,
    /// Create a token. Its secret is printed once.
    Create {
        name: String,
        /// What the token may do.
        #[arg(long, value_enum)]
        scope: ScopeArg,
        /// Lifetime such as `30d` or `12h`. Without it the token never expires.
        #[arg(long, value_name = "DURATION")]
        expires: Option<String>,
    },
    /// Revoke a token by id.
    Revoke { id: i64 },
}

#[derive(ValueEnum, Clone, Copy, Debug)]
pub enum ScopeArg {
    Read,
    Publish,
    Admin,
}

impl From<ScopeArg> for Scope {
    fn from(scope: ScopeArg) -> Self {
        match scope {
            ScopeArg::Read => Scope::Read,
            ScopeArg::Publish => Scope::Publish,
            ScopeArg::Admin => Scope::Admin,
        }
    }
}

pub async fn run(ctx: &Ctx, command: Command) -> Result<()> {
    match command {
        Command::List => {
            let tokens = ctx.client.list_tokens().await?;
            if ctx.json {
                return output::print_json(&tokens);
            }
            let rows = tokens
                .iter()
                .map(|token| {
                    let scopes = token
                        .scopes
                        .iter()
                        .map(|scope| output::scope_name(*scope))
                        .collect::<Vec<_>>()
                        .join(", ");
                    vec![
                        token.id.to_string(),
                        token.name.clone(),
                        scopes,
                        output::opt_when(token.last_used_at),
                        output::opt_when(token.expires_at),
                    ]
                })
                .collect();
            println!(
                "{}",
                output::table(&["id", "name", "scopes", "last used", "expires"], rows)
            );
            Ok(())
        }
        Command::Create {
            name,
            scope,
            expires,
        } => {
            let expires_at = expires
                .as_deref()
                .map(|text| parse_expiry(text, Utc::now()))
                .transpose()?;
            let body = CreateToken {
                name,
                scopes: vec![Scope::from(scope)],
                expires_at,
            };
            let created = ctx.client.create_token(&body).await?;
            if ctx.json {
                return output::print_json(&created);
            }
            println!(
                "created token {} (id {})",
                created.info.name, created.info.id
            );
            println!("token: {}", created.token);
            println!("This is the only time the token is shown. Store it now.");
            Ok(())
        }
        Command::Revoke { id } => {
            ctx.client.revoke_token(id).await?;
            output::say(ctx.json, format!("revoked token {id}"));
            Ok(())
        }
    }
}

/// `30d` or `12h`: a lifetime counted from `now`.
fn parse_expiry(text: &str, now: DateTime<Utc>) -> Result<DateTime<Utc>> {
    let invalid = || {
        anyhow!(
            "invalid --expires {text:?}: use a whole number of days or hours, such as 30d or 12h"
        )
    };
    let (digits, per_unit): (&str, fn(i64) -> Option<TimeDelta>) =
        if let Some(days) = text.strip_suffix('d') {
            (days, TimeDelta::try_days)
        } else if let Some(hours) = text.strip_suffix('h') {
            (hours, TimeDelta::try_hours)
        } else {
            return Err(invalid());
        };
    let count: i64 = digits.parse().map_err(|_| invalid())?;
    if count <= 0 {
        return Err(invalid());
    }
    let delta = per_unit(count).ok_or_else(invalid)?;
    now.checked_add_signed(delta).ok_or_else(invalid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expiry_counts_days_and_hours_from_now() {
        let now = DateTime::<Utc>::UNIX_EPOCH;
        assert_eq!(
            parse_expiry("30d", now).expect("days"),
            now + TimeDelta::days(30)
        );
        assert_eq!(
            parse_expiry("12h", now).expect("hours"),
            now + TimeDelta::hours(12)
        );
    }

    #[test]
    fn expiry_rejects_other_forms() {
        let now = DateTime::<Utc>::UNIX_EPOCH;
        for text in ["30", "0d", "-1d", "soon", "1w"] {
            assert!(
                parse_expiry(text, now).is_err(),
                "{text} should be rejected"
            );
        }
    }
}
