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
