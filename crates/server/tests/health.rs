mod common;

use sqlx::PgPool;

#[sqlx::test]
async fn healthz_and_readyz_ok(pool: PgPool) {
    let app = common::spawn(pool).await;
    let c = reqwest::Client::new();
    assert_eq!(
        c.get(format!("{}/healthz", app.base))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    let r = c.get(format!("{}/readyz", app.base)).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.text().await.unwrap(), "ok");
}

#[sqlx::test]
async fn serves_static_and_spa_fallback(pool: PgPool) {
    let dist = tempfile::tempdir().expect("temp dist dir");
    std::fs::write(dist.path().join("index.html"), "HELLO").expect("write index");
    std::fs::create_dir(dist.path().join("_nuxt")).expect("mkdir _nuxt");
    std::fs::write(dist.path().join("_nuxt/a.js"), "console.log(1)").expect("write asset");
    let static_dir = dist.path().to_path_buf();
    let app = common::spawn_with(pool, |cfg| cfg.static_dir = Some(static_dir)).await;
    let c = reqwest::Client::new();

    let root = c.get(format!("{}/", app.base)).send().await.unwrap();
    assert_eq!(root.status(), 200);
    assert_eq!(root.headers()["cache-control"], "no-cache");
    assert_eq!(root.text().await.unwrap(), "HELLO");

    let spa = c
        .get(format!("{}/repos/rust", app.base))
        .send()
        .await
        .unwrap();
    assert_eq!(spa.status(), 200);
    assert_eq!(spa.headers()["cache-control"], "no-cache");
    assert_eq!(spa.text().await.unwrap(), "HELLO");

    let asset = c
        .get(format!("{}/_nuxt/a.js", app.base))
        .send()
        .await
        .unwrap();
    assert_eq!(asset.status(), 200);
    assert_eq!(
        asset.headers()["cache-control"],
        "public, max-age=31536000, immutable"
    );
    assert_eq!(asset.text().await.unwrap(), "console.log(1)");

    for path in [
        "/api/v1/nope",
        "/r/rust/nope",
        "/healthz/nope",
        "/readyz/nope",
    ] {
        let missing = c.get(format!("{}{path}", app.base)).send().await.unwrap();
        assert_eq!(missing.status(), 404, "{path}");
        assert_eq!(
            missing.headers()["content-type"],
            "application/json",
            "{path}"
        );
        let body = missing.text().await.unwrap();
        assert_eq!(
            body, r#"{"errors":[{"detail":"not found"}]}"#,
            "{path} must not fall back to index.html"
        );
    }
}

#[sqlx::test]
async fn missing_asset_is_404_not_index_html(pool: PgPool) {
    let dist = tempfile::tempdir().expect("temp dist dir");
    std::fs::write(dist.path().join("index.html"), "HELLO").expect("write index");
    std::fs::create_dir(dist.path().join("_nuxt")).expect("mkdir _nuxt");
    let static_dir = dist.path().to_path_buf();
    let app = common::spawn_with(pool, |cfg| cfg.static_dir = Some(static_dir)).await;
    let c = reqwest::Client::new();

    let missing = c
        .get(format!("{}/_nuxt/gone.js", app.base))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), 404);
    let body = missing.text().await.unwrap();
    assert!(
        !body.contains("HELLO"),
        "a missing asset must not serve index.html"
    );
}

#[sqlx::test]
async fn no_static_dir_message(pool: PgPool) {
    let app = common::spawn(pool).await;
    let root = reqwest::Client::new()
        .get(format!("{}/", app.base))
        .send()
        .await
        .unwrap();
    assert_eq!(root.status(), 200);
    assert!(
        root.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/plain")
    );
    assert_eq!(
        root.text().await.unwrap(),
        "curator-server: UI not built; see /api/openapi.json"
    );
}
