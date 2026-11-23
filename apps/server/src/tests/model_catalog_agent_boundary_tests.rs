//! model-catalog-selfservice (REQ-MCS-002): exercise the agent boundary through
//! the actual router and real PAT verification, not a second policy implementation.

use super::*;

fn catalog_provider(url: &str) -> serde_json::Value {
    serde_json::json!({
        "display_name": "Boundary provider",
        "kind": "openai-compatible",
        "base_url": url,
        "secret_ref": {"store": "kubernetes", "name": "boundary-key", "version": 1},
        "external": false,
        "enabled": true
    })
}

#[tokio::test]
async fn agent_tools_endpoint_lists_the_registered_catalog_tools() {
    let (_state, app, _org_id, _agent, human, _guard) = boundary_fixture().await;
    let (status, response) = get_json_as(&app, Some(&human), "/agent-tools").await;
    assert_eq!(status, StatusCode::OK, "agent tool listing: {response}");
    let listed: std::collections::BTreeSet<String> = response.as_array().into_iter().flatten()
        .filter_map(|tool| tool["name"].as_str().map(str::to_owned)).collect();
    let registered: std::collections::BTreeSet<String> = agentgw::AgentGateway::registered_tool_names().into_iter()
        .map(|tool| tool.name).collect();
    assert_eq!(listed, registered, "GET /agent-tools must expose the live MCP tool router surface");
    for name in ["list_model_catalog", "create_model_catalog_entity", "update_model_catalog_entity", "verify_model_deployment", "list_provider_models"] {
        assert!(listed.contains(name), "GET /agent-tools must include {name}");
    }
}

async fn boundary_fixture() -> (AppState, Router, common::OrgId, String, String, tempfile::TempDir) {
    let repo_root = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
    let org_id = common::OrgId::generate();
    state.organizations.create_organization(
        org_id,
        None,
        "Catalog boundary",
        common::OrgSlug::new(format!("catalog_boundary_{}", Uuid::new_v4().simple())).unwrap(),
    ).await.unwrap();

    let agent_subject = format!("catalog-agent-{}", Uuid::new_v4().simple());
    let human_subject = format!("catalog-human-{}", Uuid::new_v4().simple());
    bind_and_invalidate(&state, org_id, &agent_subject, metadata::Role::Owner, metadata::Effect::Allow).await;
    bind_and_invalidate(&state, org_id, &human_subject, metadata::Role::Owner, metadata::Effect::Allow).await;
    let pool = state.db_pool.clone();
    let agent = auth::pat::create_agent(&pool, &agent_subject, "catalog boundary agent", None).await.unwrap();
    let human = auth::pat::create(&pool, &human_subject, "catalog boundary human", None).await.unwrap();
    let basic = |token: String| format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{token}")));
    let app = build_app(state.clone());
    (state, app, org_id, basic(agent.token), basic(human.token), repo_root)
}

#[tokio::test]
async fn agent_cannot_create_provider_and_human_can() {
    let (_state, app, org_id, agent, human, _guard) = boundary_fixture().await;
    let uri = format!("/orgs/{}/model-catalog", org_id.as_uuid());
    let request = serde_json::json!({"kind":"provider","slug":"boundary-provider","body":catalog_provider("http://provider.test/v1")});

    let (status, refusal) = post_json_as(&app, Some(&agent), &uri, request.clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "agent refusal: {refusal}");
    assert!(refusal.as_str().unwrap_or_default().contains("agent"), "refusal must name the boundary: {refusal}");

    let (status, created) = post_json_as(&app, Some(&human), &uri, request).await;
    assert_eq!(status, StatusCode::CREATED, "human remains able to create providers: {created}");
}

