use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use pslc_reference::{IntakeRequest, register_source, router};
use serde_json::{Value, json};
use sqlx::postgres::PgPoolOptions;
use tower::ServiceExt;
use uuid::Uuid;

async fn send(
    app: axum::Router,
    method: &str,
    uri: String,
    token: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {token}"));
    let body = match body {
        Some(body) => {
            builder = builder.header("content-type", "application/json");
            Body::from(serde_json::to_vec(&body).unwrap())
        }
        None => Body::empty(),
    };
    let response = app.oneshot(builder.body(body).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn intake_is_authenticated_idempotent_and_durable() {
    let url = test_support::ephemeral_db_url().await;
    let pool = PgPoolOptions::new()
        .max_connections(8)
        .connect(&url)
        .await
        .expect("real PostgreSQL is required");
    let source_id = Uuid::new_v4();
    let org_id = Uuid::new_v4();
    let org_slug = format!("pslc_sys_{}", &org_id.simple().to_string()[..16]);
    sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')")
        .bind(org_id)
        .bind(format!("pslc-system-{org_id}"))
        .bind(org_slug)
        .execute(&pool)
        .await
        .unwrap();
    let token = Uuid::new_v4().to_string();
    let app = router(pool.clone()).await.unwrap();
    register_source(&pool, source_id, org_id, "pager", &token, true)
        .await
        .unwrap();
    let event = format!("evt-{}", Uuid::new_v4());
    let request = || {
        serde_json::to_value(IntakeRequest {
            external_event_id: event.clone(),
            body: json!({"service":"checkout","severity":"high"}),
        })
        .unwrap()
    };
    let path = format!("/sources/{source_id}/events");

    let (a, b) = tokio::join!(
        send(app.clone(), "POST", path.clone(), &token, Some(request())),
        send(app.clone(), "POST", path.clone(), &token, Some(request())),
    );
    assert_eq!(
        [a.0, b.0]
            .iter()
            .filter(|status| **status == StatusCode::CREATED)
            .count(),
        1,
        "a simultaneous duplicate delivery creates one queued work item"
    );
    assert_eq!(
        [a.0, b.0]
            .iter()
            .filter(|status| **status == StatusCode::OK)
            .count(),
        1
    );
    assert_eq!(a.1["id"], b.1["id"]);
    let id = a.1["id"].as_str().unwrap();
    let replay = send(app.clone(), "POST", path.clone(), &token, Some(request())).await;
    assert_eq!(replay.0, StatusCode::OK);
    assert_eq!(replay.1["id"], id);

    let changed = serde_json::to_value(IntakeRequest {
        external_event_id: event.clone(),
        body: json!({"service":"checkout","severity":"low"}),
    })
    .unwrap();
    assert_eq!(
        send(app.clone(), "POST", path, &token, Some(changed))
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM pslc_intake_item WHERE source_id=$1")
            .bind(source_id)
            .fetch_one(&pool)
            .await
            .unwrap(),
        1,
        "a repeated event must not create a second queue item"
    );
    let denied_source = Uuid::new_v4();
    let denied_token = Uuid::new_v4().to_string();
    register_source(
        &pool,
        denied_source,
        Uuid::new_v4(),
        "not-allowed",
        &denied_token,
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        send(
            app.clone(),
            "POST",
            format!("/sources/{denied_source}/events"),
            &denied_token,
            Some(request()),
        )
        .await
        .0,
        StatusCode::FORBIDDEN,
        "valid credentials do not bypass the stand allowlist"
    );
    assert_eq!(
        send(
            app.clone(),
            "GET",
            format!("/sources/{source_id}/work-items/{id}"),
            "wrong-token",
            None
        )
        .await
        .0,
        StatusCode::UNAUTHORIZED
    );

    drop(app);
    pool.close().await;
    let restarted = PgPoolOptions::new()
        .max_connections(2)
        .connect(&url)
        .await
        .unwrap();
    let restarted_app = router(restarted.clone()).await.unwrap();
    let shown = send(
        restarted_app,
        "GET",
        format!("/sources/{source_id}/work-items/{id}"),
        &token,
        None,
    )
    .await;
    assert_eq!(shown.0, StatusCode::OK);
    assert_eq!(shown.1["id"], id);
    assert_eq!(shown.1["source"], "pager");
    assert_eq!(shown.1["organization_id"], org_id.to_string());
    restarted.close().await;
}
