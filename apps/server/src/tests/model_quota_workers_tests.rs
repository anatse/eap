use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Notify;

    /// A scripted OpenAI-compatible endpoint that serves every connection concurrently, counts the requests that reach it and can hold
    /// the answer of the first one until the test lets it go. Its counter is the only authority on "a paid call was made".
    pub(super) struct ScriptedModel {
        pub(super) url: String,
        pub(super) hits: Arc<AtomicUsize>,
        pub(super) first_started: Arc<Notify>,
        pub(super) release_first: Arc<Notify>,
    }

    pub(super) async fn scripted_model(hold_first: bool, usage: (u64, u64)) -> ScriptedModel {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let hits = Arc::new(AtomicUsize::new(0));
        let first_started = Arc::new(Notify::new());
        let release_first = Arc::new(Notify::new());
        let (counted, started, release) = (hits.clone(), first_started.clone(), release_first.clone());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let (counted, started, release) = (counted.clone(), started.clone(), release.clone());
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    let mut chunk = [0u8; 4096];
                    while let Ok(read) = socket.read(&mut chunk).await {
                        if read == 0 {
                            return;
                        }
                        request.extend_from_slice(&chunk[..read]);
                        if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                            let head = String::from_utf8_lossy(&request[..end]).to_lowercase();
                            let length = head.lines().find_map(|l| l.strip_prefix("content-length:")).and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(0);
                            if request.len() >= end + 4 + length {
                                break;
                            }
                        }
                    }
                    let index = counted.fetch_add(1, Ordering::SeqCst);
                    if hold_first && index == 0 {
                        started.notify_one();
                        release.notified().await;
                    }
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
        ScriptedModel { url, hits, first_started, release_first }
    }

    /// The real `agent-worker` binary, built now from the working tree: the test runs the artifact a Job runs, not a copy of its admission code.
    pub(super) fn build_agent_worker() -> std::path::PathBuf {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        let status = std::process::Command::new(cargo)
            .args(["build", "-p", "agent-controller", "--bin", "agent-worker"])
            .status()
            .expect("run cargo to build agent-worker");
        assert!(status.success(), "agent-worker must build");
        // .../target/<profile>/deps/server-<hash> -> .../target/<profile>/agent-worker
        let exe = std::env::current_exe().unwrap();
        let binary = exe.parent().unwrap().parent().unwrap().join("agent-worker");
        assert!(binary.exists(), "agent-worker binary not found at {}", binary.display());
        binary
    }

    pub(super) struct Quota {
        pub(super) state: AppState,
        pub(super) org_id: common::OrgId,
        pub(super) provider_slug: String,
    }

    pub(super) async fn seed_deployment(quota: &Quota, slug: &str, token_limit: i64) -> Uuid {
        quota.state.model_catalog.create(
            quota.org_id.as_uuid(), metadata::CatalogKind::Deployment, slug,
            &serde_json::json!({
                "provider": quota.provider_slug, "model_id":"test-model", "compatibility_profile":"openai-chat-completions-v1",
                "capabilities":[], "max_concurrency":4, "enabled":true,
                "token_limit": token_limit, "token_window_seconds":3600, "max_output_tokens":60
            }),
            "test-admin",
        ).await.unwrap().id
    }

    /// One explore run pinned to `deployment`, its repository and its grant: what the controller makes before it starts a Job.
    pub(super) async fn seed_run(quota: &Quota, deployment: Uuid, deployment_slug: &str, subject: &str, parent_run_id: Option<Uuid>) -> (Uuid, RepoId, String) {
        bind_and_invalidate(&quota.state, quota.org_id, subject, metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = create_repo_in_org(&quota.state, quota.org_id, &format!("quota-{}", Uuid::new_v4().simple())).await;
        let run_id = Uuid::new_v4();
        quota.state.agent_runs.create(metadata::NewAgentRun {
            id: run_id, repo_id, system_id: None, spec_change_id: None, agent_task_id: None, repository_change_id: None, parent_run_id,
            subject: subject.into(), token_kind: "agent".into(), harness: "test".into(),
            provider: Some(quota.provider_slug.clone()), model_id: Some("test-model".into()), profile_id: None, profile_version: None,
            deployment_id: Some(deployment_slug.into()), deployment_catalog_entity_id: Some(deployment), deployment_version: Some(1),
            model_secret_store: Some("platform".into()), model_secret_name: Some("quota-key".into()), model_secret_version: Some(1),
        }).await.unwrap();
        let grant = auth::pat::create_agent_scoped_for_run(&quota.state.db_pool, subject, "quota worker grant", None, auth::pat::AgentScope::default(), run_id)
            .await.unwrap();
        (run_id, repo_id, grant.token)
    }

    pub(super) fn spawn_worker(binary: &std::path::Path, platform_url: &str, model_url: &str, repo_id: RepoId, run_id: Uuid, token: &str) -> tokio::process::Child {
        tokio::process::Command::new(binary)
            .env_clear()
            .env("AGENT_WORKER_MODE", "explore")
            .env("AGENT_WORKER_REPOSITORY_ID", repo_id.as_uuid().to_string())
            .env("AGENT_WORKER_AGENT_RUN_ID", run_id.to_string())
            .env("AGENT_WORKER_TASK_ID", Uuid::new_v4().to_string())
            .env("AGENT_WORKER_PLATFORM_URL", platform_url)
            .env("AGENT_WORKER_PLATFORM_TOKEN", token)
            .env("AGENT_WORKER_MODEL_URL", model_url)
            .env("AGENT_WORKER_MODEL_ID", "test-model")
            .env("AGENT_WORKER_MODEL_API_KEY", "scripted-key")
            .env("AGENT_WORKER_TASK_PROMPT", "Where is the quota admission?")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("spawn agent-worker")
    }

    pub(super) async fn quota_fixture(repo_root: &std::path::Path, platform_addr: std::net::SocketAddr) -> Quota {
        let state = authz_test_state(repo_root, format!("http://{platform_addr}")).await;
        let org_id = common::OrgId::generate();
        state.organizations
            .create_organization(org_id, None, "Quota Workers Org", common::OrgSlug::new(format!("quota_{}", Uuid::new_v4().simple())).unwrap())
            .await.unwrap();
        let provider_slug = format!("quota-provider-{}", Uuid::new_v4().simple());
        state.model_catalog.create(
            org_id.as_uuid(), metadata::CatalogKind::Provider, &provider_slug,
            &serde_json::json!({
                "display_name":"Quota test", "kind":"openai-compatible", "base_url":"http://model.test/v1",
                "secret_ref":{"store":"kubernetes", "name":"quota-key"}, "external":false, "enabled":true
            }),
            "test-admin",
        ).await.unwrap();
        Quota { state, org_id, provider_slug }
    }

    /// model-deployment-token-budget 5.1: two real `agent-worker` processes of two repositories ask one deployment for the same
    /// reservation at the same time, against the real server and database. The deployment holds one reservation and a half.
    #[tokio::test]
    async fn two_real_workers_share_one_deployment_budget_and_the_refused_one_never_reaches_the_model()
    -> Result<(), Box<dyn std::error::Error>> {
        let binary = build_agent_worker();
        let repo_root = tempfile::tempdir()?;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let quota = quota_fixture(repo_root.path(), addr).await;
        let app = build_app(quota.state.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let pool = quota.state.db_pool.clone();
        let platform_url = format!("http://{addr}");

        // Calibration: the size of one reservation is what the worker's own estimate makes of its own request, so it is read from
        // the ledger of a run on an unlimited deployment instead of being guessed.
        let calibration_model = scripted_model(false, (1, 1)).await;
        let unlimited = seed_deployment(&quota, "quota-unlimited", 10_000_000).await;
        let (calibration_run, calibration_repo, calibration_token) = seed_run(&quota, unlimited, "quota-unlimited", "quota-calibration", None).await;
        let mut calibration = spawn_worker(&binary, &platform_url, &calibration_model.url, calibration_repo, calibration_run, &calibration_token);
        let calibration_out = tokio::time::timeout(Duration::from_secs(60), calibration.wait()).await;
        assert!(calibration_out.is_ok(), "the calibration worker must end");
        let reservation: i64 = sqlx::query_scalar("SELECT (estimated_input_tokens + max_output_tokens)::bigint FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 ORDER BY server_recorded_at LIMIT 1")
            .bind(unlimited).fetch_one(&pool).await?;
        assert!(reservation > 60, "the reservation is the input estimate plus the 60 token output cap: {reservation}");

        let limit = reservation + reservation / 2;
        let deployment = seed_deployment(&quota, "quota-shared", limit).await;
        let (run_a, repo_a, token_a) = seed_run(&quota, deployment, "quota-shared", "quota-agent-a", None).await;
        let (run_b, repo_b, token_b) = seed_run(&quota, deployment, "quota-shared", "quota-agent-b", None).await;
        // The first answer reports as much as it reserved plus a little: the overrun the contract allows.
        let model = scripted_model(true, (reservation as u64, 10)).await;
        let mut worker_a = spawn_worker(&binary, &platform_url, &model.url, repo_a, run_a, &token_a);
        let mut worker_b = spawn_worker(&binary, &platform_url, &model.url, repo_b, run_b, &token_b);

        // The request that reached the model is held there, so its reservation is live while the other worker asks.
        tokio::time::timeout(Duration::from_secs(60), model.first_started.notified()).await.expect("one worker must reach the model");
        let (loser_run, winner_run) = loop {
            if let Some(status) = worker_a.try_wait()? {
                assert!(!status.success());
                break (run_a, run_b);
            }
            if let Some(status) = worker_b.try_wait()? {
                assert!(!status.success());
                break (run_b, run_a);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        assert_eq!(model.hits.load(Ordering::SeqCst), 2 - 1, "the refused worker must not have sent a request: the model saw exactly the held one");
        let held: Vec<(Uuid, String)> = sqlx::query_as("SELECT agent_run_id, request_state FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1")
            .bind(deployment).fetch_all(&pool).await?;
        assert_eq!(held.len(), 1, "only the admitted request has a row: {held:?}");
        assert_eq!(held[0].0, winner_run, "the reservation belongs to the worker that reached the model, not to the refused {loser_run}");

        model.release_first.notify_one();
        let winner = if winner_run == run_a { &mut worker_a } else { &mut worker_b };
        let winner_status = tokio::time::timeout(Duration::from_secs(60), winner.wait()).await.expect("the admitted worker ends")?;
        assert!(!winner_status.success(), "its second request does not fit the remainder, so it ends in the budget wait");
        assert_eq!(model.hits.load(Ordering::SeqCst), 1, "no outbound request after the threshold");
        let rows: Vec<(Uuid, String, Option<i64>, Option<i64>)> = sqlx::query_as("SELECT agent_run_id, request_state, input_tokens, output_tokens FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1")
            .bind(deployment).fetch_all(&pool).await?;
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].2, Some(reservation), "actual usage replaced the reservation: {rows:?}");
        assert_eq!(rows[0].3, Some(10), "{rows:?}");

        // The window: the one event leaves it (the server's clock is the only clock, so the row is aged, not the test slept), and a new
        // worker of a third repository on the same deployment reaches the model.
        let aged = sqlx::query("UPDATE deployment_token_usage_event SET server_recorded_at = server_recorded_at - interval '3601 seconds' WHERE deployment_catalog_entity_id = $1")
            .bind(deployment).execute(&pool).await?;
        assert_eq!(aged.rows_affected(), 1);
        let (run_c, repo_c, token_c) = seed_run(&quota, deployment, "quota-shared", "quota-agent-c", None).await;
        let mut worker_c = spawn_worker(&binary, &platform_url, &model.url, repo_c, run_c, &token_c);
        tokio::time::timeout(Duration::from_secs(60), worker_c.wait()).await.expect("the worker of the freed window ends")?;
        assert!(model.hits.load(Ordering::SeqCst) >= 2, "the budget is free again, so the new worker's request reached the model");
        let admitted_after: i64 = sqlx::query_scalar("SELECT count(*) FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 AND agent_run_id = $2")
            .bind(deployment).bind(run_c).fetch_one(&pool).await?;
        assert!(admitted_after >= 1, "the freed budget admitted the new run");
        Ok(())
    }

    /// The reservation is decided under one lock per deployment. A hundred requests from one barrier ask a deployment that holds exactly ten
    /// reservations: ten are admitted, never eleven, because each one reads the capacity with the earlier ones already counted. The two
    /// processes of the test above cannot show this: they meet in the same few milliseconds too rarely to race.
    #[tokio::test(flavor = "multi_thread", worker_threads = 8)]
    async fn a_hundred_simultaneous_admissions_fill_a_deployment_that_holds_ten_and_not_one_more()
    -> Result<(), Box<dyn std::error::Error>> {
        let repo_root = tempfile::tempdir()?;
        let quota = quota_fixture(repo_root.path(), "127.0.0.1:0".parse()?).await;
        let pool = quota.state.db_pool.clone();
        let deployment = seed_deployment(&quota, "quota-race", 1000).await;
        let (run_id, repo_id, _) = seed_run(&quota, deployment, "quota-race", "quota-race-agent", None).await;
        let barrier = Arc::new(tokio::sync::Barrier::new(100));
        let mut calls = Vec::new();
        for index in 0..100 {
            let (runs, barrier) = (quota.state.model_ledger.clone(), barrier.clone());
            calls.push(tokio::spawn(async move {
                barrier.wait().await;
                runs.admit_deployment_usage_request(model_core::NewDeploymentTokenUsageAdmission {
                    deployment_catalog_entity_id: deployment, repo_id, agent_run_id: run_id, subject: "quota-race-agent".into(),
                    request_key: format!("race:{index}"), origin: "explore".into(), estimated_input_tokens: 40, max_output_tokens: Some(60),
                }, Some(1000), Some(3600)).await
            }));
        }
        let mut admitted = 0;
        for call in calls {
            if call.await??.is_some() {
                admitted += 1;
            }
        }
        let reserved: i64 = sqlx::query_scalar("SELECT COALESCE(sum(reserved_tokens), 0)::bigint FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1")
            .bind(deployment).fetch_one(&pool).await?;
        assert_eq!((admitted, reserved), (10, 1000), "ten reservations of 100 tokens fill the 1000 token limit; an eleventh is a double booking");
        Ok(())
    }
