//! A real worker model turn, real platform REST/MCP, real gateway, one ephemeral DB; only the provider and transport faults are scripted.
use super::*;
use super::model_quota_workers_tests::{quota_fixture, scripted_model, seed_deployment, seed_run};
use std::sync::{Arc, Mutex};
use std::sync::atomic::Ordering;
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

#[derive(Clone, Copy, Debug)]
enum Case { Match, Mismatch, Legacy, PreviousWorker, Enforce, LostAck }

#[derive(Default)]
struct Wire {
    admitted: Vec<serde_json::Value>,
    reports: Vec<serde_json::Value>,
    report_responses: Vec<serde_json::Value>,
    received_identity: Vec<(Option<String>, Option<String>)>,
    dropped_ack: bool,
}

/// Alter one worker report before the real platform handler, never the ledger or its implementation.
async fn platform_wire(request: Request<Body>, next: Next, case: Case, wire: Arc<Mutex<Wire>>) -> Response {
    let (mut parts, body) = request.into_parts();
    let bytes = axum::body::to_bytes(body, 1024 * 1024).await.unwrap();
    let mut bytes = bytes.to_vec();
    let mut drop_ack = false;
    let mut is_report = false;
    if let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(&bytes) {
        if parts.uri.path().ends_with("/model-requests/admit") {
            wire.lock().unwrap().admitted.push(value.clone());
        }
        if value["params"]["name"].as_str().is_some_and(|name| name.ends_with("record_agent_run_usage")) {
            is_report = true;
            wire.lock().unwrap().reports.push(value["params"]["arguments"].clone());
            if matches!(case, Case::LostAck) {
                let mut capture = wire.lock().unwrap();
                if !capture.dropped_ack {
                    capture.dropped_ack = true;
                    drop_ack = true;
                }
            }
            if matches!(case, Case::Mismatch) {
                value["params"]["arguments"]["output_tokens"] = serde_json::json!(7);
                bytes = serde_json::to_vec(&value).unwrap();
                parts.headers.remove("content-length");
            }
        }
    }
    let response = next.run(Request::from_parts(parts, Body::from(bytes))).await;
    let (response_parts, response_body) = response.into_parts();
    let response_bytes = axum::body::to_bytes(response_body, 1024 * 1024).await.unwrap();
    if is_report {
        let value = serde_json::from_slice(&response_bytes).unwrap_or(serde_json::Value::Null);
        wire.lock().unwrap().report_responses.push(value);
    }
    let response = Response::from_parts(response_parts, Body::from(response_bytes));
    if drop_ack {
        return (StatusCode::BAD_GATEWAY, "proxy dropped the committed usage acknowledgement").into_response();
    }
    response
}

/// Observe what the actual worker sent, then emulate a legacy worker by removing its identity headers.
async fn gateway_wire(mut request: Request<Body>, next: Next, case: Case, wire: Arc<Mutex<Wire>>) -> Response {
    let identity = {
        let read = |name: &str| request.headers().get(name).and_then(|value| value.to_str().ok()).map(str::to_owned);
        (read("x-request-key"), read("x-request-origin"))
    };
    wire.lock().unwrap().received_identity.push(identity);
    if matches!(case, Case::Legacy) {
        request.headers_mut().remove("x-request-key");
        request.headers_mut().remove("x-request-origin");
    }
    next.run(request).await
}

async fn run_worker(platform: &str, gateway: &str, repo: RepoId, run: Uuid, token: &str, case: Case) {
    let target = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().parent().unwrap().join("shadow-worker-proof");
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap();
    let mut command = tokio::process::Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
    command.current_dir(root).args(["test", "-p", "agent-controller", "--bin", "agent-worker", "--target-dir"])
        .arg(target).args(["worker::tests::shadow_gateway_worker_driver", "--", "--ignored", "--exact", "--nocapture"])
        .env("SHADOW_PROOF_PLATFORM_URL", platform).env("SHADOW_PROOF_MODEL_URL", gateway)
        .env("SHADOW_PROOF_REPO", repo.as_uuid().to_string()).env("SHADOW_PROOF_RUN", run.to_string())
        .env("SHADOW_PROOF_TOKEN", token).env("SHADOW_PROOF_STATUS", if matches!(case, Case::PreviousWorker) { "409" } else { "200" })
        .env("SHADOW_PROOF_GATEWAY_MODE", match case { Case::Enforce => "enforce", _ => "shadow" })
        .kill_on_drop(true);
    // A distinct target prevents a nested cargo build from waiting on the outer test runner's build-directory lock.
    let logs = tempfile::tempdir().unwrap();
    let stdout = logs.path().join("stdout");
    let stderr = logs.path().join("stderr");
    command.stdout(std::fs::File::create(&stdout).unwrap()).stderr(std::fs::File::create(&stderr).unwrap());
    let mut child = command.spawn().unwrap();
    let status = tokio::time::timeout(Duration::from_secs(180), child.wait()).await;
    if status.is_err() { let _ = child.kill().await; }
    let out = std::fs::read_to_string(stdout).unwrap();
    let err = std::fs::read_to_string(stderr).unwrap();
    assert!(status.is_ok(), "{case:?}: worker driver timed out\n{out}\n{err}");
    assert!(status.unwrap().unwrap().success(), "{case:?}: {out}\n{err}");
    assert!(out.contains("1 passed; 0 failed"), "the real worker driver must execute");
}

