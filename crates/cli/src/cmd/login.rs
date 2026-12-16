//! `curator login`: signs in with a password, creates an admin token named for
//! this machine, and saves the URL and token to the config file.

use anyhow::{Context, Result, anyhow};
use clap::Args as ClapArgs;
use curator_client::{Client, ClientError};
use curator_core::{api::CreateToken, scope::Scope};

use crate::config::Ctx;

#[derive(ClapArgs, Debug)]
pub struct Args {
    /// User to sign in as.
    #[arg(long, default_value = "admin")]
    username: String,
}

pub async fn run(ctx: &Ctx, args: &Args) -> Result<()> {
    let password = password()?;
    let cookie = curator_client::login(ctx.url.clone(), &args.username, &password)
        .await
        .map_err(|err| match err {
            // A 401 here means the credentials were wrong, not that a token is missing.
            ClientError::Unauthorized => anyhow!("invalid username or password"),
            other => other.into(),
        })?;
    let session = Client::with_cookie(ctx.url.clone(), cookie);
    let body = CreateToken {
        name: format!("cli-{}", hostname()),
        scopes: vec![Scope::Admin],
        expires_at: None,
    };
    let created = session.create_token(&body).await?;
    curator_client::config::save(&ctx.url, Some(&created.token))?;
    println!("logged in to {}", ctx.url);
    Ok(())
}

/// `CURATOR_PASSWORD` if set, otherwise a prompt that does not echo.
fn password() -> Result<String> {
    match std::env::var("CURATOR_PASSWORD") {
        Ok(password) if !password.is_empty() => Ok(password),
        _ => rpassword::prompt_password("Password: ").context("cannot read the password"),
    }
}

fn hostname() -> String {
    let name = gethostname::gethostname()
        .to_string_lossy()
        .trim()
        .to_owned();
    if name.is_empty() {
        "unknown".to_owned()
    } else {
        name
    }
}
