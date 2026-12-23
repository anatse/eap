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
            let secret = managed_run_secret("agent-managed-run-run", "run", "RUN-GRANT");
            assert_eq!(secret["stringData"], serde_json::json!({"token":"RUN-GRANT"}));
        }
    }
}

/// REQ-MGW-001: the real `create_managed` against a Kubernetes stand-in and the platform. A run routed through the gateway has no
/// provider key anywhere -- not in the Secret it creates, not in the Secret it recreates after a controller restart, not in the Job --
/// and the platform is never asked for one: it issues none. A key held in the platform SecretStore with no gateway to use it stops the
/// start with the diagnostic that names the gateway, and creates nothing.
#[tokio::test]
async fn a_gateway_run_never_gets_a_provider_key_in_its_secret_or_job() {
    const SHADOW: &str = r#"{"status":"created","gateway_mode":"shadow","deployment_catalog_entity_id":"dep-id"}"#;
    const ENFORCE: &str = r#"{"status":"created","gateway_mode":"enforce","deployment_catalog_entity_id":"dep-id"}"#;
    const NO_MODE: &str = r#"{"status":"created","deployment_catalog_entity_id":"dep-id"}"#;
    for (run, gateway, routed) in [(SHADOW, true, true), (ENFORCE, true, true), (ENFORCE, false, false), (NO_MODE, true, false)] {
        let (kubernetes, cluster) = fake_cluster(false).await;
        let (platform, seen) = recording_platform(vec![
            ("GET /repos/repo", "200 OK", r#"{"clone_path":"org/repo","default_branch":"master"}"#),
            ("GET /repos/repo/agent-runs/run", "200 OK", run),
            ("POST /repos/repo/agent-runs/run/registry-pull-credential", "204 No Content", ""),
        ]).await;
        let client = PlatformTaskClient::new(&platform, "CONTROLLER-TOKEN").unwrap();
        let env = |name: &str| if name == "APP_MODEL_GATEWAY_URL" && gateway { Some("http://gateway.internal:8081".to_owned()) } else { stale_env(name) };
        let deployment = test_deployment();
        let advisor = agent_controller_core::ModelDeployment { id: "adv".into(), ..test_deployment() };
        let spec = test_job_spec();
        let create = || kubernetes.create_managed_with_env(ManagedCreateRequest {
            spec: &spec, deployment: &deployment, repo_id: "repo", run_id: "run", task_id: "task", repository_change_id: "change",
            grant_token: Some("RUN-GRANT"), task_prompt: Some("task"), review_fix_expected: false, resolved_skillsets: None, review_instructions: None, worker_platform_base_url: "http://platform",
            role: agent_controller_core::ProfileRole::Coding, max_model_rounds: 4, max_tool_calls: 4, process: None,
            advisor: Some(advisor.clone()), platform: &client,
        }, &env);
        let secret = || cluster.secrets.lock().unwrap().get("agent-managed-run-run").cloned().expect("the run Secret exists");
        let key_asks = || seen.lock().unwrap().iter().filter(|request| request.contains("credential") && !request.contains("registry-pull-credential")).count();

        if !routed {
            let error = create().await.unwrap_err();
            assert!(format!("{error:#}").contains("ModelSecretFailed"), "gateway={gateway}: {error:#}");
            assert!(format!("{error:#}").contains("APP_MODEL_GATEWAY_URL"), "the diagnostic says what to do: {error:#}");
            assert!(cluster.requests.lock().unwrap().iter().all(|(method, _, _)| method == "GET"), "nothing is created for a run that cannot start");
            assert_eq!(key_asks(), 0, "the platform is not asked for a key it no longer issues");
            continue;
        }

        create().await.unwrap();
        // REQ-MGW-001: the worker of a gateway run is not given the provider's address either, so it has nothing to fall back to.
        let cluster_text = cluster.requests.lock().unwrap().iter().map(|(_, _, body)| body.to_string()).collect::<String>();
        assert!(!cluster_text.contains(&deployment.base_url), "the provider address does not reach the Job");
        assert_eq!(secret()["stringData"], serde_json::json!({"token": "RUN-GRANT"}), "the grant only");
        assert_eq!(key_asks(), 0, "the platform is not asked for a provider key");
        let jobs = created(&cluster, "/jobs");
        let env_of = |job: &serde_json::Value, name: &str| job["spec"]["template"]["spec"]["containers"][0]["env"].as_array().unwrap().iter().find(|entry| entry["name"] == name).cloned().unwrap();
        assert_eq!(env_of(&jobs[0], "AGENT_WORKER_MODEL_API_KEY")["valueFrom"]["secretKeyRef"]["key"], "token");

        // A restarted controller finds no Secret and makes it again: still no key.
        cluster.secrets.lock().unwrap().remove("agent-managed-run-run");
        create().await.unwrap();
        assert_eq!(secret()["stringData"], serde_json::json!({"token": "RUN-GRANT"}), "recreated Secret");
        assert_eq!(key_asks(), 0);

        // A Secret that is already there is left as it is.
        create().await.unwrap();
        assert_eq!(secret()["stringData"], serde_json::json!({"token": "RUN-GRANT"}));
    }
}

#[tokio::test]
async fn a_review_fix_job_gets_its_bound_checkout_even_without_gateway_routing() {
    let (platform, _) = recording_platform(vec![(
        "GET /repos/repo/agent-runs/run", "200 OK",
        r#"{"status":"created","review_fix":{"merge_request_id":"mr","source_branch":"feature","head_sha":"abc123"}}"#,
    )]).await;
    let client = PlatformTaskClient::new(&platform, "CONTROLLER-TOKEN").unwrap();
    let mut config = test_worker_config();
    config.gateway_url = None;
    config.review_fix_expected = true;
    assert!(!client.configure_worker_gateway(&mut config, "repo", "run", "run-secret").await.unwrap());
    assert_eq!(config.base_ref, "feature");
    assert_eq!(config.review_fix.unwrap().head_sha, "abc123");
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

/// REQ-MGW-001, the network half: the policy is read from the file the operator applies and compared with the objects it must agree with --
/// the pod labels the controller really gives a managed Job, the gateway Deployment's labels and port, the controller's namespace. A
/// selector that no longer matches anything would leave the Jobs unrestricted and every other check green, so each name is checked against
/// its source. This proves the manifest is consistent and closed; whether a CNI enforces it is another question (G4), answered on a cluster.
#[test]
fn the_managed_agent_egress_policy_lets_a_job_reach_only_dns_the_gateway_and_the_platform() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../k8s/dev-stack");
    let read = |name: &str| std::fs::read_to_string(root.join(name)).unwrap_or_else(|error| panic!("{name}: {error}"));
    let policy: serde_json::Value = serde_yaml::from_str(&read("managed-agent-egress.yaml")).unwrap();
    let documents = |name: &str| serde_yaml::Deserializer::from_str(&read(name)).map(|document| serde::Deserialize::deserialize(document).unwrap()).collect::<Vec<serde_json::Value>>();
    let of_kind = |documents: &[serde_json::Value], kind: &str| documents.iter().find(|document| document["kind"] == kind).cloned().unwrap_or_else(|| panic!("no {kind}"));
    let gateway_documents = documents("model-gateway.yaml");
    let gateway = of_kind(&gateway_documents, "Deployment");
    let controller_documents = documents("agent-controller.yaml");
    let controller = of_kind(&controller_documents, "Deployment");

    assert_eq!(policy["kind"], "NetworkPolicy");
    assert_eq!(policy["spec"]["policyTypes"], serde_json::json!(["Egress"]), "Egress is restricted; without the type nothing is");
    assert_eq!(policy["metadata"]["namespace"], controller["metadata"]["namespace"], "the policy is in the namespace the Jobs run in");

    // The pods it restricts are the pods the controller really creates.
    let job = serde_json::to_value(job_manifest_for_run(&test_job_spec(), "agent-managed-run-run", "repo", "run", "task", "change", &test_worker_config())).unwrap();
    let job_labels = job["spec"]["template"]["metadata"]["labels"].as_object().unwrap();
    let selected = policy["spec"]["podSelector"]["matchLabels"].as_object().unwrap();
    assert!(!selected.is_empty(), "an empty selector would select every pod of the namespace, the gateway included");
    assert!(selected.iter().all(|(label, value)| job_labels.get(label) == Some(value)), "the selector matches a managed Job pod: {selected:?} vs {job_labels:?}");

    // Every rule names where it leads; none is "any destination on this port".
    let rules = policy["spec"]["egress"].as_array().unwrap();
    assert!(rules.iter().all(|rule| rule["to"].as_array().is_some_and(|to| !to.is_empty()) && rule["ports"].as_array().is_some_and(|ports| !ports.is_empty())),
        "each rule has a destination and ports");
    let ports_of = |rule: &serde_json::Value| rule["ports"].as_array().unwrap().iter().map(|port| (port["protocol"].as_str().unwrap().to_owned(), port["port"].as_u64().unwrap())).collect::<Vec<_>>();
    assert_eq!(rules.len(), 3, "DNS, the gateway and the platform, nothing else");

    let dns = &rules[0];
    assert_eq!(dns["to"][0]["namespaceSelector"]["matchLabels"], serde_json::json!({"kubernetes.io/metadata.name": "kube-system"}));
    assert_eq!(dns["to"][0]["podSelector"]["matchLabels"], serde_json::json!({"k8s-app": "kube-dns"}));
    assert_eq!(ports_of(dns), vec![("UDP".to_owned(), 53), ("TCP".to_owned(), 53)]);

    let to_gateway = &rules[1];
    let gateway_labels = gateway["spec"]["template"]["metadata"]["labels"].as_object().unwrap();
    let wanted = to_gateway["to"][0]["podSelector"]["matchLabels"].as_object().unwrap();
    assert!(to_gateway["to"].as_array().unwrap().len() == 1 && to_gateway["to"][0].get("ipBlock").is_none());
    assert!(!wanted.is_empty() && wanted.iter().all(|(label, value)| gateway_labels.get(label) == Some(value)), "the rule selects the gateway pods: {wanted:?} vs {gateway_labels:?}");
    let container_port = gateway["spec"]["template"]["spec"]["containers"][0]["ports"][0]["containerPort"].as_u64().unwrap();
    assert_eq!(ports_of(to_gateway), vec![("TCP".to_owned(), container_port)], "the port the gateway pod listens on");
    let gateway_service = of_kind(&gateway_documents, "Service");
    assert_eq!(gateway_service["spec"]["ports"][0]["port"].as_u64(), Some(container_port), "the port the Job is given in the gateway URL");

    let to_platform = &rules[2];
    assert_eq!(to_platform["to"].as_array().unwrap().len(), 1);
    let cidr = to_platform["to"][0]["ipBlock"]["cidr"].as_str().unwrap();
    assert!(cidr.ends_with("/32") && to_platform["to"][0]["ipBlock"].get("except").is_none(), "the platform is one address, not a range: {cidr}");
    assert_eq!(ports_of(to_platform), vec![("TCP".to_owned(), 8080)]);
}
