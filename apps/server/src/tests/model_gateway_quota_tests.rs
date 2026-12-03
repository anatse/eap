//! REQ-MGW-004, REQ-MGW-005: the shared quota decided on the call path. Two real `agent-worker` processes of two repositories ask one deployment
//! through a real gateway and a real database; a hundred simultaneous calls from one barrier ask a deployment that holds ten. Only the
//! provider is scripted, and its counter is the only authority on "a paid call was made".
use super::*;
use super::model_quota_workers_tests::{build_agent_worker, quota_fixture, seed_deployment, seed_run, Quota};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Semaphore;
include!("model_gateway_quota_continuation.rs");

/// A provider that serves every connection concurrently and answers a request only when the test has given the gate a permit, so the
/// reservation of an admitted request stays live for as long as the test wants.
struct GatedModel {
    url: String,
    hits: Arc<AtomicUsize>,
    gate: Arc<Semaphore>,
    /// What the next answer reports as used: set by the test once it knows how much one reservation is.
    usage: Arc<std::sync::Mutex<(u64, u64)>>,
}

async fn gated_model(usage: (u64, u64)) -> GatedModel {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (hits, gate) = (Arc::new(AtomicUsize::new(0)), Arc::new(Semaphore::new(0)));
    let usage = Arc::new(std::sync::Mutex::new(usage));
    let (counted, permits, reported) = (hits.clone(), gate.clone(), usage.clone());
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let (counted, permits, reported) = (counted.clone(), permits.clone(), reported.clone());
            tokio::spawn(async move {
                let mut request = Vec::new();
                let mut chunk = [0u8; 4096];
                while let Ok(read) = socket.read(&mut chunk).await {
                    if read == 0 {
                        return;
                    }
                    request.extend_from_slice(&chunk[..read]);
                    if let Some(end) = request.windows(4).position(|window| window == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&request[..end]).to_lowercase();
                        let length = head.lines().find_map(|line| line.strip_prefix("content-length:")).and_then(|value| value.trim().parse::<usize>().ok()).unwrap_or(0);
                        if request.len() >= end + 4 + length {
                            break;
                        }
                    }
                }
                counted.fetch_add(1, Ordering::SeqCst);
                permits.acquire().await.unwrap().forget();
                let usage = *reported.lock().unwrap();
                let body = format!(
                    "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
                    serde_json::json!({"choices":[{"delta":{"content":"The answer is in the repository."}}]}),
                    serde_json::json!({"choices":[], "usage": {"prompt_tokens": usage.0, "completion_tokens": usage.1, "total_tokens": usage.0 + usage.1}}),
                );
                let response = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}", body.len(), body);
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });
    GatedModel { url, hits, gate, usage }
}

/// The platform (REST and MCP) and the gateway on real sockets, the provider of the catalog pointed at `provider_url` and holding no key
/// (the gateway supports a provider without one, and Vault is not another dependency of the test).
async fn serve(quota: &Quota, provider_url: &str) -> (String, String) {
    let platform_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let platform_url = format!("http://{}", platform_listener.local_addr().unwrap());
    let app = build_app(quota.state.clone());
    tokio::spawn(async move { axum::serve(platform_listener, app).await.unwrap() });
    let changed = sqlx::query("UPDATE catalog_entity_version v SET body = jsonb_set(v.body - 'secret_ref', '{base_url}', to_jsonb($1::text)) FROM catalog_entity e WHERE e.id = v.entity_id AND e.current_version = v.version AND e.org_id = $2 AND e.slug = $3")
        .bind(provider_url).bind(quota.org_id.as_uuid()).bind(&quota.provider_slug).execute(&quota.state.db_pool).await.unwrap();
    assert_eq!(changed.rows_affected(), 1);
    let gateway_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway_url = format!("http://{}", gateway_listener.local_addr().unwrap());
    let gateway = model_gateway::router(Arc::new(model_gateway::GatewayState {
        pool: quota.state.db_pool.clone(), catalog: quota.state.model_catalog.clone(), secrets: quota.state.secret_store.clone(),
        ledger: quota.state.model_ledger.clone(), service_token: None, shadow_reconcile_wait: Duration::from_secs(10),
    }));
    tokio::spawn(async move { axum::serve(gateway_listener, gateway).await.unwrap() });
    (platform_url, gateway_url)
}

