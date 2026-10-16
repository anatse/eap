/// The actual Job template consumes the pinned run binding read over HTTP, with no change to provider Secrets.
#[tokio::test]
async fn gateway_job_routes_pinned_modes_and_keeps_the_direct_fallback() {
    const SHADOW: &str = r#"{"status":"created","gateway_mode":"shadow","deployment_catalog_entity_id":"00000000-0000-0000-0000-000000000123"}"#;
    const ENFORCE: &str = r#"{"status":"created","gateway_mode":"enforce","deployment_catalog_entity_id":"00000000-0000-0000-0000-000000000123"}"#;
    for (mode, pinned) in [(SHADOW, "shadow"), (ENFORCE, "enforce")] {
        for gateway in [None, Some("http://gateway.internal:8081/")] {
            let (platform, seen) = recording_platform(vec![("GET /repos/repo/agent-runs/run", "200 OK", mode)]).await;
            let client = PlatformTaskClient::new(&platform, "CONTROLLER-TOKEN").unwrap();
            let mut config = ManagedWorkerConfig::build("http://platform", Some("task"), &|name| {
                if name == "APP_MODEL_GATEWAY_URL" { gateway.map(str::to_owned) } else { stale_env(name) }
            }, Some(&deployment_for_test("openai-chat-completions-v1"))).unwrap();
            config.advisor = Some(AdvisorSettings { deployment_catalog_entity_id: "advisor-id".into(), model_url: "http://advisor/v1".into(), model_id: "advisor".into(), secret_name: "advisor-provider-key".into(), secret_key: "api_key".into(), request_timeout_seconds: 180 });
            assert_eq!(client.configure_worker_gateway(&mut config, "repo", "run", "agent-managed-run-run").await.unwrap(), gateway.is_some());
            let manifest = serde_json::to_value(job_manifest_for_run(&test_job_spec(), "agent-managed-run-run", "repo", "run", "task", "change", &config)).unwrap();
            let env = manifest["spec"]["template"]["spec"]["containers"][0]["env"].as_array().unwrap();
            let named = |name| env.iter().find(|entry| entry["name"] == name).unwrap();
            let key_ref = |name| named(name)["valueFrom"]["secretKeyRef"].clone();
            if gateway.is_some() {
                assert_eq!(named("AGENT_WORKER_MODEL_URL")["value"], "http://gateway.internal:8081/v1/deployments/00000000-0000-0000-0000-000000000123");
                assert_eq!(key_ref("AGENT_WORKER_MODEL_API_KEY"), key_ref("AGENT_WORKER_PLATFORM_TOKEN"));
                assert_eq!(key_ref("AGENT_WORKER_MODEL_API_KEY")["key"], "token");
                assert_eq!(named("AGENT_WORKER_ADVISOR_MODEL_URL")["value"], "http://gateway.internal:8081/v1/deployments/advisor-id");
                assert_eq!(key_ref("AGENT_WORKER_ADVISOR_API_KEY"), key_ref("AGENT_WORKER_PLATFORM_TOKEN"));
                assert_eq!(seen.lock().unwrap().len(), 1);
                assert_eq!(named("AGENT_WORKER_GATEWAY_MODE")["value"], pinned, "the worker is told who admits and reports");
            } else {
                assert_eq!(named("AGENT_WORKER_MODEL_URL")["value"], "http://qwen-ollama:11434/v1");
                assert_eq!(key_ref("AGENT_WORKER_MODEL_API_KEY"), serde_json::json!({"name":"model-key","key":"api_key"}));
                assert_eq!(named("AGENT_WORKER_ADVISOR_MODEL_URL")["value"], "http://advisor/v1");
                assert!(seen.lock().unwrap().is_empty(), "no new platform call on the legacy path");
                assert!(!env.iter().any(|entry| entry["name"] == "AGENT_WORKER_GATEWAY_MODE"), "the direct path has no gateway mode");
            }
            assert_eq!(named("AGENT_WORKER_MODEL_ID")["value"], "qwen2.5-coder:7b-instruct");
            assert!(!manifest.to_string().contains("CONTROLLER-TOKEN"));
            assert!(!env.iter().any(|entry| entry["name"] == "APP_MODEL_GATEWAY_URL"));
            let secret = managed_run_secret("agent-managed-run-run", "run", "RUN-GRANT", Some("PROVIDER-KEY"), Some("ADVISOR-KEY"));
            assert_eq!(secret["stringData"], serde_json::json!({"token":"RUN-GRANT","model_api_key":"PROVIDER-KEY","advisor_api_key":"ADVISOR-KEY"}));
        }
    }
}

