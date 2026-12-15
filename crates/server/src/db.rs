//! Database connection and schema migration.

use sqlx::{PgPool, postgres::PgPoolOptions};

/// Connect to Postgres and apply all pending migrations.
///
/// # Errors
///
/// Returns an error if the connection cannot be opened or a migration fails.
pub async fn connect_and_migrate(url: &str) -> anyhow::Result<PgPool> {
    let pool = PgPoolOptions::new()
        .max_connections(10)
        .connect(url)
        .await?;
    sqlx::migrate!("./migrations").run(&pool).await?;
    Ok(pool)
}