async fn enforce(quota: &Quota, run: Uuid) {
    sqlx::query("UPDATE agent_run SET gateway_mode = 'enforce' WHERE id = $1").bind(run).execute(&quota.state.db_pool).await.unwrap();
}

/// A real worker of an enforce run: its model address is the gateway's, its key the run grant, and it neither admits nor reports.
// Keep the platform, gateway, deployment and run identities explicit at each process launch.
#[allow(clippy::too_many_arguments)]
fn spawn_gateway_worker(binary: &std::path::Path, platform_url: &str, gateway_url: &str, deployment: Uuid, repo_id: RepoId, run_id: Uuid, token: &str) -> tokio::process::Child {
    tokio::process::Command::new(binary)
        .env_clear()
        .env("AGENT_WORKER_MODE", "explore")
        .env("AGENT_WORKER_GATEWAY_MODE", "enforce")
        .env("AGENT_WORKER_REPOSITORY_ID", repo_id.as_uuid().to_string())
        .env("AGENT_WORKER_AGENT_RUN_ID", run_id.to_string())
        .env("AGENT_WORKER_TASK_ID", run_id.to_string())
        .env("AGENT_WORKER_PLATFORM_URL", platform_url)
        .env("AGENT_WORKER_PLATFORM_TOKEN", token)
        .env("AGENT_WORKER_MODEL_URL", format!("{gateway_url}/v1/deployments/{deployment}"))
        .env("AGENT_WORKER_MODEL_ID", "test-model")
        .env("AGENT_WORKER_MODEL_API_KEY", token)
        .env("AGENT_WORKER_TASK_PROMPT", "Where is the quota admission?")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("spawn agent-worker")
}

/// Waits for a worker to end; on a timeout it is killed and what it printed is the failure, so a hung worker explains itself.
async fn ends_within(worker: &mut tokio::process::Child, seconds: u64, what: &str) -> std::process::ExitStatus {
    match tokio::time::timeout(Duration::from_secs(seconds), worker.wait()).await {
        Ok(status) => status.unwrap(),
        Err(_) => {
            let _ = worker.kill().await;
            let (mut out, mut err) = (String::new(), String::new());
            if let Some(mut stream) = worker.stdout.take() { let _ = stream.read_to_string(&mut out).await; }
            if let Some(mut stream) = worker.stderr.take() { let _ = stream.read_to_string(&mut err).await; }
            panic!("{what} did not end in {seconds} s\nstdout: {out}\nstderr: {err}");
        }
    }
}