/// REQ-MGW-001: the real `create_managed` against a Kubernetes stand-in and the platform. A run routed through the gateway has no
/// provider key anywhere -- not in the Secret it creates, not in the Secret it recreates after a controller restart, not in the Job --
/// and the platform is never asked for one. The direct path (no gateway URL, or a run with no gateway mode) keeps the key.
#[tokio::test]
async fn a_gateway_run_never_gets_a_provider_key_in_its_secret_or_job() {
    const SHADOW: &str = r#"{"status":"created","gateway_mode":"shadow","deployment_catalog_entity_id":"dep-id"}"#;
    const ENFORCE: &str = r#"{"status":"created","gateway_mode":"enforce","deployment_catalog_entity_id":"dep-id"}"#;
    const NO_MODE: &str = r#"{"status":"created","deployment_catalog_entity_id":"dep-id"}"#;
    const CREDENTIAL: &str = "POST /repos/repo/agent-runs/run/model-credential";
    for (run, gateway, routed) in [(SHADOW, true, true), (ENFORCE, true, true), (ENFORCE, false, false), (NO_MODE, true, false)] {
        let (kubernetes, cluster) = fake_cluster(false).await;
        let (platform, seen) = recording_platform(vec![
            ("GET /repos/repo", "200 OK", r#"{"clone_path":"org/repo","default_branch":"master"}"#),
            ("GET /repos/repo/agent-runs/run", "200 OK", run),
            (CREDENTIAL, "200 OK", r#"{"name":"k","version":1,"value":"PROVIDER-KEY"}"#),
            ("POST /repos/repo/agent-runs/run/registry-pull-credential", "204 No Content", ""),
        ]).await;
        let client = PlatformTaskClient::new(&platform, "CONTROLLER-TOKEN").unwrap();
        let env = |name: &str| if name == "APP_MODEL_GATEWAY_URL" && gateway { Some("http://gateway.internal:8081".to_owned()) } else { stale_env(name) };
        let deployment = test_deployment();
        let advisor = agent_controller_core::ModelDeployment { id: "adv".into(), ..test_deployment() };
        let spec = test_job_spec();
        let create = || kubernetes.create_managed_with_env(ManagedCreateRequest {
            spec: &spec, deployment: &deployment, repo_id: "repo", run_id: "run", task_id: "task", repository_change_id: "change",
            grant_token: Some("RUN-GRANT"), task_prompt: Some("task"), resolved_skillsets: None, worker_platform_base_url: "http://platform",
            role: agent_controller_core::ProfileRole::Coding, max_model_rounds: 4, max_tool_calls: 4, process: None,
            advisor: Some(advisor.clone()), platform: &client,
        }, &env);
        let credential_asks = || seen.lock().unwrap().iter().filter(|request| *request == CREDENTIAL).count();
        let secret = || cluster.secrets.lock().unwrap().get("agent-managed-run-run").cloned().expect("the run Secret exists");

        create().await.unwrap();
        // REQ-MGW-001: the worker of a gateway run is not given the provider's address, so it has nothing to fall back to.
        let cluster_text = cluster.requests.lock().unwrap().iter().map(|(_, _, body)| body.to_string()).collect::<String>();
        assert_eq!(cluster_text.contains(&deployment.base_url), !routed, "gateway={gateway}: the provider address reaches the Job only on the direct path");
        if routed {
            assert_eq!(secret()["stringData"], serde_json::json!({"token": "RUN-GRANT"}), "the grant only");
            assert_eq!(credential_asks(), 0, "the platform is not asked for a provider key");
        } else {
            assert_eq!(secret()["stringData"], serde_json::json!({"token": "RUN-GRANT", "model_api_key": "PROVIDER-KEY", "advisor_api_key": "PROVIDER-KEY"}));
            assert_eq!(credential_asks(), 2);
        }
        let everything = |cluster: &FakeCluster| cluster.requests.lock().unwrap().iter().map(|(_, _, body)| body.to_string()).collect::<String>();
        assert_eq!(everything(&cluster).contains("PROVIDER-KEY"), !routed, "gateway={gateway}: the key reaches the cluster only on the direct path");
        let jobs = created(&cluster, "/jobs");
        let env_of = |job: &serde_json::Value, name: &str| job["spec"]["template"]["spec"]["containers"][0]["env"].as_array().unwrap().iter().find(|entry| entry["name"] == name).cloned().unwrap();
        let key_ref = env_of(&jobs[0], "AGENT_WORKER_MODEL_API_KEY")["valueFrom"]["secretKeyRef"].clone();
        assert_eq!(key_ref["key"], if routed { "token" } else { "model_api_key" });

        // A restarted controller finds no Secret and makes it again: still no key.
        cluster.secrets.lock().unwrap().remove("agent-managed-run-run");
        let asks_before = credential_asks();
        create().await.unwrap();
        assert_eq!(secret()["stringData"].get("model_api_key").is_some(), !routed, "recreated Secret, gateway={gateway}");
        assert_eq!(credential_asks() - asks_before, if routed { 0 } else { 2 });

        // A Secret made without a key is not "damaged" on a gateway run.
        if routed {
            create().await.unwrap();
            assert_eq!(secret()["stringData"], serde_json::json!({"token": "RUN-GRANT"}));
        }
    }
}

/// REQ-MGW-008: a cold continuation of a run starts a new Job; it carries the mode pinned on the run, so the run does not change who
/// admits and reports half way through.
#[test]
fn a_recovery_job_carries_the_gateway_mode_of_the_run() {
    let recovery = resumed(None);
    for mode in [Some("enforce"), Some("shadow"), None] {
        let mut config = recovery_worker_config(&recovery);
        config.gateway_mode = mode.map(str::to_owned);
        let manifest = serde_json::to_value(job_manifest_with_recovery(&test_job_spec(), "agent-recovery-run-1", &recovery, &config)).unwrap();
        let env = manifest["spec"]["template"]["spec"]["containers"][0]["env"].as_array().unwrap();
        let carried = env.iter().find(|entry| entry["name"] == "AGENT_WORKER_GATEWAY_MODE").map(|entry| entry["value"].as_str().unwrap());
        assert_eq!(carried, mode);
    }
}
