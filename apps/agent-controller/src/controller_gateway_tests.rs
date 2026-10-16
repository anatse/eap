/// The actual Job template consumes the pinned run binding read over HTTP, with no change to provider Secrets.
#[tokio::test]
async fn gateway_job_routes_pinned_modes_and_keeps_the_direct_fallback() {
    const SHADOW: &str = r#"{"status":"created","gateway_mode":"shadow","deployment_catalog_entity_id":"00000000-0000-0000-0000-000000000123"}"#;
    const ENFORCE: &str = r#"{"status":"created","gateway_mode":"enforce","deployment_catalog_entity_id":"00000000-0000-0000-0000-000000000123"}"#;
    for mode in [SHADOW, ENFORCE] {
        for gateway in [None, Some("http://gateway.internal:8081/")] {
            let (platform, seen) = recording_platform(vec![("GET /repos/repo/agent-runs/run", "200 OK", mode)]).await;
            let client = PlatformTaskClient::new(&platform, "CONTROLLER-TOKEN").unwrap();
            let mut config = ManagedWorkerConfig::build("http://platform", Some("task"), &|name| {
                if name == "APP_MODEL_GATEWAY_URL" { gateway.map(str::to_owned) } else { stale_env(name) }
            }, Some(&deployment_for_test("openai-chat-completions-v1"))).unwrap();
            config.advisor = Some(AdvisorSettings { deployment_catalog_entity_id: "advisor-id".into(), model_url: "http://advisor/v1".into(), model_id: "advisor".into(), secret_name: "advisor-provider-key".into(), secret_key: "api_key".into(), request_timeout_seconds: 180 });
            client.configure_worker_gateway(&mut config, "repo", "run", "agent-managed-run-run").await.unwrap();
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
            } else {
                assert_eq!(named("AGENT_WORKER_MODEL_URL")["value"], "http://qwen-ollama:11434/v1");
                assert_eq!(key_ref("AGENT_WORKER_MODEL_API_KEY"), serde_json::json!({"name":"model-key","key":"api_key"}));
                assert_eq!(named("AGENT_WORKER_ADVISOR_MODEL_URL")["value"], "http://advisor/v1");
                assert!(seen.lock().unwrap().is_empty(), "no new platform call on the legacy path");
            }
            assert_eq!(named("AGENT_WORKER_MODEL_ID")["value"], "qwen2.5-coder:7b-instruct");
            assert!(!manifest.to_string().contains("CONTROLLER-TOKEN"));
            assert!(!env.iter().any(|entry| entry["name"] == "APP_MODEL_GATEWAY_URL" || entry["name"] == "AGENT_WORKER_GATEWAY_MODE"));
            let secret = managed_run_secret("agent-managed-run-run", "run", "RUN-GRANT", Some("PROVIDER-KEY"), Some("ADVISOR-KEY"));
            assert_eq!(secret["stringData"], serde_json::json!({"token":"RUN-GRANT","model_api_key":"PROVIDER-KEY","advisor_api_key":"ADVISOR-KEY"}));
        }
    }
}
