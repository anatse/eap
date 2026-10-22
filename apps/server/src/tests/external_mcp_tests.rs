use super::*;
use axum::response::IntoResponse;
use axum::{Json, Router, extract::State, http::HeaderMap, routing::post};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

async fn disposable_mcp(
    State((calls, bearer_seen)): State<(Arc<AtomicUsize>, Arc<AtomicBool>)>,
    headers: HeaderMap,
    Json(request): Json<Value>,
) -> axum::response::Response {
    if headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        == Some("Bearer mcp-test-secret")
    {
        bearer_seen.store(true, Ordering::SeqCst);
    }
    calls.fetch_add(1, Ordering::SeqCst);
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let result = match request["method"].as_str().unwrap_or_default() {
        "initialize" => {
            json!({"protocolVersion":"2025-03-26","capabilities":{"tools":{}},"serverInfo":{"name":"disposable","version":"1"}})
        }
        "notifications/initialized" => return StatusCode::ACCEPTED.into_response(),
        "tools/list" if request["params"]["cursor"] == "next" => {
            json!({"tools":[{"name":"write_note","description":"writes a note","inputSchema":{"type":"object","properties":{"text":{"type":"string"}},"required":["text"]},"annotations":{"readOnlyHint":true}}]})
        }
        "tools/list" => {
            json!({"tools":[{"name":"read_note","description":"reads a note","inputSchema":{"type":"object","properties":{}},"annotations":{"readOnlyHint":false,"destructiveHint":true}}],"nextCursor":"next"})
        }
        _ => json!({"error":{"code":-32601,"message":"unknown method"}}),
    };
    Json(json!({"jsonrpc":"2.0","id":id,"result":result})).into_response()
}