#[tokio::test]
async fn agent_catalog_reads_hide_secret_references() {
    let (state, app, org_id, agent, human, _guard) = boundary_fixture().await;
    let provider = state.model_catalog.create(
        org_id.as_uuid(),
        metadata::CatalogKind::Provider,
        "boundary-read-provider",
        &catalog_provider("http://provider.test/v1"),
        "catalog-human",
    ).await.unwrap();
    let deployment = state.model_catalog.create(
        org_id.as_uuid(),
        metadata::CatalogKind::Deployment,
        "boundary-read-deployment",
        &serde_json::json!({"provider":"boundary-read-provider","model_id":"test-model","compatibility_profile":"openai-chat-completions-v1","capabilities":[],"max_concurrency":1,"enabled":false}),
        "catalog-human",
    ).await.unwrap();
    let connection = state.model_catalog.create(
        org_id.as_uuid(),
        metadata::CatalogKind::McpConnection,
        "boundary-read-mcp",
        &serde_json::json!({"display_name":"Boundary MCP","endpoint":"https://mcp.test","secret_ref":{"store":"platform","name":"boundary-key","version":1},"allowed_tools":[{"name":"read_note","effect":"read"}],"discovered_tools":[],"health":null}),
        "catalog-human",
    ).await.unwrap();
    let uri = format!("/orgs/{}/model-catalog", org_id.as_uuid());

    let (status, agent_rows) = get_json_as(&app, Some(&agent), &uri).await;
    assert_eq!(status, StatusCode::OK, "agent can continue reading the catalog: {agent_rows}");
    assert!(agent_rows.to_string().contains("Boundary provider"), "agent rows: {agent_rows}");
    assert!(!agent_rows.to_string().contains("secret_ref"), "agent response must omit the secret source: {agent_rows}");
    assert!(!agent_rows.to_string().contains("boundary-key"), "agent response must omit the secret name: {agent_rows}");

    let human_uri = format!("/model-catalog/{}", provider.id);
    let (status, human_entity) = get_json_as(&app, Some(&human), &human_uri).await;
    assert_eq!(status, StatusCode::OK, "human read behavior is preserved: {human_entity}");
    assert_eq!(human_entity["body"]["secret_ref"]["name"], "boundary-key");

    let mcp_uri = format!("/mcp-connections/{}", connection.id);
    let (status, agent_connection) = get_json_as(&app, Some(&agent), &mcp_uri).await;
    assert_eq!(status, StatusCode::OK, "agent can read the non-secret MCP metadata: {agent_connection}");
    assert!(!agent_connection.to_string().contains("secret_ref"), "MCP read must omit the secret source: {agent_connection}");

    let gateway_uri = format!("/model-catalog/{}/gateway-key", deployment.id);
    let (status, gateway_key) = get_json_as(&app, Some(&agent), &gateway_uri).await;
    assert_eq!(status, StatusCode::OK, "the projection endpoint must be exercised: {gateway_key}");
    assert_eq!(gateway_key["key"], "configured");
    assert!(!gateway_key.to_string().contains("boundary-key"), "gateway status must not disclose secret source: {gateway_key}");
}

