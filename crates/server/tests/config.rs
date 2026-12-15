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
