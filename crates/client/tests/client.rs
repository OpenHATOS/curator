//! Client tests against a real server spawned by the `testing` harness.

use curator_client::{Client, ClientError, login};
use curator_core::{
    api::{CreateRepo, CreateToken, RepoKind, UpdateRule},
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

#[sqlx::test(migrations = "../server/migrations")]
async fn curation_rules_list_and_update(pool: PgPool) {
    let app = spawn(pool).await;
    let client = client(&app);

    let rules = client.list_curation_rules().await.expect("list rules");
    assert_eq!(rules.len(), 5);
    assert!(
        rules
            .iter()
            .all(|rule| rule.enabled && rule.mode == "enforce")
    );

    let saved = client
        .update_curation_rule(
            "immature",
            &UpdateRule {
                enabled: true,
                mode: "dry_run".into(),
                params: serde_json::json!({ "min_age_days": 5 }),
            },
        )
        .await
        .expect("update rule");
    assert_eq!(saved.mode, "dry_run");
    let fetched = client.list_curation_rules().await.expect("list rules");
    let immature = fetched
        .iter()
        .find(|rule| rule.rule == "immature")
        .expect("immature rule");
    assert_eq!(immature.mode, "dry_run");
    assert_eq!(immature.params["min_age_days"], 5);
}

#[sqlx::test(migrations = "../server/migrations")]
async fn curation_evaluate_unknown_crate_is_not_found(pool: PgPool) {
    let app = spawn(pool).await;

    let err = client(&app)
        .evaluate("crates-io", "no-such-crate", "1.0.0")
        .await
        .expect_err("crate is not cached");

    assert!(
        matches!(err, ClientError::Api { status: 404, .. }),
        "{err:?}"
    );
}

#[sqlx::test(migrations = "../server/migrations")]
async fn curation_revoke_unknown_waiver_is_not_found(pool: PgPool) {
    let app = spawn(pool).await;

    let err = client(&app)
        .revoke_waiver(999)
        .await
        .expect_err("no such waiver");

    assert!(
        matches!(err, ClientError::Api { status: 404, .. }),
        "{err:?}"
    );
}

#[sqlx::test(migrations = "../server/migrations")]
async fn curation_advisory_status_starts_as_never(pool: PgPool) {
    let app = spawn(pool).await;

    let status = client(&app).advisory_status().await.expect("status");

    assert_eq!(status.status, "never");
    assert_eq!(status.advisory_count, 0);
}

#[sqlx::test(migrations = "../server/migrations")]
async fn curation_dependencies_unknown_crate_is_not_found(pool: PgPool) {
    let app = spawn(pool).await;

    let err = client(&app)
        .dependencies("crates-io", "no-such-crate", "1.0.0", None)
        .await
        .expect_err("crate is not cached");

    assert!(
        matches!(err, ClientError::Api { status: 404, .. }),
        "{err:?}"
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
