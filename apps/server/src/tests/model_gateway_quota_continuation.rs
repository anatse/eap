struct ContinuationFixture {
    profile: String,
    catalog: serde_json::Value,
}

async fn continuation_fixture(quota: &Quota, deployment: Uuid, platform: &str) -> ContinuationFixture {
    let profile = format!("gw-quota-profile-{}", Uuid::new_v4().simple());
    let image = seed_image(&quota.state.model_catalog, quota.org_id.as_uuid()).await;
    let tools = ["get_explore_context", "publish_explore_result", "create_checkpoint", "transition_agent_run", "record_agent_run_usage", "semantic_search_files", "get_file_content"];
    quota.state.model_catalog.create(quota.org_id.as_uuid(), metadata::CatalogKind::Profile, &profile, &serde_json::json!({
        "display_name": "Quota continuation", "purpose": "gateway integration proof", "ready": true,
        "capabilities": ["explore", "read-only"], "allowed_tools": tools, "isolation": "standard", "image": image,
        "service_account": "managed-agent-worker", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 900, "max_model_rounds": 32, "max_tool_calls": 256
    }), "test").await.unwrap();
    quota.state.model_catalog.create(quota.org_id.as_uuid(), metadata::CatalogKind::Runtime, &format!("runtime-{profile}"), &serde_json::json!({
        "profile_id": profile, "profile_version": 1, "role": "explore", "deployment": "gw-quota-shared",
        "priority": 1, "max_concurrency": 2, "enabled": true
    }), "test").await.unwrap();
    // The continuation uses the same platform-held key path as a managed production run, including real Vault Transit.
    let admin = format!("gw-quota-admin-{}", Uuid::new_v4().simple());
    bind_and_invalidate(&quota.state, quota.org_id, &admin, metadata::Role::Maintainer, metadata::Effect::Allow).await;
    let auth = authenticated_as(&quota.state.db_pool, &admin).await;
    let response = reqwest::Client::new().put(format!("{platform}/orgs/{}/model-catalog-secrets/quota-key", quota.org_id.as_uuid()))
        .header("authorization", auth).json(&serde_json::json!({"value": "quota-test-provider-key"})).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK, "the real SecretStore must accept the fixture key");
    sqlx::query("UPDATE catalog_entity_version v SET body = body || $1 FROM catalog_entity e WHERE e.id = v.entity_id AND e.current_version = v.version AND e.org_id = $2 AND e.slug = $3")
        .bind(serde_json::json!({"secret_ref": {"store": "platform", "name": "quota-key", "version": 1}}))
        .bind(quota.org_id.as_uuid()).bind(&quota.provider_slug).execute(&quota.state.db_pool).await.unwrap();
    sqlx::query("UPDATE catalog_entity_version SET body = body || '{\"gateway_mode\":\"enforce\"}'::jsonb WHERE entity_id = $1")
        .bind(deployment).execute(&quota.state.db_pool).await.unwrap();
    let catalog = serde_json::json!({
        "profiles": [{"id": profile, "version": 1, "ready": true, "capabilities": ["explore", "read-only"], "allowed_tools": tools,
            "isolation": "standard", "image_digest": format!("registry.test/worker@sha256:{}", "ab".repeat(32)),
            "service_account": "managed-agent-worker", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 900, "max_model_rounds": 32, "max_tool_calls": 256}],
        "deployments": [{"id": "gw-quota-shared", "version": 1, "provider": quota.provider_slug, "model_id": "test-model",
            "base_url": "http://unused-provider.invalid/v1", "compatibility_profile": "openai-chat-completions-v1",
            "credential_ref": {"store": "platform", "name": "quota-key", "version": 1}, "ready": true, "max_concurrency": 2}],
        "runtimes": [{"profile_id": profile, "profile_version": 1, "role": "explore", "deployment_id": "gw-quota-shared",
            "deployment_version": 1, "priority": 1, "max_concurrency": 2}]
    });
    ContinuationFixture { profile, catalog }
}

