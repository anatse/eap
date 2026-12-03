//! Task 2.1 of `model-gateway`, on real artifacts: the gateway router served on a real socket, the real database and the real dev Vault, a
//! provider stub that is a real HTTP server. The stub counts what reaches it and can hold its answer open.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use metadata::{AgentRunRepository, AgentRunStatus, AgentRunUsageReport, CatalogKind, ModelCatalogRepository, NewAgentRun, PostgresAgentRunRepository, PostgresModelCatalogRepository};
use model_gateway::{GatewayState, router};
use secrets::SecretStore;
use sqlx::PgPool;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Notify;
use uuid::Uuid;

const FIRST_EVENT: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"first\"}}]}\n\n";
const LAST_EVENT: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"last\"}}]}\n\ndata: [DONE]\n\n";
/// The end of a stream that reports what the answer took, as a provider does when asked with `stream_options.include_usage`.
const USAGE_TAIL: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"more\"}}]}\n\ndata: {\"choices\":[],\"usage\":{\"prompt_tokens\":40,\"prompt_tokens_details\":{\"cached_tokens\":30},\"completion_tokens\":7,\"total_tokens\":47}}\n\ndata: [DONE]\n\n";
const DEEPSEEK_USAGE_TAIL: &str = "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":7,\"completion_tokens\":3,\"total_tokens\":10,\"prompt_cache_hit_tokens\":2,\"prompt_cache_miss_tokens\":5,\"prompt_cache_write_tokens\":4,\"credit\":0.0123}}\n\ndata: [DONE]\n\n";
/// REQ-MAR-010: the configured provider's cache counters survive the real gateway stream and durable usage ledger.
#[tokio::test]
async fn deepseek_usage_counters_survive_the_gateway_and_ledger() {
    let stand = stand().await;
    let provider = provider_scripted(false, 200, DEEPSEEK_USAGE_TAIL, false).await;
    let org = org(&stand.pool).await;
    let deployment = quota_deployment(&stand, org, &provider.url, reservation() * 10, serde_json::json!({})).await;
    let run = run(&stand, &deployment).await;

    let response = call_with(&stand, deployment.id, &run.token, Some(("deepseek-usage-1", "coding")), REQUEST_BODY).await;
    assert_eq!(response.status(), 200);
    read_to_end(response).await.unwrap();
    let outcome = settled(&stand, deployment.id, "deepseek-usage-1").await;
    assert_eq!((outcome.1, outcome.2), (Some(7), Some(3)));

    let receipt: serde_json::Value = sqlx::query_scalar("SELECT provider_usage FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 AND request_key = 'deepseek-usage-1'")
        .bind(deployment.id).fetch_one(&stand.pool).await.unwrap();
    assert_eq!(receipt["original"]["prompt_cache_hit_tokens"], 2);
    assert_eq!(receipt["original"]["prompt_cache_miss_tokens"], 5);
    assert_eq!(receipt["original"]["prompt_cache_write_tokens"], 4);
    assert_eq!(receipt["original"]["credit"], 0.0123);
    assert_eq!(receipt["normalized"]["cache_read_input_tokens"], 2);
    assert_eq!(receipt["normalized"]["uncached_input_tokens"], 5);
    assert_eq!(receipt["normalized"]["cache_write_input_tokens"], 4);
    assert_eq!(receipt["normalized"]["input_tokens"], 7, "cache hits are already in total input");
    assert_eq!(receipt["normalized"]["output_tokens"], 3);
    assert_eq!(receipt["cost"]["provider_reported"]["amount"], 0.0123);
    assert_eq!(receipt["cost"]["provider_reported"]["unit"], "credit");
    assert_eq!(receipt["cost"]["provider_reported"]["source"], "provider_usage");
}
const SERVICE_TOKEN: &str = "control-plane-service-token-4711";
const PLATFORM_KEY: &str = "sk-platform-key-4711";
/// The request every test sends: `field_the_gateway_does_not_know` is a field the typed `ModelRequest` has no place for.
const REQUEST_BODY: &str = r#"{"model":"test-model","stream":true,"messages":[{"role":"user","content":"hi"}],"field_the_gateway_does_not_know":7}"#;
const REFUSAL_BODY: &str = r#"{"error":{"message":"slow down","type":"rate_limit"}}"#;

/// A provider that answers with a stream: the first event at once, the rest only when the test lets it (`hold`), or at once.
struct Provider {
    url: String,
    hits: Arc<AtomicUsize>,
    authorizations: Arc<std::sync::Mutex<Vec<Option<String>>>>,
    bodies: Arc<std::sync::Mutex<Vec<Vec<u8>>>>,
    finish: Arc<Notify>,
}

async fn provider(hold: bool) -> Provider {
    provider_answering(hold, 200).await
}

/// A provider that refuses every call with `status` and a JSON body, in one piece.
async fn refusing_provider(status: u16) -> Provider {
    provider_answering(false, status).await
}

async fn provider_answering(hold: bool, status: u16) -> Provider {
    provider_scripted(hold, status, LAST_EVENT, false).await
}

/// A provider whose stream ends with `tail`, or, with `cut`, is closed in the middle of a chunk after its first event.
async fn provider_scripted(hold: bool, status: u16, tail: &'static str, cut: bool) -> Provider {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (hits, authorizations, finish) = (Arc::new(AtomicUsize::new(0)), Arc::new(std::sync::Mutex::new(Vec::new())), Arc::new(Notify::new()));
    let bodies = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (counted, seen, release, recorded) = (hits.clone(), authorizations.clone(), finish.clone(), bodies.clone());
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let (counted, seen, release, recorded) = (counted.clone(), seen.clone(), release.clone(), recorded.clone());
            tokio::spawn(async move {
                let mut request = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let Ok(read) = socket.read(&mut chunk).await else { return };
                    if read == 0 {
                        return;
                    }
                    request.extend_from_slice(&chunk[..read]);
                    if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&request[..end]).to_lowercase();
                        let length = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(0);
                        if request.len() >= end + 4 + length {
                            let authorization = head.lines().find_map(|l| l.strip_prefix("authorization:")).map(|v| v.trim().to_owned());
                            seen.lock().unwrap().push(authorization);
                            recorded.lock().unwrap().push(request[end + 4..end + 4 + length].to_vec());
                            break;
                        }
                    }
                }
                counted.fetch_add(1, Ordering::SeqCst);
                if request.starts_with(b"GET /models") {
                    let list = r#"{"data":[{"id":"test-model"}]}"#;
                    let response = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{list}", list.len());
                    let _ = socket.write_all(response.as_bytes()).await;
                    return;
                }
                if status != 200 {
                    let response = format!("HTTP/1.1 {status} Refused\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{REFUSAL_BODY}", REFUSAL_BODY.len());
                    let _ = socket.write_all(response.as_bytes()).await;
                    return;
                }
                let chunked = |data: &str| format!("{:x}\r\n{}\r\n", data.len(), data);
                let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
                let _ = socket.write_all(format!("{head}{}", chunked(FIRST_EVENT)).as_bytes()).await;
                let _ = socket.flush().await;
                if hold {
                    release.notified().await;
                }
                if cut {
                    // The head of a chunk that never comes: the connection ends inside the answer.
                    let _ = socket.write_all(b"ff\r\npartial").await;
                    return;
                }
                // Each event of the tail is a chunk of its own, with a pause: a reader that stops early would miss the later ones.
                for event in tail.split_inclusive("\n\n") {
                    let _ = socket.write_all(chunked(event).as_bytes()).await;
                    let _ = socket.flush().await;
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                let _ = socket.write_all(b"0\r\n\r\n").await;
            });
        }
    });
    Provider { url, hits, authorizations, bodies, finish }
}

struct Stand {
    pool: PgPool,
    store: Arc<dyn SecretStore>,
    catalog: Arc<dyn ModelCatalogRepository>,
    gateway: String,
}

async fn stand() -> Stand {
    stand_with_ledger(None).await
}

/// A stand whose gateway admits with `ledger` instead of the real one, when given.
async fn stand_with_ledger(ledger: Option<Arc<dyn model_core::ModelLedger>>) -> Stand {
    stand_with(ledger, Some(SERVICE_TOKEN.to_owned())).await
}

/// A stand whose gateway has `service_token` as the secret of the control plane (none: it takes no diagnostics).
async fn stand_with(ledger: Option<Arc<dyn model_core::ModelLedger>>, service_token: Option<String>) -> Stand {
    stand_over(ledger, service_token, None, None).await
}

/// A stand whose gateway reads grants and runs through `gateway_pool`, and its catalog through `catalog_pool`, instead of the database of the test, when given.
async fn stand_over(ledger: Option<Arc<dyn model_core::ModelLedger>>, service_token: Option<String>, gateway_pool: Option<PgPool>, catalog_pool: Option<PgPool>) -> Stand {
    let pool = test_support::ephemeral_db_pool().await;
    let store: Arc<dyn SecretStore> = Arc::new(secrets::KmsEnvelopeSecretStore::new(
        pool.clone(),
        secrets::VaultTransitConfig { addr: "http://127.0.0.1:8200".into(), token: "platform-dev-root-token".into(), key_name: "platform-secrets-kek".into() },
        Arc::new(secrets::NoopAuditSink),
    ));
    let catalog: Arc<dyn ModelCatalogRepository> = Arc::new(PostgresModelCatalogRepository::new(pool.clone()));
    let gateway_catalog: Arc<dyn ModelCatalogRepository> = catalog_pool.map_or_else(|| catalog.clone(), |pool| Arc::new(PostgresModelCatalogRepository::new(pool)));
    let state = Arc::new(GatewayState { pool: gateway_pool.unwrap_or_else(|| pool.clone()), catalog: gateway_catalog, secrets: store.clone(), ledger: ledger.unwrap_or_else(|| Arc::new(model_core::PostgresModelLedger::new(pool.clone()))), service_token, shadow_reconcile_wait: Duration::from_secs(2) });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway = format!("http://{}", listener.local_addr().unwrap());
    let app = router(state);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Stand { pool, store, catalog, gateway }
}

