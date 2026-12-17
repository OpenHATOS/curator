//! Client tests against a real server spawned by the `testing` harness.

use curator_client::{Client, ClientError, login};
use curator_core::{
    api::{CreateRepo, CreateToken, RepoKind},
    scope::Scope,
};
use curator_server::testing::{TestApp, spawn};
use sqlx::PgPool;
use url::Url;

fn client(app: &TestApp) -> Client {
    Client::new(
        Url::parse(&app.base).expect("base URL"),
        Some(app.admin_token.clone()),
    )
}

#[sqlx::test(migrations = "../server/migrations")]
async fn list_repos_returns_bootstrap_defaults(pool: PgPool) {
    let app = spawn(pool).await;

    let repos = client(&app).list_repos().await.expect("list repos");

    let names: Vec<&str> = repos.iter().map(|repo| repo.name.as_str()).collect();
    for expected in ["crates-io", "private", "rust"] {
        assert!(
            names.contains(&expected),
            "{expected} missing from {names:?}"
        );
    }
}

#[sqlx::test(migrations = "../server/migrations")]
async fn set_members_roundtrip(pool: PgPool) {
    let app = spawn(pool).await;
    let client = client(&app);
    let members = vec!["crates-io".to_owned(), "private".to_owned()];

    let updated = client
        .set_members("rust", &members)
        .await
        .expect("set members");
    let fetched = client.get_repo("rust").await.expect("get repo");

    assert_eq!(updated.members, members);
    assert_eq!(fetched.members, members);
}

#[sqlx::test(migrations = "../server/migrations")]
async fn resolve_unknown_crate(pool: PgPool) {
    // `spawn` answers 404 for every upstream request that is not mocked.
    let app = spawn(pool).await;

    let result = client(&app)
        .resolve("rust", "no-such-crate-anywhere")
        .await
        .expect("resolve");

    assert_eq!(result.owner, None);
}

#[sqlx::test(migrations = "../server/migrations")]
async fn api_error_detail_surfaced(pool: PgPool) {
    let app = spawn(pool).await;
    let body = CreateRepo {
        name: "private".into(),
        kind: RepoKind::Local,
        remote: None,
        virtual_: None,
    };

    let err = client(&app)
        .create_repo(&body)
        .await
        .expect_err("duplicate repo name");

    match err {
        ClientError::Api { status, detail } => {
            assert_eq!(status, 409);
            assert!(detail.contains("private"), "detail was {detail:?}");
        }
        other => panic!("expected ClientError::Api, got {other:?}"),
    }
}

#[sqlx::test(migrations = "../server/migrations")]
async fn unauthorized_without_token(pool: PgPool) {
    let app = spawn(pool).await;
    let anonymous = Client::new(Url::parse(&app.base).expect("base URL"), None);

    let err = anonymous.list_repos().await.expect_err("no token");

    assert!(matches!(err, ClientError::Unauthorized), "got {err:?}");
}

#[sqlx::test(migrations = "../server/migrations")]
async fn forbidden_without_admin_scope(pool: PgPool) {
    let app = spawn(pool).await;
    let read_only = client(&app)
        .create_token(&CreateToken {
            name: "reader".into(),
            scopes: vec![Scope::Read],
            expires_at: None,
        })
        .await
        .expect("create read token");
    let reader = Client::new(
        Url::parse(&app.base).expect("base URL"),
        Some(read_only.token),
    );

    let reads = reader.list_repos().await;
    assert!(reads.is_ok(), "read scope may list repos: {reads:?}");

    let body = CreateRepo {
        name: "nope".into(),
        kind: RepoKind::Local,
        remote: None,
        virtual_: None,
    };
    let err = reader
        .create_repo(&body)
        .await
        .expect_err("read scope only");

    assert!(matches!(err, ClientError::Forbidden), "got {err:?}");
}

#[sqlx::test(migrations = "../server/migrations")]
async fn login_returns_cookie_that_authenticates(pool: PgPool) {
    let app = spawn(pool).await;
    let base = Url::parse(&app.base).expect("base URL");

    let cookie = login(base.clone(), "admin", "test-pass")
        .await
        .expect("login");
    let me = Client::with_cookie(base, cookie).me().await.expect("me");

    assert_eq!(me.username, "admin");
}

#[tokio::test]
async fn unreachable() {
    let client = Client::new(Url::parse("http://127.0.0.1:9").expect("url"), None);

    let err = client
        .list_repos()
        .await
        .expect_err("nothing listens on :9");

    assert!(
        matches!(err, ClientError::Unreachable { .. }),
        "got {err:?}"
    );
    assert!(
        err.to_string()
            .starts_with("cannot reach curator at http://127.0.0.1:9/: "),
        "message was {err}"
    );
}

/// Needs a real blackholed address (10.255.255.1 here: connects hang). Not run
/// by default: a proxy, a LAN host on that address or other routing changes
/// the result. The deterministic version is `stalled_server_is_unreachable`
/// in `src/lib.rs`.
#[ignore = "needs a blackholed 10.255.255.1"]
#[tokio::test]
async fn blackholed_host_is_unreachable_within_timeout() {
    let client = Client::new(
        Url::parse("http://10.255.255.1:8080/").expect("base URL"),
        None,
    );

    let result = tokio::time::timeout(std::time::Duration::from_secs(20), client.list_repos())
        .await
        .expect("the client must fail within 20 s instead of hanging");

    assert!(
        matches!(result, Err(ClientError::Unreachable { .. })),
        "{result:?}"
    );
}