async fn attach_managed_task(quota: &Quota, run: Uuid, repo: RepoId, subject: &str, deployment: Uuid, profile: &str) {
    let change = state_operations_change(&quota.state, repo).await;
    quota.state.agent_tasks.create(run, repo, "Quota continuation", "Where is the quota admission?", metadata::AgentTaskPriority::Normal,
        subject, None, Some(change), &[]).await.unwrap();
    quota.state.agent_tasks.claim(run, subject).await.unwrap();
    sqlx::query("UPDATE agent_run SET agent_task_id = $1, repository_change_id = $2, profile_id = $3, profile_version = 1 WHERE id = $1")
        .bind(run).bind(change).bind(profile).execute(&quota.state.db_pool).await.unwrap();
    sqlx::query("INSERT INTO managed_job_intent (id, repo_id, task_id, dedup_key, operation_key, profile_id, profile_version, attempt, run_id, state, selection_explanation, deployment_catalog_entity_id) VALUES ($1, $2, $1, $3, $3, $4, 1, 1, $1, 'job_created', '{}', $5)")
        .bind(run).bind(repo.as_uuid()).bind(format!("quota:{run}")).bind(profile).bind(deployment).execute(&quota.state.db_pool).await.unwrap();
}

async fn controller_quota_sweep(platform: &str, token: &str, gateway: &str, catalog: &serde_json::Value, expected_jobs: usize) -> serde_json::Value {
    let scratch = tempfile::tempdir().unwrap();
    let catalog_path = scratch.path().join("catalog.json");
    let output_path = scratch.path().join("result.json");
    std::fs::write(&catalog_path, serde_json::to_vec(catalog).unwrap()).unwrap();
    let logs = scratch.path().join("driver.log");
    let stdout = std::fs::File::create(&logs).unwrap();
    let stderr = stdout.try_clone().unwrap();
    let target = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().parent().unwrap().to_owned();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap();
    let mut child = tokio::process::Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
        .current_dir(root).args(["test", "-p", "agent-controller", "--lib", "--target-dir"]).arg(target)
        .args(["tests::gateway_quota_controller_driver", "--", "--ignored", "--exact", "--nocapture"])
        .env("QUOTA_PROOF_PLATFORM", platform).env("QUOTA_PROOF_TOKEN", token)
        .env("QUOTA_PROOF_CATALOG", catalog_path).env("QUOTA_PROOF_OUTPUT", &output_path)
        .env("QUOTA_PROOF_JOBS", expected_jobs.to_string()).env("APP_MODEL_GATEWAY_URL", gateway)
        .stdout(stdout).stderr(stderr)
        .kill_on_drop(true).spawn().unwrap();
    let status = tokio::time::timeout(Duration::from_secs(300), child.wait()).await;
    if status.is_err() { let _ = child.kill().await; }
    assert!(status.is_ok_and(|s| s.is_ok_and(|s| s.success())), "controller driver failed: {}", std::fs::read_to_string(logs).unwrap());
    serde_json::from_slice(&std::fs::read(output_path).unwrap()).unwrap()
}