enum Key {
    Platform(&'static str),
    Kubernetes,
    None,
}

struct Deployment {
    org: Uuid,
    id: Uuid,
}

async fn org(pool: &PgPool) -> Uuid {
    let id = Uuid::new_v4();
    let slug = format!("org_{}", id.simple());
    sqlx::query("INSERT INTO organization (id, parent_id, name, slug, path) VALUES ($1, NULL, $2, $3, $3::ltree)")
        .bind(id).bind(&slug).bind(&slug).execute(pool).await.unwrap();
    id
}

async fn deployment(stand: &Stand, org: Uuid, base_url: &str, key: Key) -> Deployment {
    deployment_with(stand, org, base_url, key, serde_json::json!({})).await
}

/// `settings` are added to the body of the deployment (for example `request_timeout_seconds`).
async fn deployment_with(stand: &Stand, org: Uuid, base_url: &str, key: Key, settings: serde_json::Value) -> Deployment {
    let tag = Uuid::new_v4().simple().to_string();
    let mut provider = serde_json::json!({ "display_name": "Gateway test", "kind": "openai-compatible", "base_url": base_url, "external": false, "enabled": true });
    match key {
        Key::Platform(value) => {
            let secret = stand.store.put_secret(value.as_bytes()).await.unwrap();
            sqlx::query("INSERT INTO catalog_secret (org_id, name, secret_id, version, created_by, updated_by) VALUES ($1, $2, $3, 1, 'test', 'test')")
                .bind(org).bind(format!("key-{tag}")).bind(secret.as_uuid()).execute(&stand.pool).await.unwrap();
            provider["secret_ref"] = serde_json::json!({ "store": "platform", "name": format!("key-{tag}"), "version": 1 });
        }
        // The catalog's validator requires a `secret_ref`, so a provider without one is made as a record that predates the validator would be.
        Key::None | Key::Kubernetes => provider["secret_ref"] = serde_json::json!({ "store": "kubernetes", "name": format!("key-{tag}") }),
    }
    let provider_entity = stand.catalog.create(org, CatalogKind::Provider, &format!("provider-{tag}"), &provider, "test").await.unwrap();
    if matches!(key, Key::None) {
        sqlx::query("UPDATE catalog_entity_version v SET body = v.body - 'secret_ref' FROM catalog_entity e WHERE v.entity_id = e.id AND e.id = $1 AND v.version = e.current_version")
            .bind(provider_entity.id).execute(&stand.pool).await.unwrap();
    }
    let mut body = serde_json::json!({
        "provider": format!("provider-{tag}"), "model_id": "test-model", "compatibility_profile": "openai-chat-completions-v1",
        "capabilities": [], "max_concurrency": 4, "enabled": true
    });
    if let Some(extra) = settings.as_object() {
        for (name, value) in extra {
            body[name] = value.clone();
        }
    }
    let deployment = stand.catalog.create(org, CatalogKind::Deployment, &format!("deployment-{tag}"), &body, "test").await.unwrap();
    Deployment { org, id: deployment.id }
}

struct Run {
    id: Uuid,
    repo_id: Uuid,
    subject: String,
    grant_id: Uuid,
    token: String,
}

/// An active run of `deployment` that the gateway admits and settles itself (`enforce`), and the grant the controller would give its worker.
async fn run(stand: &Stand, deployment: &Deployment) -> Run {
    run_in_mode(stand, deployment, "enforce").await
}

/// A run pinned to `shadow`: its worker admits and reports on its own, and the gateway only watches.
async fn shadow_run(stand: &Stand, deployment: &Deployment) -> Run {
    run_in_mode(stand, deployment, "shadow").await
}

async fn run_in_mode(stand: &Stand, deployment: &Deployment, mode: &str) -> Run {
    let repo = Uuid::new_v4();
    sqlx::query("INSERT INTO repository (id, path, disk_path, org_id) VALUES ($1, $2, $3, $4)")
        .bind(repo).bind(format!("gateway-{repo}")).bind(format!("/tmp/gateway-{repo}")).bind(deployment.org).execute(&stand.pool).await.unwrap();
    let id = Uuid::new_v4();
    let subject = format!("gateway-agent-{}", id.simple());
    PostgresAgentRunRepository::new(stand.pool.clone()).create(NewAgentRun {
        id, repo_id: common::RepoId::new(repo), system_id: None, spec_change_id: None, agent_task_id: None, repository_change_id: None, parent_run_id: None,
        subject: subject.clone(), token_kind: "agent".into(), harness: "test".into(), provider: None, model_id: None, profile_id: None, profile_version: None,
        deployment_id: Some("deployment".into()), deployment_catalog_entity_id: Some(deployment.id), deployment_version: Some(1),
        model_secret_store: Some("platform".into()), model_secret_name: Some("key".into()), model_secret_version: Some(1),
    }).await.unwrap();
    // A run takes its mode from the deployment when it is created; the tests say which mode they mean.
    sqlx::query("UPDATE agent_run SET gateway_mode = $2 WHERE id = $1").bind(id).bind(mode).execute(&stand.pool).await.unwrap();
    let grant = auth::pat::create_agent_scoped_for_run(&stand.pool, &subject, "gateway test grant", None, auth::pat::AgentScope::default(), id).await.unwrap();
    Run { id, repo_id: repo, subject, grant_id: grant.id, token: grant.token }
}

/// A call with a request key of its own, as the worker will send one, from the origin of the run's own deployment.
async fn call(stand: &Stand, deployment: Uuid, token: &str) -> reqwest::Response {
    call_with(stand, deployment, token, Some((&Uuid::new_v4().to_string(), "explore")), REQUEST_BODY).await
}

/// `identity` is the `X-Request-Key` and `X-Request-Origin` headers; `None` sends neither.
async fn call_with(stand: &Stand, deployment: Uuid, token: &str, identity: Option<(&str, &str)>, body: &'static str) -> reqwest::Response {
    let mut request = reqwest::Client::new()
        .post(format!("{}/v1/deployments/{deployment}/chat/completions", stand.gateway))
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json");
    if let Some((key, origin)) = identity {
        request = request.header("x-request-key", key).header("x-request-origin", origin);
    }
    let send = request.body(body).send();
    // A gateway that waits for the whole answer before it says anything must fail the test, not hang it.
    tokio::time::timeout(Duration::from_secs(10), send).await.expect("the gateway answers while the provider's stream is still open").unwrap()
}

/// REQ-MGW-003 and REQ-MGW-007: the key of the platform's store goes to the provider and never to the client, the first event reaches the
/// client while the provider still holds the stream open, and the events arrive as they were sent.
#[tokio::test]
async fn the_first_event_reaches_the_client_before_the_provider_ends_and_the_platforms_key_goes_to_the_provider() {
    let stand = stand().await;
    let provider = provider(true).await;
    let org = org(&stand.pool).await;
    let deployment = deployment(&stand, org, &provider.url, Key::Platform(PLATFORM_KEY)).await;
    let run = run(&stand, &deployment).await;

    let mut response = call(&stand, deployment.id, &run.token).await;
    assert_eq!(response.status(), 200);
    let first = tokio::time::timeout(Duration::from_secs(5), response.chunk()).await
        .expect("the first event must reach the client while the provider holds the stream open").unwrap().unwrap();
    assert_eq!(first, FIRST_EVENT.as_bytes(), "the event as the provider sent it");
    assert_eq!(provider.hits.load(Ordering::SeqCst), 1);

    provider.finish.notify_one();
    let mut rest = Vec::new();
    while let Some(chunk) = response.chunk().await.unwrap() {
        rest.extend_from_slice(&chunk);
    }
    assert_eq!(String::from_utf8(rest).unwrap(), LAST_EVENT, "the remaining events, in order and unchanged");
    assert_eq!(provider.authorizations.lock().unwrap().as_slice(), [Some(format!("bearer {}", PLATFORM_KEY.to_lowercase()))], "the provider got the platform's key");
}

/// REQ-MGW-002: a grant that expired, one that was revoked, and the grant of a run that has ended are refused alike, and nothing is sent.
#[tokio::test]
async fn an_expired_a_revoked_and_a_finished_runs_grant_never_reach_the_provider_and_are_refused_alike() {
    let stand = stand().await;
    let provider = provider(false).await;
    let org = org(&stand.pool).await;
    let deployment = deployment(&stand, org, &provider.url, Key::Platform(PLATFORM_KEY)).await;

    let expired = run(&stand, &deployment).await;
    sqlx::query("UPDATE personal_access_token SET expires_at = now() - interval '1 hour' WHERE id = $1").bind(expired.grant_id).execute(&stand.pool).await.unwrap();
    let revoked = run(&stand, &deployment).await;
    auth::pat::revoke(&stand.pool, revoked.grant_id, &revoked.subject).await.unwrap();
    let finished = run(&stand, &deployment).await;
    PostgresAgentRunRepository::new(stand.pool.clone())
        .transition(finished.id, &finished.subject, AgentRunStatus::Failed, None, None, &AgentRunUsageReport::default()).await.unwrap();

    let mut answers = Vec::new();
    for run in [&expired, &revoked, &finished] {
        let response = call(&stand, deployment.id, &run.token).await;
        answers.push((response.status().as_u16(), response.text().await.unwrap()));
    }
    assert!(answers.iter().all(|answer| *answer == answers[0]), "one refusal for every problem with a grant: {answers:?}");
    assert_eq!(answers[0].0, 401);
    let nonsense = call(&stand, deployment.id, "pat_not-a-grant").await;
    assert_eq!(nonsense.status(), 401);
    assert_eq!(provider.hits.load(Ordering::SeqCst), 0, "no request reached the provider");
}

/// REQ-MGW-002: the deployment of another organization and one that does not exist are refused with the same answer, and nothing is sent.
#[tokio::test]
async fn a_foreign_and_a_missing_deployment_are_refused_alike_and_never_reach_the_provider() {
    let stand = stand().await;
    let provider = provider(false).await;
    let own = deployment(&stand, org(&stand.pool).await, &provider.url, Key::Platform(PLATFORM_KEY)).await;
    let foreign = deployment(&stand, org(&stand.pool).await, &provider.url, Key::Platform(PLATFORM_KEY)).await;
    let run = run(&stand, &own).await;

    let mut answers = Vec::new();
    for id in [foreign.id, Uuid::new_v4()] {
        let response = call(&stand, id, &run.token).await;
        answers.push((response.status().as_u16(), response.text().await.unwrap()));
    }
    assert_eq!(answers[0], answers[1], "the caller cannot tell a deployment of another organization from none at all");
    assert_eq!(answers[0].0, 404);
    assert_eq!(provider.hits.load(Ordering::SeqCst), 0, "no request reached the provider");
}

/// REQ-MGW-002: the advisor deployment pinned to the run is the one other deployment the run may call.
#[tokio::test]
async fn the_advisor_deployment_pinned_to_the_run_is_admitted() {
    let stand = stand().await;
    let provider = provider(false).await;
    let org = org(&stand.pool).await;
    let own = deployment(&stand, org, &provider.url, Key::None).await;
    let advisor = deployment(&stand, org, &provider.url, Key::None).await;
    let run = run(&stand, &own).await;
    sqlx::query("UPDATE agent_run SET advisor_deployment_catalog_entity_id = $2, advisor_deployment_version = 1 WHERE id = $1")
        .bind(run.id).bind(advisor.id).execute(&stand.pool).await.unwrap();

    let response = call_with(&stand, advisor.id, &run.token, Some((&Uuid::new_v4().to_string(), "advisor-plan")), REQUEST_BODY).await;
    assert_eq!(response.status(), 200);
    let _ = response.bytes().await;
    assert_eq!(provider.hits.load(Ordering::SeqCst), 1);
}

/// REQ-MGW-007: a deployment whose key lives outside the platform is not admitted; one without a key is, and sends none.
#[tokio::test]
async fn a_key_held_outside_the_platform_is_not_admitted_and_a_deployment_without_a_key_sends_none() {
    let stand = stand().await;
    let provider = provider(false).await;
    let org = org(&stand.pool).await;

    let outside = deployment(&stand, org, &provider.url, Key::Kubernetes).await;
    let run_outside = run(&stand, &outside).await;
    let refused = call(&stand, outside.id, &run_outside.token).await;
    assert_eq!(refused.status(), 409);
    assert!(refused.text().await.unwrap().contains("key_outside_platform"), "the refusal names its reason");
    assert_eq!(provider.hits.load(Ordering::SeqCst), 0, "nothing was sent for a key the platform does not hold");
    let rows = ledger_rows(&stand, outside.id).await; assert!(rows.is_empty(), "{rows:?} and nothing was reserved: admission comes after every check that has no side effect");

    let keyless = deployment(&stand, org, &provider.url, Key::None).await;
    let run_keyless = run(&stand, &keyless).await;
    let response = call(&stand, keyless.id, &run_keyless.token).await;
    assert_eq!(response.status(), 200);
    let _ = response.bytes().await;
    assert_eq!(provider.authorizations.lock().unwrap().as_slice(), [None], "an endpoint without authentication gets no key");
}

/// REQ-MGW-007: whatever the gateway itself answers, the key is not in it.
#[tokio::test]
async fn an_unreachable_provider_is_a_bad_gateway_that_does_not_carry_the_key() {
    let stand = stand().await;
    let dead = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_url = format!("http://{}", dead.local_addr().unwrap());
    drop(dead);
    let org = org(&stand.pool).await;
    let deployment = deployment(&stand, org, &dead_url, Key::Platform(PLATFORM_KEY)).await;
    let run = run(&stand, &deployment).await;

    let response = call(&stand, deployment.id, &run.token).await;
    assert_eq!(response.status(), 502);
    let body = response.text().await.unwrap();
    assert!(!body.contains(PLATFORM_KEY), "{body}");
}

/// REQ-MGW-002: a grant is the run's only for its owner. A grant that names another subject but is bound to the run is refused.
#[tokio::test]
async fn a_grant_of_another_subject_bound_to_the_run_is_refused() {
    let stand = stand().await;
    let provider = provider(false).await;
    let org = org(&stand.pool).await;
    let deployment = deployment(&stand, org, &provider.url, Key::Platform(PLATFORM_KEY)).await;
    let run = run(&stand, &deployment).await;
    let intruder = auth::pat::create_agent_scoped_for_run(&stand.pool, "somebody-else", "not the owner", None, auth::pat::AgentScope::default(), run.id).await.unwrap();

    let response = call(&stand, deployment.id, &intruder.token).await;
    assert_eq!(response.status(), 401);
    assert_eq!(provider.hits.load(Ordering::SeqCst), 0, "no request reached the provider");
}

/// REQ-MGW-003 and ADR-V2-004: the provider is called through `ModelAdapter::stream_raw`, which passes the body on as it is. A field the typed
/// request has no place for -- here `field_the_gateway_does_not_know` -- reaches the provider, and so does the order and spacing of the bytes.
#[tokio::test]
async fn a_body_field_the_typed_request_does_not_know_reaches_the_provider_byte_for_byte() {
    let stand = stand().await;
    let provider = provider(false).await;
    let org = org(&stand.pool).await;
    let deployment = deployment(&stand, org, &provider.url, Key::Platform(PLATFORM_KEY)).await;
    let run = run(&stand, &deployment).await;

    let response = call(&stand, deployment.id, &run.token).await;
    assert_eq!(response.status(), 200);
    let _ = response.bytes().await;
    assert_eq!(provider.bodies.lock().unwrap().as_slice(), [REQUEST_BODY.as_bytes().to_vec()], "the provider got the body it was sent");
}

/// The silence a deployment allows (`request_timeout_seconds`, here the validator's smallest, ten seconds) ends an answer that stopped coming:
/// the client sees the connection break, not a hang, and not before the deployment's own time.
#[tokio::test]
async fn a_provider_that_goes_silent_is_given_up_after_the_deployments_read_timeout() {
    let stand = stand().await;
    let provider = provider(true).await;
    let org = org(&stand.pool).await;
    let deployment = deployment_with(&stand, org, &provider.url, Key::Platform(PLATFORM_KEY), serde_json::json!({ "request_timeout_seconds": 10 })).await;
    let run = run(&stand, &deployment).await;

    let mut response = call(&stand, deployment.id, &run.token).await;
    let first = tokio::time::timeout(Duration::from_secs(5), response.chunk()).await.expect("the first event arrives").unwrap().unwrap();
    assert_eq!(first, FIRST_EVENT.as_bytes());
    let silent_since = std::time::Instant::now();
    let ended = tokio::time::timeout(Duration::from_secs(25), async {
        loop {
            match response.chunk().await {
                Ok(Some(_)) => continue,
                other => break other,
            }
        }
    }).await.expect("the gateway gives a silent provider up instead of waiting for it forever");
    assert!(ended.is_err(), "a broken answer is a broken connection, not a complete answer: {ended:?}");
    let waited = silent_since.elapsed();
    assert!(waited >= Duration::from_secs(9) && waited < Duration::from_secs(20), "the deployment's ten seconds were waited, not a fixed other time: {waited:?}");
    provider.finish.notify_one();
}

/// A refusal of the provider is its answer: the status and the body reach the client as they are.
#[tokio::test]
async fn a_refusal_of_the_provider_reaches_the_client_with_its_status_and_body() {
    let stand = stand().await;
    let provider = refusing_provider(429).await;
    let org = org(&stand.pool).await;
    let deployment = deployment(&stand, org, &provider.url, Key::Platform(PLATFORM_KEY)).await;
    let run = run(&stand, &deployment).await;

    let response = call(&stand, deployment.id, &run.token).await;
    assert_eq!(response.status(), 429);
    assert_eq!(response.text().await.unwrap(), REFUSAL_BODY);
}

/// What the ledger holds for the requests of a deployment: (request key, state, reserved tokens).
async fn ledger_rows(stand: &Stand, deployment: Uuid) -> Vec<(String, String, i64)> {
    sqlx::query_as("SELECT request_key, request_state, reserved_tokens FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 ORDER BY request_key")
        .bind(deployment).fetch_all(&stand.pool).await.unwrap()
}

const MAX_OUTPUT: i64 = 500;

fn reservation() -> i64 {
    i64::try_from(model_core::estimated_input_tokens_of_body(REQUEST_BODY.as_bytes()).unwrap()).unwrap() + MAX_OUTPUT
}

/// A deployment with a quota of `limit` tokens in an hour and an output cap of `MAX_OUTPUT`.
async fn quota_deployment(stand: &Stand, org: Uuid, provider_url: &str, limit: i64, extra: serde_json::Value) -> Deployment {
    let mut settings = serde_json::json!({ "token_limit": limit, "token_window_seconds": 3600, "max_output_tokens": MAX_OUTPUT });
    for (name, value) in extra.as_object().into_iter().flatten() {
        settings[name] = value.clone();
    }
    deployment_with(stand, org, provider_url, Key::Platform(PLATFORM_KEY), settings).await
}

/// REQ-MGW-004: an admitted call is recorded and its tokens reserved before it goes out.
#[tokio::test]
async fn an_admitted_call_is_recorded_with_its_reservation_before_it_reaches_the_provider() {
    let stand = stand().await;
    let provider = provider(true).await;
    let org = org(&stand.pool).await;
    let deployment = quota_deployment(&stand, org, &provider.url, reservation() * 10, serde_json::json!({})).await;
    let run = run(&stand, &deployment).await;

    let mut response = call_with(&stand, deployment.id, &run.token, Some(("key-1", "explore")), REQUEST_BODY).await;
    assert_eq!(response.status(), 200);
    let _ = tokio::time::timeout(Duration::from_secs(5), response.chunk()).await.unwrap();
    assert_eq!(provider.hits.load(Ordering::SeqCst), 1);
    assert_eq!(ledger_rows(&stand, deployment.id).await, [("key-1".to_owned(), "reserved".to_owned(), reservation())], "the provider's stream is still open and the reservation stands");
    provider.finish.notify_one();
}

/// REQ-MGW-004, the race: two runs of two repositories share a deployment whose quota holds one reservation and a half. Both calls go out at
/// once; the ledger lets exactly one through, and only that one reaches the provider.
#[tokio::test]
async fn two_runs_of_two_repositories_racing_for_one_quota_send_exactly_one_request() {
    let stand = stand().await;
    let provider = provider(true).await;
    let org = org(&stand.pool).await;
    let deployment = quota_deployment(&stand, org, &provider.url, reservation() * 3 / 2, serde_json::json!({})).await;
    let (first, second) = (run(&stand, &deployment).await, run(&stand, &deployment).await);

    let (a, b) = tokio::join!(
        call_with(&stand, deployment.id, &first.token, Some(("race-a", "explore")), REQUEST_BODY),
        call_with(&stand, deployment.id, &second.token, Some(("race-b", "explore")), REQUEST_BODY),
    );
    let mut statuses = [a.status().as_u16(), b.status().as_u16()];
    statuses.sort_unstable();
    assert_eq!(statuses, [200, 429], "one call is admitted, the other is refused for the budget");
    let refused = if a.status() == 429 { a } else { b };
    assert!(refused.text().await.unwrap().contains("token_budget"));
    assert_eq!(provider.hits.load(Ordering::SeqCst), 1, "the refused call never reached the provider");
    assert_eq!(ledger_rows(&stand, deployment.id).await.len(), 1, "one reservation");
    provider.finish.notify_one();
}

/// REQ-MGW-004: a call that cannot fit the whole quota, and a call to a deployment whose breaker is open, are refused with the server's status
/// and code, and nothing is sent or reserved.
#[tokio::test]
async fn an_oversized_call_and_a_call_to_an_open_breaker_are_refused_and_never_reach_the_provider() {
    let stand = stand().await;
    let provider = provider(false).await;
    let org = org(&stand.pool).await;

    let small = quota_deployment(&stand, org, &provider.url, MAX_OUTPUT, serde_json::json!({})).await;
    let run_small = run(&stand, &small).await;
    let too_big = call(&stand, small.id, &run_small.token).await;
    assert_eq!(too_big.status(), 422);
    assert!(too_big.text().await.unwrap().contains("token_request_exceeds_budget"));

    let broken = quota_deployment(&stand, org, &provider.url, reservation() * 10, serde_json::json!({ "provider_circuit_breaker": { "failure_threshold": 3, "cooldown_seconds": 300 } })).await;
    sqlx::query("INSERT INTO model_deployment_breaker (deployment_catalog_entity_id, state, consecutive_failures, opened_at, cooldown_until) VALUES ($1, 'open', 3, now(), now() + interval '10 minutes')")
        .bind(broken.id).execute(&stand.pool).await.unwrap();
    let run_broken = run(&stand, &broken).await;
    let open = call(&stand, broken.id, &run_broken.token).await;
    assert_eq!(open.status(), 429);
    assert!(open.text().await.unwrap().contains("deployment_circuit_open"));

    assert_eq!(provider.hits.load(Ordering::SeqCst), 0, "no request reached the provider");
    assert!(ledger_rows(&stand, small.id).await.is_empty() && ledger_rows(&stand, broken.id).await.is_empty(), "a refusal reserves nothing");
}

/// REQ-MGW-004: the same request key again is not a second paid call: the gateway answers 409 and the provider hears nothing more.
#[tokio::test]
async fn a_repeated_request_key_is_refused_and_does_not_reach_the_provider_twice() {
    let stand = stand().await;
    let provider = provider(false).await;
    let org = org(&stand.pool).await;
    let deployment = quota_deployment(&stand, org, &provider.url, reservation() * 10, serde_json::json!({})).await;
    let run = run(&stand, &deployment).await;

    let first = call_with(&stand, deployment.id, &run.token, Some(("same", "explore")), REQUEST_BODY).await;
    assert_eq!(first.status(), 200);
    let _ = first.bytes().await;
    let again = call_with(&stand, deployment.id, &run.token, Some(("same", "explore")), REQUEST_BODY).await;
    assert_eq!(again.status(), 409);
    assert!(again.text().await.unwrap().contains("request_key_already_admitted"));
    assert_eq!(provider.hits.load(Ordering::SeqCst), 1, "only the first call was sent");
    assert_eq!(ledger_rows(&stand, deployment.id).await.len(), 1);
}

/// A call the gateway cannot place is refused before the provider and before a reservation: no identity, a body that is not JSON, an origin the
/// run's deployment does not answer to, and a key reused for a different request.
#[tokio::test]
async fn a_call_that_cannot_be_placed_is_refused_before_the_provider() {
    let stand = stand().await;
    let provider = provider(false).await;
    let org = org(&stand.pool).await;
    let deployment = quota_deployment(&stand, org, &provider.url, reservation() * 10, serde_json::json!({})).await;
    let run = run(&stand, &deployment).await;
    let id = deployment.id;

    let missing = call_with(&stand, id, &run.token, None, REQUEST_BODY).await;
    assert_eq!(missing.status(), 400);
    assert!(missing.text().await.unwrap().contains("request_identity_missing"));
    let not_json = call_with(&stand, id, &run.token, Some(("k-json", "explore")), "this is not json").await;
    assert_eq!(not_json.status(), 400);
    assert!(not_json.text().await.unwrap().contains("invalid_request"));
    // The run's own deployment does not answer to the advisor's origin.
    let wrong_origin = call_with(&stand, id, &run.token, Some(("k-origin", "advisor-plan")), REQUEST_BODY).await;
    assert_eq!(wrong_origin.status(), 403);
    assert!(wrong_origin.text().await.unwrap().contains("request_not_allowed"));
    assert_eq!(provider.hits.load(Ordering::SeqCst), 0);
    assert!(ledger_rows(&stand, id).await.is_empty());

    let first = call_with(&stand, id, &run.token, Some(("k-conflict", "explore")), REQUEST_BODY).await;
    assert_eq!(first.status(), 200);
    let _ = first.bytes().await;
    const OTHER_BODY: &str = r#"{"model":"test-model","stream":true,"messages":[{"role":"user","content":"a much longer question than the first one, so that its estimate differs from the first request's estimate"}]}"#;
    let conflict = call_with(&stand, id, &run.token, Some(("k-conflict", "explore")), OTHER_BODY).await;
    assert_eq!(conflict.status(), 409);
    assert!(conflict.text().await.unwrap().contains("request_key_conflict"));
    assert_eq!(provider.hits.load(Ordering::SeqCst), 1);
}

/// A ledger that cannot reach its database is not a reason to send the call unrecorded: the gateway answers 503 and the provider hears nothing.
#[tokio::test]
async fn a_ledger_that_cannot_reach_its_database_stops_the_call_with_503_before_the_provider() {
    let unreachable = sqlx::postgres::PgPoolOptions::new().acquire_timeout(Duration::from_secs(1)).connect_lazy("postgres://nobody@127.0.0.1:1/none").unwrap();
    let stand = stand_with_ledger(Some(Arc::new(model_core::PostgresModelLedger::new(unreachable)))).await;
    let provider = provider(false).await;
    let org = org(&stand.pool).await;
    let deployment = quota_deployment(&stand, org, &provider.url, reservation() * 10, serde_json::json!({})).await;
    let run = run(&stand, &deployment).await;

    let response = call(&stand, deployment.id, &run.token).await;
    assert_eq!(response.status(), 503);
    assert!(response.text().await.unwrap().contains("platform_unavailable"));
    assert_eq!(provider.hits.load(Ordering::SeqCst), 0, "a call that could not be recorded was not sent");
}

/// A grant that cannot be checked because the platform's database cannot be reached is a temporary failure (503), never the 401 that ends the
/// run: found by a hundred simultaneous calls that starved the pool and were told their grants were bad.
#[tokio::test]
async fn a_grant_that_cannot_be_checked_for_want_of_the_database_is_503_and_not_401() {
    let unreachable = sqlx::postgres::PgPoolOptions::new().acquire_timeout(Duration::from_secs(1)).connect_lazy("postgres://nobody@127.0.0.1:1/none").unwrap();
    let stand = stand_over(None, Some(SERVICE_TOKEN.to_owned()), Some(unreachable), None).await;
    let provider = provider(false).await;
    let org = org(&stand.pool).await;
    let deployment = quota_deployment(&stand, org, &provider.url, reservation() * 10, serde_json::json!({})).await;
    let run = run(&stand, &deployment).await;

    let response = call(&stand, deployment.id, &run.token).await;
    assert_eq!(response.status(), 503);
    assert!(response.text().await.unwrap().contains("platform_unavailable"));
    assert_eq!(provider.hits.load(Ordering::SeqCst), 0);
}

/// A catalog that cannot be read is not a deployment that does not exist: the first is a temporary failure (503), the second the one uniform 404.
#[tokio::test]
async fn a_deployment_that_cannot_be_read_for_want_of_the_database_is_503_and_a_missing_one_is_404() {
    let unreachable = sqlx::postgres::PgPoolOptions::new().acquire_timeout(Duration::from_secs(1)).connect_lazy("postgres://nobody@127.0.0.1:1/none").unwrap();
    let stand = stand_over(None, Some(SERVICE_TOKEN.to_owned()), None, Some(unreachable)).await;
    let provider = provider(false).await;
    let org = org(&stand.pool).await;
    let deployment = quota_deployment(&stand, org, &provider.url, reservation() * 10, serde_json::json!({})).await;
    let run = run(&stand, &deployment).await;

    let response = call(&stand, deployment.id, &run.token).await;
    assert_eq!(response.status(), 503);
    assert!(response.text().await.unwrap().contains("platform_unavailable"));
    assert_eq!(provider.hits.load(Ordering::SeqCst), 0);
}

type Settled = (String, Option<i64>, Option<i64>, String, i64, bool);

/// What the ledger holds for `key` once the call is no longer reserved: (state, input, output, outcome, reserved tokens, unknown).
async fn settled(stand: &Stand, deployment: Uuid, key: &str) -> Settled {
    for _ in 0..100 {
        let row: Settled = sqlx::query_as("SELECT request_state, input_tokens, output_tokens, request_outcome, reserved_tokens, is_unknown FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 AND request_key = $2")
            .bind(deployment).bind(key).fetch_one(&stand.pool).await.unwrap();
        if row.0 != "reserved" {
            return row;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the call {key} was never settled in the ledger");
}

async fn read_to_end(mut response: reqwest::Response) -> Result<(), reqwest::Error> {
    while response.chunk().await?.is_some() {}
    Ok(())
}

/// REQ-MGW-005: the usage the provider reports replaces the reservation once, and the capacity the reservation held is free again.
#[tokio::test]
async fn the_usage_in_the_stream_replaces_the_reservation_and_frees_the_capacity() {
    let stand = stand().await;
    let provider = provider_scripted(false, 200, USAGE_TAIL, false).await;
    let org = org(&stand.pool).await;
    // One reservation and a half: while the first call holds its reservation, the second does not fit.
    let deployment = quota_deployment(&stand, org, &provider.url, reservation() * 3 / 2, serde_json::json!({})).await;
    let run = run(&stand, &deployment).await;

    let first = call_with(&stand, deployment.id, &run.token, Some(("used-1", "explore")), REQUEST_BODY).await;
    assert_eq!(first.status(), 200);
    read_to_end(first).await.unwrap();
    assert_eq!(settled(&stand, deployment.id, "used-1").await, ("known".to_owned(), Some(40), Some(7), "success".to_owned(), 0, false));
    let receipt: serde_json::Value = sqlx::query_scalar("SELECT provider_usage FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 AND request_key = 'used-1'")
        .bind(deployment.id).fetch_one(&stand.pool).await.unwrap();
    assert_eq!(receipt["original"]["prompt_tokens_details"]["cached_tokens"], 30, "proxy preserves upstream counters");
    assert_eq!(receipt["normalized"]["cache_read_input_tokens"], 30, "proxy normalizes provider cache hits");
    assert_eq!(receipt["normalized"]["input_tokens"], 40, "cache reads remain included in provider total input");
    assert!(receipt["cost"]["currency"].is_null(), "unknown price stays unknown");

    let second = call_with(&stand, deployment.id, &run.token, Some(("used-2", "explore")), REQUEST_BODY).await;
    assert_eq!(second.status(), 200, "the capacity of the first reservation is free again");
    read_to_end(second).await.unwrap();
    assert_eq!(ledger_rows(&stand, deployment.id).await.len(), 2, "one record for each call, none added by the settlement");
}

/// REQ-MGW-005: an answer that ends without a complete usage is unknown, and the deployment stays closed for the window.
#[tokio::test]
async fn an_answer_without_usage_is_unknown_and_closes_the_deployment() {
    let stand = stand().await;
    let provider = provider(false).await;
    let org = org(&stand.pool).await;
    let deployment = quota_deployment(&stand, org, &provider.url, reservation() * 10, serde_json::json!({})).await;
    let run = run(&stand, &deployment).await;

    let first = call_with(&stand, deployment.id, &run.token, Some(("none-1", "explore")), REQUEST_BODY).await;
    assert_eq!(first.status(), 200);
    read_to_end(first).await.unwrap();
    let row = settled(&stand, deployment.id, "none-1").await;
    assert_eq!((row.0.as_str(), row.1, row.2, row.5), ("unknown", None, None, true));

    let blocked = call_with(&stand, deployment.id, &run.token, Some(("none-2", "explore")), REQUEST_BODY).await;
    assert_eq!(blocked.status(), 429);
    assert!(blocked.text().await.unwrap().contains("token_budget"));
    assert_eq!(provider.hits.load(Ordering::SeqCst), 1, "the closed deployment is not asked again");
}

/// REQ-MGW-005: a stream cut in the middle is unknown and a temporary failure, and a temporary failure counts for the breaker.
#[tokio::test]
async fn a_stream_cut_in_the_middle_is_unknown_and_counts_for_the_breaker() {
    let stand = stand().await;
    let provider = provider_scripted(false, 200, LAST_EVENT, true).await;
    let org = org(&stand.pool).await;
    // No quota: the unknown result closes only the breaker here, not the budget.
    let deployment = deployment_with(&stand, org, &provider.url, Key::Platform(PLATFORM_KEY), serde_json::json!({ "provider_circuit_breaker": { "failure_threshold": 1, "cooldown_seconds": 300 } })).await;
    let run = run(&stand, &deployment).await;

    let cut = call_with(&stand, deployment.id, &run.token, Some(("cut-1", "explore")), REQUEST_BODY).await;
    assert_eq!(cut.status(), 200, "the head was already sent");
    assert_eq!(cut.headers()["x-aep-provider-contact"], "confirmed");
    assert!(read_to_end(cut).await.is_err(), "the client sees the break and does not take half an answer for a whole one");
    let row = settled(&stand, deployment.id, "cut-1").await;
    assert_eq!((row.0.as_str(), row.1, row.2, row.3.as_str(), row.5), ("unknown", None, None, "transient_failure", true));

    let refused = call_with(&stand, deployment.id, &run.token, Some(("cut-2", "explore")), REQUEST_BODY).await;
    assert_eq!(refused.status(), 429);
    assert!(refused.text().await.unwrap().contains("deployment_circuit_open"), "the breaker opened on the cut stream");
    assert_eq!(provider.hits.load(Ordering::SeqCst), 1);
}

/// REQ-MGW-005: the provider's refusals are classified as the worker classifies them, and a connection that cannot be made is temporary.
#[tokio::test]
async fn refusals_are_classified_as_the_worker_does_and_a_failed_connection_is_temporary() {
    let stand = stand().await;
    let org = org(&stand.pool).await;
    for (status, outcome) in [(400u16, "permanent_failure"), (403, "permanent_failure"), (429, "transient_failure"), (500, "transient_failure"), (502, "transient_failure")] {
        let provider = refusing_provider(status).await;
        let deployment = deployment(&stand, org, &provider.url, Key::Platform(PLATFORM_KEY)).await;
        let run = run(&stand, &deployment).await;
        let response = call_with(&stand, deployment.id, &run.token, Some(("refused", "explore")), REQUEST_BODY).await;
        assert_eq!(response.status().as_u16(), status, "the provider's own answer reaches the client");
        assert_eq!(response.headers()["x-aep-provider-contact"], "confirmed");
        let _ = response.bytes().await;
        let row = settled(&stand, deployment.id, "refused").await;
        assert_eq!((row.3.as_str(), row.1, row.2), (outcome, None, None), "status {status}");
    }

    let dead = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_url = format!("http://{}", dead.local_addr().unwrap());
    drop(dead);
    let deployment = deployment(&stand, org, &dead_url, Key::Platform(PLATFORM_KEY)).await;
    let run = run(&stand, &deployment).await;
    let response = call_with(&stand, deployment.id, &run.token, Some(("refused-connect", "explore")), REQUEST_BODY).await;
    assert_eq!(response.status(), 502);
    let row = settled(&stand, deployment.id, "refused-connect").await;
    assert_eq!((row.3.as_str(), row.0.as_str()), ("transient_failure", "unknown"));
}

/// REQ-MGW-005, the trap: the client leaves after the first event, and the provider ends its stream with the usage afterwards. The usage is
/// read from the provider's stream, not from what the client took, so it is still written.
#[tokio::test]
async fn the_usage_is_written_when_the_client_leaves_before_the_provider_ends() {
    let stand = stand().await;
    let provider = provider_scripted(true, 200, USAGE_TAIL, false).await;
    let org = org(&stand.pool).await;
    let deployment = quota_deployment(&stand, org, &provider.url, reservation() * 10, serde_json::json!({})).await;
    let run = run(&stand, &deployment).await;

    let mut response = call_with(&stand, deployment.id, &run.token, Some(("gone-1", "explore")), REQUEST_BODY).await;
    let first = tokio::time::timeout(Duration::from_secs(5), response.chunk()).await.unwrap().unwrap().unwrap();
    assert_eq!(first, FIRST_EVENT.as_bytes());
    drop(response);
    tokio::time::sleep(Duration::from_millis(300)).await;
    provider.finish.notify_one();

    assert_eq!(settled(&stand, deployment.id, "gone-1").await, ("known".to_owned(), Some(40), Some(7), "success".to_owned(), 0, false));
}

fn diagnostic_url(stand: &Stand, deployment: Uuid, operation: Uuid, origin: &str, tail: &str) -> String {
    format!("{}/v1/deployments/{deployment}/diagnostics/{operation}/{origin}/{tail}", stand.gateway)
}

/// A diagnostic chat request of the control plane for `operation`, with `token` as its secret (none: no authorization).
async fn diagnostic_call(stand: &Stand, deployment: Uuid, operation: Uuid, origin: &str, token: Option<&str>, body: &'static str) -> reqwest::Response {
    let mut request = reqwest::Client::new().post(diagnostic_url(stand, deployment, operation, origin, "chat/completions")).header("content-type", "application/json");
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    tokio::time::timeout(Duration::from_secs(10), request.body(body).send()).await.expect("the gateway answers").unwrap()
}

/// What the diagnostic ledger holds for a deployment: (origin, state, reserved tokens, input, output).
async fn diagnostic_rows(stand: &Stand, deployment: Uuid) -> Vec<(String, String, i64, Option<i64>, Option<i64>)> {
    sqlx::query_as("SELECT origin, request_state, reserved_tokens, input_tokens, output_tokens FROM deployment_diagnostic_usage_event WHERE deployment_catalog_entity_id = $1 ORDER BY created_at")
        .bind(deployment).fetch_all(&stand.pool).await.unwrap()
}

async fn diagnostic_settled(stand: &Stand, deployment: Uuid) -> (String, String, i64, Option<i64>, Option<i64>) {
    for _ in 0..100 {
        let rows = diagnostic_rows(stand, deployment).await;
        if let Some(row) = rows.into_iter().next().filter(|row| row.1 != "reserved") {
            return row;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the diagnostic request was never settled in the ledger");
}

/// REQ-MGW-009: a verification request of the control plane goes through the gateway with the platform's key, its reservation lives in the
/// diagnostic ledger of the deployment, and the usage in the stream replaces it. The managed ledger is not touched.
#[tokio::test]
async fn a_diagnostic_request_leaves_its_usage_in_the_diagnostic_ledger_and_is_sent_with_the_platforms_key() {
    let stand = stand().await;
    let provider = provider_scripted(false, 200, USAGE_TAIL, false).await;
    let org = org(&stand.pool).await;
    let deployment = quota_deployment(&stand, org, &provider.url, reservation() * 10, serde_json::json!({})).await;

    let response = diagnostic_call(&stand, deployment.id, Uuid::new_v4(), "model_verification", Some(SERVICE_TOKEN), REQUEST_BODY).await;
    assert_eq!(response.status(), 200);
    read_to_end(response).await.unwrap();
    assert_eq!(diagnostic_settled(&stand, deployment.id).await, ("model_verification".to_owned(), "known".to_owned(), reservation(), Some(40), Some(7)), "the diagnostic ledger keeps the reserve on the row; the state says the usage is known");
    assert_eq!(provider.authorizations.lock().unwrap().as_slice(), [Some(format!("bearer {}", PLATFORM_KEY.to_lowercase()))], "the provider got the platform's key, not the control plane's secret");
    assert!(ledger_rows(&stand, deployment.id).await.is_empty(), "a diagnostic is not a managed request");
}

/// REQ-MGW-009: only the control plane may ask. No secret, a wrong one, one that is only a prefix of the right one or goes on past it, and a gateway that has
/// no secret configured are refused alike, and nothing is sent.
#[tokio::test]
async fn a_diagnostic_request_without_the_control_planes_secret_is_refused_and_never_reaches_the_provider() {
    let stand = stand().await;
    let open = stand_with(None, None).await;
    let provider = provider(false).await;
    let org = org(&stand.pool).await;
    let deployment = deployment(&stand, org, &provider.url, Key::Platform(PLATFORM_KEY)).await;
    let operation = Uuid::new_v4();

    let mut answers = Vec::new();
    for token in [None, Some("not-the-secret"), Some(&SERVICE_TOKEN[..SERVICE_TOKEN.len() - 1]), Some(&format!("{SERVICE_TOKEN}x")), Some("")] {
        let response = diagnostic_call(&stand, deployment.id, operation, "model_verification", token, REQUEST_BODY).await;
        answers.push((response.status().as_u16(), response.text().await.unwrap()));
    }
    let unconfigured = diagnostic_call(&open, deployment.id, operation, "model_verification", Some(SERVICE_TOKEN), REQUEST_BODY).await;
    answers.push((unconfigured.status().as_u16(), unconfigured.text().await.unwrap()));
    assert!(answers.iter().all(|answer| *answer == answers[0]), "one refusal for every problem with the secret: {answers:?}");
    assert_eq!(answers[0].0, 401);
    let listing = reqwest::Client::new().get(diagnostic_url(&stand, deployment.id, operation, "model_verification", "models")).header("authorization", "Bearer not-the-secret").send().await.unwrap();
    assert_eq!(listing.status(), 401);
    assert_eq!(provider.hits.load(Ordering::SeqCst), 0, "no request reached the provider");
}

/// REQ-MGW-009: a run's grant is not the control plane's secret: it opens the run's calls, not the diagnostics.
#[tokio::test]
async fn a_runs_grant_does_not_open_the_diagnostics() {
    let stand = stand().await;
    let provider = provider(false).await;
    let org = org(&stand.pool).await;
    let deployment = deployment(&stand, org, &provider.url, Key::Platform(PLATFORM_KEY)).await;
    let run = run(&stand, &deployment).await;

    let response = diagnostic_call(&stand, deployment.id, Uuid::new_v4(), "model_verification", Some(&run.token), REQUEST_BODY).await;
    assert_eq!(response.status(), 401);
    assert_eq!(provider.hits.load(Ordering::SeqCst), 0);
}

/// REQ-MGW-009: a diagnostic passes the quota the managed requests share. A request that cannot fit the whole limit is not sent, one that the
/// window cannot take now is not sent, and a window held by a managed request refuses the diagnostic.
#[tokio::test]
async fn a_diagnostic_request_is_admitted_against_the_quota_of_the_deployment() {
    let stand = stand().await;
    let provider = provider(true).await;
    let org = org(&stand.pool).await;

    let tiny = quota_deployment(&stand, org, &provider.url, MAX_OUTPUT, serde_json::json!({})).await;
    let too_large = diagnostic_call(&stand, tiny.id, Uuid::new_v4(), "model_verification", Some(SERVICE_TOKEN), REQUEST_BODY).await;
    assert_eq!(too_large.status(), 422);
    let body: serde_json::Value = too_large.json().await.unwrap();
    assert_eq!(body["code"], "request_too_large");
    assert!(body["message"].as_str().unwrap().contains("waiting for a new window does not help"));

    let shared = quota_deployment(&stand, org, &provider.url, reservation() * 3 / 2, serde_json::json!({})).await;
    let run = run(&stand, &shared).await;
    let managed = call_with(&stand, shared.id, &run.token, Some(("held", "explore")), REQUEST_BODY).await;
    assert_eq!(managed.status(), 200, "the managed request holds its reservation while the provider's stream is open");
    let busy = diagnostic_call(&stand, shared.id, Uuid::new_v4(), "propose_verification", Some(SERVICE_TOKEN), REQUEST_BODY).await;
    assert_eq!(busy.status(), 429);
    let body: serde_json::Value = busy.json().await.unwrap();
    assert_eq!(body["code"], "token_budget");
    assert!(body["message"].as_str().unwrap().contains("left"), "the refusal says what is left: {body}");

    assert_eq!(provider.hits.load(Ordering::SeqCst), 1, "only the managed request reached the provider");
    assert!(diagnostic_rows(&stand, tiny.id).await.is_empty() && diagnostic_rows(&stand, shared.id).await.is_empty(), "a refusal reserves nothing");
    provider.finish.notify_one();
    let _ = managed.bytes().await;
}

/// A diagnostic whose answer carries no usage is unknown in the diagnostic ledger, as for the managed requests.
#[tokio::test]
async fn a_diagnostic_answer_without_usage_is_unknown() {
    let stand = stand().await;
    let provider = provider(false).await;
    let org = org(&stand.pool).await;
    let deployment = quota_deployment(&stand, org, &provider.url, reservation() * 10, serde_json::json!({})).await;

    let response = diagnostic_call(&stand, deployment.id, Uuid::new_v4(), "coding_verification", Some(SERVICE_TOKEN), REQUEST_BODY).await;
    read_to_end(response).await.unwrap();
    let row = diagnostic_settled(&stand, deployment.id).await;
    assert_eq!((row.0.as_str(), row.1.as_str(), row.3, row.4), ("coding_verification", "unknown", None, None));
}

/// The origin is one of the verifications' own; a body that is not JSON and an unknown deployment are refused before anything is reserved.
#[tokio::test]
async fn a_diagnostic_request_that_cannot_be_placed_is_refused_before_a_reservation() {
    let stand = stand().await;
    let provider = provider(false).await;
    let org = org(&stand.pool).await;
    let deployment = quota_deployment(&stand, org, &provider.url, reservation() * 10, serde_json::json!({})).await;

    let origin = diagnostic_call(&stand, deployment.id, Uuid::new_v4(), "something_else", Some(SERVICE_TOKEN), REQUEST_BODY).await;
    assert_eq!(origin.status(), 400);
    let not_json = diagnostic_call(&stand, deployment.id, Uuid::new_v4(), "model_verification", Some(SERVICE_TOKEN), "this is not json").await;
    assert_eq!(not_json.status(), 400);
    let missing = diagnostic_call(&stand, Uuid::new_v4(), Uuid::new_v4(), "model_verification", Some(SERVICE_TOKEN), REQUEST_BODY).await;
    assert_eq!(missing.status(), 404);
    assert_eq!(provider.hits.load(Ordering::SeqCst), 0);
    assert!(diagnostic_rows(&stand, deployment.id).await.is_empty());
}

/// REQ-MGW-009: the verification asks which models the provider lists. The gateway asks with the platform's key and passes the answer on;
/// it costs no tokens, so it leaves nothing in either ledger.
#[tokio::test]
async fn the_list_of_models_comes_through_the_gateway_with_the_platforms_key() {
    let stand = stand().await;
    let provider = provider(false).await;
    let org = org(&stand.pool).await;
    let deployment = quota_deployment(&stand, org, &provider.url, reservation() * 10, serde_json::json!({})).await;

    let response = reqwest::Client::new().get(diagnostic_url(&stand, deployment.id, Uuid::new_v4(), "model_verification", "models"))
        .header("authorization", format!("Bearer {SERVICE_TOKEN}")).send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.text().await.unwrap(), r#"{"data":[{"id":"test-model"}]}"#);
    assert_eq!(provider.authorizations.lock().unwrap().as_slice(), [Some(format!("bearer {}", PLATFORM_KEY.to_lowercase()))]);
    assert!(diagnostic_rows(&stand, deployment.id).await.is_empty() && ledger_rows(&stand, deployment.id).await.is_empty());
}

/// Start another actual router with its own state and pool over the same database.
async fn replica(stand: &Stand, pool: PgPool) -> Stand {
    let catalog: Arc<dyn ModelCatalogRepository> = Arc::new(PostgresModelCatalogRepository::new(pool.clone()));
    let state = Arc::new(GatewayState {
        pool: pool.clone(), catalog: catalog.clone(), secrets: stand.store.clone(),
        ledger: Arc::new(model_core::PostgresModelLedger::new(pool.clone())), service_token: Some(SERVICE_TOKEN.to_owned()), shadow_reconcile_wait: Duration::from_secs(2),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router(state)).await.unwrap() });
    Stand { pool, store: stand.store.clone(), catalog, gateway }
}

/// REQ-MGW-010: unauthenticated probes on actual HTTP servers, with live and unreachable databases.
#[tokio::test]
async fn probes_distinguish_database_readiness_from_process_liveness() {
    let live = stand().await;
    // Keep the pool's own timeout longer than readiness: the endpoint must bound the entire check.
    let unavailable = sqlx::postgres::PgPoolOptions::new().acquire_timeout(Duration::from_secs(30))
        .connect_lazy("postgres://nobody@127.0.0.1:1/none").unwrap();
    let dead = replica(&live, unavailable).await;
    let client = reqwest::Client::builder().timeout(Duration::from_secs(3)).build().unwrap();
    for (stand, expected) in [(&live, 200), (&dead, 503)] {
        for (path, status) in [("/readyz", expected), ("/healthz", 200)] {
            let response = client.get(format!("{}{path}", stand.gateway)).send().await.unwrap();
            assert_eq!(response.status(), status, "{path} with readiness {expected}");
            assert!(response.bytes().await.unwrap().is_empty(), "probes disclose no internals");
        }
    }
}

/// REQ-MGW-010: one run alternates between independent routers; admission, reservations and settlement are durable.
#[tokio::test]
async fn two_replicas_share_admission_reservation_and_accounting_for_one_run() {
    let first = stand().await;
    let pool = sqlx::postgres::PgPoolOptions::new().connect_with(first.pool.connect_options().as_ref().clone()).await.unwrap();
    let second = replica(&first, pool).await;
    assert_ne!(first.gateway, second.gateway);
    let provider = provider_scripted(true, 200, USAGE_TAIL, false).await;
    let org = org(&first.pool).await;
    let deployment = quota_deployment(&first, org, &provider.url, reservation() * 3 / 2, serde_json::json!({})).await;
    let run = run(&first, &deployment).await;
    let response = call_with(&first, deployment.id, &run.token, Some(("replica-1", "explore")), REQUEST_BODY).await;
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["x-aep-provider-contact"], "confirmed");
    let duplicate = call_with(&second, deployment.id, &run.token, Some(("replica-1", "explore")), REQUEST_BODY).await;
    assert_eq!(duplicate.status(), 409);
    assert_eq!(duplicate.json::<serde_json::Value>().await.unwrap()["code"], "request_key_already_admitted");
    let refused = call_with(&second, deployment.id, &run.token, Some(("replica-2", "explore")), REQUEST_BODY).await;
    assert_eq!(refused.status(), 429);
    assert_eq!(refused.headers()["x-aep-provider-contact"], "not_sent");
    assert!(refused.text().await.unwrap().contains("token_budget"));
    assert_eq!(provider.hits.load(Ordering::SeqCst), 1);
    assert_eq!(ledger_rows(&second, deployment.id).await, [("replica-1".to_owned(), "reserved".to_owned(), reservation())]);
    provider.finish.notify_one();
    read_to_end(response).await.unwrap();
    assert_eq!(settled(&second, deployment.id, "replica-1").await, ("known".to_owned(), Some(40), Some(7), "success".to_owned(), 0, false));
    let response = call_with(&second, deployment.id, &run.token, Some(("replica-2", "explore")), REQUEST_BODY).await;
    assert_eq!(response.status(), 200, "settlement on the first replica freed capacity for the second");
    provider.finish.notify_one();
    read_to_end(response).await.unwrap();
    assert_eq!(settled(&first, deployment.id, "replica-2").await, ("known".to_owned(), Some(40), Some(7), "success".to_owned(), 0, false));
}

/// A provider whose key is held outside the platform is probed without a key, as the control plane always did; a run's call to it is refused.
#[tokio::test]
async fn a_diagnostic_to_a_key_held_outside_the_platform_is_sent_without_a_key() {
    let stand = stand().await;
    let provider = provider(false).await;
    let org = org(&stand.pool).await;
    let outside = deployment(&stand, org, &provider.url, Key::Kubernetes).await;

    let response = diagnostic_call(&stand, outside.id, Uuid::new_v4(), "model_verification", Some(SERVICE_TOKEN), REQUEST_BODY).await;
    assert_eq!(response.status(), 200);
    read_to_end(response).await.unwrap();
    assert_eq!(provider.authorizations.lock().unwrap().as_slice(), [None], "no key was sent");
}

/// A request as the worker writes it: the response limit as `max_tokens`, and a field the gateway has no place for, with a number whose text
/// must not change on the way.
const CAPPED_BODY: &str = r#"{"model":"test-model","stream":true,"messages":[{"role":"user","content":"hi"}],"max_tokens":77,"field_the_gateway_does_not_know":1.50}"#;

/// What the provider got for one call to a deployment with `setting` as its `output_cap_parameter` (none: the deployment has no such setting).
async fn body_the_provider_got(stand: &Stand, setting: Option<&str>) -> String {
    let provider = provider(false).await;
    let org = org(&stand.pool).await;
    let settings = setting.map_or(serde_json::json!({}), |name| serde_json::json!({ "output_cap_parameter": name }));
    let deployment = deployment_with(stand, org, &provider.url, Key::Platform(PLATFORM_KEY), settings).await;
    let run = run(stand, &deployment).await;
    let response = call_with(stand, deployment.id, &run.token, Some((&Uuid::new_v4().to_string(), "explore")), CAPPED_BODY).await;
    assert_eq!(response.status(), 200);
    read_to_end(response).await.unwrap();
    let bodies = provider.bodies.lock().unwrap();
    assert_eq!(bodies.len(), 1);
    String::from_utf8(bodies[0].clone()).unwrap()
}

/// REQ-MGW-006: the provider gets the response limit under the name its deployment says, or none; a deployment without the setting sends
/// `max_tokens`, byte for byte as before. Every other field keeps its place and the text of its value.
#[tokio::test]
async fn the_response_limit_reaches_the_provider_under_the_name_the_deployment_says() {
    let stand = stand().await;
    assert_eq!(body_the_provider_got(&stand, None).await, CAPPED_BODY, "no setting: the body as it came");
    assert_eq!(body_the_provider_got(&stand, Some("max_tokens")).await, CAPPED_BODY, "max_tokens: the body as it came");
    assert_eq!(
        body_the_provider_got(&stand, Some("max_completion_tokens")).await,
        r#"{"model":"test-model","stream":true,"messages":[{"role":"user","content":"hi"}],"field_the_gateway_does_not_know":1.50,"max_completion_tokens":77}"#
    );
    assert_eq!(
        body_the_provider_got(&stand, Some("none")).await,
        r#"{"model":"test-model","stream":true,"messages":[{"role":"user","content":"hi"}],"field_the_gateway_does_not_know":1.50}"#
    );
}

/// An explicit prompt cache key is stable for one deployment's reusable prefix, and changes when its instructions change.
#[tokio::test]
async fn explicit_prompt_cache_settings_follow_the_deployment_and_stable_prefix() {
    const PREFIX_A: &str = r#"{"model":"test-model","stream":true,"messages":[{"role":"system","content":"fixed policy"},{"role":"user","content":"first task"}],"tools":[{"type":"function","function":{"name":"read_file","parameters":{"type":"object","properties":{"path":{"type":"string"}}}}}]}"#;
    const PREFIX_A_AGAIN: &str = r#"{"model":"test-model","stream":true,"messages":[{"role":"system","content":"fixed policy"},{"role":"user","content":"different task"}],"tools":[{"type":"function","function":{"name":"read_file","parameters":{"type":"object","properties":{"path":{"type":"string"}}}}}]}"#;
    const PREFIX_B: &str = r#"{"model":"test-model","stream":true,"messages":[{"role":"system","content":"changed policy"},{"role":"user","content":"first task"}],"tools":[{"type":"function","function":{"name":"read_file","parameters":{"type":"object","properties":{"path":{"type":"string"}}}}}]}"#;
    const PREFIX_A_READ_FILE: &str = r#"{"model":"test-model","stream":true,"messages":[{"role":"system","content":"fixed policy"},{"role":"user","content":"different task"}],"tools":[{"type":"function","function":{"name":"read_file","parameters":{"type":"object","properties":{"path":{"type":"string"}}}}}],"tool_choice":{"type":"function","function":{"name":"read_file"}}}"#;
    const PREFIX_A_NO_TOOL: &str = r#"{"model":"test-model","stream":true,"messages":[{"role":"system","content":"fixed policy"},{"role":"user","content":"another task"}],"tools":[{"type":"function","function":{"name":"read_file","parameters":{"type":"object","properties":{"path":{"type":"string"}}}}}],"tool_choice":"none"}"#;

    let stand = stand().await;
    let provider = provider(false).await;
    let org = org(&stand.pool).await;
    let deployment = deployment_with(
        &stand,
        org,
        &provider.url,
        Key::Platform(PLATFORM_KEY),
        serde_json::json!({ "gateway_mode": "enforce", "prompt_cache": { "mode": "explicit", "retention": "24h" } }),
    ).await;
    let run = run(&stand, &deployment).await;

    for (key, body) in [
        ("cache-a", PREFIX_A),
        ("cache-a-again", PREFIX_A_AGAIN),
        ("cache-b", PREFIX_B),
        ("cache-read-file", PREFIX_A_READ_FILE),
        ("cache-no-tool", PREFIX_A_NO_TOOL),
    ] {
        let response = call_with(&stand, deployment.id, &run.token, Some((key, "explore")), body).await;
        assert_eq!(response.status(), 200, "{}", response.text().await.unwrap());
        read_to_end(response).await.unwrap();
    }

    let bodies = provider.bodies.lock().unwrap();
    let requests = bodies.iter().map(|body| serde_json::from_slice::<serde_json::Value>(body).unwrap()).collect::<Vec<_>>();
    let keys = requests.iter().map(|request| request["prompt_cache_key"].as_str().unwrap()).collect::<Vec<_>>();
    assert_eq!(keys[0], keys[1], "dynamic task text must not churn the reusable prefix identity");
    assert_ne!(keys[0], keys[2], "a policy change must select a different cache identity");
    assert_ne!(keys[0], keys[3], "selecting a tool must select a different cache identity");
    assert_ne!(keys[0], keys[4], "disabling tools must select a different cache identity");
    assert_ne!(keys[3], keys[4], "different tool choices must select different cache identities");
    assert!(keys.iter().all(|key| key.len() == 64), "cache identity is a SHA-256 hex digest");
    assert!(requests.iter().all(|request| request["prompt_cache_retention"] == "24h"));
}

/// REQ-MGW-006: a deployment that sends no limit still reserves it, and a request that carries the limit as `max_completion_tokens` is
/// estimated without it, as one that carries `max_tokens` is.
#[tokio::test]
async fn a_limit_that_is_not_sent_is_still_reserved_and_never_counted_as_input() {
    let stand = stand().await;
    // The answer reports its usage, so the first call is known and the deployment stays open for the second.
    let provider = provider_scripted(false, 200, USAGE_TAIL, false).await;
    let org = org(&stand.pool).await;
    let deployment = quota_deployment(&stand, org, &provider.url, 10_000, serde_json::json!({ "output_cap_parameter": "none" })).await;
    let run = run(&stand, &deployment).await;
    let estimate = i64::try_from(model_core::estimated_input_tokens_of_body(CAPPED_BODY.as_bytes()).unwrap()).unwrap();

    let response = call_with(&stand, deployment.id, &run.token, Some(("none-reserved", "explore")), CAPPED_BODY).await;
    assert_eq!(response.status(), 200);
    read_to_end(response).await.unwrap();
    assert_eq!(settled(&stand, deployment.id, "none-reserved").await.4, 0, "settled");
    let reserved: i64 = sqlx::query_scalar("SELECT estimated_input_tokens + COALESCE(max_output_tokens, 0) FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 AND request_key = 'none-reserved'")
        .bind(deployment.id).fetch_one(&stand.pool).await.unwrap();
    assert_eq!(reserved, estimate + MAX_OUTPUT, "the response limit of the deployment is reserved though the provider was sent none");
    let sent = String::from_utf8(provider.bodies.lock().unwrap()[0].clone()).unwrap();
    assert!(!sent.contains("max_tokens") && !sent.contains("max_completion_tokens"), "{sent}");

    const RENAMED_BODY: &str = r#"{"model":"test-model","stream":true,"messages":[{"role":"user","content":"hi"}],"max_completion_tokens":77,"field_the_gateway_does_not_know":1.50}"#;
    let again = call_with(&stand, deployment.id, &run.token, Some(("renamed-estimate", "explore")), RENAMED_BODY).await;
    assert_eq!(again.status(), 200);
    read_to_end(again).await.unwrap();
    let estimated: i64 = sqlx::query_scalar("SELECT estimated_input_tokens FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 AND request_key = 'renamed-estimate'")
        .bind(deployment.id).fetch_one(&stand.pool).await.unwrap();
    assert_eq!(estimated, estimate, "the limit is not input under either name");
}

/// The control plane's verification goes out under the same name: a provider that only takes `max_completion_tokens` is verified with it.
#[tokio::test]
async fn a_diagnostic_request_carries_the_response_limit_under_the_same_name() {
    let stand = stand().await;
    let provider = provider(false).await;
    let org = org(&stand.pool).await;
    let deployment = deployment_with(&stand, org, &provider.url, Key::Platform(PLATFORM_KEY), serde_json::json!({ "output_cap_parameter": "max_completion_tokens" })).await;

    let response = diagnostic_call(&stand, deployment.id, Uuid::new_v4(), "model_verification", Some(SERVICE_TOKEN), CAPPED_BODY).await;
    assert_eq!(response.status(), 200);
    read_to_end(response).await.unwrap();
    assert_eq!(
        String::from_utf8(provider.bodies.lock().unwrap()[0].clone()).unwrap(),
        r#"{"model":"test-model","stream":true,"messages":[{"role":"user","content":"hi"}],"field_the_gateway_does_not_know":1.50,"max_completion_tokens":77}"#
    );
}

/// A reference to the platform's store that pins no version means the current one: the key is found and sent. (It once meant "version NULL", which
/// no row has, so such a provider was refused with `key_missing`.) A reference that pins a version that is not the current one still finds nothing.
#[tokio::test]
async fn a_key_reference_without_a_pinned_version_means_the_current_version() {
    let stand = stand().await;
    let provider = provider(false).await;
    let org = org(&stand.pool).await;
    let deployment = deployment(&stand, org, &provider.url, Key::Platform(PLATFORM_KEY)).await;
    let run = run(&stand, &deployment).await;
    // The provider's current version loses its pinned version, or is pinned to another one.
    let drop_pin = || sqlx::query("UPDATE catalog_entity_version v SET body = v.body #- '{secret_ref,version}' FROM catalog_entity e WHERE v.entity_id = e.id AND e.org_id = $1 AND e.kind = 'provider' AND v.version = e.current_version").bind(org).execute(&stand.pool);
    let pin_to_two = || sqlx::query("UPDATE catalog_entity_version v SET body = jsonb_set(v.body, '{secret_ref,version}', '2'::jsonb) FROM catalog_entity e WHERE v.entity_id = e.id AND e.org_id = $1 AND e.kind = 'provider' AND v.version = e.current_version").bind(org).execute(&stand.pool);

    drop_pin().await.unwrap();
    let response = call(&stand, deployment.id, &run.token).await;
    assert_eq!(response.status(), 200, "{}", response.text().await.unwrap());
    assert_eq!(provider.authorizations.lock().unwrap().as_slice(), [Some(format!("bearer {}", PLATFORM_KEY.to_lowercase()))]);

    pin_to_two().await.unwrap();
    let stale = call(&stand, deployment.id, &run.token).await;
    assert_eq!(stale.status(), 409);
    assert!(stale.text().await.unwrap().contains("key_missing"));
    assert_eq!(provider.hits.load(Ordering::SeqCst), 1, "the stale reference reached no provider");
}

/// What the gateway wrote down about the call of `key` of a shadow run once it compared it (or gave up): (comparison, observed input, observed
/// output, worker input, worker output, gateway outcome).
type Observed = (String, Option<i64>, Option<i64>, Option<i64>, Option<i64>, String);

async fn observation(stand: &Stand, run: &Run, key: &str) -> Observed {
    for _ in 0..150 {
        let row: Option<Observed> = sqlx::query_as("SELECT comparison, observed_input_tokens, observed_output_tokens, worker_input_tokens, worker_output_tokens, gateway_outcome FROM model_gateway_usage_observation WHERE agent_run_id = $1 AND request_key = $2")
            .bind(run.id).bind(key).fetch_optional(&stand.pool).await.unwrap();
        if let Some(row) = row.filter(|row| row.0 != "pending") {
            return row;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the shadow call {key} was never compared");
}

/// What a worker of the old kind does before it calls the model: admit the request to the ledger under its key.
async fn worker_admits(stand: &Stand, deployment: &Deployment, run: &Run, key: &str) {
    let ledger = model_core::PostgresModelLedger::new(stand.pool.clone());
    use model_core::ModelLedger;
    ledger.admit_deployment_usage_request(model_core::NewDeploymentTokenUsageAdmission {
        deployment_catalog_entity_id: deployment.id, repo_id: common::RepoId::new(run.repo_id), agent_run_id: run.id, subject: run.subject.clone(),
        request_key: key.to_owned(), origin: "explore".into(), estimated_input_tokens: 10, max_output_tokens: None,
    }, None, None).await.unwrap().expect("the worker's request is admitted");
}

/// ... and after the answer: report what it took.
async fn worker_reports(stand: &Stand, deployment: &Deployment, run: &Run, key: &str, input: i64, output: i64) {
    use model_core::ModelLedger;
    model_core::PostgresModelLedger::new(stand.pool.clone()).record_deployment_usage(model_core::NewDeploymentTokenUsageEvent {
        deployment_catalog_entity_id: deployment.id, repo_id: common::RepoId::new(run.repo_id), agent_run_id: run.id, subject: run.subject.clone(),
        request_key: key.to_owned(), origin: "explore".into(), input_tokens: Some(input), output_tokens: Some(output), provider_usage: None, request_outcome: "success".into(),
    }).await.unwrap();
}

/// REQ-MGW-008: a call of a run in shadow mode is passed on and watched, not admitted: no reservation, no refusal for a request the quota could
/// not take, no 409 for a request key the worker's own admission already holds, no headers needed; the ledger is not written.
#[tokio::test]
async fn a_shadow_call_is_passed_on_without_admission_and_the_ledger_is_left_to_the_worker() {
    let stand = stand().await;
    let provider = provider_scripted(false, 200, USAGE_TAIL, false).await;
    let org = org(&stand.pool).await;
    // A quota that holds no request of this size: an enforced call would be refused with 422.
    let deployment = quota_deployment(&stand, org, &provider.url, MAX_OUTPUT, serde_json::json!({})).await;
    let run = shadow_run(&stand, &deployment).await;

    for identity in [None, Some(("same-key", "explore")), Some(("same-key", "explore"))] {
        let response = call_with(&stand, deployment.id, &run.token, identity, REQUEST_BODY).await;
        assert_eq!(response.status(), 200);
        read_to_end(response).await.unwrap();
    }
    assert_eq!(provider.hits.load(Ordering::SeqCst), 3, "every call reached the provider");
    assert!(ledger_rows(&stand, deployment.id).await.is_empty(), "the gateway wrote nothing into the ledger");
    assert!(diagnostic_rows(&stand, deployment.id).await.is_empty());
    let observed: i64 = sqlx::query_scalar("SELECT count(*) FROM model_gateway_usage_observation WHERE agent_run_id = $1").bind(run.id).fetch_one(&stand.pool).await.unwrap();
    assert_eq!(observed, 2, "a call without a key and the first call of the repeated key are written down; the repeat is not a second observation");
    let uncomparable: String = sqlx::query_scalar("SELECT comparison FROM model_gateway_usage_observation WHERE agent_run_id = $1 AND request_key IS NULL").bind(run.id).fetch_one(&stand.pool).await.unwrap();
    assert_eq!(uncomparable, "not_comparable");
}

/// REQ-MGW-008: the worker admits and reports, the gateway writes down what the stream carried and says whether the two agree. The ledger holds
/// the call exactly once, as the worker wrote it.
#[tokio::test]
async fn the_gateway_compares_what_it_saw_with_what_the_worker_reported() {
    let stand = stand().await;
    let provider = provider_scripted(false, 200, USAGE_TAIL, false).await;
    let org = org(&stand.pool).await;
    let deployment = quota_deployment(&stand, org, &provider.url, reservation() * 10, serde_json::json!({})).await;
    let run = shadow_run(&stand, &deployment).await;

    worker_admits(&stand, &deployment, &run, "agrees").await;
    let response = call_with(&stand, deployment.id, &run.token, Some(("agrees", "explore")), REQUEST_BODY).await;
    assert_eq!(response.status(), 200);
    read_to_end(response).await.unwrap();
    worker_reports(&stand, &deployment, &run, "agrees", 40, 7).await;
    assert_eq!(observation(&stand, &run, "agrees").await, ("match".to_owned(), Some(40), Some(7), Some(40), Some(7), "success".to_owned()));

    worker_admits(&stand, &deployment, &run, "differs").await;
    let response = call_with(&stand, deployment.id, &run.token, Some(("differs", "explore")), REQUEST_BODY).await;
    read_to_end(response).await.unwrap();
    worker_reports(&stand, &deployment, &run, "differs", 41, 7).await;
    assert_eq!(observation(&stand, &run, "differs").await, ("mismatch".to_owned(), Some(40), Some(7), Some(41), Some(7), "success".to_owned()), "both counts are kept");

    let rows = ledger_rows(&stand, deployment.id).await;
    assert_eq!(rows.iter().map(|row| row.0.as_str()).collect::<Vec<_>>(), ["agrees", "differs"], "each call is in the ledger once, the worker's");
}

/// REQ-MGW-008: a worker that never reports is named, not waited for forever, and the client is not kept waiting for the comparison.
#[tokio::test]
async fn a_worker_that_does_not_report_is_named_and_the_client_does_not_wait_for_it() {
    let stand = stand().await;
    let provider = provider_scripted(false, 200, USAGE_TAIL, false).await;
    let org = org(&stand.pool).await;
    let deployment = quota_deployment(&stand, org, &provider.url, reservation() * 10, serde_json::json!({})).await;
    let run = shadow_run(&stand, &deployment).await;

    worker_admits(&stand, &deployment, &run, "silent").await;
    let response = call_with(&stand, deployment.id, &run.token, Some(("silent", "explore")), REQUEST_BODY).await;
    read_to_end(response).await.unwrap();
    // The client has its whole answer while the gateway is still waiting for the worker (it waits two seconds in these tests): the comparison is
    // not there yet. Ordering, not a stopwatch, so a loaded machine does not turn it red.
    let at_the_end_of_the_answer: Option<String> = sqlx::query_scalar("SELECT comparison FROM model_gateway_usage_observation WHERE agent_run_id = $1 AND request_key = 'silent'")
        .bind(run.id).fetch_optional(&stand.pool).await.unwrap();
    assert!(matches!(at_the_end_of_the_answer.as_deref(), None | Some("pending")), "the client waited for the comparison: {at_the_end_of_the_answer:?}");
    assert_eq!(observation(&stand, &run, "silent").await, ("worker_not_reported".to_owned(), Some(40), Some(7), None, None, "success".to_owned()));
}

/// REQ-MGW-008: the mode is the one the run was pinned to, not the deployment's current one: a run started in shadow stays in shadow when the
/// deployment has since been switched to enforce.
#[tokio::test]
async fn a_run_keeps_the_mode_it_was_started_in_when_the_deployment_is_switched() {
    let stand = stand().await;
    let provider = provider(false).await;
    let org = org(&stand.pool).await;
    let deployment = deployment_with(&stand, org, &provider.url, Key::Platform(PLATFORM_KEY), serde_json::json!({ "gateway_mode": "enforce" })).await;
    let started_before = shadow_run(&stand, &deployment).await;
    let started_after = run(&stand, &deployment).await;

    let old = call_with(&stand, deployment.id, &started_before.token, None, REQUEST_BODY).await;
    assert_eq!(old.status(), 200, "no headers are needed in the mode the run began in");
    read_to_end(old).await.unwrap();
    let new = call_with(&stand, deployment.id, &started_after.token, None, REQUEST_BODY).await;
    assert_eq!(new.status(), 400, "an enforced call without its request identity is refused");
    assert_eq!(provider.hits.load(Ordering::SeqCst), 1);
}

/// A shadow call whose provider cannot be reached is written down with its outcome, and the client is told as in any mode.
#[tokio::test]
async fn a_shadow_call_to_an_unreachable_provider_is_a_bad_gateway_and_is_written_down() {
    let stand = stand().await;
    let dead = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_url = format!("http://{}", dead.local_addr().unwrap());
    drop(dead);
    let org = org(&stand.pool).await;
    let deployment = deployment(&stand, org, &dead_url, Key::Platform(PLATFORM_KEY)).await;
    let run = shadow_run(&stand, &deployment).await;

    let response = call_with(&stand, deployment.id, &run.token, Some(("down", "explore")), REQUEST_BODY).await;
    assert_eq!(response.status(), 502);
    assert_eq!(observation(&stand, &run, "down").await.5, "transient_failure");
}

/// REQ-MGW-005/010: killing the actual gateway process after it has sent part of an answer leaves its durable reservation for recovery.
#[tokio::test]
async fn a_gateway_process_crash_mid_stream_recovers_one_unknown_request_and_keeps_the_budget_closed() {
    use model_core::ModelLedger;
    use std::process::{Child, Command, Stdio};

    fn start_gateway(db_url: &str) -> (Child, String) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let address = format!("127.0.0.1:{}", address.port());
        let child = Command::new(env!("CARGO_BIN_EXE_model-gateway"))
            .env("APP_DATABASE_URL", db_url)
            .env("APP_GATEWAY_BIND_ADDR", &address)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        (child, format!("http://{address}"))
    }

    async fn wait_until_healthy(client: &reqwest::Client, url: &str) {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if client.get(format!("{url}/healthz")).send().await.is_ok_and(|response| response.status() == 200) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }).await.expect("the gateway binary must start");
    }

    let stand = stand().await;
    let provider = provider_scripted(true, 200, USAGE_TAIL, false).await;
    let org = org(&stand.pool).await;
    let deployment = quota_deployment(&stand, org, &provider.url, reservation() * 10, serde_json::json!({})).await;
    let run = run(&stand, &deployment).await;
    let database_url = test_support::ephemeral_db_url().await;
    let client = reqwest::Client::new();
    let (mut gateway, gateway_url) = start_gateway(&database_url);
    wait_until_healthy(&client, &gateway_url).await;

    let mut response = client.post(format!("{gateway_url}/v1/deployments/{}/chat/completions", deployment.id))
        .bearer_auth(&run.token).header("x-request-key", "process-crash-1").header("x-request-origin", "explore")
        .header("content-type", "application/json").body(REQUEST_BODY).send().await.unwrap();
    assert_eq!(response.status(), 200);
    let first = tokio::time::timeout(Duration::from_secs(10), response.chunk()).await.unwrap().unwrap().unwrap();
    assert_eq!(first, FIRST_EVENT.as_bytes(), "the actual process has started streaming the provider answer");
    let before_crash: String = sqlx::query_scalar("SELECT request_state FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 AND request_key = 'process-crash-1'")
        .bind(deployment.id).fetch_one(&stand.pool).await.unwrap();
    assert_eq!(before_crash, "reserved", "the open stream still owns its durable reservation");

    gateway.kill().unwrap();
    gateway.wait().unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(5), response.chunk()).await.expect("the killed process must end its client stream");
    assert!(ended.is_err() || ended.unwrap().is_none(), "the killed process must not finish a partial answer");
    drop(response);

    let ledger = model_core::PostgresModelLedger::new(stand.pool.clone());
    ledger.mark_unreported_model_requests_unknown(run.id).await.unwrap();
    let recovered = settled(&stand, deployment.id, "process-crash-1").await;
    assert_eq!((recovered.0.as_str(), recovered.1, recovered.2, recovered.4, recovered.5), ("unknown", None, None, 0, true));
    let first_snapshot: (Uuid, chrono::DateTime<chrono::Utc>) = sqlx::query_as(
        "SELECT id, server_recorded_at FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 AND request_key = 'process-crash-1'",
    ).bind(deployment.id).fetch_one(&stand.pool).await.unwrap();
    ledger.mark_unreported_model_requests_unknown(run.id).await.unwrap();
    let second_snapshot: (Uuid, chrono::DateTime<chrono::Utc>) = sqlx::query_as(
        "SELECT id, server_recorded_at FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 AND request_key = 'process-crash-1'",
    ).bind(deployment.id).fetch_one(&stand.pool).await.unwrap();
    assert_eq!(second_snapshot, first_snapshot, "recovery is idempotent and preserves the original unknown result");

    let (mut restarted, restarted_url) = start_gateway(&database_url);
    wait_until_healthy(&client, &restarted_url).await;
    let blocked = client.post(format!("{restarted_url}/v1/deployments/{}/chat/completions", deployment.id))
        .bearer_auth(&run.token).header("x-request-key", "process-crash-2").header("x-request-origin", "explore")
        .header("content-type", "application/json").body(REQUEST_BODY).send().await.unwrap();
    assert_eq!(blocked.status(), 429);
    assert!(blocked.text().await.unwrap().contains("token_budget"));
    assert_eq!(provider.hits.load(Ordering::SeqCst), 1, "unknown usage keeps the quota closed across gateway restart");
    restarted.kill().unwrap();
    restarted.wait().unwrap();
    provider.finish.notify_one();
}
