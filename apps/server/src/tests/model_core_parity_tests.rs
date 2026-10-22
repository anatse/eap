use super::*;
use super::model_quota_workers_tests::{quota_fixture, seed_run, Quota};
use model_gateway::admission::{admit_call, CallingRun};

    /// What the ledger holds for a deployment before the request under test.
    #[derive(Clone, Copy)]
    enum Seed {
        Nothing,
        /// One known response of 300 input and 200 output tokens, recorded 600 s ago.
        OneKnownResponse,
        /// One request whose result is unknown.
        OneUnknownResult,
    }

    struct Case {
        name: &'static str,
        token_limit: Option<i64>,
        max_output_tokens: i64,
        breaker_open: bool,
        seed: Seed,
        /// The request is sent twice with one key: the second answer is the one compared.
        repeated: bool,
        /// What both must answer: the status, the code (`None`: admitted), whether a retry time is given, and whether the request goes to the model.
        status: u16,
        code: Option<&'static str>,
        retry_time_given: bool,
        send_to_model: Option<bool>,
        /// Reserved tokens of an admitted request: `Some(true)` is the estimate plus the response limit, `Some(false)` is nothing.
        reserves_estimate_and_limit: Option<bool>,
    }

    const CASES: &[Case] = &[
        Case { name: "admitted", token_limit: Some(100_000), max_output_tokens: 500, breaker_open: false, seed: Seed::Nothing, repeated: false, status: 201, code: None, retry_time_given: false, send_to_model: Some(true), reserves_estimate_and_limit: Some(true) },
        Case { name: "without a quota", token_limit: None, max_output_tokens: 500, breaker_open: false, seed: Seed::Nothing, repeated: false, status: 201, code: None, retry_time_given: false, send_to_model: Some(true), reserves_estimate_and_limit: Some(false) },
        Case { name: "reservation larger than the whole limit", token_limit: Some(400), max_output_tokens: 300, breaker_open: false, seed: Seed::Nothing, repeated: false, status: 422, code: Some("token_request_exceeds_budget"), retry_time_given: false, send_to_model: None, reserves_estimate_and_limit: None },
        Case { name: "budget used by a response in the window", token_limit: Some(1000), max_output_tokens: 500, breaker_open: false, seed: Seed::OneKnownResponse, repeated: false, status: 429, code: Some("token_budget"), retry_time_given: true, send_to_model: None, reserves_estimate_and_limit: None },
        Case { name: "an unknown result closes the deployment", token_limit: Some(100_000), max_output_tokens: 500, breaker_open: false, seed: Seed::OneUnknownResult, repeated: false, status: 429, code: Some("token_budget"), retry_time_given: true, send_to_model: None, reserves_estimate_and_limit: None },
        Case { name: "open circuit breaker", token_limit: Some(100_000), max_output_tokens: 500, breaker_open: true, seed: Seed::Nothing, repeated: false, status: 429, code: Some("deployment_circuit_open"), retry_time_given: true, send_to_model: None, reserves_estimate_and_limit: None },
        Case { name: "the same key twice", token_limit: Some(100_000), max_output_tokens: 500, breaker_open: false, seed: Seed::Nothing, repeated: true, status: 200, code: None, retry_time_given: false, send_to_model: Some(false), reserves_estimate_and_limit: Some(true) },
    ];

    struct Side {
        deployment: Uuid,
        run_id: Uuid,
        repo_id: common::RepoId,
        subject: String,
        token: String,
    }

    /// One deployment with its run and its ledger as the case describes them. The server and the gateway each get one, made alike.
    async fn side(quota: &Quota, case: &Case, label: &str) -> Side {
        let tag = Uuid::new_v4().simple().to_string();
        let mut body = serde_json::json!({
            "provider": quota.provider_slug, "model_id": "test-model", "compatibility_profile": "openai-chat-completions-v1",
            "capabilities": [], "max_concurrency": 4, "enabled": true
        });
        if let Some(limit) = case.token_limit {
            body["token_limit"] = limit.into();
            body["token_window_seconds"] = 3600.into();
            body["max_output_tokens"] = case.max_output_tokens.into();
        }
        if case.breaker_open {
            body["provider_circuit_breaker"] = serde_json::json!({ "failure_threshold": 3, "cooldown_seconds": 300 });
        }
        let deployment = quota.state.model_catalog.create(quota.org_id.as_uuid(), metadata::CatalogKind::Deployment, &format!("parity-{label}-{tag}"), &body, "test").await.unwrap().id;
        let subject = format!("parity-{label}-{tag}");
        let (run_id, repo_id, token) = seed_run(quota, deployment, &format!("parity-{label}-{tag}"), &subject, None).await;
        let pool = &quota.state.db_pool;
        let runs = quota.state.model_ledger.as_ref();
        let seeded = |key: &str| model_core::NewDeploymentTokenUsageAdmission {
            deployment_catalog_entity_id: deployment, repo_id, agent_run_id: run_id, subject: subject.clone(), request_key: key.into(),
            origin: "explore".into(), estimated_input_tokens: 300, max_output_tokens: None,
        };
        let report = |key: &str, output: Option<i64>| model_core::NewDeploymentTokenUsageEvent {
            deployment_catalog_entity_id: deployment, repo_id, agent_run_id: run_id, subject: subject.clone(), request_key: key.into(), origin: "explore".into(),
            input_tokens: Some(300), output_tokens: output, provider_usage: None, request_outcome: if output.is_some() { "success" } else { "transient_failure" }.into(),
        };
        match case.seed {
            Seed::Nothing => {}
            Seed::OneKnownResponse => {
                runs.admit_deployment_usage_request(seeded("seed:1"), None, None).await.unwrap().unwrap();
                runs.record_deployment_usage(report("seed:1", Some(200))).await.unwrap();
                sqlx::query("UPDATE deployment_token_usage_event SET server_recorded_at = now() - interval '600 seconds' WHERE deployment_catalog_entity_id = $1").bind(deployment).execute(pool).await.unwrap();
            }
            Seed::OneUnknownResult => {
                runs.admit_deployment_usage_request(seeded("seed:1"), None, None).await.unwrap().unwrap();
                runs.record_deployment_usage(report("seed:1", None)).await.unwrap();
            }
        }
        if case.breaker_open {
            sqlx::query("INSERT INTO model_deployment_breaker (deployment_catalog_entity_id, state, consecutive_failures, opened_at, cooldown_until) VALUES ($1, 'open', 3, now(), now() + interval '10 minutes')")
                .bind(deployment).execute(pool).await.unwrap();
        }
        Side { deployment, run_id, repo_id, subject, token }
    }

    /// What is compared: the status, the code, and the body without what depends on the clock or on the row (`request_id`, the retry time itself).
    fn comparable(status: u16, mut body: serde_json::Value) -> (u16, serde_json::Value) {
        if let Some(fields) = body.as_object_mut() {
            fields.remove("request_id");
            if let Some(retry_at) = fields.get_mut("retry_at") {
                *retry_at = serde_json::Value::Bool(!retry_at.is_null());
            }
        }
        (status, body)
    }

    /// model-gateway REQ-MGW-004, "one decision of the server and the gateway": on one database, for the same state and the same request, the
    /// platform server's admit and the gateway's admission answer with the same status, the same code and the same reservation.
    #[tokio::test]
    async fn the_server_and_the_gateway_decide_alike_for_the_same_request_on_the_same_database()
    -> Result<(), Box<dyn std::error::Error>> {
        let repo_root = tempfile::tempdir()?;
        let quota = quota_fixture(repo_root.path(), "127.0.0.1:0".parse()?).await;
        let app = build_app(quota.state.clone());
        let request_body = serde_json::to_vec(&serde_json::json!({"model": "test-model", "messages": [{"role": "user", "content": "x".repeat(800)}], "stream": true}))?;
        let estimate = i64::try_from(model_core::estimated_input_tokens_of_body(&request_body)?)?;

        for case in CASES {
            let (served, gated) = (side(&quota, case, "server").await, side(&quota, case, "gateway").await);
            let entity = quota.state.model_catalog.get(gated.deployment).await?;
            let basic = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", served.token)));
            let attempts = if case.repeated { 2 } else { 1 };
            let (mut from_server, mut from_gateway) = (None, None);
            for _ in 0..attempts {
                let (status, body) = post_json_as(&app, Some(&basic), &format!("/repos/{}/agent-runs/{}/model-requests/admit", served.repo_id.as_uuid(), served.run_id),
                    serde_json::json!({"request_key": "parity:1", "origin": "explore", "estimated_input_tokens": estimate})).await;
                from_server = Some(comparable(status.as_u16(), body));
                let outcome = admit_call(quota.state.model_ledger.as_ref(), &entity, &CallingRun { run_id: gated.run_id, repo_id: gated.repo_id, subject: gated.subject.clone() }, "parity:1", "explore", &request_body).await?;
                from_gateway = Some(comparable(outcome.status(), outcome.body()));
            }
            let (from_server, from_gateway) = (from_server.unwrap(), from_gateway.unwrap());
            assert_eq!(from_server, from_gateway, "{}: the server and the gateway answered differently", case.name);

            let (status, body) = from_server;
            assert_eq!(status, case.status, "{}: {body}", case.name);
            assert_eq!(body.get("code").and_then(|code| code.as_str()), case.code, "{}: {body}", case.name);
            assert_eq!(body.get("retry_at").map(|given| given == &serde_json::Value::Bool(true)).unwrap_or(false), case.retry_time_given, "{}: {body}", case.name);
            assert_eq!(body.get("send_to_model").and_then(|send| send.as_bool()), case.send_to_model, "{}: {body}", case.name);
            if let Some(reserves) = case.reserves_estimate_and_limit {
                let expected = if reserves { estimate + case.max_output_tokens } else { 0 };
                assert_eq!(body["reserved_tokens"], expected, "{}: {body}", case.name);
            }
        }
        Ok(())
    }