type Observation = (Option<String>, String, Option<i64>, Option<i64>, Option<i64>, Option<i64>);
type WorkerLedgerRow = (String, String, String, Option<i64>, Option<i64>);

/// REQ-MGW-008: in enforce the worker sends the request and the gateway writes the one ledger row; a worker of the previous version, which
/// still admits and reports itself, is refused by the enforce gateway without a second paid call or a second row.
#[tokio::test]
async fn real_worker_gateway_shadow_ledger_match_mismatch_legacy_and_enforce_boundary() {
    let repo_root = tempfile::tempdir().unwrap();
    let quota = quota_fixture(repo_root.path(), "127.0.0.1:0".parse().unwrap()).await;
    let pool = quota.state.db_pool.clone();
    let provider = scripted_model(false, (31, 5)).await;
    // A provider without a key (supported by the gateway) avoids introducing Vault as another test dependency.
    // Such records can predate the catalog's requirement of secret_ref, as in the gateway's own fixtures.
    let changed = sqlx::query("UPDATE catalog_entity_version v SET body = jsonb_set(v.body - 'secret_ref', '{base_url}', to_jsonb($1::text)) FROM catalog_entity e WHERE e.id = v.entity_id AND e.current_version = v.version AND e.org_id = $2 AND e.slug = $3")
        .bind(&provider.url).bind(quota.org_id.as_uuid()).bind(&quota.provider_slug).execute(&pool).await.unwrap();
    assert_eq!(changed.rows_affected(), 1);
    for (index, case) in [Case::Match, Case::Mismatch, Case::Legacy, Case::PreviousWorker, Case::Enforce, Case::LostAck].into_iter().enumerate() {
        let slug = format!("shadow-proof-{}", Uuid::new_v4().simple());
        let deployment = seed_deployment(&quota, &slug, 10_000_000).await;
        let (run, repo, token) = seed_run(&quota, deployment, &slug, &format!("shadow-worker-{index}"), None).await;
        sqlx::query("UPDATE agent_run SET gateway_mode = $2 WHERE id = $1").bind(run)
            .bind(if matches!(case, Case::PreviousWorker | Case::Enforce) { "enforce" } else { "shadow" }).execute(&pool).await.unwrap();
        let wire = Arc::new(Mutex::new(Wire::default()));
        let platform_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let platform_url = format!("http://{}", platform_listener.local_addr().unwrap());
        let platform_capture = wire.clone();
        let platform = build_app(quota.state.clone()).layer(axum::middleware::from_fn(move |request, next| platform_wire(request, next, case, platform_capture.clone())));
        let platform_task = tokio::spawn(async move { axum::serve(platform_listener, platform).await.unwrap() });
        let gateway_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let gateway_url = format!("http://{}/v1/deployments/{deployment}", gateway_listener.local_addr().unwrap());
        let gateway_capture = wire.clone();
        let gateway = model_gateway::router(Arc::new(model_gateway::GatewayState {
            pool: pool.clone(), catalog: quota.state.model_catalog.clone(), secrets: quota.state.secret_store.clone(),
            ledger: quota.state.model_ledger.clone(), service_token: None, shadow_reconcile_wait: Duration::from_secs(10),
        })).layer(axum::middleware::from_fn(move |request, next| gateway_wire(request, next, case, gateway_capture.clone())));
        let gateway_task = tokio::spawn(async move { axum::serve(gateway_listener, gateway).await.unwrap() });
        run_worker(&platform_url, &gateway_url, repo, run, &token, case).await;
        let rows: Vec<WorkerLedgerRow> = sqlx::query_as("SELECT request_key, origin, request_state, input_tokens, output_tokens FROM deployment_token_usage_event WHERE agent_run_id = $1")
            .bind(run).fetch_all(&pool).await.unwrap();
        assert_eq!(rows.len(), 1, "{case:?}: exactly one ledger row, never a second one");
        assert_eq!(rows[0].1, "explore");
        {
            let captured = wire.lock().unwrap();
            // In enforce the worker neither admits nor reports: the single row is the gateway's.
            let worker_calls = if matches!(case, Case::Enforce) { 0 } else { 1 };
            let reports = if matches!(case, Case::LostAck) { 2 } else { worker_calls };
            assert_eq!((captured.admitted.len(), captured.reports.len(), captured.received_identity.len()), (worker_calls, reports, 1), "{case:?}");
            if worker_calls == 1 {
                assert_eq!(captured.admitted[0]["request_key"], rows[0].0);
                for report in &captured.reports {
                    assert_eq!(report["request_key"], rows[0].0);
                    assert_eq!(report["origin"], rows[0].1);
                    if !matches!(case, Case::PreviousWorker) {
                        assert_eq!(report["input_tokens"], 31, "{case:?}: {report}");
                        assert_eq!(report["output_tokens"], 5, "{case:?}: {report}");
                    }
                }
                assert_eq!(captured.admitted[0]["origin"], rows[0].1);
                if matches!(case, Case::LostAck) {
                    assert!(captured.dropped_ack, "the proxy lost the first acknowledgement only after the real handler committed");
                    assert_eq!(captured.reports[0], captured.reports[1], "retry repeats the same request identity and usage");
                    assert_eq!(captured.report_responses.len(), 2);
                    assert!(captured.report_responses.iter().all(|response| response["error"].is_null()), "both usage reports reached a successful platform handler: {:?}", captured.report_responses);
                }
            }
            assert_eq!(captured.received_identity[0], (Some(rows[0].0.clone()), Some("explore".into())));
            if !matches!(case, Case::PreviousWorker | Case::Enforce | Case::LostAck) {
                assert_eq!(captured.reports[0]["input_tokens"], 31);
                assert_eq!(captured.reports[0]["output_tokens"], 5, "the fault changes the transported report, not what the worker counted");
            }
        }
        if matches!(case, Case::Enforce) {
            assert_eq!((rows[0].2.as_str(), rows[0].3, rows[0].4), ("known", Some(31), Some(5)), "the gateway settled the worker's one call");
            assert_eq!(provider.hits.load(Ordering::SeqCst), 4, "the provider got the one enforce request");
            let observations: i64 = sqlx::query_scalar("SELECT count(*) FROM model_gateway_usage_observation WHERE agent_run_id = $1").bind(run).fetch_one(&pool).await.unwrap();
            assert_eq!(observations, 0, "enforce compares nothing");
        } else if matches!(case, Case::PreviousWorker) {
            assert_eq!(provider.hits.load(Ordering::SeqCst), 3, "the repeated enforce admission reached no provider");
            let observations: i64 = sqlx::query_scalar("SELECT count(*) FROM model_gateway_usage_observation WHERE agent_run_id = $1").bind(run).fetch_one(&pool).await.unwrap();
            assert_eq!(observations, 0);
        } else {
            assert_eq!(rows[0].2, "known");
            assert_eq!((rows[0].3, rows[0].4), (Some(31), Some(if matches!(case, Case::Mismatch) { 7 } else { 5 })));
            let observed = tokio::time::timeout(Duration::from_secs(15), async {
                loop {
                    let observations: Vec<Observation> = sqlx::query_as("SELECT request_key, comparison, observed_input_tokens, observed_output_tokens, worker_input_tokens, worker_output_tokens FROM model_gateway_usage_observation WHERE agent_run_id = $1")
                        .bind(run).fetch_all(&pool).await.unwrap();
                    if observations.len() == 1 && observations[0].1 != "pending" { break observations.into_iter().next().unwrap() }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }).await.expect("the gateway must compare the actual worker report");
            let expected = match case { Case::Match | Case::LostAck => "match", Case::Mismatch => "mismatch", Case::Legacy => "not_comparable", Case::PreviousWorker | Case::Enforce => "not_observed" };
            assert_eq!(observed.1, expected, "{case:?}");
            assert_eq!((observed.2, observed.3), (Some(31), Some(5)));
            if matches!(case, Case::Legacy) {
                assert_eq!((observed.0, observed.4, observed.5), (None, None, None));
            } else {
                assert_eq!(observed.0.as_deref(), Some(rows[0].0.as_str()));
                assert_eq!((observed.4, observed.5), (rows[0].3, rows[0].4));
            }
            let expected_provider_hits = match case {
                Case::Match => 1,
                Case::Mismatch => 2,
                Case::Legacy | Case::PreviousWorker => 3,
                Case::Enforce => 4,
                Case::LostAck => 5,
            };
            assert_eq!(provider.hits.load(Ordering::SeqCst), expected_provider_hits);
        }
        platform_task.abort();
        gateway_task.abort();
    }
}