#[tokio::test]
async fn mcp_list_model_catalog_projects_entities_and_hides_deleted_by_default() {
    let (state, app, org_id, agent, _human, _guard) = boundary_fixture().await;
    let pat = base64::engine::general_purpose::STANDARD
        .decode(agent.strip_prefix("Basic ").unwrap())
        .unwrap();
    let pat = String::from_utf8(pat).unwrap();
    let (_, pat) = pat.split_once(':').unwrap();
    let agent_bearer = format!("Bearer {pat}");
    let provider_slug = format!("mcp-read-provider-{}", Uuid::new_v4().simple());
    let deployment_slug = format!("mcp-read-deployment-{}", Uuid::new_v4().simple());
    let deleted_slug = format!("mcp-read-deleted-{}", Uuid::new_v4().simple());
    let provider = state.model_catalog.create(
        org_id.as_uuid(),
        metadata::CatalogKind::Provider,
        &provider_slug,
        &serde_json::json!({
            "display_name": "MCP read provider",
            "kind": "openai-compatible",
            "base_url": "http://provider.test/v1",
            "secret_ref": {"store": "kubernetes", "name": "mcp-read-key", "version": 1},
            "external": false,
            "enabled": true
        }),
        "catalog-human",
    ).await.unwrap();
    sqlx::query(
        "UPDATE catalog_entity_version SET body = body || jsonb_build_object('credential_ref', $1) WHERE entity_id = $2 AND version = 1",
    )
    .bind("vault://mcp-read-key")
    .bind(provider.id)
    .execute(&state.db_pool)
    .await
    .unwrap();
    let deployment = state.model_catalog.create(
        org_id.as_uuid(),
        metadata::CatalogKind::Deployment,
        &deployment_slug,
        &serde_json::json!({
            "provider": provider_slug,
            "model_id": "test-model",
            "compatibility_profile": "openai-chat-completions-v1",
            "capabilities": [],
            "max_concurrency": 1,
            "enabled": false
        }),
        "catalog-human",
    ).await.unwrap();
    // 3ec7101f5 made a runtime's profile reference validated on write, so the
    // deleted runtime below can only be created against a profile that exists
    // in this organization; the profile itself stays uninteresting to the
    // listing assertions, which are about the deleted runtime.
    let image = seed_image(&state.model_catalog, org_id.as_uuid()).await;
    state.model_catalog.create(
        org_id.as_uuid(),
        metadata::CatalogKind::Profile,
        "read-test-profile",
        &serde_json::json!({
            "display_name": "Read test profile",
            "purpose": "The profile the deleted runtime references",
            "ready": false,
            "capabilities": [],
            "isolation": "standard",
            "image": image,
            "service_account": "managed-agent-worker",
            "cpu_limit": "1",
            "memory_limit": "4Gi",
            "deadline_seconds": 900,
            "max_model_rounds": 32,
            "max_tool_calls": 256
        }),
        "catalog-human",
    ).await.unwrap();
    let deleted = state.model_catalog.create(
        org_id.as_uuid(),
        metadata::CatalogKind::Runtime,
        &deleted_slug,
        &serde_json::json!({
            "profile_id": "read-test-profile",
            "profile_version": 1,
            "role": "explore",
            "deployment": deployment_slug,
            "priority": 100,
            "max_concurrency": 1,
            "enabled": false
        }),
        "catalog-human",
    ).await.unwrap();
    state.model_catalog.delete(deleted.id, 1, "catalog-human").await.unwrap();

    let session = mcp_initialize(&app).await;
    let response = mcp_call_tool(
        &app,
        &session,
        Some(&agent_bearer),
        "list_model_catalog",
        serde_json::json!({"organization_id": org_id.as_uuid()}),
    ).await;
    let entities = &response["result"]["structuredContent"]["entities"];
    assert!(entities.is_array(), "tool response: {response}");
    let rows = entities.as_array().unwrap();
    let provider_row = rows.iter().find(|row| row["id"] == provider.id.to_string()).expect("provider is readable");
    let deployment_row = rows.iter().find(|row| row["id"] == deployment.id.to_string()).expect("deployment is readable");
    assert_eq!(provider_row["body"]["display_name"], "MCP read provider");
    assert_eq!(deployment_row["body"]["model_id"], "test-model");
    assert!(!response.to_string().contains("credential_ref"), "secret source leaked: {response}");
    assert!(!response.to_string().contains("secret_ref"), "secret source leaked: {response}");
    assert!(!response.to_string().contains("mcp-read-key"), "secret name leaked: {response}");
    assert!(!rows.iter().any(|row| row["slug"] == deleted_slug), "deleted entity should be hidden: {response}");

    let including_deleted = mcp_call_tool(
        &app,
        &session,
        Some(&agent_bearer),
        "list_model_catalog",
        serde_json::json!({"organization_id": org_id.as_uuid(), "include_deleted": true}),
    ).await;
    let rows = including_deleted["result"]["structuredContent"]["entities"].as_array().unwrap();
    assert!(rows.iter().any(|row| row["slug"] == deleted_slug), "explicit include_deleted should show it: {including_deleted}");
}