/// model-gateway 5.1 (the token-budget 5.1 again, on the gateway): two real workers of two repositories ask one deployment for the same
/// reservation at the same time. The deployment holds one reservation and a half; the refused worker's request never reaches the provider,
/// the admitted one is settled by the gateway alone. Its durable budget wait creates no Job; once the window frees, two controllers
/// racing through the actual retry path create one cold continuation, whose real worker runs from the resulting Job environment.
#[tokio::test]
async fn two_real_workers_share_one_deployment_budget_through_the_gateway_and_the_refused_one_never_reaches_the_provider()
-> Result<(), Box<dyn std::error::Error>> {
    let binary = build_agent_worker();
    let repo_root = tempfile::tempdir()?;
    let quota = quota_fixture(repo_root.path(), "127.0.0.1:0".parse()?).await;
    let pool = quota.state.db_pool.clone();
    let model = gated_model((1, 1)).await;
    let (platform_url, gateway_url) = serve(&quota, &model.url).await;

    // Calibration: one reservation is what the worker's own request makes of it at the gateway, read from the ledger.
    // The worker asks again after its first answer, so the gate lets the calibration run finish.
    model.gate.add_permits(10);
    let unlimited = seed_deployment(&quota, "gw-quota-unlimited", 10_000_000).await;
    let (calibration_run, calibration_repo, calibration_token) = seed_run(&quota, unlimited, "gw-quota-unlimited", "gw-quota-calibration", None).await;
    enforce(&quota, calibration_run).await;
    let mut calibration = spawn_gateway_worker(&binary, &platform_url, &gateway_url, unlimited, calibration_repo, calibration_run, &calibration_token);
    ends_within(&mut calibration, 60, "the calibration worker").await;
    let reservation: i64 = sqlx::query_scalar("SELECT (estimated_input_tokens + max_output_tokens)::bigint FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 ORDER BY server_recorded_at LIMIT 1")
        .bind(unlimited).fetch_one(&pool).await?;
    assert!(reservation > 60, "the reservation is the input estimate plus the 60 token output cap: {reservation}");
    model.gate.forget_permits(model.gate.available_permits());

    let limit = reservation + reservation / 2;
    let deployment = seed_deployment(&quota, "gw-quota-shared", limit).await;
    let (run_a, repo_a, token_a) = seed_run(&quota, deployment, "gw-quota-shared", "gw-quota-agent-a", None).await;
    let (run_b, repo_b, token_b) = seed_run(&quota, deployment, "gw-quota-shared", "gw-quota-agent-b", None).await;
    enforce(&quota, run_a).await;
    enforce(&quota, run_b).await;
    let continuation = continuation_fixture(&quota, deployment, &platform_url).await;
    for (run, repo, subject) in [(run_a, repo_a, "gw-quota-agent-a"), (run_b, repo_b, "gw-quota-agent-b")] {
        attach_managed_task(&quota, run, repo, subject, deployment, &continuation.profile).await;
    }
    // The first answer reports as much as it reserved plus a little: the overrun the contract allows. It is held until the test says so.
    *model.usage.lock().unwrap() = (reservation as u64, 10);
    let held_model_hits = model.hits.load(Ordering::SeqCst);
    let mut worker_a = spawn_gateway_worker(&binary, &platform_url, &gateway_url, deployment, repo_a, run_a, &token_a);
    let mut worker_b = spawn_gateway_worker(&binary, &platform_url, &gateway_url, deployment, repo_b, run_b, &token_b);

    tokio::time::timeout(Duration::from_secs(60), async {
        while model.hits.load(Ordering::SeqCst) == held_model_hits {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await.expect("one worker must reach the provider");
    let (loser_run, winner_run) = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            if let Some(status) = worker_a.try_wait()? {
                assert!(!status.success());
                break Ok::<_, std::io::Error>((run_a, run_b));
            }
            if let Some(status) = worker_b.try_wait()? {
                assert!(!status.success());
                break Ok((run_b, run_a));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }).await.expect("one worker must be refused while the other request is held")?;
    assert_eq!(model.hits.load(Ordering::SeqCst), held_model_hits + 1, "the refused worker sent nothing: the provider saw exactly the held request");
    let held: Vec<(Uuid, String)> = sqlx::query_as("SELECT agent_run_id, request_state FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1")
        .bind(deployment).fetch_all(&pool).await?;
    assert_eq!(held.len(), 1, "only the admitted request has a row: {held:?}");
    assert_eq!((held[0].0, held[0].1.as_str()), (winner_run, "reserved"), "the live reservation belongs to the worker that reached the provider, not to the refused {loser_run}");

    // The held request is answered with more than the first one's estimate; the gateway settles it, the worker reports nothing.
    model.gate.add_permits(1);
    let winner = if winner_run == run_a { &mut worker_a } else { &mut worker_b };
    tokio::time::timeout(Duration::from_secs(60), winner.wait()).await.expect("the admitted worker ends")?;
    assert_eq!(model.hits.load(Ordering::SeqCst), held_model_hits + 1, "no outbound request after the threshold");
    let rows: Vec<(Uuid, String, Option<i64>, Option<i64>)> = sqlx::query_as("SELECT agent_run_id, request_state, input_tokens, output_tokens FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1")
        .bind(deployment).fetch_all(&pool).await?;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!((rows[0].1.as_str(), rows[0].2, rows[0].3), ("known", Some(reservation), Some(10)), "the gateway replaced the reservation with the usage it read from the stream: {rows:?}");

    prove_cold_continuation(&quota, &binary, &model, &platform_url, &gateway_url,
        deployment, winner_run, if winner_run == run_a { repo_a } else { repo_b }, &continuation).await;
    Ok(())
}

/// The reservation is decided under one lock per deployment, and the gateway is the caller. A hundred calls from one barrier ask a
/// deployment that holds exactly ten reservations, while the provider holds every answer so no reservation is released on the way: ten reach
/// the provider, ninety are refused with the server's status and code, never eleven.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn a_hundred_simultaneous_gateway_calls_fill_a_deployment_that_holds_ten_and_not_one_more() -> Result<(), Box<dyn std::error::Error>> {
    use futures::StreamExt as _;
    let repo_root = tempfile::tempdir()?;
    let quota = quota_fixture(repo_root.path(), "127.0.0.1:0".parse()?).await;
    let pool = quota.state.db_pool.clone();
    let model = gated_model((1, 1)).await;
    let (_, gateway_url) = serve(&quota, &model.url).await;
    let body = serde_json::json!({"model": "test-model", "stream": true, "messages": [{"role": "user", "content": "Where is the quota admission?"}]});
    let call = |deployment: Uuid, token: String, key: String| {
        let (url, body) = (format!("{gateway_url}/v1/deployments/{deployment}/chat/completions"), body.clone());
        async move {
            let response = reqwest::Client::new().post(url).bearer_auth(token).header("x-request-key", key).header("x-request-origin", "explore").json(&body).send().await.unwrap();
            let status = response.status();
            (status, response.text().await.unwrap_or_default())
        }
    };

    // Calibration on an unlimited deployment, exactly as above: the ledger says how much one call reserves.
    model.gate.add_permits(1);
    let unlimited = seed_deployment(&quota, "gw-race-unlimited", 10_000_000).await;
    let (calibration_run, _, calibration_token) = seed_run(&quota, unlimited, "gw-race-unlimited", "gw-race-calibration", None).await;
    enforce(&quota, calibration_run).await;
    assert_eq!(call(unlimited, calibration_token, "calibration".into()).await.0, StatusCode::OK);
    let reservation: i64 = sqlx::query_scalar("SELECT (estimated_input_tokens + max_output_tokens)::bigint FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 LIMIT 1")
        .bind(unlimited).fetch_one(&pool).await?;
    let before = model.hits.load(Ordering::SeqCst);

    let deployment = seed_deployment(&quota, "gw-race", reservation * 10).await;
    // The provider is deliberately held while ninety real PAT checks are retried; this is not a provider timeout test.
    sqlx::query("UPDATE catalog_entity_version SET body = body || '{\"request_timeout_seconds\":900}'::jsonb WHERE entity_id = $1")
        .bind(deployment).execute(&pool).await?;
    let (run, _, token) = seed_run(&quota, deployment, "gw-race", "gw-race-agent", None).await;
    enforce(&quota, run).await;
    let barrier = Arc::new(tokio::sync::Barrier::new(100));
    let calls: Vec<_> = (0..100).map(|index| {
        let (barrier, request) = (barrier.clone(), call(deployment, token.clone(), format!("race:{index}")));
        tokio::spawn(async move {
            barrier.wait().await;
            (index, request.await)
        })
    }).collect();

    // Ten reservations are live and held at the provider; the other ninety have been answered already.
    let settled = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let hits = model.hits.load(Ordering::SeqCst) as i64 - before as i64;
            // The database is busy with the hundred; a look that cannot get a connection is tried again.
            let Ok(reserved) = sqlx::query_scalar::<_, i64>("SELECT COALESCE(sum(reserved_tokens), 0)::bigint FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1").bind(deployment).fetch_one(&pool).await else { continue };
            if hits == 10 && reserved == reservation * 10 {
                break (hits, reserved);
            }
            assert!(hits <= 10 && reserved <= reservation * 10, "an eleventh call is a double booking: {hits} calls, {reserved} reserved");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }).await.expect("ten calls reach the provider and hold their reservations");
    assert_eq!(settled, (10, reservation * 10));
    eprintln!("ten reservations and provider calls held; collecting the ninety initial refusals");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(model.hits.load(Ordering::SeqCst) - before, 10, "the refused ninety sent nothing, even given time to");

    // Collect refusals while all admitted calls are still held. A temporary database failure is retried with the SAME request key,
    // after the burst has drained: every one of the ninety must meet the actual quota, without another provider request.
    let mut calls: futures::stream::FuturesUnordered<_> = calls.into_iter().collect();
    let mut answers = Vec::new();
    let mut unavailable = 0;
    let mut rejected = Vec::new();
    let drained = tokio::time::timeout(Duration::from_secs(30), async {
        for _ in 0..90 {
            rejected.push(calls.next().await.unwrap()?);
        }
        Ok::<_, tokio::task::JoinError>(())
    }).await;
    assert!(drained.is_ok(), "only {} initial refusals finished while ten calls were held", rejected.len());
    drained.unwrap()?;
    eprintln!("all ninety initial refusals received; retrying temporary database failures");
    for chunk in rejected.chunks(4) {
        let mut retries: futures::stream::FuturesUnordered<_> = chunk.iter().map(|(index, (status, text))| {
            let (index, status, text) = (*index, *status, text.clone());
            let request = call(deployment, token.clone(), format!("race:{index}"));
            async move {
                if status == StatusCode::SERVICE_UNAVAILABLE {
                    assert!(text.contains("platform_unavailable"));
                    let answer = tokio::time::timeout(Duration::from_secs(30), request).await
                        .unwrap_or_else(|_| panic!("retry of race:{index} did not meet the held budget within thirty seconds"));
                    assert_eq!(answer.0, StatusCode::TOO_MANY_REQUESTS, "the same key must meet the full budget after a temporary outage: {}", answer.1);
                    (true, answer)
                } else {
                    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{text}");
                    (false, (status, text))
                }
            }
        }).collect();
        while let Some((retried, answer)) = retries.next().await {
            unavailable += usize::from(retried);
            answers.push(answer);
        }
    }
    assert_eq!(model.hits.load(Ordering::SeqCst) - before, 10, "retries sent nothing while all ten reservations were held");
    eprintln!("100 concurrent calls: 10 admitted; 90 quota refusals, including {unavailable} retries after database unavailability");
    model.gate.add_permits(100);
    while let Some(answer) = calls.next().await { answers.push(answer?.1); }
    let ok = answers.iter().filter(|(status, _)| *status == StatusCode::OK).count();
    let refused: Vec<_> = answers.iter().filter(|(status, _)| *status == StatusCode::TOO_MANY_REQUESTS).collect();
    assert_eq!(ok + refused.len(), 100, "{:?}", answers.iter().map(|(status, _)| status.as_u16()).collect::<std::collections::BTreeSet<_>>());
    assert_eq!(ok, 10, "exactly the ten that fit were answered");
    assert_eq!(refused.len(), 90, "every non-admitted key was refused by the quota");
    assert!(refused.iter().all(|(_, text)| text.contains("token_budget")), "a refusal has the server's code");
    let rows: Vec<(String, i64)> = sqlx::query_as("SELECT request_state, reserved_tokens::bigint FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1")
        .bind(deployment).fetch_all(&pool).await?;
    assert_eq!(rows.len(), 10, "only the admitted calls have a row");
    assert!(rows.iter().all(|(state, reserved)| state == "known" && *reserved == 0), "the gateway settled every admitted call: {rows:?}");
    Ok(())
}
