use super::*;
use super::model_quota_workers_tests::{build_agent_worker, quota_fixture, scripted_model, seed_deployment, seed_run, spawn_worker};
use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

    /// What the proxy does to the next usage report of a worker.
    #[derive(Clone, Copy)]
    enum Fault {
        /// The report never reaches the platform.
        DropBeforeForward,
        /// The platform takes the report and the worker never hears it.
        DropAckAfterForward,
    }

    struct FaultyProxy {
        upstream: String,
        client: reqwest::Client,
        faults: Mutex<VecDeque<Fault>>,
        usage_reports_seen: AtomicUsize,
    }

    fn is_usage_report(method: &axum::http::Method, path: &str, body: &[u8]) -> bool {
        method == axum::http::Method::POST && path == "/mcp"
            && serde_json::from_slice::<serde_json::Value>(body).is_ok_and(|call| {
                call["method"] == "tools/call" && call["params"]["name"] == "record_agent_run_usage"
            })
    }

    async fn proxy(axum::extract::State(proxy): axum::extract::State<Arc<FaultyProxy>>, request: axum::extract::Request) -> axum::response::Response {
        use axum::response::IntoResponse;
        let (parts, body) = request.into_parts();
        let body = axum::body::to_bytes(body, usize::MAX).await.unwrap();
        let path = parts.uri.path().to_owned();
        let fault = if is_usage_report(&parts.method, &path, &body) {
            proxy.usage_reports_seen.fetch_add(1, Ordering::SeqCst);
            proxy.faults.lock().unwrap().pop_front()
        } else {
            None
        };
        if let Some(Fault::DropBeforeForward) = fault {
            return (StatusCode::SERVICE_UNAVAILABLE, "proxy: report dropped before the platform").into_response();
        }
        let query = parts.uri.query().map(|query| format!("?{query}")).unwrap_or_default();
        let mut forwarded = proxy.client.request(parts.method.clone(), format!("{}{}{}", proxy.upstream, path, query)).body(body.to_vec());
        for (name, value) in &parts.headers {
            if !matches!(name.as_str(), "host" | "content-length" | "connection" | "transfer-encoding") {
                forwarded = forwarded.header(name, value);
            }
        }
        let answer = forwarded.send().await.unwrap();
        if let Some(Fault::DropAckAfterForward) = fault {
            let _ = answer.bytes().await;
            return (StatusCode::BAD_GATEWAY, "proxy: acknowledgement dropped after the platform took the report").into_response();
        }
        let mut response = axum::response::Response::builder().status(answer.status().as_u16());
        for (name, value) in answer.headers() {
            if !matches!(name.as_str(), "content-length" | "connection" | "transfer-encoding") {
                response = response.header(name.as_str(), value.as_bytes());
            }
        }
        response.body(axum::body::Body::from(answer.bytes().await.unwrap())).unwrap()
    }

    struct Setup {
        quota: super::model_quota_workers_tests::Quota,
        proxy_url: String,
        proxy: Arc<FaultyProxy>,
        binary: std::path::PathBuf,
        _repo_root: tempfile::TempDir,
    }

    async fn setup(faults: Vec<Fault>) -> Setup {
        let binary = build_agent_worker();
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let quota = quota_fixture(repo_root.path(), addr).await;
        let app = build_app(quota.state.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let platform_url = format!("http://{addr}");
        let proxy_state = Arc::new(FaultyProxy {
            upstream: platform_url.clone(), client: reqwest::Client::new(),
            faults: Mutex::new(faults.into()), usage_reports_seen: AtomicUsize::new(0),
        });
        let proxy_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_url = format!("http://{}", proxy_listener.local_addr().unwrap());
        let proxy_app = axum::Router::new().fallback(proxy).with_state(proxy_state.clone());
        tokio::spawn(async move { axum::serve(proxy_listener, proxy_app).await.unwrap() });
        Setup { quota, proxy_url, proxy: proxy_state, binary, _repo_root: repo_root }
    }

    async fn ledger(pool: &sqlx::PgPool, deployment: Uuid) -> Result<Vec<(String, Option<i64>, Option<i64>)>, sqlx::Error> {
        sqlx::query_as("SELECT request_state, input_tokens, output_tokens FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 ORDER BY server_recorded_at, id")
            .bind(deployment).fetch_all(pool).await
    }

    /// 5.2, a lost acknowledgement of a usage report: the platform took the report and the worker did not hear it. The worker asks again,
    /// the platform answers from the record it already has, and no response of the model is counted twice or paid for again.
    #[tokio::test]
    async fn a_usage_report_whose_acknowledgement_is_lost_once_is_counted_once()
    -> Result<(), Box<dyn std::error::Error>> {
        let setup = setup(vec![Fault::DropAckAfterForward]).await;
        let pool = setup.quota.state.db_pool.clone();
        let deployment = seed_deployment(&setup.quota, "quota-ack-once", 10_000_000).await;
        let (run_id, repo_id, token) = seed_run(&setup.quota, deployment, "quota-ack-once", "quota-ack-once-agent", None).await;
        let model = scripted_model(false, (30, 12)).await;
        let mut worker = spawn_worker(&setup.binary, &setup.proxy_url, &model.url, repo_id, run_id, &token);
        tokio::time::timeout(Duration::from_secs(90), worker.wait()).await.expect("the worker ends")?;

        let rows = ledger(&pool, deployment).await?;
        let hits = model.hits.load(Ordering::SeqCst);
        assert!(hits >= 2, "after the repeated report the worker went on to its next paid request: {hits}");
        assert_eq!(rows.len(), hits, "every paid response has exactly one record, none twice: {rows:?}");
        assert!(rows.iter().all(|row| *row == ("known".to_owned(), Some(30), Some(12))), "{rows:?}");
        assert!(setup.proxy.usage_reports_seen.load(Ordering::SeqCst) > hits, "the report whose acknowledgement was lost was sent again");
        Ok(())
    }

    /// The acknowledgement is lost for both attempts: the worker may not make its next paid request without knowing that the last one is
    /// recorded, so it ends. The platform has the report, so the budget is exact.
    #[tokio::test]
    async fn when_no_acknowledgement_arrives_the_worker_stops_before_the_next_paid_request_and_the_platform_has_the_usage()
    -> Result<(), Box<dyn std::error::Error>> {
        let setup = setup(vec![Fault::DropAckAfterForward, Fault::DropAckAfterForward]).await;
        let pool = setup.quota.state.db_pool.clone();
        let deployment = seed_deployment(&setup.quota, "quota-ack-twice", 10_000_000).await;
        let (run_id, repo_id, token) = seed_run(&setup.quota, deployment, "quota-ack-twice", "quota-ack-twice-agent", None).await;
        let model = scripted_model(false, (30, 12)).await;
        let mut worker = spawn_worker(&setup.binary, &setup.proxy_url, &model.url, repo_id, run_id, &token);
        let status = tokio::time::timeout(Duration::from_secs(90), worker.wait()).await.expect("the worker ends")?;

        assert!(!status.success(), "a worker that cannot confirm its usage does not go on");
        assert_eq!(model.hits.load(Ordering::SeqCst), 1, "no paid request after the one whose usage is unconfirmed");
        assert_eq!(setup.proxy.usage_reports_seen.load(Ordering::SeqCst), 2, "both attempts to report went through the proxy and lost their acknowledgement");
        assert_eq!(ledger(&pool, deployment).await?, vec![("known".to_owned(), Some(30), Some(12))], "the platform took the report");
        Ok(())
    }

    /// The report never reaches the platform at all. The request is the platform's record only as a reservation; when the run ends it is
    /// unknown and closes the deployment, and the worker did not make a second paid request meanwhile.
    #[tokio::test]
    async fn a_report_that_never_arrives_leaves_a_reservation_that_becomes_unknown_when_the_run_ends()
    -> Result<(), Box<dyn std::error::Error>> {
        let setup = setup(vec![Fault::DropBeforeForward, Fault::DropBeforeForward]).await;
        let pool = setup.quota.state.db_pool.clone();
        let deployment = seed_deployment(&setup.quota, "quota-ack-never", 10_000_000).await;
        let (run_id, repo_id, token) = seed_run(&setup.quota, deployment, "quota-ack-never", "quota-ack-never-agent", None).await;
        let model = scripted_model(false, (30, 12)).await;
        let mut worker = spawn_worker(&setup.binary, &setup.proxy_url, &model.url, repo_id, run_id, &token);
        let status = tokio::time::timeout(Duration::from_secs(90), worker.wait()).await.expect("the worker ends")?;
        assert!(!status.success());
        assert_eq!(model.hits.load(Ordering::SeqCst), 1, "no second paid request while the first is unrecorded");
        assert_eq!(setup.proxy.usage_reports_seen.load(Ordering::SeqCst), 2, "both attempts to report were dropped before the platform");

        let state: String = sqlx::query_scalar("SELECT status FROM agent_run WHERE id = $1").bind(run_id).fetch_one(&pool).await?;
        if !matches!(state.as_str(), "failed" | "cancelled" | "timed_out" | "completed") {
            let basic = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{token}")));
            let (status, _) = post_json_as(&build_app(setup.quota.state.clone()), Some(&basic), &format!("/repos/{}/agent-runs/{run_id}/transition", repo_id.as_uuid()),
                serde_json::json!({"status":"failed","summary":"worker ended without a usage record","outcome":"failed"})).await;
            assert_eq!(status, StatusCode::OK);
        }
        assert_eq!(ledger(&pool, deployment).await?, vec![("unknown".to_owned(), None, None)], "an unrecorded request is unknown, never free");
        Ok(())
    }
