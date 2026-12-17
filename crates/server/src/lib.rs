//! Server library: HTTP routes, storage and repository logic for curator.

pub mod admin;
pub mod audit;
pub mod auth;
pub mod blob;
pub mod bootstrap;
pub mod cargo_api;
pub mod config;
pub mod curation;
pub mod db;
pub mod error;
pub mod github;
pub mod repos;
pub mod settings;
pub mod state;
pub mod static_ui;

// Test-support helpers. Panicking on a broken fixture is the intended failure
// mode, so the `# Panics` sections clippy asks for would only add noise.
#[cfg(feature = "testing")]
#[allow(clippy::missing_panics_doc, clippy::must_use_candidate)]
pub mod testing;

use axum::{
    Router,
    extract::{DefaultBodyLimit, State},
    middleware,
    routing::get,
};
use utoipa::OpenApi;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    auth::{github_login, session},
    config::Config,
    error::AppError,
    state::AppState,
};

/// Build the HTTP router.
pub fn build_router(state: AppState) -> Router {
    let publish_limit = state.config.max_publish_bytes;
    let ui = static_ui::router(state.config.static_dir.as_deref());
    let (api, openapi) = api_router().split_for_parts();
    // The JSON error shape covers the API and cargo routes. The UI fallback is
    // outside it.
    let routes = Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .merge(api)
        .merge(admin::openapi::route(openapi))
        .nest(
            "/r/{repo}",
            cargo_api::router().layer(DefaultBodyLimit::max(publish_limit)),
        )
        .layer(middleware::from_fn(error::json_error_bodies));
    Router::new()
        .merge(routes)
        .with_state(state)
        .fallback_service(ui)
}

/// The JSON API routes. Each annotated handler adds its path to the `OpenAPI`
/// document.
fn api_router() -> OpenApiRouter<AppState> {
    OpenApiRouter::with_openapi(admin::openapi::ApiDoc::openapi())
        .routes(routes!(session::login))
        .routes(routes!(session::logout))
        .routes(routes!(session::me))
        .routes(routes!(github_login::methods))
        .routes(routes!(github_login::start))
        .routes(routes!(github_login::callback))
        .merge(admin::router())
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

/// Resolves when the process is asked to stop: Ctrl-C, or SIGTERM on Unix.
async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(err) = tokio::signal::ctrl_c().await {
            tracing::warn!(error = %err, "cannot listen for Ctrl-C");
            std::future::pending::<()>().await;
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut stream) => {
                stream.recv().await;
            }
            Err(err) => {
                tracing::warn!(error = %err, "cannot listen for SIGTERM");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
    tracing::info!("shutting down");
}

/// Fills dependency edges for cached versions stored before the graph existed.
/// It runs in the background so the server starts without waiting for it.
fn spawn_graph_backfill(pool: sqlx::PgPool) {
    tokio::spawn(async move {
        match curation::graph::backfill(&pool).await {
            Ok(versions) => tracing::info!(versions, "dependency graph backfill finished"),
            Err(err) => {
                tracing::warn!(error = %format!("{err:#}"), "dependency graph backfill failed");
            }
        }
    });
}

/// Run the HTTP server until it stops. A Ctrl-C or SIGTERM stops it gracefully:
/// in-flight requests finish and the function returns Ok.
///
/// # Errors
///
/// Returns an error if the database cannot be reached or migrated, or if the
/// listen address cannot be bound.
pub async fn run(config: Config) -> anyhow::Result<()> {
    let pool = db::connect_and_migrate(&config.database_url).await?;
    bootstrap::run(&pool, &config).await?;
    spawn_graph_backfill(pool.clone());
    let listen_addr = config.listen_addr;
    let state = AppState::new(pool, config)?;
    curation::sync::spawn_loop(state.clone());
    let listener = tokio::net::TcpListener::bind(listen_addr).await?;
    tracing::info!(%listen_addr, "curator-server listening");
    axum::serve(listener, build_router(state))
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}
