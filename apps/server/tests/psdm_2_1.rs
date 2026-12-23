use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use pslc_reference::{
    NewRegulation, WorkflowStep, bind_intake_item, publish_regulation, register_source, router,
    set_demo_route, set_demo_stand, set_environment_access,
};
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

fn event_body(
    event_class: &str,
    environment: &str,
    object_id: &str,
    stand_id: &str,
    show_id: &str,
    build_id: &str,
    mode: &str,
) -> Value {
    json!({
        "schema_version": "pslc.event.v1",
        "event_class": event_class,
        "occurred_at": "2026-12-22T14:00:00Z",
        "environment": environment,
        "object_id": object_id,
        "stand_id": stand_id,
        "show_id": show_id,
        "build_id": build_id,
        "mode": mode,
        "provenance": {"source": "pager", "record": "evt-1"},
        "source_refs": ["pager://alerts/1"],
        "origin_ref": "pager://alerts/1"
    })
}

#[tokio::test]
async fn accepted_signal_binds_once_and_excludes_stale_replays() {
    let url = test_support::ephemeral_db_url().await;
    let pool = PgPoolOptions::new()
        .max_connections(8)
        .connect(&url)
        .await
        .expect("real PostgreSQL is required");
    let app = router(pool.clone()).await.unwrap();

    let source_id = Uuid::new_v4();
    let org_id = Uuid::new_v4();
    let org_slug = format!("psdm_{}", Uuid::new_v4().simple());
    sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')")
        .bind(org_id)
        .bind(format!("psdm-system-{org_id}"))
        .bind(&org_slug)
        .execute(&pool)
        .await
        .unwrap();
    let token = Uuid::new_v4().to_string();
    register_source(&pool, source_id, org_id, "pager", &token, true)
        .await
        .unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let environment = format!("env-{suffix}");
    let stand_id = format!("stand-{suffix}");
    let object_id = "lkk-demo";
    let show_id = "show-1";
    let event_class = "lkk.configuration_failure";
    let regulation_key = format!("lkk-workflow-{suffix}");
    let execution_project_id = Uuid::new_v4();

    set_environment_access(&pool, &environment, true, 3600).await.unwrap();
    set_demo_stand(&pool, &stand_id, &environment, object_id, show_id, "build-b", true)
        .await
        .unwrap();
    set_demo_route(&pool, event_class, &environment, &regulation_key, execution_project_id, 3600)
        .await
        .unwrap();
    let regulation = publish_regulation(
        &pool,
        NewRegulation {
            regulation_key: regulation_key.clone(),
            service: "lkk".to_owned(),
            owner: "owner-a".to_owned(),
            environment: environment.clone(),
            context_snapshot: "snapshot-live".to_owned(),
            success_criteria: json!({"health": "ok"}),
            limits: json!({"attempts": 2}),
            steps: vec![
                WorkflowStep { name: "triage".to_owned(), depends_on: vec![] },
                WorkflowStep { name: "validate".to_owned(), depends_on: vec!["triage".to_owned()] },
            ],
        },
    )
    .await
    .unwrap();

    let body = event_body(event_class, &environment, object_id, &stand_id, show_id, "build-b", "live");
    let path = format!("/sources/{source_id}/events");
    let (first_status, first) = send(
        app.clone(),
        "POST",
        path.clone(),
        &token,
        Some(json!({"external_event_id": "evt-1", "body": body})),
    )
    .await;
    assert_eq!(first_status, StatusCode::CREATED, "{first}");
    let work_item_id = first["id"].as_str().unwrap().to_owned();
    let (second_status, second) = send(
        app.clone(),
        "POST",
        path.clone(),
        &token,
        Some(json!({"external_event_id": "evt-1", "body": body})),
    )
    .await;
    assert_eq!(second_status, StatusCode::OK, "{second}");
    assert_eq!(second["id"], first["id"], "a duplicate delivery returns the same work item id");

    let card = bind_intake_item(&pool, Uuid::parse_str(&work_item_id).unwrap())
        .await
        .unwrap()
        .expect("accepted demo signal binds a work item");
    assert_eq!(card.status, "bound");
    assert_eq!(card.source_name, "pager");
    assert_eq!(card.mode, "live");
    assert_eq!(card.environment, environment);
    assert_eq!(card.object_id, object_id);
    assert_eq!(card.show_id, show_id);
    assert_eq!(card.regulation_key.as_deref(), Some(regulation_key.as_str()));
    assert_eq!(card.regulation_version, Some(regulation.version));
    assert_eq!(card.attempts.len(), 1, "two deliveries and a resumed controller give one attempt");
    assert_eq!(card.initial_attempt_id, Some(card.attempts[0].id));
    assert_eq!(card.attempts[0].request_id, Uuid::parse_str(&work_item_id).unwrap());
    assert_eq!(card.attempts[0].execution_project_id, execution_project_id);
    assert_eq!(card.origin_ref, "pager://alerts/1");

    let (show_status, shown) = send(
        app.clone(),
        "GET",
        format!("/sources/{source_id}/work-items/{work_item_id}"),
        &token,
        None,
    )
    .await;
    assert_eq!(show_status, StatusCode::OK, "{shown}");
    assert_eq!(shown["id"], work_item_id);
    assert_eq!(shown["source"], "pager", "the card exposes the source");
    assert_eq!(shown["mode"], "live", "the card exposes the mode");
    assert_eq!(shown["attempts"].as_array().unwrap().len(), 1);
    assert_eq!(shown["initial_attempt_id"], card.attempts[0].id.to_string());

    let changed = event_body(event_class, &environment, object_id, &stand_id, show_id, "build-a", "live");
    let (conflict_status, _) = send(
        app.clone(),
        "POST",
        path.clone(),
        &token,
        Some(json!({"external_event_id": "evt-1", "body": changed})),
    )
    .await;
    assert_eq!(conflict_status, StatusCode::CONFLICT, "a different body under the same key is refused");
    let attempts: i64 = sqlx::query_scalar("SELECT count(*) FROM pslc_workflow_attempt WHERE instance_id = $1")
        .bind(card.workflow_instance_id.unwrap())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(attempts, 1);

    // A saved replay whose build is already healthy must not open the repair route.
    set_demo_stand(&pool, &stand_id, &environment, object_id, show_id, "build-a", false)
        .await
        .unwrap();
    let healthy = event_body(event_class, &environment, object_id, &stand_id, show_id, "build-a", "replay");
    let (healthy_status, healthy_item) = send(
        app.clone(),
        "POST",
        path.clone(),
        &token,
        Some(json!({"external_event_id": "evt-2", "body": healthy})),
    )
    .await;
    assert_eq!(healthy_status, StatusCode::CREATED, "{healthy_item}");
    let healthy_id = healthy_item["id"].as_str().unwrap();
    let (_, healthy_card) = send(
        app.clone(),
        "GET",
        format!("/sources/{source_id}/work-items/{healthy_id}"),
        &token,
        None,
    )
    .await;
    assert_eq!(healthy_card["status"], "excluded");
    assert_eq!(healthy_card["exclusion_reason"], "build_already_healthy");
    assert_eq!(healthy_card["mode"], "replay");
    assert_eq!(healthy_card["attempts"].as_array().unwrap().len(), 0);
    let excluded_instances: i64 = sqlx::query_scalar("SELECT count(*) FROM pslc_workflow_instance WHERE request_id = $1")
        .bind(Uuid::parse_str(healthy_id).unwrap())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(excluded_instances, 0, "an excluded replay must not dispatch a workflow instance");

    // A saved signal pointing at another stand is also excluded with a visible reason.
    let foreign = event_body(event_class, &environment, object_id, "other-stand", show_id, "build-b", "replay");
    let (foreign_status, foreign_item) = send(
        app.clone(),
        "POST",
        path,
        &token,
        Some(json!({"external_event_id": "evt-3", "body": foreign})),
    )
    .await;
    assert_eq!(foreign_status, StatusCode::CREATED, "{foreign_item}");
    let foreign_id = foreign_item["id"].as_str().unwrap();
    let (_, foreign_card) = send(
        app,
        "GET",
        format!("/sources/{source_id}/work-items/{foreign_id}"),
        &token,
        None,
    )
    .await;
    assert_eq!(foreign_card["status"], "excluded");
    assert_eq!(foreign_card["exclusion_reason"], "unknown_stand");
    assert_eq!(foreign_card["attempts"].as_array().unwrap().len(), 0);
}