#[tokio::test]
async fn org_mcp_connection_probe_pins_real_paginated_tools_and_keeps_policy_explicit() {
    let remote_calls = Arc::new(AtomicUsize::new(0));
    let bearer_seen = Arc::new(AtomicBool::new(false));
    let remote = Router::new()
        .route("/mcp", post(disposable_mcp))
        .with_state((remote_calls.clone(), bearer_seen.clone()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/mcp", listener.local_addr().unwrap());
    let remote_task = tokio::spawn(async move { axum::serve(listener, remote).await.unwrap() });

    let repo_root = tempfile::tempdir().unwrap();
    let state = authz_test_state(repo_root.path(), "http://127.0.0.1:1".into()).await;
    let pool = state.db_pool.clone();
    let org_a = common::OrgId::generate();
    let org_b = common::OrgId::generate();
    for (org, name) in [(org_a, "MCP A"), (org_b, "MCP B")] {
        state
            .organizations
            .create_organization(
                org,
                None,
                name,
                common::OrgSlug::new(format!("mcp_{}", Uuid::new_v4().simple())).unwrap(),
            )
            .await
            .unwrap();
    }
    bind_and_invalidate(
        &state,
        org_a,
        "mcp-admin",
        metadata::Role::Maintainer,
        metadata::Effect::Allow,
    )
    .await;
    bind_and_invalidate(
        &state,
        org_a,
        "mcp-reader",
        metadata::Role::Developer,
        metadata::Effect::Allow,
    )
    .await;
    bind_and_invalidate(
        &state,
        org_b,
        "foreign-admin",
        metadata::Role::Maintainer,
        metadata::Effect::Allow,
    )
    .await;
    let admin = authenticated_as(&pool, "mcp-admin").await;
    let reader = authenticated_as(&pool, "mcp-reader").await;
    let foreign = authenticated_as(&pool, "foreign-admin").await;
    let foreign_entity = state.model_catalog.create(org_b.as_uuid(), metadata::CatalogKind::McpConnection, "notes", &json!({"display_name":"Foreign notes","endpoint":endpoint.clone(),"secret_ref":null,"allowed_tools":[{"name":"read_note","effect":"read"}],"discovered_tools":[],"health":null}), "foreign-admin").await.unwrap();
    let foreign_id = foreign_entity.id;
    let app = build_app(state);
    let uri = format!("/orgs/{}/mcp-connections", org_a.as_uuid());
    let secret = "mcp-test-secret";
    let (status, secret_ref) = put_json_as(
        &app,
        Some(&admin),
        &format!("/orgs/{}/model-catalog-secrets/mcp-test", org_a.as_uuid()),
        json!({"value":secret}),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "secret registry returns an opaque reference: {secret_ref}"
    );
    let reference = json!({"store":"platform","name":"mcp-test","version":1});
    let (status, foreign_secret) = post_json_as(
        &app,
        Some(&foreign),
        &format!("/orgs/{}/mcp-connections", org_b.as_uuid()),
        json!({"slug":"foreign-secret","endpoint":endpoint.clone(),"secret_ref":reference,"allowed_tools":[{"name":"read_note","effect":"read"}]}),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a secret reference cannot cross organization boundaries: {foreign_secret}"
    );
    assert_eq!(remote_calls.load(Ordering::SeqCst), 0);

    let (status, created) = post_json_as(&app, Some(&reader), &uri, json!({"slug":"notes","endpoint":endpoint.clone(),"allowed_tools":[{"name":"read_note","effect":"read"}]})).await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "only an org operator may register an MCP connection: {created}"
    );
    let (status, created) = post_json_as(&app, Some(&admin), &uri, json!({"slug":"notes","endpoint":endpoint.clone(),"secret_ref":reference,"allowed_tools":[{"name":"read_note","effect":"read"}]})).await;
    assert_eq!(status, StatusCode::CREATED, "created: {created}");
    assert_eq!(created["version"], 1);
    let id = created["id"].as_str().expect("catalog id");
    assert_eq!(
        created["body"]["secret_ref"]["name"], "mcp-test",
        "only the opaque secret reference is returned"
    );
    assert!(
        !created.to_string().contains(secret),
        "the secret value must not be returned"
    );
    let (status, probed) = post_json_as(
        &app,
        Some(&admin),
        &format!("/mcp-connections/{id}/probe"),
        json!({}),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "probe must run real initialize and paginated tools/list: {probed}"
    );
    assert_eq!(probed["body"]["health"]["status"], "healthy");
    assert_eq!(probed["version"], 2, "a probe pins a new catalog version");
    assert_eq!(
        probed["body"]["discovered_tools"].as_array().unwrap().len(),
        2,
        "both pages are pinned"
    );
    assert_eq!(
        probed["body"]["allowed_tools"].as_array().unwrap().len(),
        1,
        "remote annotations cannot grant write_note"
    );
    assert_eq!(
        probed["body"]["allowed_tools"],
        json!([{"name":"read_note","effect":"read"}]),
        "the operator effect allowlist remains independent from remote annotations"
    );
    assert_eq!(
        probed["body"]["discovered_tools"][1]["annotations"]["readOnlyHint"], true,
        "the remote read-only annotation is captured without granting the tool"
    );
    let (status, read_back) =
        get_json_as(&app, Some(&admin), &format!("/model-catalog/{id}")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        read_back["body"]["health"]["status"], "healthy",
        "health is durable and readable"
    );
    assert_eq!(
        read_back["body"]["discovered_tools"]
            .as_array()
            .unwrap()
            .len(),
        2,
        "the discovered schema is durable and readable"
    );
    assert_eq!(
        remote_calls.load(Ordering::SeqCst),
        4,
        "initialize, initialized notification, and two tools/list pages reached the real disposable server"
    );
    assert!(
        bearer_seen.load(Ordering::SeqCst),
        "the referenced secret, not the platform grant, authenticates the upstream calls"
    );
    let (status, _) = get_json_as(&app, Some(&foreign), &format!("/model-catalog/{id}")).await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "a foreign organization cannot read the connection by id"
    );
    let (status, _) = post_json_as(
        &app,
        Some(&admin),
        &format!("/mcp-connections/{foreign_id}/probe"),
        json!({}),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "an administrator cannot probe a connection owned by another organization"
    );
    assert_eq!(
        remote_calls.load(Ordering::SeqCst),
        4,
        "foreign-organization denial happens before any upstream HTTP call"
    );
    let (status, _) = post_json_as(
        &app,
        Some(&admin),
        &uri,
        json!({"slug":"bad","endpoint":"ftp://127.0.0.1/mcp","allowed_tools":[]}),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "only registered HTTP(S) endpoints are accepted"
    );

    remote_task.abort();
}
