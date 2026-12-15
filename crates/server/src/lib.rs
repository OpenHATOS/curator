//! Server library: HTTP routes, storage and repository logic for curator.

pub mod audit;
pub mod auth;
pub mod blob;
pub mod bootstrap;
pub mod cargo_api;
pub mod config;
pub mod db;
pub mod error;
pub mod repos;
pub mod settings;
pub mod state;

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State},
    routing::{get, post},
};
use curator_core::{api::TokenInfo, scope::Scope};

use crate::{
    auth::{MaybePrincipal, require, session, tokens},
    config::Config,
    error::AppError,
    state::AppState,
};

/// Build the HTTP router.
pub fn build_router(state: AppState) -> Router {
    let publish_limit = state.config.max_publish_bytes;
    Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .route("/api/v1/auth/login", post(session::login))
        .route("/api/v1/auth/logout", post(session::logout))
        .route("/api/v1/auth/me", get(session::me))
        .route("/api/v1/admin/tokens", get(admin_tokens_stub))
        .nest(
            "/r/{repo}",
            cargo_api::router().layer(DefaultBodyLimit::max(publish_limit)),
        )
        .with_state(state)
}

/// Stub until the admin API lands (Task 12): lists tokens for admin callers.
async fn admin_tokens_stub(
    State(state): State<AppState>,
    principal: MaybePrincipal,
) -> Result<Json<Vec<TokenInfo>>, AppError> {
    require(&principal.0, Scope::Admin)?;
    let tokens = tokens::list(&state.pool)
        .await
        .map_err(AppError::Internal)?;
    Ok(Json(tokens))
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