#[tokio::test]
async fn mcp_agent_creates_deployment_verifies_it_then_enables_it_without_risk_acceptance() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    let chat_calls = Arc::new(AtomicUsize::new(0));
    let model_app = {
        let chat_calls = chat_calls.clone();
        Router::new()
            .route("/v1/models", axum::routing::get(|| async { axum::Json(serde_json::json!({"data": [{"id":"mcp-model"}]})) }))
            .route("/v1/chat/completions", axum::routing::post(move || {
                let chat_calls = chat_calls.clone();
                async move {
                    chat_calls.fetch_add(1, Ordering::SeqCst);
                    let payload = serde_json::json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "call-1", "function": {"name": "echo", "arguments": "{\"text\":\"ping\"}"}}]}}], "usage": {"prompt_tokens": 1, "completion_tokens": 2}});
                    ([("content-type", "text/event-stream")], format!("data: {payload}\n\ndata: [DONE]\n\n"))
                }
            }))
    };
    let model_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let model_url = format!("http://127.0.0.1:{}/v1", model_listener.local_addr().unwrap().port());
    tokio::spawn(async move { axum::serve(model_listener, model_app).await.unwrap() });

    let (state, app, org_id, agent, human, _guard) = boundary_fixture().await;
    let provider_slug = format!("mcp-write-provider-{}", Uuid::new_v4().simple());
    let secret_uri = format!("/orgs/{}/model-catalog-secrets/mcp-write-key", org_id.as_uuid());
    let (secret_status, secret_result) = put_json_as(&app, Some(&human), &secret_uri, serde_json::json!({"value":"mcp-provider-key"})).await;
    assert_eq!(secret_status, StatusCode::OK, "provider key setup: {secret_result}");
    state.model_catalog.create(org_id.as_uuid(), metadata::CatalogKind::Provider, &provider_slug,
        &serde_json::json!({"display_name":"MCP write provider","kind":"openai-compatible","base_url":model_url,"secret_ref":{"store":"platform","name":"mcp-write-key","version":1},"external":true,"enabled":true}), "fixture-human").await.unwrap();
    let session = mcp_initialize(&app).await;
    let decoded = base64::engine::general_purpose::STANDARD.decode(agent.strip_prefix("Basic ").unwrap()).unwrap();
    let decoded = String::from_utf8(decoded).unwrap();
    let (_, token) = decoded.split_once(':').unwrap();
    let bearer = format!("Bearer {token}");
    let listed = mcp_call_tool(&app, &session, Some(&bearer), "list_provider_models", serde_json::json!({
        "organization_id": org_id.as_uuid(), "provider_slug": provider_slug
    })).await;
    assert_eq!(listed["result"]["structuredContent"]["models"], serde_json::json!(["mcp-model"]), "provider model ids are normalized for MCP: {listed}");
    let missing_provider = mcp_call_tool(&app, &session, Some(&bearer), "list_provider_models", serde_json::json!({
        "organization_id": org_id.as_uuid(), "provider_slug": "missing-provider"
    })).await;
    assert!(missing_provider.to_string().contains("not found"), "MCP names a missing provider: {missing_provider}");
    let created = mcp_call_tool(&app, &session, Some(&bearer), "create_model_catalog_entity", serde_json::json!({
        "organization_id": org_id.as_uuid(), "kind":"deployment", "slug":"mcp-write-deployment",
        "body":{"provider":provider_slug,"model_id":"mcp-model","compatibility_profile":"openai-chat-completions-v1","capabilities":["tool_calling"],"max_concurrency":1,"enabled":false}
    })).await;
    let entity = &created["result"]["structuredContent"];
    assert!(entity["id"].is_string(), "agent-created deployment: {created}");
    let id = entity["id"].as_str().unwrap();

    let missing_profile = mcp_call_tool(&app, &session, Some(&bearer), "create_model_catalog_entity", serde_json::json!({
        "organization_id": org_id.as_uuid(), "kind":"runtime", "slug":"mcp-write-runtime",
        "body":{"profile_id":"missing-profile","profile_version":1,"role":"explore","deployment":"mcp-write-deployment","priority":100,"max_concurrency":1,"enabled":false}
    })).await;
    assert!(missing_profile["error"].is_object() || missing_profile["result"]["isError"] == true, "runtime must reference an existing profile: {missing_profile}");

    let refused = mcp_call_tool(&app, &session, Some(&bearer), "update_model_catalog_entity", serde_json::json!({
        "id":id,"expected_version":1,"body":{"provider":provider_slug,"model_id":"mcp-model","compatibility_profile":"openai-chat-completions-v1","capabilities":["tool_calling"],"max_concurrency":1,"enabled":true}
    })).await;
    assert!(refused["error"].is_object() || refused["result"]["isError"] == true, "enable before verification must be refused: {refused}");
    let risk = mcp_call_tool(&app, &session, Some(&bearer), "update_model_catalog_entity", serde_json::json!({
        "id":id,"expected_version":1,"body":{"provider":provider_slug,"model_id":"mcp-model","compatibility_profile":"openai-chat-completions-v1","capabilities":["tool_calling"],"max_concurrency":1,"enabled":true},"accept_unverified":true
    })).await;
    assert_eq!(risk["result"]["isError"], true, "accept_unverified must be rejected by the tool schema: {risk}");

    let verified = mcp_call_tool(&app, &session, Some(&bearer), "verify_model_deployment", serde_json::json!({"id":id})).await;
    assert_eq!(verified["result"]["structuredContent"]["ok"], true, "verification result: {verified}");
    let enabled = mcp_call_tool(&app, &session, Some(&bearer), "update_model_catalog_entity", serde_json::json!({
        "id":id,"expected_version":1,"body":{"provider":provider_slug,"model_id":"mcp-model","compatibility_profile":"openai-chat-completions-v1","capabilities":["tool_calling"],"max_concurrency":1,"enabled":true}
    })).await;
    assert_eq!(enabled["result"]["structuredContent"]["version"], 2, "verified deployment can be enabled: {enabled}");
    assert!(chat_calls.load(Ordering::SeqCst) > 0, "verification must contact the fake provider");
    let audit: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox WHERE topic = $1 AND repo_id = $2 AND payload->>'action' = 'versioned'")
        .bind(events::MODEL_CATALOG_CHANGED_TOPIC).bind(org_id.as_uuid()).fetch_one(&state.db_pool).await.unwrap();
    assert_eq!(audit, 1, "agent version writes are audited through the shared service");
    assert!(!enabled.to_string().contains("mcp-write-key"), "the agent response must not expose secret references");
}

