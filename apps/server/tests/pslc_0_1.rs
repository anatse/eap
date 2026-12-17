use axum::{body::{Body, to_bytes}, http::{Request, StatusCode}};
use pslc_reference::{Command, create_object, router};
use serde_json::Value;
use sqlx::postgres::PgPoolOptions;
use tower::ServiceExt;
use uuid::Uuid;

fn database_url() -> String {
    std::env::var("PSLC_DATABASE_URL").or_else(|_| std::env::var("APP_DATABASE_URL"))
        .or_else(|_| std::env::var("DATABASE_URL"))
        .unwrap_or_else(|_| "postgres://platform:platform@127.0.0.1:5432/platform".into())
}

async fn request(app: axum::Router, method: &str, uri: String, body: Option<Command>) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    let body = match body {
        Some(command) => { builder = builder.header("content-type", "application/json"); Body::from(serde_json::to_vec(&command).unwrap()) }
        None => Body::empty(),
    };
    let response = app.oneshot(builder.body(body).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn target_api_cas_idempotency_and_receipt_survive_restart() {
    let url = database_url();
    let pool = PgPoolOptions::new().max_connections(8).connect(&url).await.expect("real PostgreSQL is required");
    let object = Uuid::new_v4();
    let app = router(pool.clone()).await.unwrap();
    create_object(&pool, object, "before").await.unwrap();
    let left_key = Uuid::new_v4().to_string();
    let right_key = Uuid::new_v4().to_string();
    let command = |key: String, value: &str| Command { idempotency_key: key, expected_version: 1, value: value.into() };

    let (left, right) = tokio::join!(
        request(app.clone(), "POST", format!("/objects/{object}/commands"), Some(command(left_key.clone(), "left"))),
        request(app.clone(), "POST", format!("/objects/{object}/commands"), Some(command(right_key.clone(), "right"))),
    );
    assert_eq!([left.0, right.0].iter().filter(|s| **s == StatusCode::OK).count(), 1, "only one stale-version contender may mutate the object");
    let (receipt, key, value) = if left.0 == StatusCode::OK { (left.1, left_key, "left") } else { (right.1, right_key, "right") };

    let replay = request(app.clone(), "POST", format!("/objects/{object}/commands"), Some(command(key.clone(), value))).await;
    assert_eq!(replay.0, StatusCode::OK);
    assert_eq!(replay.1, receipt, "same key and body must return the original receipt");
    let changed = request(app.clone(), "POST", format!("/objects/{object}/commands"), Some(command(key.clone(), "different"))).await;
    assert_eq!(changed.0, StatusCode::CONFLICT, "same key with another command must conflict");

    drop(app);
    pool.close().await;
    let restarted_pool = PgPoolOptions::new().max_connections(2).connect(&url).await.unwrap();
    let restarted_app = router(restarted_pool.clone()).await.unwrap();
    let found = request(restarted_app, "GET", format!("/operations/{key}"), None).await;
    assert_eq!(found.0, StatusCode::OK);
    assert_eq!(found.1, receipt, "receipt lookup after service/pool restart must return the original result");
    restarted_pool.close().await;
}
