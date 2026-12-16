//! Configuration precedence, checked against the real `curator-server` binary.
//! Process environment cannot be changed safely inside a test (edition 2024
//! makes `set_var` unsafe), so the binary is started with the variables set.

use std::{
    io::{BufRead, BufReader},
    net::TcpListener,
    process::{Command, Stdio},
    sync::mpsc,
    time::Duration,
};

use sqlx::PgPool;

/// Runs the real binary with `env` and waits for either its listen line or
/// its exit. Returns the captured stderr when it exits.
fn run_server(env: &[(&str, String)]) -> Option<String> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_curator-server"));
    for key in [
        "DATABASE_URL",
        "CURATOR_ADMIN_PASSWORD",
        "CURATOR_GITHUB_CLIENT_ID",
        "CURATOR_GITHUB_CLIENT_SECRET",
        "CURATOR_GITHUB_ORG",
        "CURATOR_GITHUB_ROLE_CHECK_INTERVAL_SECS",
    ] {
        command.env_remove(key);
    }
    for (key, value) in env {
        command.env(key, value);
    }
    let output = command
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .expect("run curator-server");
    if output.status.success() {
        None
    } else {
        Some(String::from_utf8_lossy(&output.stderr).into_owned())
    }
}

/// A `CURATOR_DATABASE_URL` for the test database, so the binary can start.
fn curator_database_url(pool: &PgPool) -> String {
    let base = std::env::var("DATABASE_URL").expect("DATABASE_URL for sqlx::test");
    let (server_base, _) = base.rsplit_once('/').expect("database url has a path");
    let db = pool
        .connect_options()
        .get_database()
        .expect("test database name")
        .to_string();
    format!("{server_base}/{db}")
}

#[test]
fn refuses_start_without_any_login_method() {
    let stderr = run_server(&[(
        "CURATOR_DATABASE_URL",
        "postgres://unused/unused".to_owned(),
    )])
    .expect("server must refuse to start");
    assert!(stderr.contains("admin_password"), "{stderr}");
    assert!(stderr.contains("[github]"), "{stderr}");
}

#[test]
fn partial_github_env_is_refused_and_names_missing_keys() {
    let stderr = run_server(&[
        (
            "CURATOR_DATABASE_URL",
            "postgres://unused/unused".to_owned(),
        ),
        ("CURATOR_ADMIN_PASSWORD", "test-pass".to_owned()),
        ("CURATOR_GITHUB_CLIENT_ID", "Iv1.public".to_owned()),
    ])
    .expect("partial [github] must refuse to start");
    assert!(stderr.contains("client_secret"), "{stderr}");
    assert!(stderr.contains("org"), "{stderr}");
}

#[test]
fn github_env_numbers_are_parsed() {
    let stderr = run_server(&[
        (
            "CURATOR_DATABASE_URL",
            "postgres://unused/unused".to_owned(),
        ),
        ("CURATOR_GITHUB_CLIENT_ID", "Iv1.public".to_owned()),
        ("CURATOR_GITHUB_CLIENT_SECRET", "secret".to_owned()),
        ("CURATOR_GITHUB_ORG", "acme".to_owned()),
        (
            "CURATOR_GITHUB_ROLE_CHECK_INTERVAL_SECS",
            "not-a-number".to_owned(),
        ),
    ])
    .expect("a non-numeric interval must be rejected");
    // Figment reports the key in upper case, so compare case-insensitively.
    assert!(
        stderr
            .to_ascii_lowercase()
            .contains("role_check_interval_secs"),
        "the GitHub env var must reach the field: {stderr}"
    );
}

#[sqlx::test]
async fn github_env_vars_load_and_start(pool: PgPool) {
    let data_dir = tempfile::tempdir().expect("temp data dir");
    let addr = TcpListener::bind("127.0.0.1:0")
        .expect("probe port")
        .local_addr()
        .expect("probe addr");

    let mut child = Command::new(env!("CARGO_BIN_EXE_curator-server"))
        .env_remove("DATABASE_URL")
        .env_remove("CURATOR_ADMIN_PASSWORD")
        .env("CURATOR_DATABASE_URL", curator_database_url(&pool))
        .env("CURATOR_LISTEN_ADDR", addr.to_string())
        .env("CURATOR_DATA_DIR", data_dir.path())
        .env("CURATOR_GITHUB_CLIENT_ID", "Iv1.public")
        .env("CURATOR_GITHUB_CLIENT_SECRET", "secret")
        .env("CURATOR_GITHUB_ORG", "acme")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("start curator-server");

    /// `CURATOR_DATABASE_URL` must win over the plain `DATABASE_URL`, as the
    /// `Config` docs promise. The plain value here cannot be parsed, so the server
    /// only starts if the `CURATOR_` value is used.
    #[sqlx::test]
    async fn curator_database_url_wins_over_plain_database_url(pool: PgPool) {
        let base = std::env::var("DATABASE_URL").expect("DATABASE_URL for sqlx::test");
        let (server_base, _) = base.rsplit_once('/').expect("database url has a path");
        let db = pool
            .connect_options()
            .get_database()
            .expect("test database name")
            .to_string();
        let curator_url = format!("{server_base}/{db}");

        let data_dir = tempfile::tempdir().expect("temp data dir");
        let addr = TcpListener::bind("127.0.0.1:0")
            .expect("probe port")
            .local_addr()
            .expect("probe addr");

        let mut child = Command::new(env!("CARGO_BIN_EXE_curator-server"))
            .env("DATABASE_URL", "not-a-database-url")
            .env("CURATOR_DATABASE_URL", curator_url)
            .env("CURATOR_LISTEN_ADDR", addr.to_string())
            .env("CURATOR_DATA_DIR", data_dir.path())
            .env("CURATOR_ADMIN_PASSWORD", "test-pass")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("start curator-server");

        let stdout = child.stdout.take().expect("piped stdout");
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if line.contains("curator-server listening") {
                    let _ = tx.send(());
                    break;
                }
            }
        });
        let started = rx.recv_timeout(Duration::from_secs(60)).is_ok();
        let _ = child.kill();
        let _ = child.wait();
        assert!(
            started,
            "server did not start: DATABASE_URL overrode CURATOR_DATABASE_URL"
        );
    }

    let stdout = child.stdout.take().expect("piped stdout");
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if line.contains("curator-server listening") {
                let _ = tx.send(());
                break;
            }
        }
    });
    let started = rx.recv_timeout(Duration::from_secs(60)).is_ok();
    let _ = child.kill();
    let _ = child.wait();
    assert!(
        started,
        "server did not start with a complete [github] login from the environment"
    );
}
