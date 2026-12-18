    use super::*;

    fn job(services: &[validation_services::ResolvedValidationService]) -> serde_json::Value {
        job_with_profile(services, None)
    }

    fn job_with_profile(
        services: &[validation_services::ResolvedValidationService],
        build_profile: Option<validation_build_profiles::ValidationBuildProfile>,
    ) -> serde_json::Value {
        let commands = vec![ValidationCommand { id: "probe".into(), task_type: "test".into(), command: vec!["true".into()], contexts: Vec::new(), runner: None, services: vec!["postgres-vector".into()], image: None }];
        serde_json::to_value(build_validation_job(ValidationJobSpec {
            job_name: "validation-postgres-probe",
            repo_id: Uuid::from_u128(1),
            build_profile: build_profile.as_ref(),
            clone_url: "https://example.invalid/repository.git",
            pat_token: "probe-not-secret",
            sha: &"a".repeat(40),
            image: "ccache-image:1",
            commands: &commands,
            sandbox_profile: "isolated",
            kata_runtime_class: None,
            services,
        }).unwrap()).unwrap()
    }

    fn services() -> Vec<validation_services::ResolvedValidationService> {
        vec![validation_services::ResolvedValidationService { name: "postgres-vector".into(), image: format!("registry.internal/pgvector@sha256:{}", "a".repeat(64)) }]
    }

    #[test]
    fn postgres_is_a_native_sidecar_with_an_isolated_data_volume() {
        let job = job(&services());
        let pod = &job["spec"]["template"]["spec"];
        assert_eq!(pod["initContainers"][0]["name"], "postgres-vector");
        assert_eq!(pod["initContainers"][0]["restartPolicy"], "Always");
        assert_eq!(pod["initContainers"][0]["securityContext"]["runAsUser"], 999);
        assert_eq!(pod["securityContext"]["fsGroup"], 1000);
        assert_eq!(pod["automountServiceAccountToken"], false);
        assert!(pod.get("hostNetwork").is_none());
        assert!(pod["volumes"].as_array().unwrap().iter().any(|volume| volume["name"] == "validation-postgres" && volume.get("emptyDir").is_some()));
    }

    #[test]
    fn preflight_precedes_checkout_and_compile_and_injects_the_loopback_url() {
        let job = job(&services());
        let pod = &job["spec"]["template"]["spec"];
        assert_eq!(pod["initContainers"][1]["name"], "service-preflight");
        assert_eq!(pod["initContainers"][2]["name"], "checkout");
        let script = pod["initContainers"][1]["command"][2].as_str().unwrap();
        assert!(script.contains("CREATE EXTENSION IF NOT EXISTS vector"));
        assert!(script.contains("CREATE EXTENSION IF NOT EXISTS ltree"));
        assert!(script.contains("SERVICE_PREFLIGHT status=failed"));
        assert!(pod["containers"][0]["env"].as_array().unwrap().iter().any(|env| env["name"] == "TEST_PG_MAINTENANCE_URL" && env["value"] == "postgres://validation@127.0.0.1:5432/postgres"));
        assert!(job["spec"]["activeDeadlineSeconds"].as_u64().is_some_and(|seconds| seconds > 0));
    }

    #[test]
    fn configured_cache_profile_mounts_a_repo_scoped_volume_and_opaque_environment() {
        let profile = validation_build_profiles::ValidationBuildProfile {
            environment: std::collections::BTreeMap::from([("BUILD_MODE".into(), "debug".into())]),
            cache: Some(validation_build_profiles::ValidationBuildCache {
                claim_name: "validation-cache".into(),
                mount_path: "/cache".into(),
                environment: std::collections::BTreeMap::from([("CCACHE_DIR".into(), "/cache".into())]),
            }),
        };
        let job = job_with_profile(&[], Some(profile));
        let pod = &job["spec"]["template"]["spec"];
        let setup = &pod["initContainers"][0];
        assert_eq!(setup["name"], "validation-build-cache-setup");
        assert_eq!(setup["image"], "docker.io/alpine/git:latest");
        assert_eq!(setup["volumeMounts"][0]["name"], "validation-build-cache");
        assert!(setup["volumeMounts"][0].get("subPath").is_none());
        let container = &pod["containers"][0];
        assert_eq!(container["image"], "ccache-image:1");
        assert_eq!(container["volumeMounts"][1]["name"], "validation-build-cache");
        let env = container["env"].as_array().unwrap();
        assert!(env.iter().any(|item| item["name"] == "BUILD_MODE" && item["value"] == "debug"));
        assert!(env.iter().any(|item| item["name"] == "CCACHE_DIR" && item["value"] == "/cache"));
        assert!(!env.iter().any(|item| item["name"] == "RUSTC_WRAPPER"));
        assert_eq!(container["volumeMounts"][1]["mountPath"], "/cache");
        assert_eq!(container["volumeMounts"][1]["subPath"], Uuid::from_u128(1).to_string());
        assert!(pod["volumes"].as_array().unwrap().iter().any(|volume| volume["name"] == "validation-build-cache" && volume["persistentVolumeClaim"]["claimName"] == "validation-cache"));
    }

    /// Emits live probe manifests from the production builder. Host provisioning
    /// replaces only checkout with an exact git archive streamed into the sandbox.
    #[test]
    #[ignore = "operator-driven live Kubernetes probe"]
    fn emit_validation_postgres_probe_jobs() {
        let directory = std::env::var("VALIDATION_PROBE_DIRECTORY").expect("probe directory");
        let image = std::env::var("APP_VALIDATION_POSTGRES_VECTOR_IMAGE").expect("pinned probe service image");
        let run_id = std::env::var("VALIDATION_PROBE_RUN_ID").expect("probe Agent Run trace");
        std::fs::create_dir_all(&directory).unwrap();
        for case in ["healthy", "unhealthy", "main-failure"] {
            let command = match case {
                "healthy" => vec!["sh".into(), "-c".into(), "deadline=$(($(date +%s) + 120)); while [ ! -f /tmp/workspace/.validation-ready ]; do test $(date +%s) -lt $deadline || exit 72; sleep 1; done; cargo test --locked -p test-support --lib isolated_validation_postgres_applies_real_migrations -- --ignored --nocapture".into()],
                _ => vec!["sh".into(), "-c".into(), "echo VALIDATION_MAIN_REACHED; exit 23".into()],
            };
            let commands = vec![ValidationCommand { id: format!("postgres-{case}"), task_type: "test".into(), command, contexts: Vec::new(), runner: None, services: vec!["postgres-vector".into()], image: None }];
            let services = vec![validation_services::ResolvedValidationService { name: "postgres-vector".into(), image: image.clone() }];
            let name = format!("validation-pg-{case}-{}", Uuid::new_v4().simple());
            let mut job = serde_json::to_value(build_validation_job(ValidationJobSpec {
                job_name: &name,
                repo_id: Uuid::new_v4(),
                build_profile: None,
                clone_url: "https://example.invalid/repository.git",
                pat_token: "probe-not-secret",
                sha: &"a".repeat(40),
                image: "localhost/enterprise-git-platform/rust-validation:1.98.1-cargo-cache",
                commands: &commands,
                sandbox_profile: "isolated",
                kata_runtime_class: None,
                services: &services,
            }).unwrap()).unwrap();
            job["metadata"]["annotations"] = serde_json::json!({ "enterprise-git-platform/agent-run-id": run_id });
            job["spec"]["ttlSecondsAfterFinished"] = serde_json::json!(900);
            job["spec"]["activeDeadlineSeconds"] = serde_json::json!(600);
            let pod = &mut job["spec"]["template"]["spec"];
            pod["initContainers"].as_array_mut().unwrap().iter_mut()
                .find(|container| container["name"] == "checkout").unwrap()["command"] = serde_json::json!(["sh", "-c", "true"]);
            if case == "unhealthy" {
                pod["initContainers"][0]["command"] = serde_json::json!(["sh", "-c", "exit 1"]);
            }
            std::fs::write(format!("{directory}/{case}.json"), serde_json::to_vec_pretty(&job).unwrap()).unwrap();
            println!("VALIDATION_POSTGRES_PROBE_MANIFEST case={case} name={name}");
        }
    }

    #[test]
    fn a_legacy_job_has_no_database_sidecar_or_injected_database_url() {
        let job = job(&[]);
        let pod = &job["spec"]["template"]["spec"];
        assert_eq!(pod["initContainers"].as_array().unwrap().len(), 1);
        assert_eq!(pod["initContainers"][0]["name"], "checkout");
        assert!(!pod["containers"][0]["env"].as_array().unwrap().iter().any(|env| env["name"] == "TEST_PG_MAINTENANCE_URL"));
    }
