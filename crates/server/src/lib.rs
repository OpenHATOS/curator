//! Server library: HTTP routes, storage and repository logic for curator.

pub mod audit;
pub mod bootstrap;
pub mod config;
pub mod db;
pub mod error;
pub mod repos;
pub mod settings;
pub mod state;

use axum::{Router, extract::State, routing::get};

use crate::{config::Config, error::AppError, state::AppState};

/// Build the HTTP router. Later tasks add routes here.
pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .with_state(state)
}

async fn healthz() -> &'static str {
    "ok"
}

async fn readyz(State(state): State<AppState>) -> Result<&'static str, AppError> {
    sqlx::query("SELECT 1")
        .execute(&state.pool)
        .await
        .map_err(|err| {
            tracing::warn!(error = %err, "readiness check failed");
            AppError::Unavailable("database unavailable".into())
        })?;
    Ok("ok")
}

/// Run the HTTP server until it stops.
///
/// # Errors
///
/// Returns an error if the database cannot be reached or migrated, or if the
/// listen address cannot be bound.
pub async fn run(config: Config) -> anyhow::Result<()> {
    let pool = db::connect_and_migrate(&config.database_url).await?;
    bootstrap::run(&pool, &config).await?;
    let listen_addr = config.listen_addr;
    let state = AppState::new(pool, config)?;
    let listener = tokio::net::TcpListener::bind(listen_addr).await?;
    tracing::info!(%listen_addr, "curator-server listening");
    axum::serve(listener, build_router(state)).await?;
    Ok(())
}
