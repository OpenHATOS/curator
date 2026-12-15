//! First-run setup: default repos and the initial admin user. Safe to run on
//! every start; it only creates what is missing.

use anyhow::{Result, anyhow};
use argon2::{Argon2, PasswordHasher};
use curator_core::api::RepoKind;
use rand::distr::{Alphanumeric, SampleString};
use serde_json::json;
use sqlx::PgPool;

use crate::{
    config::Config,
    repos::model::{self, default_remote_settings, virtual_settings_json},
};

const ADMIN_USERNAME: &str = "admin";
const GENERATED_PASSWORD_LEN: usize = 24;

/// Create the default repos (only when the repo table is empty) and the
/// `admin` user (only when it does not exist yet).
///
/// # Errors
///
/// Returns an error if a database statement fails or the password cannot be
/// hashed.
pub async fn run(pool: &PgPool, config: &Config) -> Result<()> {
    seed_default_repos(pool).await?;
    seed_admin(pool, config).await
}

async fn seed_default_repos(pool: &PgPool) -> Result<()> {
    let existing: i64 = sqlx::query_scalar("SELECT count(*) FROM repositories")
        .fetch_one(pool)
        .await?;
    if existing > 0 {
        return Ok(());
    }

    let crates_io = model::create_repo(
        pool,
        "crates-io",
        RepoKind::Remote,
        serde_json::to_value(default_remote_settings())?,
    )
    .await?;
    let private = model::create_repo(pool, "private", RepoKind::Local, json!({})).await?;
    let rust = model::create_repo(
        pool,
        "rust",
        RepoKind::Virtual,
        virtual_settings_json(Some("private")),
    )
    .await?;
    model::set_members(pool, rust.id, &[private.id, crates_io.id]).await?;
    tracing::info!("created default repos crates-io, private and rust");
    Ok(())
}

async fn seed_admin(pool: &PgPool, config: &Config) -> Result<()> {
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM admin_user WHERE username = $1)")
            .bind(ADMIN_USERNAME)
            .fetch_one(pool)
            .await?;
    if exists {
        return Ok(());
    }

    let password = config.admin_password.clone().unwrap_or_else(|| {
        let generated = Alphanumeric.sample_string(&mut rand::rng(), GENERATED_PASSWORD_LEN);
        tracing::warn!("generated admin password: {generated}");
        generated
    });
    let hash = Argon2::default()
        .hash_password(password.as_bytes())
        .map_err(|err| anyhow!("hashing admin password: {err}"))?
        .to_string();

    sqlx::query(
        "INSERT INTO admin_user (username, password_hash) VALUES ($1, $2) \
         ON CONFLICT (username) DO NOTHING",
    )
    .bind(ADMIN_USERNAME)
    .bind(hash)
    .execute(pool)
    .await?;
    tracing::info!("created admin user");
    Ok(())
}
