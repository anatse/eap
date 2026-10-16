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
        let runs = quota.state.agent_runs.clone();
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
        let request = |key: &str, estimated: i64| metadata::NewDeploymentTokenUsageAdmission {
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
        let tiny = metadata::NewDeploymentTokenUsageAdmission {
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
