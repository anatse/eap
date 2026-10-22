//! `model-gateway` task 3.5 (REQ-MGW-009), on real artifacts: the control plane's model verifications run through the real Model Gateway router
//! (served on a socket, on the same database), against a provider stub that is a real HTTP server.
use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const SERVICE_TOKEN: &str = "control-plane-secret-for-the-probe-tests";
const PLATFORM_KEY: &str = "sk-platform-key-for-the-probe-tests";

/// A secret store that counts what is read through it, in front of the real one.
struct CountingStore {
    inner: Arc<dyn secrets::SecretStore>,
    resolved: Arc<AtomicUsize>,
}

#[async_trait::async_trait]
impl secrets::SecretStore for CountingStore {
    async fn put_secret(&self, plaintext: &[u8]) -> common::Result<common::SecretId> {
        self.inner.put_secret(plaintext).await
    }
    async fn resolve(&self, id: common::SecretId) -> common::Result<secrets::SecretValue> {
        self.resolved.fetch_add(1, Ordering::SeqCst);
        self.inner.resolve(id).await
    }
    async fn delete_secret(&self, id: common::SecretId) -> common::Result<()> {
        self.inner.delete_secret(id).await
    }
}

struct Provider {
    url: String,
    chats: Arc<AtomicUsize>,
    authorizations: Arc<Mutex<Vec<Option<String>>>>,
}

/// A provider that lists its model, calls the tool when asked, and reports usage.
async fn provider() -> Provider {
    let chats = Arc::new(AtomicUsize::new(0));
    let authorizations = Arc::new(Mutex::new(Vec::new()));
    let app = {
        let (chats, seen_models, seen_chat) = (chats.clone(), authorizations.clone(), authorizations.clone());
        Router::new()
            .route("/v1/models", axum::routing::get(move |headers: axum::http::HeaderMap| {
                let seen = seen_models.clone();
                async move {
                    seen.lock().unwrap().push(headers.get("authorization").and_then(|value| value.to_str().ok()).map(str::to_owned));
                    axum::Json(serde_json::json!({"data": [{"id": "qwen-a"}]}))
                }
            }))
            .route("/v1/chat/completions", axum::routing::post(move |headers: axum::http::HeaderMap| {
                let (chats, seen) = (chats.clone(), seen_chat.clone());
                async move {
                    chats.fetch_add(1, Ordering::SeqCst);
                    seen.lock().unwrap().push(headers.get("authorization").and_then(|value| value.to_str().ok()).map(str::to_owned));
                    let call = serde_json::json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "call-1", "function": {"name": "echo", "arguments": "{\"text\":\"ping\"}"}}]}}]});
                    let usage = serde_json::json!({"choices": [], "usage": {"prompt_tokens": 31, "completion_tokens": 5}});
                    ([("content-type", "text/event-stream")], format!("data: {call}\n\ndata: {usage}\n\ndata: [DONE]\n\n"))
                }
            }))
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://127.0.0.1:{}/v1", listener.local_addr().unwrap().port());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Provider { url, chats, authorizations }
}

struct World {
    app: Router,
    pool: sqlx::PgPool,
    admin: String,
    org: common::OrgId,
    resolved_by_the_server: Arc<AtomicUsize>,
    inner_store: Arc<dyn secrets::SecretStore>,
}