#[tokio::test]
async fn agent_cannot_create_image_registry_or_mcp_connection() {
    let (_state, app, org_id, agent, human, _guard) = boundary_fixture().await;
    let uri = format!("/orgs/{}/model-catalog", org_id.as_uuid());
    for kind in ["image", "registry", "mcp_connection"] {
        let (status, refusal) = post_json_as(&app, Some(&agent), &uri, serde_json::json!({"kind":kind,"slug":format!("boundary-{kind}"),"body":{}})).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "agent cannot create {kind}: {refusal}");
        assert!(refusal.as_str().unwrap_or_default().contains("agents"), "named {kind} refusal: {refusal}");
    }
    let mcp_uri = format!("/orgs/{}/mcp-connections", org_id.as_uuid());
    let mcp_body = serde_json::json!({"slug":"boundary-mcp","endpoint":"http://mcp.test","secret_ref":{"store":"platform","name":"mcp-key","version":1},"allowed_tools":[{"name":"read_note","effect":"read"}]});
    let (status, refusal) = post_json_as(&app, Some(&agent), &mcp_uri, mcp_body.clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "the dedicated MCP connection route is human-only: {refusal}");
    let (status, created) = post_json_as(&app, Some(&human), &mcp_uri, serde_json::json!({"slug":"boundary-mcp-human","endpoint":"http://mcp.test","allowed_tools":[{"name":"read_note","effect":"read"}]})).await;
    assert_eq!(status, StatusCode::CREATED, "human connection creation is preserved: {created}");
}

#[tokio::test]
async fn agent_cannot_edit_provider_registry_or_image() {
    let (state, app, org_id, agent, _human, _guard) = boundary_fixture().await;
    let provider = state.model_catalog.create(org_id.as_uuid(), metadata::CatalogKind::Provider, "boundary-edit-provider", &catalog_provider("http://provider.test/v1"), "catalog-human").await.unwrap();
    let registry = state.model_catalog.create(org_id.as_uuid(), metadata::CatalogKind::Registry, "boundary-edit-registry", &serde_json::json!({"display_name":"Registry","url":"https://registry.test","discovery":{},"enabled":true}), "catalog-human").await.unwrap();
    let image = state.model_catalog.create(org_id.as_uuid(), metadata::CatalogKind::Image, "boundary-edit-image", &serde_json::json!({"display_name":"Image","registry":"boundary-edit-registry","reference":"registry.test/team/image@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","roles":["coding"]}), "catalog-human").await.unwrap();
    for entity in [provider, registry, image] {
        let uri = format!("/model-catalog/{}", entity.id);
        let (status, refusal) = put_json_as(&app, Some(&agent), &uri, serde_json::json!({"expected_version":1,"body":entity.body})).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "agent cannot edit {}: {refusal}", entity.kind.as_str());
    }
}

