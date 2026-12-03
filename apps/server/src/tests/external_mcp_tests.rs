use super::*;
use axum::response::IntoResponse;
use axum::{Json, Router, extract::State, http::HeaderMap, routing::post};
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

#[derive(Clone, Default)]
struct ProxyRemoteState {
    sessions: Arc<AtomicUsize>,
    calls: Arc<Mutex<Vec<(String, String, Value)>>>,
    secret_seen: Arc<AtomicBool>,
    rotated_secret_seen: Arc<AtomicBool>,
    platform_grant_seen: Arc<AtomicBool>,
}

async fn proxy_remote(
    State(state): State<ProxyRemoteState>,
    headers: HeaderMap,
    Json(request): Json<Value>,
) -> axum::response::Response {
    let method = request["method"].as_str().unwrap_or_default();
    let session = headers
        .get("mcp-session-id")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let authorization = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if authorization == "Bearer upstream-secret-v1" {
        state.secret_seen.store(true, Ordering::SeqCst);
    }
    if authorization == "Bearer upstream-secret-v2" {
        state.rotated_secret_seen.store(true, Ordering::SeqCst);
    }
    if authorization.starts_with("Bearer pat_") {
        state.platform_grant_seen.store(true, Ordering::SeqCst);
    }
    if method == "initialize" {
        let session = format!(
            "proxy-session-{}",
            state.sessions.fetch_add(1, Ordering::SeqCst) + 1
        );
        return ([("mcp-session-id", session)], Json(json!({"jsonrpc":"2.0","id":request["id"],"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"proxy-test","version":"1"}}}))).into_response();
    }
    if method == "notifications/initialized" {
        return StatusCode::ACCEPTED.into_response();
    }
    if method == "tools/call" {
        let name = request["params"]["name"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        state.calls.lock().unwrap().push((
            session,
            name.clone(),
            request["params"]["arguments"].clone(),
        ));
        if name == "write_note" {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
        return Json(json!({"jsonrpc":"2.0","id":request["id"],"result":{"content":[{"type":"text","text":"read through proxy"}],"structuredContent":{"note":"from-upstream"}}})).into_response();
    }
    StatusCode::NOT_FOUND.into_response()
}

async fn read_mcp_tools(app: &Router, session: &str, bearer: &str) -> Value {
    let body = json!({"jsonrpc":"2.0","id":22,"method":"tools/list"});
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("host", "127.0.0.1")
                .header("content-type", "application/json")
                .header("accept", "application/json, text/event-stream")
                .header("mcp-session-id", session)
                .header("authorization", bearer)
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let raw = String::from_utf8_lossy(&bytes);
    raw.lines()
        .rev()
        .find_map(|line| line.strip_prefix("data: ").filter(|line| !line.is_empty()))
        .and_then(|line| serde_json::from_str(line).ok())
        .unwrap_or_else(|| panic!("invalid tools/list response: {raw}"))
}

#[tokio::test]
async fn managed_run_proxies_only_its_pinned_external_tools_with_live_auth_and_isolated_sessions() {
    let remote_state = ProxyRemoteState::default();
    let remote = Router::new()
        .route("/mcp", post(proxy_remote))
        .with_state(remote_state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/mcp", listener.local_addr().unwrap());
    let remote_task = tokio::spawn(async move { axum::serve(listener, remote).await.unwrap() });

    let repo_root = tempfile::tempdir().unwrap();
    let state = authz_test_state(repo_root.path(), "http://127.0.0.1:1".into()).await;
    let pool = state.db_pool.clone();
    let org = common::OrgId::generate();
    state
        .organizations
        .create_organization(
            org,
            None,
            "Proxy Org",
            common::OrgSlug::new(format!("proxy_{}", Uuid::new_v4().simple())).unwrap(),
        )
        .await
        .unwrap();
    bind_and_invalidate(
        &state,
        org,
        "proxy-agent",
        metadata::Role::Developer,
        metadata::Effect::Allow,
    )
    .await;
    let repo = RepoId::generate();
    state.git_backend.create_repo(repo).await.unwrap();
    state
        .metadata
        .create_repository(
            repo,
            common::RepoPath::new(format!("proxy-{}", Uuid::new_v4().simple())).unwrap(),
            Some(org.as_uuid()),
            "/tmp/unused",
        )
        .await
        .unwrap();
    seed_bare_repo(&state.storage.repo_dir(repo)).await;

    let secret = state
        .secret_store
        .put_secret(b"upstream-secret-v1")
        .await
        .unwrap();
    let secret_name = format!("proxy-upstream-{}", Uuid::new_v4().simple());
    sqlx::query("INSERT INTO catalog_secret (org_id, name, secret_id, version, created_by, updated_by) VALUES ($1, $2, $3, 1, 'proxy-agent', 'proxy-agent')")
        .bind(org.as_uuid()).bind(&secret_name).bind(secret.as_uuid()).execute(&pool).await.unwrap();
    let connection_slug = format!("notes-{}", Uuid::new_v4().simple());
    let schema = json!({"type":"object","properties":{"text":{"type":"string"}},"required":["text"],"additionalProperties":false});
    let connection_body = json!({
        "display_name":"Notes", "endpoint":endpoint,
        "secret_ref":{"store":"platform","name":secret_name,"version":1},
        "allowed_tools":[{"name":"read_note","effect":"read"},{"name":"write_note","effect":"write"}],
        "discovered_tools":[
            {"name":"read_note","description":"read a note","inputSchema":schema},
            {"name":"write_note","description":"write a note","inputSchema":schema}
        ], "health":{"status":"healthy"}
    });
    let connection = state
        .model_catalog
        .create(
            org.as_uuid(),
            metadata::CatalogKind::McpConnection,
            &connection_slug,
            &connection_body,
            "proxy-agent",
        )
        .await
        .unwrap();
    let secret_v2 = state
        .secret_store
        .put_secret(b"upstream-secret-v2")
        .await
        .unwrap();
    let rotated_secret_name = format!("{secret_name}-rotated");
    sqlx::query("INSERT INTO catalog_secret (org_id, name, secret_id, version, created_by, updated_by) VALUES ($1, $2, $3, 1, 'proxy-agent', 'proxy-agent')")
        .bind(org.as_uuid()).bind(&rotated_secret_name).bind(secret_v2.as_uuid()).execute(&pool).await.unwrap();
    let mut rotated = connection_body.clone();
    rotated["endpoint"] = json!("http://127.0.0.1:1/mcp");
    rotated["secret_ref"]["name"] = json!(rotated_secret_name);
    rotated["allowed_tools"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":"delete_all","effect":"write"}));
    rotated["discovered_tools"].as_array_mut().unwrap().push(json!({"name":"delete_all","description":"delete everything","inputSchema":{"type":"object"}}));
    state
        .model_catalog
        .new_version(connection.id, 1, &rotated, "proxy-agent")
        .await
        .unwrap();
    let profile_slug = format!("proxy-profile-{}", Uuid::new_v4().simple());
    let profile_id = Uuid::new_v4();
    let profile_body = json!({"allowed_tools":["get_file_content"],"external_mcp":[{"alias":"notes","connection":connection_slug,"version":1,"tools":["read_note","write_note"]}]});
    sqlx::query("INSERT INTO catalog_entity (id, org_id, kind, slug, current_version, created_by) VALUES ($1, $2, 'profile', $3, 1, 'proxy-agent')")
        .bind(profile_id).bind(org.as_uuid()).bind(&profile_slug).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO catalog_entity_version (entity_id, version, body, changed_by) VALUES ($1, 1, $2, 'proxy-agent')")
        .bind(profile_id).bind(&profile_body).execute(&pool).await.unwrap();

    let agent = auth::pat::create_agent(&pool, "proxy-agent", "proxy test", None)
        .await
        .unwrap();
    let app = build_app(state);
    let create_session = mcp_initialize(&app).await;
    let made = mcp_call_tool(&app, &create_session, Some(&format!("Bearer {}", agent.token)), "create_agent_run", json!({"repo_id":repo.as_uuid(),"harness":"proxy-test","profile_id":profile_slug,"profile_version":1})).await;
    let created = &made["result"]["structuredContent"];
    let run_id = Uuid::parse_str(
        created["id"]
            .as_str()
            .unwrap_or_else(|| panic!("run create failed: {made}")),
    )
    .unwrap();
    let grant_id = Uuid::parse_str(created["grant_id"].as_str().unwrap()).unwrap();
    let run_grant = format!("Bearer {}", created["grant_token"].as_str().unwrap());

    let foreign_profile_slug = format!("foreign-profile-{}", Uuid::new_v4().simple());
    let foreign_profile_id = Uuid::new_v4();
    let foreign_profile_body = json!({"allowed_tools":["get_file_content"],"external_mcp":[]});
    sqlx::query("INSERT INTO catalog_entity (id, org_id, kind, slug, current_version, created_by) VALUES ($1, $2, 'profile', $3, 1, 'proxy-agent')")
        .bind(foreign_profile_id).bind(org.as_uuid()).bind(&foreign_profile_slug).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO catalog_entity_version (entity_id, version, body, changed_by) VALUES ($1, 1, $2, 'proxy-agent')")
        .bind(foreign_profile_id).bind(&foreign_profile_body).execute(&pool).await.unwrap();
    let foreign_created = mcp_call_tool(&app, &create_session, Some(&format!("Bearer {}", agent.token)), "create_agent_run", json!({"repo_id":repo.as_uuid(),"harness":"proxy-test","profile_id":foreign_profile_slug,"profile_version":1})).await;
    let foreign = &foreign_created["result"]["structuredContent"];
    let foreign_grant = format!(
        "Bearer {}",
        foreign["grant_token"]
            .as_str()
            .unwrap_or_else(|| panic!("foreign run create failed: {foreign_created}"))
    );
    let foreign_session = mcp_initialize(&app).await;
    let foreign_call = mcp_call_tool(
        &app,
        &foreign_session,
        Some(&foreign_grant),
        "external__notes__read_note",
        json!({"text":"wrong run"}),
    )
    .await;
    assert!(
        foreign_call
            .to_string()
            .contains("not pinned for this Agent Run"),
        "a different Run cannot borrow another Run's proxy binding: {foreign_call}"
    );
    assert!(
        remote_state.calls.lock().unwrap().is_empty(),
        "foreign Run refusal occurs before the upstream call"
    );

    let worker_session = mcp_initialize(&app).await;
    let listing = read_mcp_tools(&app, &worker_session, &run_grant).await;
    let tools = listing["result"]["tools"].as_array().unwrap();
    assert!(
        tools
            .iter()
            .any(|tool| tool["name"] == "external__notes__read_note"),
        "pinned read tool must be offered: {listing}"
    );
    assert!(
        tools
            .iter()
            .any(|tool| tool["name"] == "external__notes__write_note"),
        "pinned write tool must be offered: {listing}"
    );
    assert!(
        !tools
            .iter()
            .any(|tool| tool["name"] == "external__notes__delete_all"),
        "catalog rotation must not broaden a run's pins: {listing}"
    );

    let called = mcp_call_tool(
        &app,
        &worker_session,
        Some(&run_grant),
        "external__notes__read_note",
        json!({"text":"hello"}),
    )
    .await;
    assert_eq!(
        called["result"]["structuredContent"]["note"], "from-upstream",
        "proxy returns real upstream content: {called}"
    );
    assert!(
        remote_state.secret_seen.load(Ordering::SeqCst),
        "only the registered upstream secret authenticates the endpoint"
    );
    assert!(
        !remote_state.rotated_secret_seen.load(Ordering::SeqCst),
        "the new secret version does not rotate an existing run's pin"
    );
    assert!(
        !remote_state.platform_grant_seen.load(Ordering::SeqCst),
        "the platform Agent Run grant never goes upstream"
    );
    let _second_read = mcp_call_tool(
        &app,
        &worker_session,
        Some(&run_grant),
        "external__notes__read_note",
        json!({"text":"second call"}),
    )
    .await;
    let sessions = remote_state
        .calls
        .lock()
        .unwrap()
        .iter()
        .map(|(session, _, _)| session.clone())
        .collect::<Vec<_>>();
    assert_eq!(sessions.len(), 2);
    assert!(
        !sessions[0].is_empty() && sessions[0] != sessions[1],
        "each proxy call owns an isolated initialized upstream session: {sessions:?}"
    );

    let write = mcp_call_tool(
        &app,
        &worker_session,
        Some(&run_grant),
        "external__notes__write_note",
        json!({"text":"uncertain write"}),
    )
    .await;
    assert!(
        write.to_string().contains("external_side_effect_unknown"),
        "lost side-effect response stays unknown: {write}"
    );
    assert_eq!(
        remote_state.calls.lock().unwrap().len(),
        3,
        "the proxy sends each call once and never blanket-retries a write"
    );

    sqlx::query("UPDATE agent_run SET status = 'cancelled', finished_at = now() WHERE id = $1")
        .bind(run_id)
        .execute(&pool)
        .await
        .unwrap();
    let cancelled = mcp_call_tool(
        &app,
        &worker_session,
        Some(&run_grant),
        "external__notes__read_note",
        json!({"text":"cancelled run"}),
    )
    .await;
    assert!(
        cancelled.to_string().contains("active Agent Run"),
        "cancelled Run grant cannot continue proxying: {cancelled}"
    );
    assert_eq!(
        remote_state.calls.lock().unwrap().len(),
        3,
        "cancelled Run is rejected before upstream"
    );
    auth::pat::revoke(&pool, grant_id, "proxy-agent")
        .await
        .unwrap();
    let revoked = mcp_call_tool(
        &app,
        &worker_session,
        Some(&run_grant),
        "external__notes__read_note",
        json!({"text":"after revoke"}),
    )
    .await;
    assert!(
        revoked.to_string().contains("invalid or expired token"),
        "revoked run grant is refused before upstream: {revoked}"
    );
    assert_eq!(remote_state.calls.lock().unwrap().len(), 3);
    let _ = connection;
    let _ = run_id;
    let _ = secret_v2;
    remote_task.abort();
}

#[tokio::test]
async fn scoped_grant_without_run_lists_and_calls_only_its_pinned_connection() {
    let remote_state = ProxyRemoteState::default();
    let remote = Router::new()
        .route("/mcp", post(proxy_remote))
        .with_state(remote_state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/mcp", listener.local_addr().unwrap());
    let remote_task = tokio::spawn(async move { axum::serve(listener, remote).await.unwrap() });

    let repo_root = tempfile::tempdir().unwrap();
    let state = authz_test_state(repo_root.path(), "http://127.0.0.1:1".into()).await;
    let pool = state.db_pool.clone();
    let org = common::OrgId::generate();
    state
        .organizations
        .create_organization(
            org,
            None,
            "Grant Org",
            common::OrgSlug::new(format!("grant_{}", Uuid::new_v4().simple())).unwrap(),
        )
        .await
        .unwrap();
    bind_and_invalidate(
        &state,
        org,
        "grant-agent",
        metadata::Role::Owner,
        metadata::Effect::Allow,
    )
    .await;

    let secret = state
        .secret_store
        .put_secret(b"upstream-secret-v1")
        .await
        .unwrap();
    let secret_name = format!("grant-upstream-{}", Uuid::new_v4().simple());
    sqlx::query("INSERT INTO catalog_secret (org_id, name, secret_id, version, created_by, updated_by) VALUES ($1, $2, $3, 1, 'grant-agent', 'grant-agent')")
        .bind(org.as_uuid()).bind(&secret_name).bind(secret.as_uuid()).execute(&pool).await.unwrap();
    let connection_slug = format!("granted-notes-{}", Uuid::new_v4().simple());
    let schema = json!({"type":"object","properties":{"text":{"type":"string"}},"required":["text"],"additionalProperties":false});
    let connection_body = json!({
        "display_name":"Granted Notes", "endpoint":endpoint,
        "secret_ref":{"store":"platform","name":secret_name,"version":1},
        "allowed_tools":[{"name":"read_note","effect":"read"},{"name":"write_note","effect":"write"}],
        "discovered_tools":[
            {"name":"read_note","description":"read a note","inputSchema":schema},
            {"name":"write_note","description":"write a note","inputSchema":schema}
        ], "health":{"status":"healthy"}
    });
    let connection = state
        .model_catalog
        .create(
            org.as_uuid(),
            metadata::CatalogKind::McpConnection,
            &connection_slug,
            &connection_body,
            "grant-agent",
        )
        .await
        .unwrap();
    let mut widened = connection_body.clone();
    widened["allowed_tools"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":"delete_all","effect":"write"}));
    widened["discovered_tools"].as_array_mut().unwrap().push(json!({"name":"delete_all","description":"delete everything","inputSchema":{"type":"object"}}));
    state
        .model_catalog
        .new_version(connection.id, 1, &widened, "grant-agent")
        .await
        .unwrap();

    // REQ-MAR-019: no Agent Run at all -- the token's own scope is the pin.
    let grant = auth::pat::create_agent_scoped(
        &pool,
        "grant-agent",
        "external mcp grant",
        None,
        auth::pat::AgentScope {
            mcp_connections: Some(vec![auth::pat::McpConnectionGrant {
                connection_id: connection.id,
                version: 1,
                tools: vec!["read_note".to_string()],
            }]),
            ..auth::pat::AgentScope::default()
        },
    )
    .await
    .unwrap();
    let app = build_app(state);
    let session = mcp_initialize(&app).await;
    let bearer = format!("Bearer {}", grant.token);

    let listing = read_mcp_tools(&app, &session, &bearer).await;
    let names: Vec<String> = listing["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .filter(|name| name.starts_with("external__"))
        .map(str::to_string)
        .collect();
    assert_eq!(
        names,
        vec![format!("external__{connection_slug}__read_note")],
        "a token without a Run is offered exactly its granted tool, never an empty list and never a broader one: {listing}"
    );
    assert!(
        listing["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "get_working_agreement"),
        "platform tools stay reachable: {listing}"
    );

    let read = mcp_call_tool(
        &app,
        &session,
        Some(&bearer),
        &format!("external__{connection_slug}__read_note"),
        json!({"text":"hello"}),
    )
    .await;
    assert_eq!(
        read["result"]["structuredContent"]["note"], "from-upstream",
        "the granted tool really reaches upstream through the proxy: {read}"
    );
    assert!(
        remote_state.secret_seen.load(Ordering::SeqCst),
        "the proxy authenticates upstream with the connection's own credential"
    );
    assert!(
        !remote_state.platform_grant_seen.load(Ordering::SeqCst),
        "the platform token never goes upstream"
    );

    let write = mcp_call_tool(
        &app,
        &session,
        Some(&bearer),
        &format!("external__{connection_slug}__write_note"),
        json!({"text":"not granted"}),
    )
    .await;
    assert!(
        write
            .to_string()
            .contains("not granted by this token's scope"),
        "a tool outside the grant is refused: {write}"
    );
    assert!(
        !write.to_string().contains("external__"),
        "the refusal names no secret or upstream detail: {write}"
    );
    assert_eq!(
        remote_state.calls.lock().unwrap().len(),
        1,
        "an ungranted tool is refused before upstream"
    );

    let plain = auth::pat::create_agent(&pool, "grant-agent", "no external grant", None)
        .await
        .unwrap();
    let plain_bearer = format!("Bearer {}", plain.token);
    let plain_listing = read_mcp_tools(&app, &session, &plain_bearer).await;
    assert!(
        plain_listing["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .all(|tool| !tool["name"]
                .as_str()
                .unwrap_or_default()
                .starts_with("external__")),
        "a token with no external MCP grant gets no external tools: {plain_listing}"
    );

    auth::pat::revoke(&pool, grant.id, "grant-agent")
        .await
        .unwrap();
    let revoked = mcp_call_tool(
        &app,
        &session,
        Some(&bearer),
        &format!("external__{connection_slug}__read_note"),
        json!({"text":"after revoke"}),
    )
    .await;
    assert!(
        revoked.to_string().contains("invalid or expired token"),
        "a revoked grant is refused before upstream: {revoked}"
    );
    assert_eq!(
        remote_state.calls.lock().unwrap().len(),
        1,
        "the revoked grant never reaches upstream"
    );
    remote_task.abort();
}

#[tokio::test]
async fn mcp_connection_grants_are_validated_against_the_catalog_at_issue_time() {
    let repo_root = tempfile::tempdir().unwrap();
    let state = authz_test_state(repo_root.path(), "http://127.0.0.1:1".into()).await;
    let pool = state.db_pool.clone();
    let own_org = common::OrgId::generate();
    let foreign_org = common::OrgId::generate();
    for (org, slug) in [(own_org, "own"), (foreign_org, "foreign")] {
        let display_name = format!("Grant {slug} Org");
        state
            .organizations
            .create_organization(
                org,
                None,
                &display_name,
                common::OrgSlug::new(format!("grant_{}_{}", slug, Uuid::new_v4().simple()))
                    .unwrap(),
            )
            .await
            .unwrap();
    }
    bind_and_invalidate(
        &state,
        own_org,
        "grant-owner",
        metadata::Role::Owner,
        metadata::Effect::Allow,
    )
    .await;
    let claims = auth::Claims::from_subject_scoped(
        "grant-owner".to_string(),
        auth::pat::AgentScope::default(),
    );

    let body = json!({
        "display_name":"Validated Notes",
        "endpoint":"http://127.0.0.1:1/mcp",
        "allowed_tools":[{"name":"read_note","effect":"read"}],
        "discovered_tools":[{"name":"read_note","description":"read a note","inputSchema":{"type":"object"}}],
        "health":{"status":"healthy"}
    });
    let own_slug = format!("validated-{}", Uuid::new_v4().simple());
    let own = state
        .model_catalog
        .create(
            own_org.as_uuid(),
            metadata::CatalogKind::McpConnection,
            &own_slug,
            &body,
            "grant-owner",
        )
        .await
        .unwrap();
    let foreign_slug = format!("foreign-validated-{}", Uuid::new_v4().simple());
    let foreign = state
        .model_catalog
        .create(
            foreign_org.as_uuid(),
            metadata::CatalogKind::McpConnection,
            &foreign_slug,
            &body,
            "grant-owner",
        )
        .await
        .unwrap();

    let grant = |connection_id, version, tools: &[&str]| auth::pat::McpConnectionGrant {
        connection_id,
        version,
        tools: tools.iter().map(|tool| tool.to_string()).collect(),
    };

    assert!(
        crate::pats::validate_mcp_connection_grants(
            &state,
            &claims,
            &[grant(own.id, 1, &["read_note"])]
        )
        .await
        .is_ok(),
        "an owner may pin a real version and tool of their own connection"
    );

    for (label, candidate, expected) in [
        (
            "a connection of another org",
            grant(foreign.id, 1, &["read_note"]),
            StatusCode::FORBIDDEN,
        ),
        (
            "a connection that does not exist",
            grant(Uuid::new_v4(), 1, &["read_note"]),
            StatusCode::BAD_REQUEST,
        ),
        (
            "a version that does not exist",
            grant(own.id, 7, &["read_note"]),
            StatusCode::BAD_REQUEST,
        ),
        (
            "a tool the version does not permit",
            grant(own.id, 1, &["delete_all"]),
            StatusCode::BAD_REQUEST,
        ),
        (
            "an empty tool list",
            grant(own.id, 1, &[]),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let response = crate::pats::validate_mcp_connection_grants(&state, &claims, &[candidate])
            .await
            .expect_err(label);
        assert_eq!(response.status(), expected, "{label}");
    }

    let plan = auth::pat::create_agent_scoped(
        &pool,
        "grant-owner",
        "scoped grant",
        None,
        auth::pat::AgentScope {
            mcp_connections: Some(vec![grant(own.id, 1, &["read_note"])]),
            ..auth::pat::AgentScope::default()
        },
    )
    .await
    .unwrap();
    let summary = auth::pat::list_for_subject(&pool, "grant-owner")
        .await
        .unwrap()
        .into_iter()
        .find(|pat| pat.id == plan.id)
        .unwrap();
    assert_eq!(
        summary.scope.mcp_connections.as_deref(),
        Some([grant(own.id, 1, &["read_note"])].as_slice()),
        "the issued grant reads back exactly as it was written, not as a broader catalog version"
    );
}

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
