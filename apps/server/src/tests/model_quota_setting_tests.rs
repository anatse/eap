use super::*;
use super::model_quota_workers_tests::{build_agent_worker, quota_fixture, scripted_model, seed_deployment, seed_run, spawn_worker, Quota};
use std::sync::atomic::Ordering;

    struct Stand {
        quota: Quota,
        platform_url: String,
        binary: std::path::PathBuf,
        _repo_root: tempfile::TempDir,
    }

    async fn stand() -> Stand {
        let binary = build_agent_worker();
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let quota = quota_fixture(repo_root.path(), addr).await;
        let app = build_app(quota.state.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Stand { quota, platform_url: format!("http://{addr}"), binary, _repo_root: repo_root }
    }

    /// The body of a deployment with the given limit, the way `seed_deployment` makes it.
    fn deployment_body(quota: &Quota, token_limit: Option<i64>) -> serde_json::Value {
        let mut body = serde_json::json!({
            "provider": quota.provider_slug, "model_id":"test-model", "compatibility_profile":"openai-chat-completions-v1",
            "capabilities":[], "max_concurrency":4, "enabled":true
        });
        if let Some(limit) = token_limit {
            body["token_limit"] = limit.into();
            body["token_window_seconds"] = 3600.into();
            body["max_output_tokens"] = 60.into();
        }
        body
    }

    /// One reservation of the worker's first request, read from the ledger of a run on a deployment that cannot refuse it.
    async fn one_reservation(stand: &Stand) -> i64 {
        let model = scripted_model(false, (1, 1)).await;
        let unlimited = seed_deployment(&stand.quota, "quota-setting-calibration", 10_000_000).await;
        let (run_id, repo_id, token) = seed_run(&stand.quota, unlimited, "quota-setting-calibration", "quota-setting-calibration-agent", None).await;
        let mut worker = spawn_worker(&stand.binary, &stand.platform_url, &model.url, repo_id, run_id, &token);
        tokio::time::timeout(Duration::from_secs(60), worker.wait()).await.expect("the calibration worker ends").unwrap();
        sqlx::query_scalar("SELECT (estimated_input_tokens + max_output_tokens)::bigint FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 ORDER BY server_recorded_at LIMIT 1")
            .bind(unlimited).fetch_one(&stand.quota.state.db_pool).await.unwrap()
    }

    /// R5: the limit an administrator sets applies to the next admission of a run that is already working; the request that has begun
    /// finishes and is recorded; the run's pinned deployment version does not freeze the old limit.
    #[tokio::test]
    async fn a_limit_lowered_while_a_request_is_out_stops_the_next_request_and_keeps_the_one_that_began()
    -> Result<(), Box<dyn std::error::Error>> {
        let stand = stand().await;
        let pool = stand.quota.state.db_pool.clone();
        let deployment = seed_deployment(&stand.quota, "quota-lower", 10_000_000).await;
        let (run_id, repo_id, token) = seed_run(&stand.quota, deployment, "quota-lower", "quota-lower-agent", None).await;
        let model = scripted_model(true, (30, 12)).await;
        let mut worker = spawn_worker(&stand.binary, &stand.platform_url, &model.url, repo_id, run_id, &token);
        tokio::time::timeout(Duration::from_secs(60), model.first_started.notified()).await.expect("the worker must reach the model");

        let reservation: i64 = sqlx::query_scalar("SELECT reserved_tokens FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1")
            .bind(deployment).fetch_one(&pool).await?;
        // The administrator lowers the limit to one reservation and a little more while the request is out.
        let lowered = stand.quota.state.model_catalog.new_version(deployment, 1, &deployment_body(&stand.quota, Some(reservation + 10)), "test-admin").await?;
        assert_eq!(lowered.version, 2);
        let pinned: Option<i32> = sqlx::query_scalar("SELECT deployment_version FROM agent_run WHERE id = $1").bind(run_id).fetch_one(&pool).await?;
        assert_eq!(pinned, Some(1), "the run is still pinned to the version it started with");

        model.release_first.notify_one();
        let status = tokio::time::timeout(Duration::from_secs(60), worker.wait()).await.expect("the worker ends")?;
        assert!(!status.success(), "its next request does not fit the lowered limit, so it ends in the budget wait");
        assert_eq!(model.hits.load(Ordering::SeqCst), 1, "no request after the limit was lowered, though the old limit had room for it");
        let rows: Vec<(String, Option<i64>, Option<i64>)> = sqlx::query_as("SELECT request_state, input_tokens, output_tokens FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1")
            .bind(deployment).fetch_all(&pool).await?;
        assert_eq!(rows, vec![("known".to_owned(), Some(30), Some(12))], "the request that began finished and was recorded");
        Ok(())
    }

    #[tokio::test]
    async fn a_limit_raised_while_a_request_is_out_lets_the_next_request_through()
    -> Result<(), Box<dyn std::error::Error>> {
        let stand = stand().await;
        let pool = stand.quota.state.db_pool.clone();
        let reservation = one_reservation(&stand).await;
        // The limit holds one reservation and a little more: the first request is admitted, the next one would not be.
        let deployment = seed_deployment(&stand.quota, "quota-raise", reservation + 10).await;
        let (run_id, repo_id, token) = seed_run(&stand.quota, deployment, "quota-raise", "quota-raise-agent", None).await;
        let model = scripted_model(true, (30, 12)).await;
        let mut worker = spawn_worker(&stand.binary, &stand.platform_url, &model.url, repo_id, run_id, &token);
        tokio::time::timeout(Duration::from_secs(60), model.first_started.notified()).await.expect("the worker must reach the model");

        stand.quota.state.model_catalog.new_version(deployment, 1, &deployment_body(&stand.quota, Some(10_000_000)), "test-admin").await?;
        model.release_first.notify_one();
        tokio::time::timeout(Duration::from_secs(60), worker.wait()).await.expect("the worker ends")?;

        assert!(model.hits.load(Ordering::SeqCst) >= 2, "the raised limit applied to the next admission of the working run");
        let known: i64 = sqlx::query_scalar("SELECT count(*) FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 AND request_state = 'known'")
            .bind(deployment).fetch_one(&pool).await?;
        assert!(known >= 2, "both requests are in the ledger");
        Ok(())
    }

    /// A deployment that never had a quota (every deployment before the quota existed) keeps working: its requests are admitted without a
    /// reservation, their usage is recorded, and nothing waits.
    #[tokio::test]
    async fn a_deployment_without_a_quota_works_as_before_and_still_records_usage()
    -> Result<(), Box<dyn std::error::Error>> {
        let stand = stand().await;
        let pool = stand.quota.state.db_pool.clone();
        let deployment = stand.quota.state.model_catalog.create(stand.quota.org_id.as_uuid(), metadata::CatalogKind::Deployment, "quota-none", &deployment_body(&stand.quota, None), "test-admin").await?.id;
        let (run_id, repo_id, token) = seed_run(&stand.quota, deployment, "quota-none", "quota-none-agent", None).await;
        let model = scripted_model(true, (30, 12)).await;
        let mut worker = spawn_worker(&stand.binary, &stand.platform_url, &model.url, repo_id, run_id, &token);
        tokio::time::timeout(Duration::from_secs(60), model.first_started.notified()).await.expect("the worker must reach the model");
        // While the request is out it is admitted and recorded, but it holds no reservation: there is no quota to reserve against.
        let in_flight: Vec<(String, i64)> = sqlx::query_as("SELECT request_state, reserved_tokens FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1")
            .bind(deployment).fetch_all(&pool).await?;
        assert_eq!(in_flight, vec![("reserved".to_owned(), 0)], "{in_flight:?}");
        model.release_first.notify_one();
        tokio::time::timeout(Duration::from_secs(90), worker.wait()).await.expect("the worker ends")?;

        let hits = model.hits.load(Ordering::SeqCst);
        assert!(hits >= 2, "nothing made the worker wait: {hits}");
        let rows: Vec<(String, i64, Option<i64>, Option<i64>)> = sqlx::query_as("SELECT request_state, reserved_tokens, input_tokens, output_tokens FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1")
            .bind(deployment).fetch_all(&pool).await?;
        assert_eq!(rows.len(), hits, "{rows:?}");
        assert!(rows.iter().all(|row| *row == ("known".to_owned(), 0, Some(30), Some(12))), "usage is recorded without a reservation: {rows:?}");
        Ok(())
    }
