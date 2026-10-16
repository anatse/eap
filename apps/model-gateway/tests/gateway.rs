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
                let _ = socket.write_all(format!("{}0\r\n\r\n", chunked(LAST_EVENT)).as_bytes()).await;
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
    let pool = test_support::ephemeral_db_pool().await;
    let store: Arc<dyn SecretStore> = Arc::new(secrets::KmsEnvelopeSecretStore::new(
        pool.clone(),
        secrets::VaultTransitConfig { addr: "http://127.0.0.1:8200".into(), token: "platform-dev-root-token".into(), key_name: "platform-secrets-kek".into() },
        Arc::new(secrets::NoopAuditSink),
    ));
    let catalog: Arc<dyn ModelCatalogRepository> = Arc::new(PostgresModelCatalogRepository::new(pool.clone()));
    let state = Arc::new(GatewayState { pool: pool.clone(), catalog: catalog.clone(), secrets: store.clone() });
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
    subject: String,
    grant_id: Uuid,
    token: String,
}

/// An active run of `deployment` and the grant the controller would give its worker.
async fn run(stand: &Stand, deployment: &Deployment) -> Run {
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
    let grant = auth::pat::create_agent_scoped_for_run(&stand.pool, &subject, "gateway test grant", None, auth::pat::AgentScope::default(), id).await.unwrap();
    Run { id, subject, grant_id: grant.id, token: grant.token }
}

async fn call(stand: &Stand, deployment: Uuid, token: &str) -> reqwest::Response {
    let send = reqwest::Client::new()
        .post(format!("{}/v1/deployments/{deployment}/chat/completions", stand.gateway))
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(REQUEST_BODY)
        .send();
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

    let response = call(&stand, advisor.id, &run.token).await;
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