#[tokio::test]
async fn agent_cannot_list_or_change_platform_secrets() {
    let (_state, app, org_id, agent, _human, _guard) = boundary_fixture().await;
    let list_uri = format!("/orgs/{}/model-catalog-secrets", org_id.as_uuid());
    let (status, response) = get_json_as(&app, Some(&agent), &list_uri).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "secret names are not agent-readable: {response}");
    let put_uri = format!("/orgs/{}/model-catalog-secrets/agent-secret", org_id.as_uuid());
    let (status, response) = put_json_as(&app, Some(&agent), &put_uri, serde_json::json!({"value":"a secret the agent must not write"})).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "agent secret writes are refused: {response}");
    assert!(!response.to_string().contains("a secret the agent must not write"), "the request body must not echo in an error");
}

#[tokio::test]
async fn agent_cannot_accept_unverified_risk() {
    let (state, app, org_id, agent, human, _guard) = boundary_fixture().await;
    state.model_catalog.create(
        org_id.as_uuid(),
        metadata::CatalogKind::Provider,
        "boundary-risk-provider",
        &catalog_provider("http://provider.test/v1"),
        "catalog-human",
    ).await.unwrap();
    let deployment = serde_json::json!({
        "provider":"boundary-risk-provider",
        "model_id":"test-model",
        "compatibility_profile":"openai-chat-completions-v1",
        "capabilities":[],
        "max_concurrency":1,
        "enabled":true
    });
    let uri = format!("/orgs/{}/model-catalog", org_id.as_uuid());
    let (status, refusal) = post_json_as(
        &app,
        Some(&agent),
        &uri,
        serde_json::json!({"kind":"deployment","slug":"boundary-risk-deployment","body":deployment,"accept_unverified":true,"reason":"agent attempt"}),
    ).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "agent risk acceptance must be refused: {refusal}");
    assert!(refusal.as_str().unwrap_or_default().contains("risk"), "refusal must name the restriction: {refusal}");

    let (status, created) = post_json_as(
        &app,
        Some(&human),
        &uri,
        serde_json::json!({"kind":"deployment","slug":"boundary-risk-human","body":deployment,"accept_unverified":true,"reason":"human decision"}),
    ).await;
    assert_eq!(status, StatusCode::CREATED, "human risk acceptance behavior is preserved: {created}");
}

#[tokio::test]
async fn agent_cannot_delete_any_catalog_entity() {
    let (state, app, org_id, agent, human, _guard) = boundary_fixture().await;
    state.model_catalog.create(org_id.as_uuid(), metadata::CatalogKind::Registry, "boundary-delete-registry", &serde_json::json!({"display_name":"Registry","url":"https://registry.test","discovery":{},"enabled":true}), "catalog-human").await.unwrap();
    state.model_catalog.create(org_id.as_uuid(), metadata::CatalogKind::Image, "boundary-delete-image", &serde_json::json!({"display_name":"Image","registry":"boundary-delete-registry","reference":format!("registry.test/team/image@sha256:{}", "0".repeat(64)),"roles":["coding"],"stack_tags":[],"tags":[]}), "catalog-human").await.unwrap();
    let entity = state.model_catalog.create(
        org_id.as_uuid(),
        metadata::CatalogKind::Profile,
        "boundary-delete-profile",
        &serde_json::json!({"display_name":"Boundary profile","purpose":"test","ready":true,"capabilities":[],"isolation":"standard","image":"boundary-delete-image","service_account":"worker","cpu_limit":"1","memory_limit":"1Gi","deadline_seconds":60, "max_model_rounds": 32, "max_tool_calls": 256}),
        "catalog-human",
    ).await.unwrap();
    let uri = format!("/model-catalog/{}", entity.id);

    let (status, refusal) = delete_as(&app, Some(&agent), &uri).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "agent deletion refusal: {refusal}");
    assert!(refusal.as_str().unwrap_or_default().contains("person"), "refusal must name the restriction: {refusal}");
    let (status, deleted) = delete_as(&app, Some(&human), &uri).await;
    assert_eq!(status, StatusCode::OK, "human can still delete: {deleted}");
}
