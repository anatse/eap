use super::*;
use super::model_quota_workers_tests::{quota_fixture, seed_deployment, seed_run};

    /// R6 on the artifact: a real `agent-worker` is killed while its request is out. The reservation is not free capacity while the run
    /// lives; when the platform ends the run it is unknown, closes the deployment however small the next request is, and leaves the
    /// window only with time. Two recoveries of the same run keep one unknown record at one time.
    #[tokio::test]
    async fn a_killed_worker_leaves_an_unknown_request_that_closes_the_deployment_until_it_leaves_the_window()
    -> Result<(), Box<dyn std::error::Error>> {
        use super::model_quota_workers_tests::{build_agent_worker, scripted_model, spawn_worker};
        let binary = build_agent_worker();
        let repo_root = tempfile::tempdir()?;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let quota = quota_fixture(repo_root.path(), addr).await;
        let app = build_app(quota.state.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let pool = quota.state.db_pool.clone();
        let runs = quota.state.model_ledger.clone();
        let limit = 100_000;
        let deployment = seed_deployment(&quota, "quota-crash", limit).await;
        let (run_id, repo_id, token) = seed_run(&quota, deployment, "quota-crash", "quota-crash-agent", None).await;
        let model = scripted_model(true, (1, 1)).await;
        let mut worker = spawn_worker(&binary, &format!("http://{addr}"), &model.url, repo_id, run_id, &token);
        tokio::time::timeout(Duration::from_secs(60), model.first_started.notified()).await.expect("the worker must reach the model");

        // The request is out and the worker dies before its answer: SIGKILL, nothing is reported.
        worker.start_kill()?;
        worker.wait().await?;
        let state_of = |pool: sqlx::PgPool| async move {
            sqlx::query_as::<_, (String, i64, bool, chrono::DateTime<chrono::Utc>)>(
                "SELECT request_state, reserved_tokens, is_unknown, server_recorded_at FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1")
                .bind(deployment).fetch_all(&pool).await
        };
        let rows = state_of(pool.clone()).await?;
        assert_eq!(rows.len(), 1);
        let reserved = rows[0].1;
        assert_eq!((rows[0].0.as_str(), rows[0].2), ("reserved", true), "{rows:?}");
        assert!(reserved > 60, "the reservation is held: {rows:?}");
        let request = |key: &str, estimated: i64| model_core::NewDeploymentTokenUsageAdmission {
            deployment_catalog_entity_id: deployment, repo_id, agent_run_id: run_id, subject: "quota-crash-agent".into(),
            request_key: key.into(), origin: "explore".into(), estimated_input_tokens: estimated, max_output_tokens: Some(60),
        };
        // The dead worker's reservation is not given back as free capacity: a request that fits only without it is refused.
        let only_fits_without_it = limit - 60 - reserved + 1;
        assert!(runs.admit_deployment_usage_request(request("crash:big", only_fits_without_it), Some(limit), Some(3600)).await?.is_none(),
            "a reservation of a worker nobody heard from is not free capacity");

        // The platform ends the run (the controller does it when the Job is gone): the unresolved request becomes unknown.
        let (status, _) = post_json_as(&build_app(quota.state.clone()), Some(&format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{token}")))),
            &format!("/repos/{}/agent-runs/{run_id}/transition", repo_id.as_uuid()),
            serde_json::json!({"status":"failed","summary":"worker killed","outcome":"failed"})).await;
        assert_eq!(status, StatusCode::OK);
        let after = state_of(pool.clone()).await?;
        assert_eq!((after[0].0.as_str(), after[0].1, after[0].2), ("unknown", 0, true), "{after:?}");
        let (second_run, second_repo, _) = seed_run(&quota, deployment, "quota-crash", "quota-crash-agent-two", None).await;
        let tiny = model_core::NewDeploymentTokenUsageAdmission {
            deployment_catalog_entity_id: deployment, repo_id: second_repo, agent_run_id: second_run, subject: "quota-crash-agent-two".into(),
            request_key: "crash:tiny".into(), origin: "explore".into(), estimated_input_tokens: 1, max_output_tokens: Some(60),
        };
        assert!(runs.admit_deployment_usage_request(tiny.clone(), Some(limit), Some(3600)).await?.is_none(), "an unknown request closes the deployment however small the next one is");

        // Two recoveries of the same run at once: one record, its time unmoved.
        let (a, b) = (runs.clone(), runs.clone());
        let (first, second) = tokio::join!(a.mark_unreported_model_requests_unknown(run_id), b.mark_unreported_model_requests_unknown(run_id));
        first?;
        second?;
        let twice = state_of(pool.clone()).await?;
        assert_eq!(twice, after, "a second recovery neither duplicates the record nor moves its time");

        // It leaves the window with time, and only then the deployment opens.
        sqlx::query("UPDATE deployment_token_usage_event SET server_recorded_at = server_recorded_at - interval '3601 seconds' WHERE deployment_catalog_entity_id = $1")
            .bind(deployment).execute(&pool).await?;
        assert!(runs.admit_deployment_usage_request(tiny, Some(limit), Some(3600)).await?.is_some(), "the unknown request left the window");
        model.release_first.notify_one();
        Ok(())
    }

    /// R6, decision 5 of the design: the complete receipt of a request left unknown resolves that same record -- same row, same time, same
    /// outcome, and the breaker is not told a second time. A receipt that contradicts what was already known is refused, and after the
    /// run has ended no receipt is taken at all.
    #[tokio::test]
    async fn a_late_complete_receipt_resolves_the_unknown_request_in_place()
    -> Result<(), Box<dyn std::error::Error>> {
        let repo_root = tempfile::tempdir()?;
        let quota = quota_fixture(repo_root.path(), "127.0.0.1:0".parse()?).await;
        let pool = quota.state.db_pool.clone();
        let deployment = quota.state.model_catalog.create(
            quota.org_id.as_uuid(), metadata::CatalogKind::Deployment, "quota-late",
            &serde_json::json!({
                "provider": quota.provider_slug, "model_id":"test-model", "compatibility_profile":"openai-chat-completions-v1",
                "capabilities":[], "max_concurrency":4, "enabled":true,
                "token_limit": 1000, "token_window_seconds":3600, "max_output_tokens":60,
                "provider_circuit_breaker": {"failure_threshold": 5, "cooldown_seconds": 300}
            }),
            "test-admin",
        ).await?.id;
        let (run_id, repo_id, token) = seed_run(&quota, deployment, "quota-late", "quota-late-agent", None).await;
        let runs = quota.state.model_ledger.clone();
        let admit = |key: &str| model_core::NewDeploymentTokenUsageAdmission {
            deployment_catalog_entity_id: deployment, repo_id, agent_run_id: run_id, subject: "quota-late-agent".into(),
            request_key: key.into(), origin: "explore".into(), estimated_input_tokens: 40, max_output_tokens: Some(60),
        };
        let receipt = |key: &str, input, output, outcome: &str| model_core::NewDeploymentTokenUsageEvent {
            deployment_catalog_entity_id: deployment, repo_id, agent_run_id: run_id, subject: "quota-late-agent".into(),
            request_key: key.into(), origin: "explore".into(), input_tokens: input, output_tokens: output, provider_usage: None, request_outcome: outcome.into(),
        };
        let failures = || async { sqlx::query_scalar::<_, i32>("SELECT consecutive_failures FROM model_deployment_breaker WHERE deployment_catalog_entity_id = $1").bind(deployment).fetch_one(&pool).await };
        runs.admit_deployment_usage_request(admit("late:1"), Some(1000), Some(3600)).await?.expect("admitted");
        let (unknown, _) = runs.record_deployment_usage(receipt("late:1", Some(40), None, "transient_failure")).await?;
        assert!(unknown.is_unknown, "an incomplete receipt leaves the request unknown");
        assert_eq!(failures().await?, 1, "the unknown result counted once in the breaker's series");
        assert!(runs.admit_deployment_usage_request(admit("late:2"), Some(1000), Some(3600)).await?.is_none(), "an unknown request closes the deployment");

        let contradicting = runs.record_deployment_usage(receipt("late:1", Some(41), Some(25), "success")).await;
        assert!(matches!(contradicting, Err(common::Error::Conflict(_))), "a receipt that contradicts the known part is refused: {contradicting:?}");

        let (resolved, created) = runs.record_deployment_usage(receipt("late:1", Some(40), Some(25), "success")).await
            .map_err(|error| format!("the complete receipt of the unknown request must be accepted: {error:?}"))?;
        assert!(!created && !resolved.is_unknown, "{resolved:?}");
        assert_eq!((resolved.id, resolved.input_tokens, resolved.output_tokens), (unknown.id, Some(40), Some(25)));
        assert_eq!(resolved.server_recorded_at, unknown.server_recorded_at, "the original time of the unknown result does not move");
        assert_eq!(resolved.request_outcome, "transient_failure", "the outcome the unknown result was counted under stays");
        assert_eq!(failures().await?, 1, "the breaker is not told a second time");
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1")
            .bind(deployment).fetch_one(&pool).await?;
        assert_eq!(rows, 1, "no second event");
        let (repeat, created) = runs.record_deployment_usage(receipt("late:1", Some(40), Some(25), "success")).await?;
        assert!(!created && repeat.id == unknown.id, "a repeated late receipt is idempotent");
        assert!(runs.admit_deployment_usage_request(admit("late:2"), Some(1000), Some(3600)).await?.is_some(), "the deployment opens again");

        // The run ends: its grant is revoked and no receipt is taken any more.
        let app = build_app(quota.state.clone());
        let basic = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{token}")));
        let (status, _) = post_json_as(&app, Some(&basic), &format!("/repos/{}/agent-runs/{run_id}/transition", repo_id.as_uuid()),
            serde_json::json!({"status":"failed","summary":"ended","outcome":"failed"})).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = post_json_as(&app, Some(&basic), &format!("/repos/{}/agent-runs/{run_id}/usage", repo_id.as_uuid()),
            serde_json::json!({"request_key":"late:2","origin":"explore","input_tokens":40,"output_tokens":3,"request_outcome":"success"})).await;
        assert!(status.is_client_error(), "a receipt after the run ended is refused: {status}");
        Ok(())
    }
