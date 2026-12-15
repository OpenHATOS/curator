// Shared harness for integration tests. Each test crate compiles its own copy,
// and not every test uses every helper, hence the allow.
#![allow(dead_code)]

use std::future::IntoFuture;

use curator_core::scope::Scope;
use curator_server::{auth::tokens, build_router, config::Config, state::AppState};
use sqlx::PgPool;
use tempfile::TempDir;
use tokio::net::TcpListener;

pub struct TestApp {
    pub base: String,
    pub pool: PgPool,
    pub admin_token: String,
    pub data_dir: TempDir,
}

pub async fn spawn(pool: PgPool) -> TestApp {
    spawn_with(pool, |_| {}).await
}

pub async fn spawn_with(pool: PgPool, customize: impl FnOnce(&mut Config)) -> TestApp {
    let data_dir = tempfile::tempdir().expect("temp data dir");
    let database_url = std::env::var("DATABASE_URL").unwrap_or_default();
    let mut config = Config {
        database_url,
        listen_addr: "127.0.0.1:0".parse().expect("listen addr"),
        public_url: None,
        data_dir: data_dir.path().to_path_buf(),
        static_dir: None,
        max_publish_bytes: 10 * 1024 * 1024,
        upstream_timeout_secs: 30,
        admin_password: Some("test-pass".into()),
    };
    customize(&mut config);
    curator_server::bootstrap::run(&pool, &config)
        .await
        .expect("bootstrap");

    let (_, admin_token) = tokens::create(&pool, "test-admin", &[Scope::Admin], None)
        .await
        .expect("admin token");

    let state = AppState::new(pool.clone(), config).expect("app state");
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(axum::serve(listener, build_router(state)).into_future());

    TestApp {
        base: format!("http://{addr}"),
        pool,
        admin_token,
        data_dir,
    }
}