/// The server, with the real Model Gateway on the same database and the server's secret store counted.
async fn world(repo_root: &std::path::Path) -> World {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut state = authz_test_state(repo_root, format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port())).await;
    let pool = state.db_pool.clone();
    let resolved = Arc::new(AtomicUsize::new(0));
    let inner_store = state.secret_store.clone();
    state.secret_store = Arc::new(CountingStore { inner: inner_store.clone(), resolved: resolved.clone() });
    // The gateway has its own store: it, not the control plane, reads the provider's key.
    let gateway = Arc::new(model_gateway::GatewayState {
        pool: pool.clone(),
        catalog: state.model_catalog.clone(),
        secrets: inner_store.clone(),
        ledger: state.model_ledger.clone(),
        service_token: Some(SERVICE_TOKEN.to_owned()),
        shadow_reconcile_wait: Duration::from_secs(1),
    });
    let gateway_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway_url = format!("http://127.0.0.1:{}", gateway_listener.local_addr().unwrap().port());
    let gateway_app = model_gateway::router(gateway);
    tokio::spawn(async move { axum::serve(gateway_listener, gateway_app).await.unwrap() });
    state.model_gateway = Some(crate::state::ModelGatewayEndpoint { base_url: gateway_url, service_token: SERVICE_TOKEN.to_owned() });

    let org = common::OrgId::generate();
    state.organizations.create_organization(org, None, "Gateway Probe Org", common::OrgSlug::new(format!("gp_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
    bind_and_invalidate(&state, org, "admin-gp", metadata::Role::Maintainer, metadata::Effect::Allow).await;
    let admin = authenticated_as(&pool, "admin-gp").await;
    World { app: build_app(state), pool, admin, org, resolved_by_the_server: resolved, inner_store }
}

/// A provider in the catalog whose key is in the platform's store, and a deployment of it with the given body fields.
async fn deployment(world: &World, provider_url: &str, extra: serde_json::Value) -> Uuid {
    let tag = Uuid::new_v4().simple().to_string();
    let secret = world.inner_store.put_secret(PLATFORM_KEY.as_bytes()).await.unwrap();
    sqlx::query("INSERT INTO catalog_secret (org_id, name, secret_id, version, created_by, updated_by) VALUES ($1, $2, $3, 1, 'test', 'test')")
        .bind(world.org.as_uuid()).bind(format!("key-{tag}")).bind(secret.as_uuid()).execute(&world.pool).await.unwrap();
    let uri = format!("/orgs/{}/model-catalog", world.org.as_uuid());
    let provider = serde_json::json!({"display_name": "Mock", "kind": "openai-compatible", "base_url": provider_url, "secret_ref": {"store": "platform", "name": format!("key-{tag}"), "version": 1}, "external": false, "enabled": true});
    let (status, created) = post_json_as(&world.app, Some(&world.admin), &uri, serde_json::json!({"kind": "provider", "slug": format!("gp-provider-{tag}"), "body": provider})).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let mut body = serde_json::json!({"provider": format!("gp-provider-{tag}"), "model_id": "qwen-a", "compatibility_profile": "openai-chat-completions-v1", "capabilities": ["tool_calling"], "max_concurrency": 1, "enabled": false});
    for (name, value) in extra.as_object().into_iter().flatten() {
        body[name] = value.clone();
    }
    let (status, created) = post_json_as(&world.app, Some(&world.admin), &uri, serde_json::json!({"kind": "deployment", "slug": format!("gp-dep-{tag}"), "body": body})).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    Uuid::parse_str(created["id"].as_str().unwrap()).unwrap()
}

/// REQ-MGW-009: the verification asks the model through the gateway. The provider gets the platform's key from the gateway, the usage is in
/// the diagnostic ledger of the deployment, and the control plane never read the key.
#[tokio::test]
async fn a_verification_through_the_gateway_leaves_its_usage_in_the_ledger_and_the_server_never_reads_the_key() {
    let provider = provider().await;
    let repo_root = tempfile::tempdir().unwrap();
    let world = world(repo_root.path()).await;
    let id = deployment(&world, &provider.url, serde_json::json!({"token_limit": 50_000, "token_window_seconds": 1800, "max_output_tokens": 60})).await;

    let (status, result) = post_json_as(&world.app, Some(&world.admin), &format!("/model-catalog/{id}/verify"), serde_json::json!({})).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!((result["ok"].as_bool(), result["request_sent"].as_bool(), result["usage_confirmed"].as_bool()), (Some(true), Some(true), Some(true)), "{result}");
    assert_eq!((result["input_tokens"].as_i64(), result["output_tokens"].as_i64()), (Some(31), Some(5)));

    let rows: Vec<(String, String, Option<i64>, Option<i64>)> = sqlx::query_as("SELECT origin, request_state, input_tokens, output_tokens FROM deployment_diagnostic_usage_event WHERE deployment_catalog_entity_id = $1")
        .bind(id).fetch_all(&world.pool).await.unwrap();
    assert_eq!(rows, [("model_verification".to_owned(), "known".to_owned(), Some(31), Some(5))], "the usage the gateway read from the stream is in the ledger once");
    let expected = Some(format!("Bearer {PLATFORM_KEY}"));
    assert!(provider.authorizations.lock().unwrap().iter().all(|seen| *seen == expected) && provider.authorizations.lock().unwrap().len() == 2, "the model list and the chat both carried the platform's key");
    assert_eq!(world.resolved_by_the_server.load(Ordering::SeqCst), 0, "the control plane did not read the provider's key");
}

/// REQ-MGW-009, REQ-PLW-021: a verification the gateway's admission refused never reached the model. Each of the three checks says so with the
/// code it always had, and none of them is retried as if the provider were down.
#[tokio::test]
async fn a_refusal_of_the_gateway_is_not_a_verdict_and_is_not_retried_for_each_of_the_three_checks() {
    let provider = provider().await;
    let repo_root = tempfile::tempdir().unwrap();
    let world = world(repo_root.path()).await;
    let busy = deployment(&world, &provider.url, serde_json::json!({"token_limit": 5000, "token_window_seconds": 1800, "max_output_tokens": 60})).await;
    sqlx::query("INSERT INTO deployment_diagnostic_usage_event (deployment_catalog_entity_id, operation_id, request_key, origin, request_state, reserved_tokens, input_tokens, output_tokens, server_recorded_at) VALUES ($1, $2, 'full-window', 'model_verification', 'known', 0, 4990, 0, now())")
        .bind(busy).bind(Uuid::new_v4()).execute(&world.pool).await.unwrap();
    // A reservation larger than the whole limit: no window will ever take it.
    let too_large = deployment(&world, &provider.url, serde_json::json!({"token_limit": 120, "token_window_seconds": 1800, "max_output_tokens": 60})).await;

    for (id, code, words) in [(busy, "token_budget", "of 5000 left"), (too_large, "request_too_large", "waiting for a new window does not help")] {
        let (status, plain) = post_json_as(&world.app, Some(&world.admin), &format!("/model-catalog/{id}/verify"), serde_json::json!({})).await;
        assert_eq!(status, StatusCode::OK, "{plain}");
        assert_eq!((plain["request_sent"].as_bool(), plain["not_sent"]["code"].as_str()), (Some(false), Some(code)), "{plain}");
        assert!(plain["not_sent"]["reason"].as_str().unwrap().contains(words), "{plain}");
        for role in ["propose", "coding"] {
            let (status, answer) = post_json_as(&world.app, Some(&world.admin), &format!("/model-catalog/{id}/verify-{role}"), serde_json::json!({})).await;
            assert_eq!(status, StatusCode::OK, "{role}: {answer}");
            assert_eq!((answer["status"].as_str(), answer["request_sent"].as_bool(), answer["admitted"].as_bool()), (Some("not_sent"), Some(false), Some(false)), "{role}: {answer}");
            assert_eq!(answer["problems"][0]["code"], code, "{role}: {answer}");
            assert!(answer["problems"][0]["detail"].as_str().unwrap().contains(words), "{role}: {answer}");
        }
    }
    assert_eq!(provider.chats.load(Ordering::SeqCst), 0, "no model request was sent");
    assert_eq!(world.resolved_by_the_server.load(Ordering::SeqCst), 0, "the control plane did not read the provider's key");
}

/// A provider of the organization with the given `secret_ref`, and a deployment of it. Returns the provider's id and slug and the deployment's id.
async fn deployment_with_secret_ref(world: &World, secret_ref: serde_json::Value) -> (Uuid, String, Uuid) {
    let tag = Uuid::new_v4().simple().to_string();
    let uri = format!("/orgs/{}/model-catalog", world.org.as_uuid());
    let slug = format!("gk-provider-{tag}");
    let provider = serde_json::json!({"display_name": "Mock", "kind": "openai-compatible", "base_url": "http://127.0.0.1:1/v1", "secret_ref": secret_ref, "external": false, "enabled": true});
    let (status, created) = post_json_as(&world.app, Some(&world.admin), &uri, serde_json::json!({"kind": "provider", "slug": slug, "body": provider})).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let provider_id = Uuid::parse_str(created["id"].as_str().unwrap()).unwrap();
    let body = serde_json::json!({"provider": slug, "model_id": "qwen-a", "compatibility_profile": "openai-chat-completions-v1", "capabilities": [], "max_concurrency": 1, "enabled": false});
    let (status, created) = post_json_as(&world.app, Some(&world.admin), &uri, serde_json::json!({"kind": "deployment", "slug": format!("gk-dep-{tag}"), "body": body})).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    (provider_id, slug, Uuid::parse_str(created["id"].as_str().unwrap()).unwrap())
}

async fn gateway_key(world: &World, deployment: Uuid) -> serde_json::Value {
    let (status, answer) = get_json_as(&world.app, Some(&world.admin), &format!("/model-catalog/{deployment}/gateway-key")).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    answer
}

/// REQ-MGW-007: the Models page is told, per deployment, whether the gateway admits its calls. A key held outside the platform, a key the platform
/// does not hold, a pinned version that is no longer current and a switched-off provider are each named; a key moved into the platform returns the
/// admission; a deployment without a key is admitted. The answer never carries the key or the id of its secret.
#[tokio::test]
async fn the_page_is_told_whether_the_gateway_admits_a_deployment_and_why_not() {
    let repo_root = tempfile::tempdir().unwrap();
    let world = world(repo_root.path()).await;
    let tag = Uuid::new_v4().simple().to_string();
    let secret = world.inner_store.put_secret(PLATFORM_KEY.as_bytes()).await.unwrap();
    let name = format!("key-{tag}");
    sqlx::query("INSERT INTO catalog_secret (org_id, name, secret_id, version, created_by, updated_by) VALUES ($1, $2, $3, 1, 'test', 'test')")
        .bind(world.org.as_uuid()).bind(&name).bind(secret.as_uuid()).execute(&world.pool).await.unwrap();

    // A key in the platform's store: admitted.
    let (_, _, held) = deployment_with_secret_ref(&world, serde_json::json!({"store": "platform", "name": name, "version": 1})).await;
    let answer = gateway_key(&world, held).await;
    assert_eq!((answer["status"].as_str(), answer["blocks_calls"].as_bool(), answer["key"].as_str(), answer["name"].as_str()), (Some("ready"), Some(false), Some("platform"), Some(name.as_str())), "{answer}");
    let text = answer.to_string();
    assert!(!text.contains(PLATFORM_KEY) && !text.contains(&secret.as_uuid().to_string()), "the answer carries neither the key nor its secret id: {text}");

    // The same key without a pinned version is the current one.
    let (_, _, unpinned) = deployment_with_secret_ref(&world, serde_json::json!({"store": "platform", "name": name})).await;
    assert_eq!(gateway_key(&world, unpinned).await["status"], "ready");

    // A key held outside the platform: not admitted, and the page is told where it is.
    let (outside_provider, _, outside) = deployment_with_secret_ref(&world, serde_json::json!({"store": "kubernetes", "name": "agent-worker-model-credentials", "version": 1})).await;
    let answer = gateway_key(&world, outside).await;
    assert_eq!((answer["status"].as_str(), answer["blocks_calls"].as_bool(), answer["key"].as_str(), answer["store"].as_str(), answer["name"].as_str()),
        (Some("outside_platform"), Some(true), Some("outside"), Some("kubernetes"), Some("agent-worker-model-credentials")), "{answer}");

    // A platform reference whose secret was taken away afterwards, and one pinned to a version that is no longer the current one (the catalog
    // refuses to create either, so both are made by changing the secret under a provider that was valid).
    let second = world.inner_store.put_secret(b"another-key").await.unwrap();
    let (absent_name, stale_name) = (format!("absent-{tag}"), format!("stale-{tag}"));
    for secret_name in [&absent_name, &stale_name] {
        sqlx::query("INSERT INTO catalog_secret (org_id, name, secret_id, version, created_by, updated_by) VALUES ($1, $2, $3, 1, 'test', 'test')")
            .bind(world.org.as_uuid()).bind(secret_name).bind(second.as_uuid()).execute(&world.pool).await.unwrap();
    }
    let (_, _, absent) = deployment_with_secret_ref(&world, serde_json::json!({"store": "platform", "name": absent_name, "version": 1})).await;
    let (_, _, stale) = deployment_with_secret_ref(&world, serde_json::json!({"store": "platform", "name": stale_name, "version": 1})).await;
    assert_eq!(gateway_key(&world, absent).await["status"], "ready", "while the secret is there");
    sqlx::query("DELETE FROM catalog_secret WHERE org_id = $1 AND name = $2").bind(world.org.as_uuid()).bind(&absent_name).execute(&world.pool).await.unwrap();
    sqlx::query("UPDATE catalog_secret SET version = 2 WHERE org_id = $1 AND name = $2").bind(world.org.as_uuid()).bind(&stale_name).execute(&world.pool).await.unwrap();
    assert_eq!(gateway_key(&world, absent).await["status"], "missing");
    assert_eq!(gateway_key(&world, stale).await["status"], "missing");

    // The key is moved into the platform: the provider takes a new version that points at it, and the deployment is admitted again.
    let (status, moved) = put_json_as(&world.app, Some(&world.admin), &format!("/model-catalog/{outside_provider}"), serde_json::json!({"expected_version": 1, "body": {
        "display_name": "Mock", "kind": "openai-compatible", "base_url": "http://127.0.0.1:1/v1", "secret_ref": {"store": "platform", "name": name, "version": 1}, "external": false, "enabled": true}})).await;
    assert_eq!(status, StatusCode::OK, "{moved}");
    let answer = gateway_key(&world, outside).await;
    assert_eq!((answer["status"].as_str(), answer["blocks_calls"].as_bool()), (Some("ready"), Some(false)), "{answer}");

    // A provider without a key (an endpoint without authentication) is admitted; a provider that is switched off is not.
    let (keyless_provider, _, keyless) = deployment_with_secret_ref(&world, serde_json::json!({"store": "kubernetes", "name": "k"})).await;
    sqlx::query("UPDATE catalog_entity_version v SET body = v.body - 'secret_ref' FROM catalog_entity e WHERE v.entity_id = e.id AND e.id = $1 AND v.version = e.current_version")
        .bind(keyless_provider).execute(&world.pool).await.unwrap();
    let answer = gateway_key(&world, keyless).await;
    assert_eq!((answer["status"].as_str(), answer["blocks_calls"].as_bool(), answer["key"].as_str()), (Some("ready"), Some(false), Some("none")), "{answer}");
    sqlx::query("UPDATE catalog_entity_version v SET body = jsonb_set(v.body, '{enabled}', 'false'::jsonb) FROM catalog_entity e WHERE v.entity_id = e.id AND e.id = $1 AND v.version = e.current_version")
        .bind(keyless_provider).execute(&world.pool).await.unwrap();
    let answer = gateway_key(&world, keyless).await;
    assert_eq!((answer["status"].as_str(), answer["blocks_calls"].as_bool()), (Some("provider_unavailable"), Some(true)), "{answer}");
}