// Explicit arguments keep every identity of the real worker/gateway/retry chain visible at the call site.
#[allow(clippy::too_many_arguments)]
async fn prove_cold_continuation(quota: &Quota, binary: &std::path::Path, model: &GatedModel, platform: &str, gateway: &str,
    deployment: Uuid, parent: Uuid, repo: RepoId, fixture: &ContinuationFixture) {
    let pool = &quota.state.db_pool;
    let subject: String = sqlx::query_scalar("SELECT subject FROM agent_run WHERE id = $1").bind(parent).fetch_one(pool).await.unwrap();
    // Like the deployed controller, this identity may resolve the registry credentials of its managed profile.
    // The old worker has already ended; the child's grant is restricted by the real profile/run creation endpoint.
    bind_and_invalidate(&quota.state, quota.org_id, &subject, metadata::Role::Maintainer, metadata::Effect::Allow).await;
    let token = auth::pat::create(pool, &subject, "quota controller proof", None).await.unwrap().token;
    let client = reqwest::Client::new();
    let reserve = || client.post(format!("{platform}/repos/{}/managed-job-intents/{parent}/retry", repo.as_uuid()))
        .basic_auth("git", Some(&token)).json(&serde_json::json!({"expected_run_id": parent, "max_attempts": 3,
            "escalation_depth": 0, "provider_retry_delay_seconds": 300, "max_model_limit_wait_seconds": 172800})).send();
    let (a, b) = tokio::join!(reserve(), reserve());
    for response in [a.unwrap(), b.unwrap()] {
        assert!(response.status().is_success(), "the real retry endpoint must accept the worker's budget refusal");
        let body: serde_json::Value = response.json().await.unwrap();
        assert_eq!(body["decision"], "retry_reserved", "{body}");
    }
    let (retry, child, future, initial_note): (Uuid, Uuid, bool, Option<String>) = sqlx::query_as("SELECT id, child_run_id, not_before > now(), last_error FROM managed_job_retry WHERE parent_run_id = $1")
        .bind(parent).fetch_one(pool).await.unwrap();
    assert!(future, "the actual worker's retry_at must preserve a budget wait");
    let hits = model.hits.load(Ordering::SeqCst);
    controller_quota_sweep(platform, &token, gateway, &fixture.catalog, 0).await;
    let (state, error): (String, Option<String>) = sqlx::query_as("SELECT state, last_error FROM managed_job_retry WHERE id = $1")
        .bind(retry).fetch_one(pool).await.unwrap();
    assert_eq!((state.as_str(), error), ("reserved", initial_note), "the wait must not attempt premature run preparation or replace its explanation");
    let children: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_run WHERE parent_run_id = $1").bind(parent).fetch_one(pool).await.unwrap();
    assert_eq!(children, 0, "no run or Job is prepared while the budget waits");
    assert_eq!(model.hits.load(Ordering::SeqCst), hits);
    // Advance only fixture timestamps; production uses its real DB clock and the actual due-query/admission paths.
    sqlx::query("UPDATE deployment_token_usage_event SET server_recorded_at = server_recorded_at - interval '3601 seconds' WHERE deployment_catalog_entity_id = $1")
        .bind(deployment).execute(pool).await.unwrap();
    sqlx::query("UPDATE managed_job_retry SET not_before = now() - interval '1 second' WHERE id = $1").bind(retry).execute(pool).await.unwrap();
    sqlx::query("UPDATE model_deployment_pause SET paused_until = now() - interval '1 second' WHERE deployment_catalog_entity_id = $1").bind(deployment).execute(pool).await.unwrap();
    let result = controller_quota_sweep(platform, &token, gateway, &fixture.catalog, 1).await;
    let jobs = result["jobs"].as_array().unwrap();
    let env = jobs[0]["spec"]["template"]["spec"]["containers"][0]["env"].as_array().unwrap();
    let mut worker = tokio::process::Command::new(binary);
    worker.env_clear();
    for variable in env {
        let name = variable["name"].as_str().unwrap();
        let value = if let Some(value) = variable["value"].as_str() { value.to_owned() } else {
            let reference = &variable["valueFrom"]["secretKeyRef"];
            result["secrets"][reference["name"].as_str().unwrap()]["stringData"][reference["key"].as_str().unwrap()].as_str().unwrap().to_owned()
        };
        worker.env(name, value);
    }
    let limit: i64 = sqlx::query_scalar("SELECT (body->>'token_limit')::bigint FROM catalog_entity_version WHERE entity_id = $1 AND version = 1")
        .bind(deployment).fetch_one(pool).await.unwrap();
    // Usage may exceed a reservation (R1); consuming the whole window keeps this assertion independent of the child's tool schema size.
    *model.usage.lock().unwrap() = (limit as u64, 0);
    model.gate.add_permits(1);
    let mut worker = worker.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).kill_on_drop(true).spawn().unwrap();
    ends_within(&mut worker, 60, "the cold continuation from the real Job template").await;
    let mut stdout = String::new();
    worker.stdout.take().unwrap().read_to_string(&mut stdout).await.unwrap();
    assert!(stdout.lines().filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .any(|event| event["event"] == "checkpoint_restored" && event["from_run_id"] == parent.to_string()),
        "the real worker must restore the original run's durable checkpoint");
    assert_eq!(model.hits.load(Ordering::SeqCst), hits + 1, "one restored model turn from the single continuation");
    let child_rows: i64 = sqlx::query_scalar("SELECT count(*) FROM deployment_token_usage_event WHERE agent_run_id = $1").bind(child).fetch_one(pool).await.unwrap();
    assert_eq!(child_rows, 1);
    let children: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_run WHERE parent_run_id = $1").bind(parent).fetch_one(pool).await.unwrap();
    assert_eq!(children, 1, "two controllers and redelivery created one cold continuation");
}
