use argon2::{Argon2, PasswordHash, PasswordVerifier};
use curator_core::api::RepoKind;
use curator_server::{bootstrap, config::Config, repos::model};
use serde_json::json;
use sqlx::PgPool;

fn config(admin_password: Option<&str>) -> Config {
    Config {
        database_url: String::new(),
        listen_addr: "127.0.0.1:0".parse().expect("listen addr"),
        public_url: None,
        data_dir: std::env::temp_dir(),
        static_dir: None,
        max_publish_bytes: 10 * 1024 * 1024,
        upstream_timeout_secs: 30,
        advisory_db_url: url::Url::parse("https://advisory-db.invalid/tar.gz").expect("valid URL"),
        advisory_sync_interval_secs: 0,
        crates_io_api_url: None,
        publish_date_timeout_secs: 3,
        publish_date_min_interval_ms: 0,
        crates_io_user_agent: "curator".into(),
        admin_password: admin_password.map(Into::into),
        github: None,
    }
}

async fn count(pool: &PgPool, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(pool).await.unwrap()
}

#[sqlx::test]
async fn bootstrap_creates_defaults_once(pool: PgPool) {
    let cfg = config(Some("test-pass"));
    bootstrap::run(&pool, &cfg).await.unwrap();
    bootstrap::run(&pool, &cfg).await.unwrap();

    assert_eq!(count(&pool, "SELECT count(*) FROM repositories").await, 3);

    let crates_io = model::get_repo(&pool, "crates-io").await.unwrap().unwrap();
    assert_eq!(crates_io.kind, RepoKind::Remote);
    let private = model::get_repo(&pool, "private").await.unwrap().unwrap();
    assert_eq!(private.kind, RepoKind::Local);

    let rust = model::get_repo(&pool, "rust").await.unwrap().unwrap();
    assert_eq!(rust.kind, RepoKind::Virtual);
    let members: Vec<String> = model::members(&pool, rust.id)
        .await
        .unwrap()
        .into_iter()
        .map(|repo| repo.name)
        .collect();
    assert_eq!(members, ["private", "crates-io"]);
    assert_eq!(
        rust.virtual_settings().default_publish_target.as_deref(),
        Some("private")
    );

    assert_eq!(count(&pool, "SELECT count(*) FROM admin_user").await, 1);
    let hash: String =
        sqlx::query_scalar("SELECT password_hash FROM admin_user WHERE username = 'admin'")
            .fetch_one(&pool)
            .await
            .unwrap();
    let parsed = PasswordHash::new(&hash).unwrap();
    Argon2::default()
        .verify_password(b"test-pass", &parsed)
        .expect("configured password verifies");
}

#[sqlx::test]
async fn bootstrap_respects_existing_repos(pool: PgPool) {
    model::create_repo(&pool, "mine", RepoKind::Local, json!({}))
        .await
        .unwrap();

    bootstrap::run(&pool, &config(Some("test-pass")))
        .await
        .unwrap();

    assert_eq!(count(&pool, "SELECT count(*) FROM repositories").await, 1);
    assert!(model::get_repo(&pool, "rust").await.unwrap().is_none());
    assert!(model::get_repo(&pool, "crates-io").await.unwrap().is_none());
}

#[sqlx::test]
async fn no_admin_row_without_password(pool: PgPool) {
    bootstrap::run(&pool, &config(None)).await.unwrap();
    bootstrap::run(&pool, &config(None)).await.unwrap();

    assert_eq!(count(&pool, "SELECT count(*) FROM admin_user").await, 0);
    assert_eq!(count(&pool, "SELECT count(*) FROM repositories").await, 3);
}
