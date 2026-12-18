use super::*;

    fn a_real_proposal(ids: &[String]) -> serde_json::Value {
        let spec = format!("## ADDED Requirements\n\n### Requirement: Модель видна под ответом\n<!-- id: {} -->\nСтраница разговора MUST показывать модель, которой дан ответ.\nИсточник: message:1, file:seed.txt\n\n#### Scenario: Ответ с моделью\n- **WHEN** explorer ответил\n- **THEN** под ответом видна модель\n", ids[0]);
        let tasks = format!("## 1. Реализация\n\n- [ ] 1.1 Показать модель под ответом explorer'а на странице разговора (Sonnet; {}; доказательство: живой прогон показывает модель ответа; ловушка: страница берёт модель из настроек, а не из запуска)\n", ids[0]);
        serde_json::json!({ "slug": "show-model", "title": "Показывать модель ответа", "intent": "# Модель ответа\n\nЧеловек просит видеть модель под ответом.\n", "proposal": "# Почему\nНе видно, какая модель ответила.\n", "design": "# Дизайн\nСобытие ответа несёт модель запуска.\n", "tasks": tasks, "specs": [{ "capability": "model-display", "content": spec }] })
    }

    async fn proposal_merge_requests(fixture: &ProposalFixture) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM merge_request WHERE source_branch LIKE $1").bind(format!("agent/proposal/{}/%", fixture.session_id)).fetch_one(&fixture.pool).await.unwrap()
    }

    async fn seed_run_usage_receipts(fixture: &ProposalFixture) {
        let org_id: Uuid = sqlx::query_scalar("SELECT org_id FROM repository WHERE id = $1")
            .bind(fixture.repo_id.as_uuid()).fetch_one(&fixture.pool).await.unwrap();
        let suffix = Uuid::new_v4().simple().to_string();
        let provider_slug = format!("usage-provider-{suffix}");
        let deployment_slug = format!("usage-model-{suffix}");
        fixture.state.model_catalog.create(org_id, metadata::CatalogKind::Provider, &provider_slug,
            &serde_json::json!({"display_name":"Usage test", "kind":"openai-compatible", "base_url":"http://model.test/v1", "secret_ref":{"store":"platform", "name":"usage-key"}, "external":false, "enabled":true}), "test").await.unwrap();
        let deployment = fixture.state.model_catalog.create(org_id, metadata::CatalogKind::Deployment, &deployment_slug,
            &serde_json::json!({"provider":provider_slug, "model_id":"test-model", "compatibility_profile":"openai-chat-completions-v1", "capabilities":[], "max_concurrency":1, "enabled":true}), "test").await.unwrap();
        sqlx::query("UPDATE agent_run SET deployment_catalog_entity_id = $2 WHERE id = $1")
            .bind(fixture.run_id).bind(deployment.id).execute(&fixture.pool).await.unwrap();

        for (request_key, input, output, credit) in [("proposal-invalid-1", 30_i64, 7_i64, 0.0123), ("proposal-invalid-2", 40, 8, 0.0045)] {
            fixture.state.model_ledger.admit_deployment_usage_request(model_core::NewDeploymentTokenUsageAdmission {
                deployment_catalog_entity_id: deployment.id, repo_id: fixture.repo_id, agent_run_id: fixture.run_id,
                subject: fixture.subject.clone(), request_key: request_key.to_owned(), origin: "propose".to_owned(),
                estimated_input_tokens: input, max_output_tokens: None,
            }, None, None).await.unwrap().expect("the test receipt must have a durable admission");
            fixture.state.model_ledger.record_deployment_usage(model_core::NewDeploymentTokenUsageEvent {
                deployment_catalog_entity_id: deployment.id, repo_id: fixture.repo_id, agent_run_id: fixture.run_id,
                subject: fixture.subject.clone(), request_key: request_key.to_owned(), origin: "propose".to_owned(),
                input_tokens: Some(input), output_tokens: Some(output),
                provider_usage: Some(model_core::provider_usage_receipt(&serde_json::json!({"prompt_tokens":input, "completion_tokens":output, "credit":credit}))),
                request_outcome: "success".to_owned(),
            }).await.unwrap();
        }
    }

    /// The run a proposal request dispatches: it carries the request's own task, claimed by the
    /// agent, as the controller's run would. `request_proposal_input` parks exactly that task.
    async fn with_a_run_carrying_the_proposal_request(fixture: ProposalFixture) -> ProposalFixture {
        let operations = fixture.state.spec.ensure_operations_change(fixture.repo_id).await.unwrap();
        let (task, _link, _) = metadata::conversation::request_proposal(&fixture.pool, fixture.state.agent_tasks.as_ref(), fixture.repo_id, fixture.session_id, "ask-1", &fixture.subject, "Write the proposal", operations.id, None).await.unwrap();
        let sid = mcp_initialize(&fixture.app).await;
        let claimed = mcp_call_tool(&fixture.app, &sid, Some(&fixture.agent_bearer), "claim_task", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "task_id": task.id })).await;
        assert!(claimed["result"]["structuredContent"].is_object(), "{claimed}");
        let made = mcp_call_tool(&fixture.app, &sid, Some(&fixture.agent_bearer), "create_agent_run", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "harness": "propose-test", "agent_task_id": task.id, "repository_change_id": operations.id })).await;
        let run = &made["result"]["structuredContent"];
        let grant = format!("Bearer {}", run["grant_token"].as_str().unwrap_or_else(|| panic!("run must be created: {made}")));
        let run_id = Uuid::parse_str(run["id"].as_str().unwrap()).unwrap();
        ProposalFixture { grant, run_id, ..fixture }
    }

    async fn call_as_run(fixture: &ProposalFixture, tool: &str, arguments: serde_json::Value) -> serde_json::Value {
        let session_id = mcp_initialize(&fixture.app).await;
        mcp_call_tool(&fixture.app, &session_id, Some(&fixture.grant), tool, arguments).await
    }

    async fn new_proposal_run(fixture: &ProposalFixture) -> (Uuid, String) {
        let session_id = mcp_initialize(&fixture.app).await;
        let made = mcp_call_tool(&fixture.app, &session_id, Some(&fixture.agent_bearer), "create_agent_run", serde_json::json!({
            "repo_id": fixture.repo_id.as_uuid(), "harness": "propose-test"
        })).await;
        let run = &made["result"]["structuredContent"];
        assert!(run.is_object(), "a new proposal run must be created: {made}");
        (Uuid::parse_str(run["id"].as_str().unwrap()).unwrap(), format!("Bearer {}", run["grant_token"].as_str().unwrap()))
    }

    async fn call_with_grant(fixture: &ProposalFixture, grant: &str, tool: &str, arguments: serde_json::Value) -> serde_json::Value {
        let session_id = mcp_initialize(&fixture.app).await;
        mcp_call_tool(&fixture.app, &session_id, Some(grant), tool, arguments).await
    }

    async fn read_seed_txt_for_run(fixture: &ProposalFixture, run_id: Uuid, grant: &str) {
        let read = call_with_grant(fixture, grant, "get_file_content", serde_json::json!({
            "repo_id": fixture.repo_id.as_uuid(), "path": "seed.txt", "agent_run_id": run_id
        })).await;
        assert!(read["result"]["structuredContent"].is_object(), "each revision run must read its source: {read}");
    }

    async fn submit_for_run(fixture: &ProposalFixture, run_id: Uuid, grant: &str, event: &str, mut proposal: serde_json::Value) -> serde_json::Value {
        proposal["repo_id"] = serde_json::json!(fixture.repo_id.as_uuid());
        proposal["session_id"] = serde_json::json!(fixture.session_id);
        proposal["agent_run_id"] = serde_json::json!(run_id);
        proposal["client_event_id"] = serde_json::json!(event);
        call_with_grant(fixture, grant, "submit_proposal", proposal).await
    }

    async fn actual_gateway_tools_list(fixture: &ProposalFixture) -> serde_json::Value {
        let session_id = mcp_initialize(&fixture.app).await;
        let response = fixture.app.clone().oneshot(Request::post("/mcp")
            .header("host", "127.0.0.1")
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("mcp-session-id", session_id)
            .body(Body::from(serde_json::json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}).to_string())).unwrap()).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let text = String::from_utf8_lossy(&bytes);
        let line = text.lines().filter_map(|line| line.strip_prefix("data: ")).rfind(|line| !line.is_empty()).unwrap();
        serde_json::from_str(line).unwrap()
    }

    #[tokio::test]
    async fn a_proposal_provider_failure_keeps_its_task_for_one_delayed_retry() {
        let fixture = with_a_run_carrying_the_proposal_request(proposal_fixture(true).await).await;
        let task_id: Uuid = sqlx::query_scalar("SELECT agent_task_id FROM agent_run WHERE id = $1")
            .bind(fixture.run_id).fetch_one(&fixture.pool).await.unwrap();
        let started = call_as_run(&fixture, "transition_agent_run", serde_json::json!({
            "repo_id": fixture.repo_id.as_uuid(), "run_id": fixture.run_id, "status": "running"
        })).await;
        assert_eq!(output(&started)["status"], "running");
        let failed = call_as_run(&fixture, "transition_agent_run", serde_json::json!({
            "repo_id": fixture.repo_id.as_uuid(), "run_id": fixture.run_id, "status": "failed", "outcome": "failed",
            "summary": "provider temporarily unavailable", "failure": {"class": "provider_unavailable", "data": {"status": 503, "retry_after_seconds": 120, "limit_source": "provider_header"}}
        })).await;
        assert_eq!(output(&failed)["status"], "failed");
        let status: String = sqlx::query_scalar("SELECT status FROM agent_task WHERE id = $1")
            .bind(task_id).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!(status, "in_progress", "a temporary provider error must not cancel the proposal request");
        let failed_events: i64 = sqlx::query_scalar("SELECT count(*) FROM conversation_event WHERE session_id = $1 AND payload->>'action' = 'proposal_failed'")
            .bind(fixture.session_id).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!(failed_events, 0, "a waiting attempt is not a permanently failed proposal");

        let intent_id = Uuid::new_v4();
        sqlx::query("INSERT INTO managed_job_intent (id, repo_id, task_id, dedup_key, operation_key, profile_id, profile_version, attempt, run_id, state, selection_explanation) VALUES ($1, $2, $3, $4, $4, 'propose-test', 1, 1, $5, 'job_created', '{}')")
            .bind(intent_id).bind(fixture.repo_id.as_uuid()).bind(task_id).bind(format!("propose-retry-{intent_id}"))
            .bind(fixture.run_id).execute(&fixture.pool).await.unwrap();
        let controller_auth = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(
            format!("git:{}", fixture.agent_bearer.strip_prefix("Bearer ").unwrap()),
        ));
        let reserve = || {
            let app = fixture.app.clone();
            let uri = format!("/repos/{}/managed-job-intents/{intent_id}/retry", fixture.repo_id);
            let bearer = controller_auth.clone();
            let body = serde_json::json!({"expected_run_id": fixture.run_id, "max_attempts": 1, "escalation_depth": 0, "provider_retry_delay_seconds": 30, "max_model_limit_wait_seconds": 3600}).to_string();
            async move {
                let response = app.oneshot(Request::post(uri).header("Authorization", bearer).header("Content-Type", "application/json").body(Body::from(body)).unwrap()).await.unwrap();
                assert_eq!(response.status(), StatusCode::OK);
                let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
                serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
            }
        };
        let first = reserve().await;
        let second = reserve().await;
        assert_eq!(first["decision"], "retry_reserved", "{first}");
        assert_eq!(first["retry"]["id"], second["retry"]["id"], "one parent reserves one child");
        assert_eq!(first["retry"]["profile_attempt"], 1, "provider waiting does not spend an attempt");
        let waiting: bool = sqlx::query_scalar("SELECT not_before > now() FROM managed_job_retry WHERE parent_run_id = $1")
            .bind(fixture.run_id).fetch_one(&fixture.pool).await.unwrap();
        assert!(waiting, "the retry waits instead of making an immediate model request");
    }

    async fn the_run_reads_seed_txt(fixture: &ProposalFixture) {
        let read = call_as_run(fixture, "get_file_content", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "path": "seed.txt" })).await;
        assert!(read["result"]["structuredContent"].is_object(), "{read}");
    }

    async fn run_sources(fixture: &ProposalFixture) -> Vec<(String, String)> {
        sqlx::query_as("SELECT kind, reference FROM agent_run_source WHERE agent_run_id = $1 ORDER BY kind, reference").bind(fixture.run_id).fetch_all(&fixture.pool).await.unwrap()
    }

    #[tokio::test]
    async fn a_requirement_a_run_reads_is_written_down_as_a_source_of_that_run() {
        let fixture = proposal_fixture(true).await;
        let (system_id,): (Uuid,) = sqlx::query_as("SELECT system_id FROM system_repository WHERE repo_id = $1 LIMIT 1").bind(fixture.repo_id.as_uuid()).fetch_one(&fixture.pool).await.unwrap();
        let capability = spec::Capability {
            id: "old".to_string(),
            title: None,
            purpose: None,
            requirements: vec![spec::Requirement { id: spec::RequirementId::Stable("REQ-OLD-004".to_string()), name: "Old rule".to_string(), text: "The platform MUST keep the old rule.".to_string(), scenarios: vec![] }],
            findings: vec![],
        };
        spec::SpecStore::new(fixture.pool.clone()).replace_specs(fixture.repo_id, Some(system_id), spec::SpecScope::System, "sha1", &[capability]).await.unwrap();
        let read = call_as_run(&fixture, "get_requirement", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "requirement_key": "REQ-OLD-004" })).await;
        assert!(read["result"]["structuredContent"].is_object(), "{read}");
        assert_eq!(run_sources(&fixture).await, vec![("requirement".to_string(), "REQ-OLD-004".to_string())]);
    }

    /// REQ-AAP-005: what a run may cite is what the platform saw its read tools return.
    #[tokio::test]
    async fn what_a_runs_read_tools_return_is_written_down_by_the_platform_and_only_for_that_run() {
        let fixture = proposal_fixture(true).await;
        assert_eq!(run_sources(&fixture).await, vec![]);
        let read = call_as_run(&fixture, "get_file_content", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "path": "seed.txt" })).await;
        assert!(read["result"]["structuredContent"].is_object(), "{read}");
        assert_eq!(run_sources(&fixture).await, vec![("file".to_string(), "seed.txt".to_string())]);
        // A path that does not exist returned nothing, so nothing was seen.
        let missing = call_as_run(&fixture, "get_file_content", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "path": "no/such/file.rs" })).await;
        assert!(missing["error"].is_object() || missing["result"]["isError"] == serde_json::json!(true), "{missing}");
        assert_eq!(run_sources(&fixture).await.len(), 1, "a failed read is not a source");
        // The same read with the agent's own unscoped token belongs to no run.
        let session_id = mcp_initialize(&fixture.app).await;
        let unscoped = mcp_call_tool(&fixture.app, &session_id, Some(&fixture.agent_bearer), "get_file_content", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "path": "seed.txt" })).await;
        assert!(unscoped["result"]["structuredContent"].is_object(), "{unscoped}");
        let (total,): (i64,) = sqlx::query_as("SELECT count(*) FROM agent_run_source s JOIN agent_run r ON r.id = s.agent_run_id WHERE r.repo_id = $1").bind(fixture.repo_id.as_uuid()).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!(total, 1, "an unscoped read is nobody's source: only the run's own read is on record for this repository");
    }

    #[tokio::test]
    async fn a_valid_proposal_becomes_one_branch_and_one_draft_merge_request_marked_as_written_by_the_agent() {
        let fixture = proposal_fixture(true).await;
        the_run_reads_seed_txt(&fixture).await;
        let first = output(&submit(&fixture, "proposal-1", a_real_proposal(&fixture.ids)).await);
        assert_eq!(first["outcome"], "created", "{first}");
        let branch = first["branch"].as_str().unwrap().to_owned();
        assert_eq!(branch, format!("agent/proposal/{}/show-model", fixture.session_id));
        assert!(fixture.git_backend.list_refs(fixture.repo_id).await.unwrap().iter().any(|r| r.name == format!("refs/heads/{branch}")));
        assert_eq!(proposal_merge_requests(&fixture).await, 1);
        let (draft,): (bool,) = sqlx::query_as("SELECT is_draft FROM merge_request WHERE id = $1").bind(Uuid::parse_str(first["merge_request_id"].as_str().unwrap()).unwrap()).fetch_one(&fixture.pool).await.unwrap();
        assert!(draft, "the proposal MR is a draft a person must promote");
        let (authored,): (Option<String>,) = sqlx::query_as("SELECT payload->>'authored' FROM conversation_event WHERE session_id = $1 AND client_event_id = 'proposal-1'").bind(fixture.session_id).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!(authored.as_deref(), Some("agent-authored"));

        let again = output(&submit(&fixture, "proposal-1", a_real_proposal(&fixture.ids)).await);
        assert_eq!(again["outcome"], "created");
        assert_eq!(again["merge_request_id"], first["merge_request_id"], "a retry returns the proposal already made");
        assert_eq!(proposal_merge_requests(&fixture).await, 1, "and creates no second one");
    }

    #[tokio::test]
    async fn an_agent_proposal_uses_the_inherited_session_target() {
        let fixture = proposal_fixture(true).await;
        the_run_reads_seed_txt(&fixture).await;
        let repo = fixture.repo_id;
        let bare = fixture.state.storage.repo_dir(repo);
        let bare_path = bare.to_str().unwrap();
        let main = rev_parse(bare_path, "refs/heads/main").await;
        run_git(&["update-ref", "refs/heads/release/2.4", &main], bare_path).await;
        fixture.state.conversations.append_event(metadata::NewConversationEvent {
            session_id: fixture.session_id,
            client_event_id: "inherited-source:v1".into(),
            kind: "provenance".into(),
            actor_subject: fixture.subject.clone(),
            payload: serde_json::json!({
                "action": "inherited_source_pinned",
                "target_ref": "refs/heads/release/2.4",
                "target_sha_at_start": main,
                "source_repo_id": repo.as_uuid(),
                "source_ref": "refs/heads/release/2.4",
                "source_sha": main,
                "source_path": "openspec/changes/original/"
            }),
        }).await.unwrap();
        let submission = output(&submit(&fixture, "proposal-1", a_real_proposal(&fixture.ids)).await);
        assert_eq!(submission["outcome"], "created", "{submission}");
        let mr_id: Uuid = submission["merge_request_id"].as_str().unwrap().parse().unwrap();
        let mr = fixture.state.merge_requests.get(mr_id).await.unwrap();
        assert_eq!(mr.target_branch, "release/2.4");
    }

    /// REQ-AAP-017: a genuine revision (new content, same session+slug, a different
    /// `client_event_id` -- not a retry of the same one) amends the same branch and merge
    /// request instead of failing on "branch already exists" or opening a disconnected second one.
    #[tokio::test]
    async fn a_revised_proposal_amends_the_same_branch_and_merge_request() {
        let fixture = proposal_fixture(true).await;
        the_run_reads_seed_txt(&fixture).await;
        let first = output(&submit(&fixture, "proposal-1", a_real_proposal(&fixture.ids)).await);
        assert_eq!(first["outcome"], "created", "{first}");
        let first_commit = first["commit"].as_str().unwrap().to_owned();

        let mut revised = a_real_proposal(&fixture.ids);
        revised["design"] = serde_json::json!("# Дизайн\nПравка после замечания ревью: событие ответа несёт модель запуска и его провайдера.\n");
        let (run_id, grant) = new_proposal_run(&fixture).await;
        read_seed_txt_for_run(&fixture, run_id, &grant).await;
        let second = output(&submit_for_run(&fixture, run_id, &grant, "proposal-2", revised).await);
        assert_eq!(second["outcome"], "updated", "{second}");
        assert_eq!(second["merge_request_id"], first["merge_request_id"], "the same merge request, not a second one");
        assert_ne!(second["commit"], first["commit"], "a real new commit");
        assert_eq!(proposal_merge_requests(&fixture).await, 1, "still exactly one merge request for this session");

        let branch = first["branch"].as_str().unwrap();
        let tip = fixture.git_backend.list_refs(fixture.repo_id).await.unwrap().into_iter().find(|r| r.name == format!("refs/heads/{branch}")).unwrap().target;
        assert_eq!(tip.to_string(), second["commit"].as_str().unwrap(), "the branch itself moved to the revision");
        let design = fixture.git_backend.read_blob_at_path(fixture.repo_id, tip, "openspec/changes/show-model/design.md").await.unwrap().unwrap();
        assert!(String::from_utf8(design).unwrap().contains("провайдера"), "the revised content is what landed, not the original");

        // The old approval covered the first pair; the revision's different content hashes to a
        // different pair, so the prior approval simply does not cover it (REQ-AAP-006, for free).
        let has_old_approval: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM conversation_version_approval WHERE session_id = $1 AND intent_sha = 'intent-v1' AND spec_sha = 'spec-v1')")
            .bind(fixture.session_id)
            .fetch_one(&fixture.pool)
            .await
            .unwrap();
        assert!(has_old_approval, "the original approval row itself is untouched");
        let (session_intent, session_spec): (Option<String>, Option<String>) = sqlx::query_as("SELECT intent_sha, spec_sha FROM conversation_session WHERE id = $1").bind(fixture.session_id).fetch_one(&fixture.pool).await.unwrap();
        assert_ne!((session_intent.as_deref(), session_spec.as_deref()), (Some("intent-v1"), Some("spec-v1")), "the session now proposes the revised pair, not the originally approved one");

        let _ = first_commit;
    }

    /// REQ-AAP-017: two revisions racing from the same tip -- one moves the branch, the other is
    /// refused (the expected-tip check of the ref update), never silently overwrites it.
    #[tokio::test]
    async fn of_two_concurrent_revisions_one_lands_and_the_other_is_refused() {
        let fixture = proposal_fixture(true).await;
        the_run_reads_seed_txt(&fixture).await;
        let first = output(&submit(&fixture, "proposal-1", a_real_proposal(&fixture.ids)).await);
        let mut left = a_real_proposal(&fixture.ids);
        left["design"] = serde_json::json!("# Дизайн\nПравка слева.\n");
        let mut right = a_real_proposal(&fixture.ids);
        right["design"] = serde_json::json!("# Дизайн\nПравка справа.\n");
        let (left_run, left_grant) = new_proposal_run(&fixture).await;
        let (right_run, right_grant) = new_proposal_run(&fixture).await;
        read_seed_txt_for_run(&fixture, left_run, &left_grant).await;
        read_seed_txt_for_run(&fixture, right_run, &right_grant).await;
        let (a, b) = tokio::join!(
            submit_for_run(&fixture, left_run, &left_grant, "proposal-left", left),
            submit_for_run(&fixture, right_run, &right_grant, "proposal-right", right),
        );
        let landed: Vec<&serde_json::Value> = [&a, &b].into_iter().filter(|answer| answer["result"]["structuredContent"]["outcome"] == "updated").collect();
        let refused: Vec<&serde_json::Value> = [&a, &b].into_iter().filter(|answer| answer["result"]["structuredContent"]["outcome"] != "updated").collect();
        assert_eq!((landed.len(), refused.len()), (1, 1), "exactly one revision lands: {a} / {b}");
        let refusal = error_text(refused[0]);
        assert!(refusal.contains("failed to update branch") || refusal.contains("submission is in progress"), "the loser is serialized or refused by the ref update, never overwritten: {}", refused[0]);
        let branch = first["branch"].as_str().unwrap();
        let tip = fixture.git_backend.list_refs(fixture.repo_id).await.unwrap().into_iter().find(|r| r.name == format!("refs/heads/{branch}")).unwrap().target;
        assert_eq!(tip.to_string(), landed[0]["result"]["structuredContent"]["commit"].as_str().unwrap(), "the branch holds the revision that landed");
        assert_eq!(proposal_merge_requests(&fixture).await, 1);
    }

    /// REQ-AAP-017: once the proposal's own merge request has left `open` (merged or closed),
    /// there is no branch left to amend in place -- a revision attempt must say so plainly, not
    /// create a second, disconnected branch/MR or silently diverge from a merged/closed MR.
    #[tokio::test]
    async fn a_revision_is_refused_once_the_merge_request_is_no_longer_open() {
        let fixture = proposal_fixture(true).await;
        the_run_reads_seed_txt(&fixture).await;
        let first = output(&submit(&fixture, "proposal-1", a_real_proposal(&fixture.ids)).await);
        let mr_id = Uuid::parse_str(first["merge_request_id"].as_str().unwrap()).unwrap();
        sqlx::query("UPDATE merge_request SET status = 'closed', closed_at = now() WHERE id = $1").bind(mr_id).execute(&fixture.pool).await.unwrap();

        let revised = a_real_proposal(&fixture.ids);
        let (run_id, grant) = new_proposal_run(&fixture).await;
        read_seed_txt_for_run(&fixture, run_id, &grant).await;
        let second = submit_for_run(&fixture, run_id, &grant, "proposal-2", revised).await;
        let message = second["error"]["message"].as_str().or_else(|| second["result"]["content"][0]["text"].as_str()).unwrap_or_default();
        assert!(message.contains("not open"), "the refusal must name the real reason (the merge request is no longer open), not a generic branch-exists error: {second}");
        assert_eq!(proposal_merge_requests(&fixture).await, 1, "no second merge request was created either");
    }

    /// The proposal of `fixture` is submitted, `remarks` issues are put on its merge request, a
    /// changes-requested review makes the follow-up task, and a run carrying that task is returned
    /// (with the first submission's output and the comment ids).
    async fn a_run_following_up_a_review(fixture: ProposalFixture, remarks: &[&str]) -> (ProposalFixture, serde_json::Value, Vec<Uuid>) {
        the_run_reads_seed_txt(&fixture).await;
        let first = output(&submit(&fixture, "proposal-1", a_real_proposal(&fixture.ids)).await);
        let mr_id = Uuid::parse_str(first["merge_request_id"].as_str().unwrap()).unwrap();
        let mut comment_ids = Vec::new();
        for body in remarks {
            let comment = fixture.state.commit_comments
                .create_comment(Uuid::new_v4(), fixture.repo_id, metadata::CommentTarget::MergeRequest(mr_id), "reviewer", body, None, None, Some(metadata::CommentCategory::Issue), Some(metadata::CommentSeverity::Major), None, None, None)
                .await.unwrap();
            comment_ids.push(comment.id);
        }
        // The request that produced the first proposal; a follow-up links to the session through it.
        let original = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_task (id, repo_id, title, description, priority, author_subject) VALUES ($1, $2, 'Initial proposal', 'Write the proposal', 'normal', $3)").bind(original).bind(fixture.repo_id.as_uuid()).bind(&fixture.subject).execute(&fixture.pool).await.unwrap();
        sqlx::query("INSERT INTO conversation_proposal_request (session_id, agent_task_id, client_event_id, requested_by, instruction) VALUES ($1, $2, 'initial-proposal', $3, 'Write the proposal')").bind(fixture.session_id).bind(original).bind(&fixture.subject).execute(&fixture.pool).await.unwrap();
        sqlx::query("INSERT INTO mr_review (mr_id, reviewer_subject, state) VALUES ($1, 'reviewer', 'changes_requested')").bind(mr_id).execute(&fixture.pool).await.unwrap();
        let follow_up: Uuid = sqlx::query_scalar("SELECT id FROM agent_task WHERE merge_request_id = $1 AND task_kind = 'review_follow_up'").bind(mr_id).fetch_one(&fixture.pool).await.unwrap();
        let operations = fixture.state.spec.ensure_operations_change(fixture.repo_id).await.unwrap();
        let sid = mcp_initialize(&fixture.app).await;
        let claimed = mcp_call_tool(&fixture.app, &sid, Some(&fixture.agent_bearer), "claim_task", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "task_id": follow_up })).await;
        assert!(claimed["result"]["structuredContent"].is_object(), "{claimed}");
        let made = mcp_call_tool(&fixture.app, &sid, Some(&fixture.agent_bearer), "create_agent_run", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "harness": "propose-test", "agent_task_id": follow_up, "repository_change_id": operations.id })).await;
        let run = &made["result"]["structuredContent"];
        let grant = format!("Bearer {}", run["grant_token"].as_str().unwrap_or_else(|| panic!("run must be created: {made}")));
        let follow_up_fixture = ProposalFixture { grant, run_id: Uuid::parse_str(run["id"].as_str().unwrap()).unwrap(), ..fixture };
        the_run_reads_seed_txt(&follow_up_fixture).await;
        (follow_up_fixture, first, comment_ids)
    }

    fn error_text(answer: &serde_json::Value) -> String {
        answer["error"]["message"].as_str().or_else(|| answer["result"]["content"][0]["text"].as_str()).unwrap_or_default().to_owned()
    }

    /// REQ-AAP-017: a review follow-up revises the proposal its merge request carries. A rename
    /// asked for in the review changes the content, never the slug: a different slug would land as
    /// a second, disconnected branch and merge request (seen on the stand, 2026-10-15).
    #[tokio::test]
    async fn a_review_follow_up_keeps_the_slug_of_the_proposal_it_revises() {
        let (fixture, first, _) = a_run_following_up_a_review(proposal_fixture(true).await, &[]).await;

        let mut renamed = a_real_proposal(&fixture.ids);
        renamed["slug"] = serde_json::json!("renamed-model");
        let refused = submit(&fixture, "proposal-2", renamed).await;
        let message = error_text(&refused);
        assert!(message.contains("slug is fixed") && message.contains("show-model"), "the refusal must name the slug to keep: {refused}");
        assert_eq!(proposal_merge_requests(&fixture).await, 1, "no second branch or merge request");

        let mut revised = a_real_proposal(&fixture.ids);
        revised["design"] = serde_json::json!("# Дизайн\nПравка по замечанию ревью.\n");
        let second = output(&submit(&fixture, "proposal-3", revised).await);
        assert_eq!(second["outcome"], "updated", "{second}");
        assert_eq!(second["merge_request_id"], first["merge_request_id"]);
    }

    /// The revision answers every open review issue: the platform posts each reply under its issue
    /// and marks the issue addressed with the revision commit; an issue left unanswered sends the
    /// proposal back for repair and changes nothing.
    #[tokio::test]
    async fn a_review_follow_up_answers_each_open_issue_and_marks_it_addressed() {
        let (fixture, _first, comments) = a_run_following_up_a_review(proposal_fixture(true).await, &["Объясни, откуда берётся модель.", "Переименуй change."]).await;
        let context = output(&call_as_run(&fixture, "get_proposal_context", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "agent_run_id": fixture.run_id })).await);
        assert_eq!(context["proposal_slug"], "show-model");
        let listed: Vec<String> = context["open_review_remarks"].as_array().unwrap().iter().map(|r| r["comment_id"].as_str().unwrap().to_owned()).collect();
        assert_eq!(listed.len(), 2, "{context}");
        assert!(comments.iter().all(|id| listed.contains(&id.to_string())));

        let mut partial = a_real_proposal(&fixture.ids);
        partial["design"] = serde_json::json!("# Дизайн\nПравка по замечанию ревью.\n");
        partial["review_replies"] = serde_json::json!([{ "comment_id": comments[0], "reply": "Модель берётся из события ответа." }]);
        let repair = output(&submit(&fixture, "proposal-2", partial.clone()).await);
        assert_eq!(repair["outcome"], "repair", "{repair}");
        assert!(repair["problems"].as_array().unwrap().iter().any(|p| p["code"] == "review_remark_unanswered" && p["subject"] == comments[1].to_string()), "{repair}");
        let state_of = |id: Uuid| { let pool = fixture.pool.clone(); async move { sqlx::query_scalar::<_, String>("SELECT review_state FROM commit_comment WHERE id = $1").bind(id).fetch_one(&pool).await.unwrap() } };
        assert_eq!(state_of(comments[0]).await, "open", "nothing is answered until the whole set is");

        partial["review_replies"] = serde_json::json!([
            { "comment_id": comments[0], "reply": "Модель берётся из события ответа." },
            { "comment_id": comments[1], "reply": "Имя change остаётся прежним, правится содержимое." },
        ]);
        let done = output(&submit(&fixture, "proposal-3", partial).await);
        assert_eq!(done["outcome"], "updated", "{done}");
        for id in &comments {
            assert_eq!(state_of(*id).await, "addressed");
        }
        let replies: Vec<(Option<Uuid>, String)> = sqlx::query_as("SELECT parent_id, body FROM commit_comment WHERE parent_id = ANY($1) ORDER BY body").bind(&comments).fetch_all(&fixture.pool).await.unwrap();
        assert_eq!(replies.len(), 2, "one reply under each issue: {replies:?}");
        // The revision is what the follow-up task asked for: it is closed, or the next review of the
        // same merge request finds an active follow-up and creates none.
        let (task_status,): (String,) = sqlx::query_as("SELECT task.status FROM agent_run run JOIN agent_task task ON task.id = run.agent_task_id WHERE run.id = $1").bind(fixture.run_id).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!(task_status, "done", "a landed revision closes its review follow-up task");
    }

    /// Replaying the same review reply after the gateway response is lost returns the original
    /// comment and keeps the follow-up aggregate singular.
    #[tokio::test]
    async fn a_review_follow_up_reply_is_idempotent_after_a_lost_gateway_response() {
        let (fixture, first, comments) = a_run_following_up_a_review(proposal_fixture(true).await, &["One focused correction."]).await;
        let scoped = auth::pat::create_agent_scoped_for_run(
            &fixture.pool,
            &fixture.subject,
            "review follow-up test grant",
            None,
            auth::pat::AgentScope {
                repo_ids: Some(vec![fixture.repo_id]),
                path_globs: None,
                tool_allowlist: Some(vec!["post_comment".into(), "transition_review_task".into()]),
                agent_run_id: Some(fixture.run_id),
                mcp_connections: None,
            },
            fixture.run_id,
        ).await.unwrap();
        let fixture = ProposalFixture { grant: format!("Bearer {}", scoped.token), ..fixture };
        let mr_id = Uuid::parse_str(first["merge_request_id"].as_str().unwrap()).unwrap();
        let issue_id = comments[0];
        let arguments = serde_json::json!({
            "repo_id": fixture.repo_id.as_uuid(),
            "mr_id": mr_id,
            "parent_id": issue_id,
            "body": "The correction is included in this revision."
        });

        let failed_tool = call_as_run(
            &fixture,
            "post_comment",
            serde_json::json!({
                "repo_id": fixture.repo_id.as_uuid(),
                "mr_id": mr_id,
                "parent_id": Uuid::new_v4(),
                "body": "The correction is included in this revision."
            }),
        )
        .await;
        assert!(!failed_tool["error"].is_null() || failed_tool["result"]["isError"] == true, "the gateway reports the invalid MR target: {failed_tool}");

        // The first gateway response is intentionally discarded, as if its transport were lost.
        let first_attempt = call_as_run(&fixture, "post_comment", arguments.clone()).await;
        assert!(first_attempt["result"]["structuredContent"].is_object(), "first gateway call creates the reply before the response is lost: {first_attempt}");
        let first_reply_id = first_attempt["result"]["structuredContent"]["id"].as_str().unwrap();
        let retry = call_as_run(&fixture, "post_comment", arguments).await;
        assert!(retry["result"]["structuredContent"].is_object(), "the retry returns the saved reply: {retry}");
        assert_eq!(retry["result"]["structuredContent"]["id"], first_reply_id, "retry must return the original reply id");

        let reply_id = retry["result"]["structuredContent"]["id"].as_str().unwrap();
        let stored: Vec<(Uuid, String, Option<Uuid>)> = sqlx::query_as(
            "SELECT id, body, parent_id FROM commit_comment WHERE id = $1 OR root_id = $1 ORDER BY created_at, id",
        ).bind(issue_id).fetch_all(&fixture.pool).await.unwrap();
        assert_eq!(stored.len(), 2, "the issue and exactly one reply remain in one thread: {stored:?}");
        assert_eq!(stored[1].0.to_string(), reply_id);
        assert_eq!(stored[1].1, "The correction is included in this revision.");
        assert_eq!(stored[1].2, Some(issue_id));
        let transition = serde_json::json!({
            "repo_id": fixture.repo_id.as_uuid(),
            "comment_id": issue_id,
            "state": "addressed"
        });
        let _lost_transition_response = call_as_run(&fixture, "transition_review_task", transition.clone()).await;
        let retried_transition = call_as_run(&fixture, "transition_review_task", transition).await;
        assert_eq!(retried_transition["result"]["structuredContent"]["review_state"], "addressed", "the retry observes the existing transition: {retried_transition}");
        let history_count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM commit_comment_review_history WHERE comment_id = $1 AND to_state = 'addressed'",
        ).bind(issue_id).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!(history_count, 1, "a lost transition response does not add another history event");
        let active: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM agent_task WHERE merge_request_id = $1 AND task_kind = 'review_follow_up' AND status IN ('open', 'in_progress', 'blocked')",
        ).bind(mr_id).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!(active, 1, "retry keeps one active follow-up aggregate");
    }

    #[tokio::test]
    async fn review_replies_are_refused_for_an_unknown_issue_and_for_a_run_that_follows_no_review() {
        let (fixture, _first, comments) = a_run_following_up_a_review(proposal_fixture(true).await, &["Одно замечание."]).await;
        let mut bogus = a_real_proposal(&fixture.ids);
        bogus["review_replies"] = serde_json::json!([{ "comment_id": comments[0], "reply": "ok" }, { "comment_id": Uuid::new_v4(), "reply": "ghost" }]);
        let refused = submit(&fixture, "proposal-2", bogus).await;
        assert!(error_text(&refused).contains("not an open issue"), "{refused}");

        let plain = proposal_fixture(true).await;
        the_run_reads_seed_txt(&plain).await;
        let mut with_replies = a_real_proposal(&plain.ids);
        with_replies["review_replies"] = serde_json::json!([{ "comment_id": Uuid::new_v4(), "reply": "ok" }]);
        let refused = submit(&plain, "proposal-1", with_replies).await;
        assert!(error_text(&refused).contains("only for a run that revises"), "{refused}");
    }

    #[tokio::test]
    async fn an_invalid_proposal_is_returned_once_for_repair_and_the_repaired_one_becomes_the_merge_request() {
        let fixture = proposal_fixture(true).await;
        the_run_reads_seed_txt(&fixture).await;
        let mut bad = a_real_proposal(&fixture.ids);
        bad["specs"][0]["content"] = serde_json::json!(bad["specs"][0]["content"].as_str().unwrap().replace(&fixture.ids[0], "REQ-TST-777"));
        bad["tasks"] = serde_json::json!(bad["tasks"].as_str().unwrap().replace(&fixture.ids[0], "REQ-TST-777"));
        let first = output(&submit(&fixture, "attempt-1", bad).await);
        assert_eq!(first["outcome"], "repair", "{first}");
        assert!(first["problems"].as_array().unwrap().iter().any(|p| p["code"] == "requirement_id_not_issued" && p["subject"] == "REQ-TST-777"), "{first}");
        assert_eq!(proposal_merge_requests(&fixture).await, 0, "nothing is offered to a person yet");

        let second = output(&submit(&fixture, "attempt-2", a_real_proposal(&fixture.ids)).await);
        assert_eq!(second["outcome"], "created", "{second}");
        assert_eq!(proposal_merge_requests(&fixture).await, 1);
    }

    #[tokio::test]
    async fn proposal_repair_applies_a_bounded_patch_to_the_durable_candidate_and_retries_idempotently() {
        let fixture = proposal_fixture(true).await;
        // Five contending requests fill the test pool; a lock waiter must release its slot.
        the_run_reads_seed_txt(&fixture).await;
        let mut candidate = a_real_proposal(&fixture.ids);
        candidate["tasks"] = serde_json::json!(candidate["tasks"].as_str().unwrap().replace(&fixture.ids[0], "REQ-TST-777"));
        let first = output(&submit(&fixture, "proposal-repair-first", candidate.clone()).await);
        assert_eq!(first["outcome"], "repair", "{first}");
        let candidate_hash = first["candidate_hash"].as_str().expect("repair response pins the candidate").to_owned();
        assert!(first["problems"].as_array().unwrap().iter().any(|problem| problem["code"] == "task_unknown_requirement_ref"), "{first}");
        let stale = call_as_run(&fixture, "submit_proposal", serde_json::json!({
            "repo_id": fixture.repo_id.as_uuid(), "session_id": fixture.session_id, "agent_run_id": fixture.run_id,
            "client_event_id": "proposal-repair-stale",
            "repair": { "expected_candidate_hash": "stale-candidate-hash", "patches": [] }
        })).await;
        assert!(stale["error"].is_object() || stale["result"]["isError"] == serde_json::json!(true), "a stale hash is rejected without consuming the repair attempt: {stale}");

        let repair = serde_json::json!({
            "repo_id": fixture.repo_id.as_uuid(),
            "session_id": fixture.session_id,
            "agent_run_id": fixture.run_id,
            "client_event_id": "proposal-repair-second",
            "repair": {
                "expected_candidate_hash": candidate_hash,
                "patches": [{
                    "path": "tasks",
                    "expected_text": "REQ-TST-777",
                    "replacement_text": fixture.ids[0],
                }]
            }
        });
        let responses = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            let (first, second, third, fourth, fifth) = tokio::join!(
                call_as_run(&fixture, "submit_proposal", repair.clone()),
                call_as_run(&fixture, "submit_proposal", repair.clone()),
                call_as_run(&fixture, "submit_proposal", repair.clone()),
                call_as_run(&fixture, "submit_proposal", repair.clone()),
                call_as_run(&fixture, "submit_proposal", repair.clone()),
            );
            [first, second, third, fourth, fifth]
        }).await.expect("same-session contention must finish without pool starvation");
        let created = |response: &serde_json::Value| response["result"]["structuredContent"]["outcome"] == "created";
        let publication = responses.iter().find(|response| created(response)).expect("one same-key repair must publish");
        let first_publication = output(publication);
        for response in &responses {
            if response["error"].is_object() || response["result"]["isError"] == serde_json::json!(true) {
                assert!(error_text(response).contains("another proposal submission is in progress"), "contenders receive only the retryable busy error: {response}");
            } else {
                assert_eq!(output(response)["commit"], first_publication["commit"], "same-key calls resolve to the same publication");
            }
        }
        let second = first_publication;
        assert_eq!(second["outcome"], "created", "{second}");
        assert_eq!(proposal_merge_requests(&fixture).await, 1, "repair uses the one publication for this slug");
        let branch = second["branch"].as_str().unwrap();
        let tip = fixture.git_backend.list_refs(fixture.repo_id).await.unwrap().into_iter().find(|reference| reference.name == format!("refs/heads/{branch}")).unwrap().target;
        let design = fixture.git_backend.read_blob_at_path(fixture.repo_id, tip, "openspec/changes/show-model/design.md").await.unwrap().unwrap();
        assert_eq!(String::from_utf8(design).unwrap(), candidate["design"].as_str().unwrap(), "a tasks patch preserves an unrelated candidate file");

        let retry = output(&call_as_run(&fixture, "submit_proposal", repair.clone()).await);
        assert_eq!(retry["commit"], second["commit"], "a lost response retry returns the same publication");
        assert_eq!(retry["merge_request_id"], second["merge_request_id"]);
        assert_eq!(proposal_merge_requests(&fixture).await, 1);

        let after_publication = call_as_run(&fixture, "submit_proposal", serde_json::json!({
            "repo_id": fixture.repo_id.as_uuid(), "session_id": fixture.session_id, "agent_run_id": fixture.run_id,
            "client_event_id": "proposal-repair-after-publication",
            "repair": { "expected_candidate_hash": candidate_hash, "patches": [] }
        })).await;
        assert!(after_publication["error"].is_object() || after_publication["result"]["isError"] == serde_json::json!(true), "a published candidate is consumed: {after_publication}");
        assert_eq!(proposal_merge_requests(&fixture).await, 1, "a fresh repair identity cannot revise or duplicate a published proposal");

        let session_id = mcp_initialize(&fixture.app).await;
        let other_run = mcp_call_tool(&fixture.app, &session_id, Some(&fixture.agent_bearer), "create_agent_run", serde_json::json!({
            "repo_id": fixture.repo_id.as_uuid(), "harness": "propose-test"
        })).await;
        let other_run = &other_run["result"]["structuredContent"];
        let other_run_id = other_run["id"].as_str().unwrap();
        let other_grant = format!("Bearer {}", other_run["grant_token"].as_str().unwrap());
        let mut cross_run_replay = repair.clone();
        cross_run_replay["agent_run_id"] = serde_json::json!(other_run_id);
        let cross_run_replay = mcp_call_tool(&fixture.app, &session_id, Some(&other_grant), "submit_proposal", cross_run_replay).await;
        assert!(cross_run_replay["error"].is_object() || cross_run_replay["result"]["isError"] == serde_json::json!(true), "another run cannot adopt an existing idempotency key: {cross_run_replay}");
        assert_eq!(proposal_merge_requests(&fixture).await, 1);
    }

    #[tokio::test]
    async fn proposal_repair_schema_is_present_on_the_actual_gateway_tools_list() {
        let fixture = proposal_fixture(true).await;
        let listed = actual_gateway_tools_list(&fixture).await;
        let tool = listed["result"]["tools"].as_array().unwrap().iter().find(|tool| tool["name"] == "submit_proposal").unwrap();
        let schema = &tool["inputSchema"];
        let repair_schema = &schema["properties"]["repair"];
        let repair_ref = repair_schema["$ref"].as_str().or_else(|| repair_schema["anyOf"][0]["$ref"].as_str()).expect("the actual gateway lists the repair input").rsplit('/').next().unwrap();
        let repair = &schema["$defs"][repair_ref];
        assert!(repair["properties"]["expected_candidate_hash"].is_object() && repair["properties"]["patches"].is_object(), "the actual schema describes compare-and-swap patches: {repair}");
        let required = schema["required"].as_array().unwrap();
        for full_candidate_field in ["slug", "title", "intent", "proposal", "design", "tasks", "specs"] {
            assert!(!required.iter().any(|value| value == full_candidate_field), "repair does not require resending {full_candidate_field}: {required:?}");
        }
    }

    #[tokio::test]
    async fn proposal_repair_requires_reading_missing_sources_and_reports_unknown_pins() {
        let fixture = proposal_fixture(true).await;
        let first = output(&submit(&fixture, "proposal-repair-unread", a_real_proposal(&fixture.ids)).await);
        assert_eq!(first["outcome"], "repair", "{first}");
        assert!(first["missing_sources"].as_array().is_some_and(|sources| sources.iter().any(|source|
            source["kind"] == "file" && source["reference"] == "seed.txt" && source["source_sha"].is_null() && source["range"].is_null()
        )), "legacy source ledger has no immutable pin or range: {first}");

        let candidate_hash = first["candidate_hash"].as_str().expect("repair response pins the candidate");
        let still_unread = output(&call_as_run(&fixture, "submit_proposal", serde_json::json!({
            "repo_id": fixture.repo_id.as_uuid(), "session_id": fixture.session_id, "agent_run_id": fixture.run_id,
            "client_event_id": "proposal-repair-still-unread",
            "repair": { "expected_candidate_hash": candidate_hash, "patches": [] }
        })).await);
        assert_eq!(still_unread["outcome"], "proposal_invalid", "a patch cannot bypass the source ledger: {still_unread}");
        assert!(still_unread["problems"].as_array().unwrap().iter().any(|problem| problem["code"] == "source_not_seen"));
        assert_eq!(proposal_merge_requests(&fixture).await, 0);
    }

    #[tokio::test]
    async fn a_second_invalid_proposal_ends_the_run_as_proposal_invalid_with_no_merge_request_and_no_template() {
        let fixture = proposal_fixture(true).await;
        seed_run_usage_receipts(&fixture).await;
        let mut template = a_real_proposal(&fixture.ids);
        template["tasks"] = serde_json::json!("## 1. Работа\n\n- [ ] Реализовать вертикальный срез GOAL-001\n");
        let first = output(&submit(&fixture, "attempt-1", template.clone()).await);
        assert_eq!(first["outcome"], "repair", "{first}");
        let second = output(&submit(&fixture, "attempt-2", template.clone()).await);
        assert_eq!(second["outcome"], "proposal_invalid", "{second}");
        assert_eq!(proposal_merge_requests(&fixture).await, 0, "no proposal exists");
        assert!(!fixture.git_backend.list_refs(fixture.repo_id).await.unwrap().iter().any(|r| r.name.contains("agent/proposal/")), "and no branch");
        let (status, outcome): (String, Option<String>) = sqlx::query_as("SELECT status, outcome FROM agent_run WHERE id = $1").bind(fixture.run_id).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!((status.as_str(), outcome.as_deref()), ("failed", Some("proposal_invalid")));
        let (input_tokens, output_tokens, usage_source): (Option<i64>, Option<i64>, Option<String>) = sqlx::query_as("SELECT input_tokens, output_tokens, usage_source FROM agent_run WHERE id = $1").bind(fixture.run_id).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!((input_tokens, output_tokens, usage_source.as_deref()), (Some(70), Some(15), Some("model_usage_receipts")), "a platform-ended run aggregates its durable requests once");
        let read = call_with_grant(&fixture, &fixture.agent_bearer, "get_agent_run", serde_json::json!({"repo_id":fixture.repo_id.as_uuid(), "run_id":fixture.run_id})).await;
        let run_output = output(&read);
        let receipts = run_output["usage_receipts"].as_array().expect("get_agent_run exposes its request receipts");
        assert_eq!(receipts.len(), 2, "one receipt per idempotency key");
        assert_eq!(receipts[0]["provider_usage"]["cost"]["provider_reported"]["unit"], "credit");
        let (invalid_events,): (i64,) = sqlx::query_as("SELECT count(*) FROM conversation_event WHERE session_id = $1 AND payload->>'action' = 'proposal_invalid'").bind(fixture.session_id).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!(invalid_events, 1, "the reason is in the conversation");
        let third = submit(&fixture, "attempt-3", a_real_proposal(&fixture.ids)).await;
        assert!(third["error"].is_object() || third["result"]["isError"] == serde_json::json!(true), "a run that ended writes no more: {third}");
        assert_eq!(proposal_merge_requests(&fixture).await, 0);
    }

    /// REQ-AAP-005 and the trap of task 2.3: the file exists in the repository, but this run
    /// never opened it, so it is not a source.
    #[tokio::test]
    async fn a_source_the_run_never_saw_or_a_message_that_does_not_exist_is_sent_back_for_repair() {
        let fixture = proposal_fixture(true).await;
        let unread = output(&submit(&fixture, "attempt-1", a_real_proposal(&fixture.ids)).await);
        assert_eq!(unread["outcome"], "repair", "{unread}");
        assert!(unread["problems"].as_array().unwrap().iter().any(|p| p["code"] == "source_not_seen" && p["detail"].as_str().unwrap().contains("seed.txt")), "{unread}");
        assert_eq!(proposal_merge_requests(&fixture).await, 0);

        the_run_reads_seed_txt(&fixture).await;
        let mut invented = a_real_proposal(&fixture.ids);
        invented["specs"][0]["content"] = serde_json::json!(invented["specs"][0]["content"].as_str().unwrap().replace("message:1", "message:99"));
        let wrong_message = output(&submit(&fixture, "attempt-2", invented).await);
        assert!(wrong_message["problems"].as_array().unwrap().iter().any(|p| p["code"] == "source_unknown_message"), "{wrong_message}");
        assert_eq!(wrong_message["outcome"], "proposal_invalid", "the second failed check ends the run: {wrong_message}");
    }

    #[tokio::test]
    async fn a_requirement_that_cites_nothing_is_sent_back_and_the_cited_proposal_then_becomes_the_merge_request() {
        let fixture = proposal_fixture(true).await;
        the_run_reads_seed_txt(&fixture).await;
        let mut bare = a_real_proposal(&fixture.ids);
        bare["specs"][0]["content"] = serde_json::json!(bare["specs"][0]["content"].as_str().unwrap().replace("Источник: message:1, file:seed.txt\n", ""));
        let first = output(&submit(&fixture, "attempt-1", bare).await);
        assert_eq!(first["outcome"], "repair", "{first}");
        assert!(first["problems"].as_array().unwrap().iter().any(|p| p["code"] == "requirement_without_source"), "{first}");
        let second = output(&submit(&fixture, "attempt-2", a_real_proposal(&fixture.ids)).await);
        assert_eq!(second["outcome"], "created", "{second}");
    }

    /// REQ-AAP-005: when the conversation does not say enough, the agent asks; it does not
    /// invent scope, and no merge request exists until a person has answered.
    #[tokio::test]
    async fn an_agent_that_lacks_what_it_needs_asks_in_the_conversation_and_writes_no_proposal() -> Result<(), Box<dyn std::error::Error>> {
        let fixture = with_a_run_carrying_the_proposal_request(proposal_fixture(true).await).await;
        let asked = call_as_run(&fixture, "request_proposal_input", serde_json::json!({
            "repo_id": fixture.repo_id.as_uuid(), "session_id": fixture.session_id, "agent_run_id": fixture.run_id, "client_event_id": "input-1",
            "questions": ["Для каких ответов нужно показывать модель: только новых или и сохранённых?", "Где показывать: под ответом или в шапке?"],
        })).await;
        let asked = output(&asked);
        assert_eq!(asked["run_outcome"], "needs_input", "{asked}");
        let (questions,): (serde_json::Value,) = sqlx::query_as("SELECT payload->'questions' FROM conversation_event WHERE session_id = $1 AND client_event_id = 'input-1' AND kind = 'request'").bind(fixture.session_id).fetch_one(&fixture.pool).await?;
        let questions = questions.as_array().ok_or_else(|| std::io::Error::other("request questions must be a JSON array"))?;
        assert_eq!(questions.len(), 2, "the questions are in the conversation, typed as a request");
        let (status, outcome): (String, Option<String>) = sqlx::query_as("SELECT status, outcome FROM agent_run WHERE id = $1").bind(fixture.run_id).fetch_one(&fixture.pool).await?;
        assert_eq!((status.as_str(), outcome.as_deref()), ("completed", Some("needs_input")));
        let (task_status, claimed_by): (String, Option<String>) = sqlx::query_as(
            "SELECT task.status, task.claimed_by FROM agent_task task JOIN agent_run run ON run.agent_task_id = task.id WHERE run.id = $1",
        ).bind(fixture.run_id).fetch_one(&fixture.pool).await?;
        assert_eq!((task_status.as_str(), claimed_by.as_deref()), ("blocked", None), "a request for human input must release the task claim");
        assert_eq!(proposal_merge_requests(&fixture).await, 0);

        // A retry returns the request already made, and the run that asked writes no proposal.
        let again = call_as_run(&fixture, "request_proposal_input", serde_json::json!({
            "repo_id": fixture.repo_id.as_uuid(), "session_id": fixture.session_id, "agent_run_id": fixture.run_id, "client_event_id": "input-1", "questions": ["x"],
        })).await;
        assert_eq!(output(&again)["event_id"], asked["event_id"]);
        the_run_reads_seed_txt(&fixture).await;
        let refused = submit(&fixture, "proposal-1", a_real_proposal(&fixture.ids)).await;
        assert!(refused["error"].is_object() || refused["result"]["isError"] == serde_json::json!(true), "{refused}");
        assert_eq!(proposal_merge_requests(&fixture).await, 0);
        Ok(())
    }

    #[tokio::test]
    async fn a_request_for_input_needs_real_questions() {
        let fixture = proposal_fixture(true).await;
        for questions in [serde_json::json!([]), serde_json::json!(["  "]), serde_json::json!(["a", "b", "c", "d", "e", "f"])] {
            let refused = call_as_run(&fixture, "request_proposal_input", serde_json::json!({
                "repo_id": fixture.repo_id.as_uuid(), "session_id": fixture.session_id, "agent_run_id": fixture.run_id, "client_event_id": "input-x", "questions": questions,
            })).await;
            assert!(refused["error"].is_object() || refused["result"]["isError"] == serde_json::json!(true), "{questions}: {refused}");
        }
        let (status,): (String,) = sqlx::query_as("SELECT status FROM agent_run WHERE id = $1").bind(fixture.run_id).fetch_one(&fixture.pool).await.unwrap();
        assert_ne!(status, "completed", "a refused request does not end the run");
    }

    /// REQ-CAA-001: a human must approve the exact current intent/spec pair before proposal work is queued.
    #[tokio::test]
    async fn asking_for_a_proposal_requires_exact_approval_and_creates_one_linked_task() {
        let unapproved = proposal_fixture(false).await;
        let operations = unapproved.state.spec.ensure_operations_change(unapproved.repo_id).await.unwrap();
        let refused = metadata::conversation::request_proposal(&unapproved.pool, unapproved.state.agent_tasks.as_ref(), unapproved.repo_id, unapproved.session_id, "ask-1", &unapproved.subject, "Write the proposal", operations.id, None).await;
        assert!(matches!(refused, Err(common::Error::Conflict(_))), "an unapproved conversation cannot launch proposal work");

        let (requests,): (i64,) = sqlx::query_as("SELECT count(*) FROM conversation_proposal_request WHERE session_id = $1").bind(unapproved.session_id).fetch_one(&unapproved.pool).await.unwrap();
        let (tasks,): (i64,) = sqlx::query_as("SELECT count(*) FROM agent_task WHERE repo_id = $1 AND title = 'Propose: Write the proposal'").bind(unapproved.repo_id.as_uuid()).fetch_one(&unapproved.pool).await.unwrap();
        assert_eq!((requests, tasks), (0, 0), "a refused request must not leave a durable or dispatchable task");

        let fixture = proposal_fixture(true).await;
        let operations = fixture.state.spec.ensure_operations_change(fixture.repo_id).await.unwrap();
        let ask = |instruction: &'static str| {
            let f = &fixture;
            let operations = operations.id;
            async move { metadata::conversation::request_proposal(&f.pool, f.state.agent_tasks.as_ref(), f.repo_id, f.session_id, "ask-1", &f.subject, instruction, operations, None).await }
        };
        let (task, link, created) = ask("Write the proposal").await.unwrap();
        assert!(created);
        assert_eq!(task.skill_tags, vec!["propose".to_string()], "the controller dispatches on this tag");
        assert_eq!((link.session_id, link.agent_task_id), (fixture.session_id, task.id));
        let dispatches = || async { sqlx::query_scalar::<_, i64>("SELECT count(*) FROM outbox WHERE topic = 'task-status-changed' AND event_key = $1").bind(task.id.to_string()).fetch_one(&fixture.pool).await.unwrap() };
        assert_eq!(dispatches().await, 1, "the controller is told once");

        let (again, _, created_again) = ask("Write the proposal").await.unwrap();
        assert_eq!((again.id, created_again), (task.id, false), "a retry finds the same task");
        assert_eq!(dispatches().await, 1, "and tells nobody again");
        assert!(matches!(ask("Something else entirely").await, Err(common::Error::Conflict(_))), "the same key for another instruction is refused");

        let found = metadata::conversation::proposal_request_for_task(&fixture.pool, task.id).await.unwrap().expect("the task carries the request");
        assert_eq!(found.session_id, fixture.session_id);
        assert!(metadata::conversation::proposal_request_for_task(&fixture.pool, Uuid::new_v4()).await.unwrap().is_none());
    }

    /// REQ-AAP-001/010: the agent has its own identity, not the person's. What lets its run write
    /// into a conversation it does not own is the request the person made: the run's own task
    /// carries it. A run whose task carries no such request is refused.
    #[tokio::test]
    async fn a_run_writes_into_a_conversation_it_does_not_own_only_through_the_request_its_task_carries() {
        let fixture = proposal_fixture(true).await;
        let owner = "human-owner";
        let session = fixture.state.conversations.create_session(metadata::NewConversationSession { repo_id: fixture.repo_id, subject: owner.to_string(), title: None, mode: metadata::ConversationMode::Intent, intent_sha: Some("intent-v1".to_string()), spec_sha: Some("spec-v1".to_string()) }).await.unwrap();
        fixture.state.conversations.append_event(metadata::NewConversationEvent { session_id: session.id, client_event_id: "message-1".to_string(), kind: "message".to_string(), actor_subject: owner.to_string(), payload: serde_json::json!({ "text": "Show the model" }) }).await.unwrap();
        fixture.state.conversations.approve_version(session.id, "intent-v1", "spec-v1", "intent-v1", "spec-v1", "human-reviewer", "human", "approval-o", None, &serde_json::json!({}), &[]).await.unwrap();
        let operations = fixture.state.spec.ensure_operations_change(fixture.repo_id).await.unwrap();

        // The agent's run for an unrelated task may not write into the person's conversation.
        let mut proposal = a_real_proposal(&fixture.ids);
        proposal["repo_id"] = serde_json::json!(fixture.repo_id.as_uuid());
        proposal["session_id"] = serde_json::json!(session.id);
        proposal["agent_run_id"] = serde_json::json!(fixture.run_id);
        proposal["client_event_id"] = serde_json::json!("stranger");
        let stranger = call_as_run(&fixture, "submit_proposal", proposal.clone()).await;
        assert!(stranger["error"].is_object() || stranger["result"]["isError"] == serde_json::json!(true), "{stranger}");
        assert!(stranger.to_string().contains("not found"), "another person's private conversation is not told to exist: {stranger}");

        // The person asks; the platform makes one task and links it.
        let (task, _link, created) = metadata::conversation::request_proposal(&fixture.pool, fixture.state.agent_tasks.as_ref(), fixture.repo_id, session.id, "ask-1", owner, "Write the proposal", operations.id, None).await.unwrap();
        assert!(created);
        let sid = mcp_initialize(&fixture.app).await;
        let created_run = mcp_call_tool(&fixture.app, &sid, Some(&fixture.agent_bearer), "create_agent_run", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "harness": "propose-test", "agent_task_id": task.id, "repository_change_id": operations.id })).await;
        let run = created_run["result"]["structuredContent"].clone();
        let linked_grant = format!("Bearer {}", run["grant_token"].as_str().unwrap_or_else(|| panic!("the linked run must be created: {created_run}")));
        let linked_run_id = run["id"].as_str().unwrap().to_owned();
        let call = |tool: &'static str, arguments: serde_json::Value| {
            let app = fixture.app.clone();
            let grant = linked_grant.clone();
            async move {
                let sid = mcp_initialize(&app).await;
                mcp_call_tool(&app, &sid, Some(&grant), tool, arguments).await
            }
        };
        // Now that a request and its run exist, the unrelated run is still a stranger.
        proposal["client_event_id"] = serde_json::json!("stranger-again");
        let stranger_again = call_as_run(&fixture, "submit_proposal", proposal.clone()).await;
        assert!(stranger_again["error"].is_object() || stranger_again["result"]["isError"] == serde_json::json!(true), "{stranger_again}");
        assert!(stranger_again.to_string().contains("not found"), "{stranger_again}");
        let read = call("get_file_content", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "path": "seed.txt" })).await;
        assert!(read["result"]["structuredContent"].is_object(), "{read}");
        proposal["agent_run_id"] = serde_json::json!(linked_run_id);
        proposal["client_event_id"] = serde_json::json!("proposal-1");
        proposal["repository_change_id"] = serde_json::json!(operations.id);
        proposal["agent_task_id"] = serde_json::json!(task.id);
        let written = output(&call("submit_proposal", proposal).await);
        assert_eq!(written["outcome"], "created", "the run carrying the request writes the proposal: {written}");
        let (author,): (String,) = sqlx::query_as("SELECT author_subject FROM merge_request WHERE id = $1").bind(Uuid::parse_str(written["merge_request_id"].as_str().unwrap()).unwrap()).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!(author, fixture.subject, "the merge request is the agent's, in the person's conversation");
    }

    #[tokio::test]
    async fn mcp_human_approval_is_durable_for_exact_intent_and_spec_pair() {
        let fixture = proposal_fixture(false).await;
        let token = auth::pat::create(&fixture.pool, &fixture.subject, "conversation approver", None)
            .await
            .unwrap();
        let bearer = format!("Bearer {}", token.token);
        assert!(!fixture.state.conversations.has_version_approval(fixture.session_id, "intent-v1", "spec-v1").await.unwrap());

        let sid = mcp_initialize(&fixture.app).await;
        let agent_response = mcp_call_tool(
            &fixture.app,
            &sid,
            Some(&fixture.agent_bearer),
            "submit_conversation_action",
            serde_json::json!({
                "repo_id": fixture.repo_id.as_uuid(), "session_id": fixture.session_id,
                "client_event_id": "agent-cannot-approve-version", "action": "approval",
                "intent_sha": "intent-v1", "spec_sha": "spec-v1", "payload": {},
            }),
        ).await;
        assert!(agent_response["error"].is_object() || agent_response["result"]["isError"] == true,
            "agent token must not impersonate a human approval: {agent_response}");

        let sid = mcp_initialize(&fixture.app).await;
        let response = mcp_call_tool(
            &fixture.app,
            &sid,
            Some(&bearer),
            "submit_conversation_action",
            serde_json::json!({
                "repo_id": fixture.repo_id.as_uuid(), "session_id": fixture.session_id,
                "client_event_id": "human-approval-exact-version", "action": "approval",
                "intent_sha": "intent-v1", "spec_sha": "spec-v1", "payload": {},
            }),
        ).await;
        assert!(response["result"]["structuredContent"].is_object(), "human approval should be accepted: {response}");
        assert!(fixture.state.conversations.has_version_approval(fixture.session_id, "intent-v1", "spec-v1").await.unwrap(),
            "MCP approval must create the same immutable approval record as REST");
    }

    /// Ops task `aed6d958`: `request_proposal_input` takes the run it speaks for from its parameters, and that run is what lets a caller into a
    /// conversation it does not own. A grant bound to another run is refused before anything is consulted -- also when the call replays the
    /// client event id of the run that did ask, which used to answer with that run's event and touch its task.
    #[tokio::test]
    async fn a_grant_bound_to_another_run_cannot_speak_for_the_run_that_carries_the_proposal_request() {
        let fixture = proposal_fixture(true).await;
        let owner = "human-owner";
        let session = fixture.state.conversations.create_session(metadata::NewConversationSession { repo_id: fixture.repo_id, subject: owner.to_string(), title: None, mode: metadata::ConversationMode::Intent, intent_sha: Some("intent-v1".to_string()), spec_sha: Some("spec-v1".to_string()) }).await.unwrap();
        fixture.state.conversations.append_event(metadata::NewConversationEvent { session_id: session.id, client_event_id: "message-1".to_string(), kind: "message".to_string(), actor_subject: owner.to_string(), payload: serde_json::json!({ "text": "Show the model" }) }).await.unwrap();
        fixture.state.conversations.approve_version(session.id, "intent-v1", "spec-v1", "intent-v1", "spec-v1", "human-reviewer", "human", "approval-o", None, &serde_json::json!({}), &[]).await.unwrap();
        let operations = fixture.state.spec.ensure_operations_change(fixture.repo_id).await.unwrap();
        let (task, _link, _) = metadata::conversation::request_proposal(&fixture.pool, fixture.state.agent_tasks.as_ref(), fixture.repo_id, session.id, "ask-1", owner, "Write the proposal", operations.id, None).await.unwrap();
        let sid = mcp_initialize(&fixture.app).await;
        let claimed = mcp_call_tool(&fixture.app, &sid, Some(&fixture.agent_bearer), "claim_task", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "task_id": task.id })).await;
        assert!(claimed["result"]["structuredContent"].is_object(), "{claimed}");
        let created_run = mcp_call_tool(&fixture.app, &sid, Some(&fixture.agent_bearer), "create_agent_run", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "harness": "propose-test", "agent_task_id": task.id, "repository_change_id": operations.id })).await;
        let run = created_run["result"]["structuredContent"].clone();
        let linked_grant = format!("Bearer {}", run["grant_token"].as_str().unwrap_or_else(|| panic!("the linked run must be created: {created_run}")));
        let linked_run_id = Uuid::parse_str(run["id"].as_str().unwrap()).unwrap();
        let failed = |answer: &serde_json::Value| answer["error"].is_object() || answer["result"]["isError"] == serde_json::json!(true);
        let arguments = |client_event_id: &str| serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "session_id": session.id, "agent_run_id": linked_run_id, "client_event_id": client_event_id, "questions": ["What?"] });
        let events = || async { sqlx::query_scalar::<_, i64>("SELECT count(*) FROM conversation_event WHERE session_id = $1").bind(session.id).fetch_one(&fixture.pool).await.unwrap() };
        let ask_as_linked = |client_event_id: &str| {
            let app = fixture.app.clone();
            let grant = linked_grant.clone();
            let arguments = arguments(client_event_id);
            async move {
                let sid = mcp_initialize(&app).await;
                mcp_call_tool(&app, &sid, Some(&grant), "request_proposal_input", arguments).await
            }
        };
        let before = events().await;

        // An unrelated run's grant naming the run that carries the request: refused, and the conversation is not changed.
        let stranger = call_as_run(&fixture, "request_proposal_input", arguments("stranger-1")).await;
        assert!(failed(&stranger) && stranger.to_string().contains("may only access its bound run"), "{stranger}");
        assert_eq!(events().await, before, "nothing was written into the conversation");

        // The run that carries the request asks.
        let asked = output(&ask_as_linked("input-1").await).clone();
        assert_eq!(asked["run_outcome"], "needs_input", "{asked}");
        let after_asking = events().await;

        // The unrelated run's grant replays that client event id: it is handed nothing of the run that asked.
        let replay = call_as_run(&fixture, "request_proposal_input", arguments("input-1")).await;
        assert!(failed(&replay) && replay.to_string().contains("may only access its bound run"), "{replay}");
        assert!(!replay.to_string().contains(asked["event_id"].as_str().unwrap()), "the event of the run that asked is not handed out: {replay}");
        assert_eq!(events().await, after_asking);

        // The run that asked still gets its own answer again.
        let again = output(&ask_as_linked("input-1").await).clone();
        assert_eq!(again["event_id"], asked["event_id"], "{again}");
    }

    /// public-dialogs 2.1 (REQ-DLG-018), the MCP side: a run (or a token) that is not the owner does not find a private conversation by id in the
    /// tools that take one, and is answered like an id that is nothing; the owner's own conversation and a public one are found.
    #[tokio::test]
    async fn the_mcp_tools_do_not_find_another_persons_private_conversation_by_id() {
        let fixture = proposal_fixture(false).await;
        let owner = "human-owner";
        let session = fixture.state.conversations.create_session(metadata::NewConversationSession { repo_id: fixture.repo_id, subject: owner.to_string(), title: Some("Private plans".into()), mode: metadata::ConversationMode::Explore, intent_sha: None, spec_sha: None }).await.unwrap();
        fixture.state.conversations.append_event(metadata::NewConversationEvent { session_id: session.id, client_event_id: "message-1".to_string(), kind: "message".to_string(), actor_subject: owner.to_string(), payload: serde_json::json!({"text": "SECRET-MCP-TEXT"}) }).await.unwrap();
        let repo = fixture.repo_id.as_uuid();
        let calls = |session_id: Uuid| -> Vec<(&'static str, serde_json::Value)> {
            vec![
                ("list_conversation_events", serde_json::json!({"repo_id": repo, "session_id": session_id})),
                ("append_conversation_event", serde_json::json!({"repo_id": repo, "session_id": session_id, "client_event_id": "x-1", "kind": "message", "payload": {"text": "from the stranger"}})),
                ("ask_explorer", serde_json::json!({"repo_id": repo, "session_id": session_id, "client_event_id": "x-2", "question": "Where is it?"})),
                ("request_proposal", serde_json::json!({"repo_id": repo, "session_id": session_id, "client_event_id": "x-3", "instruction": "Write it"})),
                ("submit_conversation_action", serde_json::json!({"repo_id": repo, "session_id": session_id, "client_event_id": "x-4", "action": "approval", "intent_sha": "i", "spec_sha": "s", "payload": {}})),
                ("request_proposal_input", serde_json::json!({"repo_id": repo, "session_id": session_id, "agent_run_id": fixture.run_id, "client_event_id": "x-5", "questions": ["What?"]})),
            ]
        };
        // The agent token: any tool, no run, a subject that is not the owner.
        async fn as_agent(fixture: &ProposalFixture, tool: &str, arguments: serde_json::Value) -> serde_json::Value {
            let sid = mcp_initialize(&fixture.app).await;
            mcp_call_tool(&fixture.app, &sid, Some(&fixture.agent_bearer), tool, arguments).await
        }
        let failed = |answer: &serde_json::Value| answer["error"].is_object() || answer["result"]["isError"] == serde_json::json!(true);
        let nothing = Uuid::new_v4();
        for ((tool, arguments), (_, absent)) in calls(session.id).into_iter().zip(calls(nothing)) {
            let answer = as_agent(&fixture, tool, arguments).await;
            let text = answer.to_string();
            assert!(failed(&answer) && text.contains("not found"), "{tool} found another person's private conversation: {answer}");
            assert!(!text.contains("SECRET-MCP-TEXT") && !text.contains("Private plans"), "{tool} told what it holds: {answer}");
            let gone = as_agent(&fixture, tool, absent).await;
            assert!(failed(&gone) && gone.to_string().contains("not found"), "{tool} on an id that is nothing: {gone}");
        }
        let events: i64 = sqlx::query_scalar("SELECT count(*) FROM conversation_event WHERE session_id = $1").bind(session.id).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!(events, 1, "nothing was written into it");

        // The run's own conversation, and a public one, are found.
        let own = as_agent(&fixture, "list_conversation_events", serde_json::json!({"repo_id": repo, "session_id": fixture.session_id})).await;
        assert!(!failed(&own), "the run's own subject reads its conversation: {own}");
        sqlx::query("UPDATE conversation_session SET visibility = 'public' WHERE id = $1").bind(session.id).execute(&fixture.pool).await.unwrap();
        let public = as_agent(&fixture, "list_conversation_events", serde_json::json!({"repo_id": repo, "session_id": session.id})).await;
        assert!(!failed(&public) && public.to_string().contains("SECRET-MCP-TEXT"), "a public conversation is found: {public}");
    }

    /// REQ-AAP-001: the grant of the run that carries out a proposal request cannot write git,
    /// whichever way the run was made; an ordinary run keeps what it had.
    #[tokio::test]
    async fn the_grant_of_a_proposal_run_cannot_write_git_and_can_take_ids_from_the_platform_by_repository() {
        let fixture = proposal_fixture(true).await;
        let operations = fixture.state.spec.ensure_operations_change(fixture.repo_id).await.unwrap();
        let (task, _link, _) = metadata::conversation::request_proposal(&fixture.pool, fixture.state.agent_tasks.as_ref(), fixture.repo_id, fixture.session_id, "ask-1", &fixture.subject, "Write the proposal", operations.id, None).await.unwrap();
        let profile_slug = format!("grant-test-{}", Uuid::new_v4().simple());
        let profile_entity_id = Uuid::new_v4();
        let profile_org_id: Uuid = sqlx::query_scalar("SELECT org_id FROM repository WHERE id = $1")
            .bind(fixture.repo_id.as_uuid())
            .fetch_one(&fixture.pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO catalog_entity (id, org_id, kind, slug, current_version, created_by) VALUES ($1, $2, 'profile', $3, 1, $4)")
            .bind(profile_entity_id)
            .bind(profile_org_id)
            .bind(&profile_slug)
            .bind(&fixture.subject)
            .execute(&fixture.pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO catalog_entity_version (entity_id, version, body, changed_by) VALUES ($1, 1, $2, $3)")
            .bind(profile_entity_id)
            .bind(serde_json::json!({"allowed_tools": ["allocate_requirement_ids", "list_conversation_events"]}))
            .bind(&fixture.subject)
            .execute(&fixture.pool)
            .await
            .unwrap();
        let write_git = |repo: RepoId| serde_json::json!({ "repo_id": repo.as_uuid(), "new_branch": "agent/x", "files": [{"path": "src/x.rs", "content": "x\n"}], "message": "m", "author_name": "a", "author_email": "a@example.com" });

        // Over MCP.
        let sid = mcp_initialize(&fixture.app).await;
        let made = mcp_call_tool(&fixture.app, &sid, Some(&fixture.agent_bearer), "create_agent_run", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "harness": "propose-test", "agent_task_id": task.id, "repository_change_id": operations.id, "profile_id": profile_slug.clone(), "profile_version": 1 })).await;
        let mcp_run = &made["result"]["structuredContent"];
        let mcp_run_id = Uuid::parse_str(mcp_run["id"].as_str().unwrap()).unwrap();
        let mcp_grant_id = Uuid::parse_str(mcp_run["grant_id"].as_str().unwrap()).unwrap();
        let linked_mcp_grant: Option<Uuid> = sqlx::query_scalar("SELECT agent_run_id FROM personal_access_token WHERE id = $1")
            .bind(mcp_grant_id)
            .fetch_one(&fixture.pool)
            .await
            .unwrap();
        assert_eq!(linked_mcp_grant, Some(mcp_run_id), "MCP's child grant is permanently linked to its run");
        let grant = format!("Bearer {}", made["result"]["structuredContent"]["grant_token"].as_str().unwrap_or_else(|| panic!("{made}")));
        let sid = mcp_initialize(&fixture.app).await;
        let refused = mcp_call_tool(&fixture.app, &sid, Some(&grant), "propose_file_change", write_git(fixture.repo_id)).await;
        assert!(refused["error"]["message"].as_str().is_some_and(|m| m.contains("tool allowlist")), "{refused}");
        let profile_narrowed = mcp_call_tool(&fixture.app, &sid, Some(&grant), "get_file_content", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "path": "seed.txt" })).await;
        assert!(profile_narrowed["error"]["message"].as_str().is_some_and(|m| m.contains("tool allowlist")), "the exact profile version narrows the proposal-task scope: {profile_narrowed}");
        let sid = mcp_initialize(&fixture.app).await;
        let ids = mcp_call_tool(&fixture.app, &sid, Some(&grant), "allocate_requirement_ids", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "prefix": "TST", "count": 2 })).await;
        assert_eq!(output(&ids)["ids"].as_array().unwrap().len(), 2, "{ids}");
        let sid = mcp_initialize(&fixture.app).await;
        let neither = mcp_call_tool(&fixture.app, &sid, Some(&grant), "allocate_requirement_ids", serde_json::json!({ "prefix": "TST" })).await;
        assert!(neither["error"].is_object() || neither["result"]["isError"] == serde_json::json!(true), "{neither}");
        let sid = mcp_initialize(&fixture.app).await;
        let events = mcp_call_tool(&fixture.app, &sid, Some(&grant), "list_conversation_events", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "session_id": fixture.session_id })).await;
        assert!(events["result"].is_object() && events["error"].is_null(), "the run can read the conversation it writes for: {events}");

        // Over REST, the way the controller makes runs.
        let human = authenticated_as(&fixture.pool, &fixture.subject).await;
        let (status, run) = post_json_as(&fixture.app, Some(&human), &format!("/repos/{}/agent-runs", fixture.repo_id), serde_json::json!({ "harness": "managed", "agent_task_id": task.id, "repository_change_id": operations.id, "profile_id": profile_slug, "profile_version": 1 })).await;
        assert_eq!(status, StatusCode::CREATED, "{run}");
        let rest_run_id = Uuid::parse_str(run["id"].as_str().unwrap()).unwrap();
        let rest_grant_id = Uuid::parse_str(run["grant_id"].as_str().unwrap()).unwrap();
        let linked_rest_grant: Option<Uuid> = sqlx::query_scalar("SELECT agent_run_id FROM personal_access_token WHERE id = $1")
            .bind(rest_grant_id)
            .fetch_one(&fixture.pool)
            .await
            .unwrap();
        assert_eq!(linked_rest_grant, Some(rest_run_id), "REST's child grant is permanently linked to its run");
        let rest_grant = format!("Bearer {}", run["grant_token"].as_str().unwrap_or_else(|| panic!("{run}")));
        let sid = mcp_initialize(&fixture.app).await;
        let refused = mcp_call_tool(&fixture.app, &sid, Some(&rest_grant), "propose_file_change", write_git(fixture.repo_id)).await;
        assert!(refused["error"]["message"].as_str().is_some_and(|m| m.contains("tool allowlist")), "{refused}");
        let profile_narrowed = mcp_call_tool(&fixture.app, &sid, Some(&rest_grant), "get_file_content", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "path": "seed.txt" })).await;
        assert!(profile_narrowed["error"]["message"].as_str().is_some_and(|m| m.contains("tool allowlist")), "REST must apply the same exact-profile tool restriction: {profile_narrowed}");

        // The run of a task that is not a proposal keeps its ordinary scope.
        let sid = mcp_initialize(&fixture.app).await;
        let other = mcp_call_tool(&fixture.app, &sid, Some(&fixture.grant), "propose_file_change", write_git(fixture.repo_id)).await;
        assert!(!other["error"]["message"].as_str().is_some_and(|m| m.contains("tool allowlist")), "an ordinary run may still call it: {other}");
    }

    /// A conversation owned by a person, approved, with one message; the person's request for a
    /// proposal; and the run of the agent that carries it out, with its own grant.
    struct LinkedRun {
        session_id: Uuid,
        grant: String,
        run_id: String,
        task_id: Uuid,
        operations_id: Uuid,
    }

    async fn a_linked_proposal_run(fixture: &ProposalFixture) -> LinkedRun {
        let owner = "human-owner";
        let session = fixture.state.conversations.create_session(metadata::NewConversationSession { repo_id: fixture.repo_id, subject: owner.to_string(), title: None, mode: metadata::ConversationMode::Intent, intent_sha: Some("intent-v1".to_string()), spec_sha: Some("spec-v1".to_string()) }).await.unwrap();
        fixture.state.conversations.append_event(metadata::NewConversationEvent { session_id: session.id, client_event_id: "message-1".to_string(), kind: "message".to_string(), actor_subject: owner.to_string(), payload: serde_json::json!({ "text": "Show the model under an answer" }) }).await.unwrap();
        fixture.state.conversations.approve_version(session.id, "intent-v1", "spec-v1", "intent-v1", "spec-v1", "human-reviewer", "human", "approval-o", None, &serde_json::json!({}), &[]).await.unwrap();
        let operations = fixture.state.spec.ensure_operations_change(fixture.repo_id).await.unwrap();
        let (task, _, _) = metadata::conversation::request_proposal(&fixture.pool, fixture.state.agent_tasks.as_ref(), fixture.repo_id, session.id, "ask-1", owner, "Write the proposal for the model display", operations.id, None).await.unwrap();
        let sid = mcp_initialize(&fixture.app).await;
        let made = mcp_call_tool(&fixture.app, &sid, Some(&fixture.agent_bearer), "create_agent_run", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "harness": "propose-test", "agent_task_id": task.id, "repository_change_id": operations.id })).await;
        let run = made["result"]["structuredContent"].clone();
        LinkedRun { session_id: session.id, grant: format!("Bearer {}", run["grant_token"].as_str().unwrap_or_else(|| panic!("{made}"))), run_id: run["id"].as_str().unwrap().to_owned(), task_id: task.id, operations_id: operations.id }
    }

    async fn call_with(fixture: &ProposalFixture, grant: &str, tool: &str, arguments: serde_json::Value) -> serde_json::Value {
        let sid = mcp_initialize(&fixture.app).await;
        mcp_call_tool(&fixture.app, &sid, Some(grant), tool, arguments).await
    }

    /// REQ-AAP-010: the run finds its conversation through its own task, and the person watching
    /// the conversation sees it begin.
    #[tokio::test]
    async fn a_proposal_run_gets_its_conversation_from_its_own_task_and_the_conversation_shows_it_began() {
        let fixture = proposal_fixture(true).await;
        let linked = a_linked_proposal_run(&fixture).await;
        let asked = call_with(&fixture, &linked.grant, "get_proposal_context", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "agent_run_id": linked.run_id })).await;
        let context = output(&asked);
        assert_eq!(context["session_id"], serde_json::json!(linked.session_id));
        assert_eq!(context["instruction"], "Write the proposal for the model display");
        assert_eq!((context["intent_sha"].as_str(), context["spec_sha"].as_str()), (Some("intent-v1"), Some("spec-v1")));
        let messages = context["messages"].as_array().unwrap();
        assert!(messages.iter().any(|m| m["text"] == "Show the model under an answer" && m["sequence"] == 1), "the message and the number to cite: {context}");
        assert!(context["resume_checkpoint"].is_null());
        let checkpoint = call_with(&fixture, &linked.grant, "create_checkpoint", serde_json::json!({
            "repo_id": fixture.repo_id.as_uuid(),
            "run_id": linked.run_id,
            "task_id": linked.task_id,
            "schema_version": 1,
            "manifest": { "kind": "propose-loop", "schema_version": 1, "next_step": "after_tool_result", "propose": { "round": 1, "request_key": "run:request-1" } },
            "artifacts": [{ "path": "propose/state.json", "content_base64": "eyJyb3VuZCI6MX0=", "content_type": "application/json", "required": true }]
        })).await;
        assert!(output(&checkpoint)["id"].is_string(), "the propose-scoped run can checkpoint its own loop: {checkpoint}");
        let again = call_with(&fixture, &linked.grant, "get_proposal_context", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "agent_run_id": linked.run_id })).await;
        assert_eq!(output(&again)["resume_checkpoint"]["manifest"]["propose"]["request_key"], "run:request-1");
        assert_eq!(output(&again)["resume_checkpoint"]["artifacts"][0]["content_base64"], "eyJyb3VuZCI6MX0=");
        let sid = mcp_initialize(&fixture.app).await;
        let child = mcp_call_tool(&fixture.app, &sid, Some(&fixture.agent_bearer), "create_agent_run", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "harness": "propose-child", "agent_task_id": linked.task_id, "repository_change_id": linked.operations_id, "parent_run_id": linked.run_id })).await;
        let child_run = child["result"]["structuredContent"]["id"].as_str().unwrap_or_else(|| panic!("{child}")).to_owned();
        let child_grant = format!("Bearer {}", child["result"]["structuredContent"]["grant_token"].as_str().unwrap());
        let resumed = call_with(&fixture, &child_grant, "get_proposal_context", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "agent_run_id": child_run })).await;
        assert_eq!(output(&resumed)["resume_checkpoint"]["manifest"]["kind"], "propose-loop", "a child run can restore only its ancestor's proposal checkpoint: {resumed}");
        let (started,): (i64,) = sqlx::query_as("SELECT count(*) FROM conversation_event WHERE session_id = $1 AND payload->>'action' = 'proposal_started'").bind(linked.session_id).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!(started, 2, "the conversation records one proposal_started event for each run");

        // A run whose task is tagged propose but carries no proposal request (so its grant reaches the tool) gets nothing.
        let ordinary = fixture.state.agent_tasks.create(Uuid::new_v4(), fixture.repo_id, "A propose-tagged task with no request", "Do something", metadata::AgentTaskPriority::Normal, "human-owner", None, Some(linked.operations_id), &["propose".to_string()]).await.unwrap();
        let sid = mcp_initialize(&fixture.app).await;
        let made = mcp_call_tool(&fixture.app, &sid, Some(&fixture.agent_bearer), "create_agent_run", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "harness": "ordinary", "agent_task_id": ordinary.id, "repository_change_id": linked.operations_id })).await;
        let other_grant = format!("Bearer {}", made["result"]["structuredContent"]["grant_token"].as_str().unwrap_or_else(|| panic!("{made}")));
        let other_run = made["result"]["structuredContent"]["id"].as_str().unwrap().to_owned();
        let stranger = call_with(&fixture, &other_grant, "get_proposal_context", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "agent_run_id": other_run })).await;
        assert!(stranger["error"].is_object() || stranger["result"]["isError"] == serde_json::json!(true), "{stranger}");
    }

    /// REQ-AAP-010: the created proposal says which sources the run had, in the conversation.
    #[tokio::test]
    async fn the_created_proposal_event_lists_the_sources_the_run_had() {
        let fixture = proposal_fixture(true).await;
        let linked = a_linked_proposal_run(&fixture).await;
        let read = call_with(&fixture, &linked.grant, "get_file_content", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "path": "seed.txt" })).await;
        assert!(read["result"]["structuredContent"].is_object(), "{read}");
        let mut proposal = a_real_proposal(&fixture.ids);
        proposal["repo_id"] = serde_json::json!(fixture.repo_id.as_uuid());
        proposal["session_id"] = serde_json::json!(linked.session_id);
        proposal["agent_run_id"] = serde_json::json!(linked.run_id);
        proposal["client_event_id"] = serde_json::json!("proposal-1");
        proposal["repository_change_id"] = serde_json::json!(linked.operations_id);
        proposal["agent_task_id"] = serde_json::json!(linked.task_id);
        let created = output(&call_with(&fixture, &linked.grant, "submit_proposal", proposal).await);
        assert_eq!(created["outcome"], "created", "{created}");
        let context = output(&call_with(&fixture, &linked.grant, "get_proposal_context", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "agent_run_id": linked.run_id })).await);
        assert_eq!(context["published_proposal"]["outcome"], "created", "recovery must discover publication even if the worker died before checkpointing its tool result: {context}");
        assert_eq!(context["published_proposal"]["merge_request_id"], created["merge_request_id"]);
        let (sources,): (serde_json::Value,) = sqlx::query_as("SELECT payload->'sources' FROM conversation_event WHERE session_id = $1 AND client_event_id = 'proposal-1'").bind(linked.session_id).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!(sources, serde_json::json!(["file:seed.txt"]));
    }

    #[tokio::test]
    async fn a_proposal_request_needs_exact_human_approval_before_rest_or_mcp_queues_work() {
        let unapproved = proposal_fixture(false).await;
        let sid = mcp_initialize(&unapproved.app).await;
        let over_mcp = mcp_call_tool(&unapproved.app, &sid, Some(&unapproved.agent_bearer), "request_proposal", serde_json::json!({ "repo_id": unapproved.repo_id.as_uuid(), "session_id": unapproved.session_id, "client_event_id": "ask-1", "instruction": "Write the proposal" })).await;
        assert!(over_mcp["result"]["isError"] == true || over_mcp["error"].is_object(), "{over_mcp}");
        let human = authenticated_as(&unapproved.pool, &unapproved.subject).await;
        let (status, over_rest) = post_json_as(&unapproved.app, Some(&human), &format!("/repos/{}/conversations/{}/proposal-request", unapproved.repo_id, unapproved.session_id), serde_json::json!({ "client_event_id": "ask-1", "instruction": "Write the proposal" })).await;
        assert_eq!(status, StatusCode::CONFLICT, "{over_rest}");
        let (requests,): (i64,) = sqlx::query_as("SELECT count(*) FROM conversation_proposal_request WHERE session_id = $1").bind(unapproved.session_id).fetch_one(&unapproved.pool).await.unwrap();
        let (tasks,): (i64,) = sqlx::query_as("SELECT count(*) FROM agent_task WHERE repo_id = $1 AND title = 'Propose: Write the proposal'").bind(unapproved.repo_id.as_uuid()).fetch_one(&unapproved.pool).await.unwrap();
        assert_eq!((requests, tasks), (0, 0), "a missing approval must create neither a request nor a queued task");

        let stale = proposal_fixture(true).await;
        stale.state.conversations.propose_version(stale.session_id, "intent-v2", "spec-v2").await.unwrap();
        let stale_sid = mcp_initialize(&stale.app).await;
        let stale_request = mcp_call_tool(&stale.app, &stale_sid, Some(&stale.agent_bearer), "request_proposal", serde_json::json!({ "repo_id": stale.repo_id.as_uuid(), "session_id": stale.session_id, "client_event_id": "ask-stale", "instruction": "Write the proposal" })).await;
        assert!(stale_request["result"]["isError"] == true || stale_request["error"].is_object(), "{stale_request}");
        let (stale_tasks,): (i64,) = sqlx::query_as("SELECT count(*) FROM conversation_proposal_request WHERE session_id = $1").bind(stale.session_id).fetch_one(&stale.pool).await.unwrap();
        assert_eq!(stale_tasks, 0, "approval for an older intent/spec pair does not queue work");

        let fixture = proposal_fixture(true).await;
        let sid = mcp_initialize(&fixture.app).await;
        let over_mcp = mcp_call_tool(&fixture.app, &sid, Some(&fixture.agent_bearer), "request_proposal", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "session_id": fixture.session_id, "client_event_id": "ask-1", "instruction": "Write the proposal" })).await;
        let over_mcp = output(&over_mcp);
        assert_eq!(over_mcp["created"], true, "{over_mcp}");
        let human = authenticated_as(&fixture.pool, &fixture.subject).await;
        let (status, over_rest) = post_json_as(&fixture.app, Some(&human), &format!("/repos/{}/conversations/{}/proposal-request", fixture.repo_id, fixture.session_id), serde_json::json!({ "client_event_id": "ask-1", "instruction": "Write the proposal" })).await;
        assert_eq!(status, StatusCode::OK, "{over_rest}");
        assert_eq!(over_rest["task_id"], over_mcp["task_id"], "one approved request, one task, whichever way it was asked");
        let (requests,): (i64,) = sqlx::query_as("SELECT count(*) FROM conversation_proposal_request WHERE session_id = $1").bind(fixture.session_id).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!(requests, 1);
    }

    #[tokio::test]
    async fn a_merged_proposal_can_start_an_explicit_amendment_request() {
        let fixture = proposal_fixture(true).await;
        the_run_reads_seed_txt(&fixture).await;
        let first = output(&submit(&fixture, "proposal-1", a_real_proposal(&fixture.ids)).await);
        assert_eq!(first["outcome"], "created", "{first}");
        let mr_id = Uuid::parse_str(first["merge_request_id"].as_str().unwrap()).unwrap();
        let base_sha = first["commit"].as_str().unwrap().to_owned();
        let human = authenticated_as(&fixture.pool, &fixture.subject).await;
        let (first_intent_sha, first_spec_sha): (String, String) = sqlx::query_as("SELECT payload->>'intent_sha', payload->>'spec_sha' FROM conversation_event WHERE session_id = $1 AND kind = 'provenance' AND payload->>'merge_request_id' = $2 AND payload->>'action' = 'proposal_created' ORDER BY sequence DESC LIMIT 1")
            .bind(fixture.session_id).bind(mr_id.to_string()).fetch_one(&fixture.pool).await.unwrap();
        fixture.state.conversations.approve_version(fixture.session_id, &first_intent_sha, &first_spec_sha, &first_intent_sha, &first_spec_sha, &fixture.subject, "human", "approve-initial-proposal", None, &serde_json::json!({}), &[]).await.unwrap();
        let (system_id,): (Uuid,) = sqlx::query_as("SELECT system_id FROM system_repository WHERE repo_id = $1 LIMIT 1").bind(fixture.repo_id.as_uuid()).fetch_one(&fixture.pool).await.unwrap();
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)")
            .bind(fixture.repo_id.as_uuid()).bind(system_id).bind(&base_sha).execute(&fixture.pool).await.unwrap();
        fixture.state.spec.replace_changes(fixture.repo_id, system_id, &[spec::ParsedChangeInput {
            slug: "show-model".to_string(), title: Some("Показывать модель ответа".to_string()), proposal: Some("Показывать модель ответа под сообщением".to_string()),
            created_from_sha: base_sha.clone(), archived_at: None, change_class: None, repository_ids: vec![fixture.repo_id.as_uuid()], deltas: vec![],
            tasks: vec![spec::ChangeTask::new(Some("Реализация".to_string()), Some("1.1".to_string()), "Показывать модель ответа под сообщением".to_string(), false, None)],
        }]).await.unwrap();

        let (ready_status, ready) = post_json_as(
            &fixture.app,
            Some(&human),
            &format!("/repos/{}/merge-requests/{mr_id}/mark-ready", fixture.repo_id),
            serde_json::json!({}),
        ).await;
        assert_eq!(ready_status, StatusCode::OK, "the human promotes the proposal before merge: {ready}");
        let (merge_status, merged) = post_json_as(
            &fixture.app,
            Some(&human),
            &format!("/repos/{}/merge-requests/{mr_id}/merge", fixture.repo_id),
            serde_json::json!({}),
        ).await;
        assert_eq!(merge_status, StatusCode::OK, "the real merge endpoint must merge the proposal: {merged}");
        assert_eq!(merged["status"], "merged");
        let first_mr = mr_id;
        crate::proposal_adoption::reconcile_merged_proposal(&fixture.state, first_mr).await.unwrap();

        let (request_status, amendment) = post_json_as(
            &fixture.app,
            Some(&human),
            &format!("/repos/{}/conversations/{}/proposal-request", fixture.repo_id, fixture.session_id),
            serde_json::json!({
                "client_event_id": "amendment-1",
                "instruction": "Add a migration note to the accepted plan",
                "amendment_target": {"merge_request_id": mr_id, "expected_base_sha": base_sha}
            }),
        ).await;
        assert_eq!(request_status, StatusCode::CREATED, "a merged change starts a new amendment request: {amendment}");
        assert_eq!(amendment["request_mode"], "amendment", "the request must be pinned as an amendment, not a new independent proposal");

        let amendment_task = Uuid::parse_str(amendment["task_id"].as_str().unwrap()).unwrap();
        let sid = mcp_initialize(&fixture.app).await;
        let claimed = mcp_call_tool(&fixture.app, &sid, Some(&fixture.agent_bearer), "claim_task", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "task_id": amendment_task })).await;
        assert!(claimed["result"]["structuredContent"].is_object(), "the amendment task is claimable: {claimed}");
        let operations = fixture.state.spec.ensure_operations_change(fixture.repo_id).await.unwrap();
        let made = mcp_call_tool(&fixture.app, &sid, Some(&fixture.agent_bearer), "create_agent_run", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "harness": "propose-test", "agent_task_id": amendment_task, "repository_change_id": operations.id })).await;
        let run = &made["result"]["structuredContent"];
        let grant = format!("Bearer {}", run["grant_token"].as_str().unwrap_or_else(|| panic!("the amendment run is created: {made}")));
        let run_id = Uuid::parse_str(run["id"].as_str().unwrap()).unwrap();
        read_seed_txt_for_run(&fixture, run_id, &grant).await;
        let context = call_with_grant(&fixture, &grant, "get_proposal_context", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "agent_run_id": run_id })).await;
        let context = output(&context);
        assert_eq!(context["proposal_slug"], "show-model");
        assert_eq!(context["amendment_target"], true);
        let mut amended_candidate = a_real_proposal(&fixture.ids);
        amended_candidate["proposal"] = serde_json::json!("# Why\nThe accepted plan now includes the amendment.");
        amended_candidate["design"] = serde_json::json!("# Design\nKeep the existing task and append the newly approved plan version.");
        amended_candidate["intent"] = serde_json::json!("# Модель ответа\n\nПоказывать ответ и номер принятой версии постановки.\n");
        amended_candidate["specs"][0]["content"] = serde_json::json!(format!("## ADDED Requirements\n\n### Requirement: Модель видна под ответом\n<!-- id: {} -->\nСтраница разговора MUST показывать модель ответа и версию принятой постановки.\nИсточник: message:1, file:seed.txt\n\n#### Scenario: Ответ с моделью\n- **WHEN** explorer ответил\n- **THEN** под ответом видна модель и версия постановки\n", fixture.ids[0]));
        let publication = output(&submit_for_run(&fixture, run_id, &grant, "amendment-publish-1", amended_candidate).await);
        assert_eq!(publication["outcome"], "created", "the amendment is a new MR: {publication}");
        assert_ne!(publication["merge_request_id"], mr_id.to_string());
        assert!(publication["branch"].as_str().unwrap().contains("/amendments/"), "the new MR has a distinct amendment branch: {publication}");
        assert_eq!(proposal_merge_requests(&fixture).await, 2, "one merged proposal and one amendment draft exist");

        let spec_change_id: Uuid = sqlx::query_scalar("SELECT id FROM spec_change WHERE repo_id = $1 AND slug = 'show-model'")
            .bind(fixture.repo_id.as_uuid()).fetch_one(&fixture.pool).await.unwrap();
        let plan_before: (Uuid, String) = sqlx::query_as("SELECT id, approved_proposal_commit_sha FROM spec_execution_plan WHERE spec_change_id = $1 ORDER BY version DESC LIMIT 1")
            .bind(spec_change_id).fetch_one(&fixture.pool).await.unwrap();
        let tasks_before: Vec<(Uuid, i32, String)> = sqlx::query_as("SELECT id, graph_version, status FROM agent_task WHERE spec_change_task_id IN (SELECT id FROM spec_change_task WHERE spec_change_id = $1) ORDER BY id")
            .bind(spec_change_id).fetch_all(&fixture.pool).await.unwrap();
        assert!(!tasks_before.is_empty(), "the first approved proposal already adopted task rows");
        let (intent_sha, spec_sha): (String, String) = sqlx::query_as("SELECT payload->>'intent_sha', payload->>'spec_sha' FROM conversation_event WHERE session_id = $1 AND kind = 'provenance' AND payload->>'merge_request_id' = $2 AND payload->>'action' = 'proposal_created' ORDER BY sequence DESC LIMIT 1")
            .bind(fixture.session_id).bind(publication["merge_request_id"].as_str().unwrap()).fetch_one(&fixture.pool).await.unwrap();
        assert!(!fixture.state.conversations.has_version_approval(fixture.session_id, &intent_sha, &spec_sha).await.unwrap(), "the old approval does not authorize the new intent/spec pair");
        let plan_count: i64 = sqlx::query_scalar("SELECT count(*) FROM spec_execution_plan WHERE spec_change_id = $1").bind(spec_change_id).fetch_one(&fixture.pool).await.unwrap();
        let tasks_after_publish: Vec<(Uuid, i32, String)> = sqlx::query_as("SELECT id, graph_version, status FROM agent_task WHERE spec_change_task_id IN (SELECT id FROM spec_change_task WHERE spec_change_id = $1) ORDER BY id")
            .bind(spec_change_id).fetch_all(&fixture.pool).await.unwrap();
        assert_eq!(plan_count, 1, "an unapproved amendment draft cannot replace or append the execution plan");
        assert_eq!(tasks_after_publish, tasks_before, "publishing the amendment leaves every adopted task and pin intact");

        fixture.state.conversations.approve_version(fixture.session_id, &intent_sha, &spec_sha, &intent_sha, &spec_sha, &fixture.subject, "human", "approve-amendment", None, &serde_json::json!({}), &[]).await.unwrap();
        let amendment_mr = Uuid::parse_str(publication["merge_request_id"].as_str().unwrap()).unwrap();
        let human = authenticated_as(&fixture.pool, &fixture.subject).await;
        let (ready_status, ready) = post_json_as(&fixture.app, Some(&human), &format!("/repos/{}/merge-requests/{amendment_mr}/mark-ready", fixture.repo_id), serde_json::json!({})).await;
        assert_eq!(ready_status, StatusCode::OK, "the newly approved amendment is ready: {ready}");
        let (merge_status, merged_amendment) = post_json_as(&fixture.app, Some(&human), &format!("/repos/{}/merge-requests/{amendment_mr}/merge", fixture.repo_id), serde_json::json!({})).await;
        assert_eq!(merge_status, StatusCode::OK, "the new approval authorizes merge of the amendment: {merged_amendment}");
        crate::proposal_adoption::reconcile_merged_proposal(&fixture.state, amendment_mr).await.unwrap();
        let plans_after_apply: i64 = sqlx::query_scalar("SELECT count(*) FROM spec_execution_plan WHERE spec_change_id = $1").bind(spec_change_id).fetch_one(&fixture.pool).await.unwrap();
        let tasks_after_apply: Vec<(Uuid, i32, String)> = sqlx::query_as("SELECT id, graph_version, status FROM agent_task WHERE spec_change_task_id IN (SELECT id FROM spec_change_task WHERE spec_change_id = $1) ORDER BY id")
            .bind(spec_change_id).fetch_all(&fixture.pool).await.unwrap();
        let latest_plan: (Uuid, i32, Uuid) = sqlx::query_as("SELECT id, version, proposal_merge_request_id FROM spec_execution_plan WHERE spec_change_id = $1 ORDER BY version DESC LIMIT 1")
            .bind(spec_change_id).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!(plans_after_apply, 2, "the approved amendment appends an immutable plan version");
        assert_eq!(latest_plan.1, 2);
        assert_eq!(latest_plan.2, amendment_mr);
        assert_eq!(tasks_after_apply, tasks_before, "applying the amendment preserves existing task IDs, graph versions, and statuses");
        assert_ne!(plan_before.0, latest_plan.0);
    }

    #[tokio::test]
    async fn an_explicit_proposal_revision_is_pinned_to_its_open_mr_and_expected_base() {
        let fixture = proposal_fixture(true).await;
        the_run_reads_seed_txt(&fixture).await;
        let first = output(&submit(&fixture, "proposal-1", a_real_proposal(&fixture.ids)).await);
        assert_eq!(first["outcome"], "created", "{first}");
        let mr_id = Uuid::parse_str(first["merge_request_id"].as_str().unwrap()).unwrap();
        let base_sha = first["commit"].as_str().unwrap().to_owned();
        let human = authenticated_as(&fixture.pool, &fixture.subject).await;
        let endpoint = format!("/repos/{}/conversations/{}/proposal-request", fixture.repo_id, fixture.session_id);

        let (stale_status, stale) = post_json_as(&fixture.app, Some(&human), &endpoint, serde_json::json!({
            "client_event_id": "revision-stale", "instruction": "Fix the proposal", "revision_target": {"merge_request_id": mr_id, "expected_base_sha": "f".repeat(40)}
        })).await;
        assert_eq!(stale_status, StatusCode::CONFLICT, "a request pinned to an older source revision must be refused: {stale}");

        let foreign = fixture.state.conversations.create_session(metadata::NewConversationSession {
            repo_id: fixture.repo_id, subject: fixture.subject.clone(), title: None, mode: metadata::ConversationMode::Intent,
            intent_sha: Some("intent-v1".to_string()), spec_sha: Some("spec-v1".to_string()),
        }).await.unwrap();
        let foreign_endpoint = format!("/repos/{}/conversations/{}/proposal-request", fixture.repo_id, foreign.id);
        let (foreign_status, foreign_body) = post_json_as(&fixture.app, Some(&human), &foreign_endpoint, serde_json::json!({
            "client_event_id": "revision-foreign", "instruction": "Revise another session", "revision_target": {"merge_request_id": mr_id, "expected_base_sha": base_sha}
        })).await;
        assert_eq!(foreign_status, StatusCode::CONFLICT, "a proposal MR from another conversation cannot be selected: {foreign_body}");

        let request_body = serde_json::json!({
            "client_event_id": "revision-1", "instruction": "Show the provider under the answer",
            "revision_target": {"merge_request_id": mr_id, "expected_base_sha": base_sha}
        });
        let (request_status, requested) = post_json_as(&fixture.app, Some(&human), &endpoint, request_body.clone()).await;
        assert_eq!(request_status, StatusCode::CREATED, "the explicit revision request creates its own task: {requested}");
        assert_eq!(requested["request_mode"], "revision");
        let sid = mcp_initialize(&fixture.app).await;
        let over_mcp = output(&mcp_call_tool(&fixture.app, &sid, Some(&fixture.agent_bearer), "request_proposal", serde_json::json!({
            "repo_id": fixture.repo_id.as_uuid(), "session_id": fixture.session_id, "client_event_id": "revision-1",
            "instruction": "Show the provider under the answer", "revision_target": {"merge_request_id": mr_id, "expected_base_sha": base_sha}
        })).await);
        assert_eq!(over_mcp["task_id"], requested["task_id"], "REST and MCP retries resolve the same request identity");
        assert_eq!(over_mcp["created"], false);

        let task_id = requested["task_id"].as_str().unwrap();
        let claimed = mcp_call_tool(&fixture.app, &sid, Some(&fixture.agent_bearer), "claim_task", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "task_id": task_id })).await;
        assert!(claimed["result"]["structuredContent"].is_object(), "{claimed}");
        let operations = fixture.state.spec.ensure_operations_change(fixture.repo_id).await.unwrap();
        let made = mcp_call_tool(&fixture.app, &sid, Some(&fixture.agent_bearer), "create_agent_run", serde_json::json!({
            "repo_id": fixture.repo_id.as_uuid(), "harness": "propose-test", "agent_task_id": task_id, "repository_change_id": operations.id
        })).await;
        let run = &made["result"]["structuredContent"];
        let run_id = Uuid::parse_str(run["id"].as_str().unwrap()).unwrap();
        let grant = format!("Bearer {}", run["grant_token"].as_str().unwrap());
        let context = output(&call_with_grant(&fixture, &grant, "get_proposal_context", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "agent_run_id": run_id })).await);
        assert_eq!(context["proposal_slug"], "show-model");
        assert_eq!(context["revision_target"]["merge_request_id"], mr_id.to_string());
        assert_eq!(context["revision_target"]["expected_base_sha"], base_sha);
        read_seed_txt_for_run(&fixture, run_id, &grant).await;

        let mut revised = a_real_proposal(&fixture.ids);
        revised["design"] = serde_json::json!("# Дизайн\nИзменение по явному запросу пользователя.\n");
        let updated = output(&submit_for_run(&fixture, run_id, &grant, "proposal-revision", revised.clone()).await);
        assert_eq!(updated["outcome"], "updated", "{updated}");
        assert_eq!(updated["merge_request_id"], mr_id.to_string(), "the selected MR is updated in place");
        let retry = output(&submit_for_run(&fixture, run_id, &grant, "proposal-revision", revised).await);
        assert_eq!(retry["commit"], updated["commit"], "a retry after losing the reply recovers the same publication");
        assert_eq!(proposal_merge_requests(&fixture).await, 1);
    }

    /// A proposal run that ends without a proposal says so in the conversation it wrote for; a run that
    /// belongs to no conversation writes nothing anywhere. (Live stand 2026-09-25: "the agent started",
    /// then silence.)
    #[tokio::test]
    async fn a_proposal_run_that_fails_says_so_in_its_conversation() {
        let fixture = proposal_fixture(false).await;
        let human = authenticated_as(&fixture.pool, &fixture.subject).await;
        let (status, asked) = post_json_as(&fixture.app, Some(&human), &format!("/repos/{}/conversations/{}/proposal-request", fixture.repo_id, fixture.session_id), serde_json::json!({"client_event_id": "ask-1", "instruction": "Write the proposal"})).await;
        assert_eq!(status, StatusCode::CREATED, "{asked}");
        let task_id: Uuid = asked["task_id"].as_str().unwrap().parse().unwrap();
        sqlx::query("UPDATE agent_run SET agent_task_id = $2 WHERE id = $1").bind(fixture.run_id).bind(task_id).execute(&fixture.pool).await.unwrap();
        let ended = call_as_run(&fixture, "transition_agent_run", serde_json::json!({"repo_id": fixture.repo_id.as_uuid(), "run_id": fixture.run_id, "status": "failed", "summary": "the model wrote no proposal; its last words: I will think", "outcome": "no_proposal"})).await;
        assert!(output(&ended).is_object(), "{ended}");
        let task_status: String = sqlx::query_scalar("SELECT status FROM agent_task WHERE id = $1")
            .bind(task_id)
            .fetch_one(&fixture.pool)
            .await
            .unwrap();
        assert_eq!(task_status, "cancelled", "a failed proposal attempt must not keep its conversation busy");
        let (retry_status, retry) = post_json_as(
            &fixture.app,
            Some(&human),
            &format!("/repos/{}/conversations/{}/proposal-request", fixture.repo_id, fixture.session_id),
            serde_json::json!({"client_event_id": "ask-2", "instruction": "Try again"}),
        ).await;
        assert_eq!(retry_status, StatusCode::CREATED, "{retry}");
        let events = fixture.state.conversations.list_events(fixture.session_id, 0, 100).await.unwrap();
        let failed: Vec<_> = events.iter().filter(|e| e.payload["action"] == "proposal_failed").collect();
        assert_eq!(failed.len(), 1, "{events:?}");
        assert_eq!((failed[0].payload["outcome"].as_str(), failed[0].kind.as_str()), (Some("no_proposal"), "provenance"));
        assert!(failed[0].payload["summary"].as_str().unwrap().contains("last words"), "the reason is in the event");

        // A run that asked for nothing in a conversation tells no conversation anything.
        let other = proposal_fixture(false).await;
        let ended = call_as_run(&other, "transition_agent_run", serde_json::json!({"repo_id": other.repo_id.as_uuid(), "run_id": other.run_id, "status": "failed", "summary": "x", "outcome": "boom"})).await;
        assert!(output(&ended).is_object(), "{ended}");
        let events = other.state.conversations.list_events(other.session_id, 0, 100).await.unwrap();
        assert!(events.iter().all(|e| e.payload["action"] != "proposal_failed"), "{events:?}");
    }

    /// agent-coding-iteration REQ-ACI-011: a failed attempt reports why, as one class from the fixed list
    /// plus data, in the same call that ends the run (its grant is revoked by that call, so there is no
    /// later one). A report the platform would refuse must not end the run either.
    #[tokio::test]
    async fn a_failed_transition_carries_the_typed_failure_of_the_attempt() {
        let fixture = proposal_fixture(false).await;
        let transition = |extra: serde_json::Value| {
            let mut arguments = serde_json::json!({"repo_id": fixture.repo_id.as_uuid(), "run_id": fixture.run_id});
            arguments.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            let fixture = &fixture;
            async move { call_as_run(fixture, "transition_agent_run", arguments).await }
        };
        let refused = |reply: &serde_json::Value| reply["error"].is_object() || reply["result"]["isError"] == serde_json::json!(true);
        let status = || sqlx::query_scalar::<_, String>("SELECT status FROM agent_run WHERE id = $1").bind(fixture.run_id).fetch_one(&fixture.pool);

        let unknown = transition(serde_json::json!({"status": "failed", "outcome": "failed", "failure": {"class": "the_model_was_sad", "data": {}}})).await;
        assert!(refused(&unknown), "{unknown}");
        let wrong_status = transition(serde_json::json!({"status": "running", "failure": {"class": "no_edit", "data": {}}})).await;
        assert!(refused(&wrong_status), "a failure belongs to a failed run: {wrong_status}");
        assert_ne!(status().await.unwrap(), "failed", "a refused report must not end the run");

        let ok = transition(serde_json::json!({"status": "failed", "outcome": "failed", "summary": "check failed", "failure": {"class": "compile_error", "data": {"stage": "verify", "output": "error[E0308]"}}})).await;
        assert!(output(&ok).is_object(), "{ok}");
        assert_eq!(status().await.unwrap(), "failed");
        let (class, data): (String, serde_json::Value) = sqlx::query_as("SELECT class, data FROM agent_run_failure WHERE run_id = $1").bind(fixture.run_id).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!((class.as_str(), data["output"].as_str()), ("compile_error", Some("error[E0308]")));
    }

    /// Live stand 2026-09-26: the proposal an agent wrote was approved and merged, and adoption answered
    /// "proposal queue is blocked: change has no repository scope": the change came without `scope.yaml`.
    /// A proposal, whoever wrote it, names the repository it is implemented in, and the file is one the
    /// platform's own reader understands.
    #[tokio::test]
    async fn a_proposal_names_the_repository_it_is_implemented_in_in_a_scope_file_the_platform_can_read() {
        let fixture = proposal_fixture(false).await;
        the_run_reads_seed_txt(&fixture).await;
        let created = output(&submit(&fixture, "proposal-1", a_real_proposal(&fixture.ids)).await);
        assert_eq!(created["outcome"], "created", "{created}");
        let commit = common::Oid::new(created["commit"].as_str().unwrap().to_owned()).unwrap();
        let scope = fixture.git_backend.read_blob_at_path(fixture.repo_id, commit, "openspec/changes/show-model/scope.yaml").await.unwrap().expect("the proposal carries scope.yaml");
        let repositories = crate::spec_import::scope_repository_ids("show-model", &String::from_utf8(scope).unwrap()).expect("the platform reads its own scope file");
        assert_eq!(repositories, vec![fixture.repo_id.as_uuid()]);
    }

    /// The person approves what the agent wrote, and exactly that: the session names the version the
    /// proposal put forward, unapproved; approving it is a separate human act; an edited proposal
    /// is another version and the old approval no longer matches it.
    #[tokio::test]
    async fn a_proposal_puts_forward_a_version_that_is_unapproved_until_a_person_approves_exactly_it() {
        let fixture = proposal_fixture(false).await;
        the_run_reads_seed_txt(&fixture).await;
        let created = submit(&fixture, "proposal-1", a_real_proposal(&fixture.ids)).await;
        assert_eq!(output(&created)["outcome"], "created", "{created}");
        assert_eq!(proposal_merge_requests(&fixture).await, 1);

        let session = fixture.state.conversations.get_session(fixture.session_id).await.unwrap();
        let (intent, spec) = (session.intent_sha.clone().unwrap(), session.spec_sha.clone().unwrap());
        assert_ne!(intent, "intent-v1", "the session now names the agent's version");
        assert!(!fixture.state.conversations.has_version_approval(fixture.session_id, &intent, &spec).await.unwrap(), "nobody approved it yet");
        // What adoption will look for is the provenance pair, and it is the session's.
        let events = fixture.state.conversations.list_events(fixture.session_id, 0, 500).await.unwrap();
        let provenance = events.iter().find(|e| e.payload["action"] == "proposal_created").unwrap();
        assert_eq!((provenance.payload["intent_sha"].as_str(), provenance.payload["spec_sha"].as_str()), (Some(intent.as_str()), Some(spec.as_str())));

        fixture.state.conversations.approve_version(fixture.session_id, &intent, &spec, &intent, &spec, "human-reviewer", "human", "approval-agent-1", None, &serde_json::json!({}), &[]).await.unwrap();
        assert!(fixture.state.conversations.has_version_approval(fixture.session_id, &intent, &spec).await.unwrap());

        // A different proposal is a different version: the approval given does not carry over.
        let mut edited = a_real_proposal(&fixture.ids);
        edited["intent"] = serde_json::json!("# Another intent\n");
        edited["slug"] = serde_json::json!("show-model-again");
        let (run_id, grant) = new_proposal_run(&fixture).await;
        read_seed_txt_for_run(&fixture, run_id, &grant).await;
        let again = submit_for_run(&fixture, run_id, &grant, "proposal-2", edited).await;
        assert_eq!(output(&again)["outcome"], "created", "{again}");
        let after = fixture.state.conversations.get_session(fixture.session_id).await.unwrap();
        assert_ne!(after.intent_sha.as_deref(), Some(intent.as_str()));
        assert!(!fixture.state.conversations.has_version_approval(fixture.session_id, after.intent_sha.as_deref().unwrap(), after.spec_sha.as_deref().unwrap()).await.unwrap());
    }

    /// REQ-AAP-007: the template path is still there for a person, and says what it is.
    #[tokio::test]
    async fn the_template_path_marks_its_result_as_a_skeleton() {
        let fixture = proposal_fixture(true).await;
        let human = authenticated_as(&fixture.pool, &sqlx::query_scalar::<_, String>("SELECT subject FROM conversation_session WHERE id = $1").bind(fixture.session_id).fetch_one(&fixture.pool).await.unwrap()).await;
        let (status, response) = post_json_as(
            &fixture.app,
            Some(&human),
            &format!("/repos/{}/conversations/{}/proposal", fixture.repo_id, fixture.session_id),
            serde_json::json!({ "client_event_id": "skeleton-1", "slug": "skeleton-change", "title": "Skeleton" }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{response}");
        let (authored,): (Option<String>,) = sqlx::query_as("SELECT payload->>'authored' FROM conversation_event WHERE session_id = $1 AND client_event_id = 'skeleton-1'").bind(fixture.session_id).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!(authored.as_deref(), Some("skeleton"));
    }

    #[tokio::test]
    async fn merged_approved_proposal_reconciles_once_after_repeated_delivery() {
        merged_proposal_scenario(false, false, false).await;
    }

    /// The sweep reads durable state, not branches: a proposal that is approved but not merged yet is not adopted
    /// by any number of sweeps, and once it is merged it is adopted once.
    #[tokio::test]
    async fn an_approved_proposal_that_is_not_merged_is_adopted_by_no_sweep_and_once_it_is_merged_once() {
        merged_proposal_scenario(false, false, true).await;
    }

    /// A person edits the proposal on its branch after approving it and then merges: what is merged is not
    /// what was approved, so the queue refuses and nothing is adopted. The branch is still there.
    #[tokio::test]
    async fn a_proposal_edited_on_its_branch_after_approval_does_not_reach_the_queue() {
        merged_proposal_scenario(false, true, false).await;
    }

    /// The same edit, and the branch is deleted after the merge, so the branch tip can no longer be compared
    /// with the approved commit: the merged file is compared with the approved one instead.
    #[tokio::test]
    async fn a_proposal_edited_after_approval_and_merged_with_its_branch_deleted_does_not_reach_the_queue() {
        merged_proposal_scenario(true, true, false).await;
    }

    /// Live stand 2026-09-26: the person merged the proposal and deleted its branch, which is what one
    /// does after a merge, and adoption never happened: it asked for the branch to still exist.
    #[tokio::test]
    async fn a_merged_proposal_whose_branch_was_deleted_afterwards_is_still_adopted() {
        merged_proposal_scenario(true, false, false).await;
    }

    async fn merged_proposal_scenario(delete_branch_after_merge: bool, edit_after_approval: bool, sweep_before_merge: bool) {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let system_id = common::OrgId::generate();
        state.organizations.create_organization(
            system_id, None, "Proposal adoption test system",
            common::OrgSlug::new(format!("proposal_test_{}", Uuid::new_v4().simple())).unwrap(),
        ).await.unwrap();
        state.organizations.update_project_fields(system_id, metadata::OrgKind::System, None).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        let bare_path = state.storage.repo_dir(repo_id);
        state.metadata.create_repository(
            repo_id,
            common::RepoPath::new(format!("proposal-adoption-{}", Uuid::new_v4().simple())).unwrap(),
            Some(system_id.as_uuid()),
            &bare_path.to_string_lossy(),
        ).await.unwrap();
        bind_and_invalidate(&state, system_id, "human-reviewer", metadata::Role::Owner, metadata::Effect::Allow).await;
        let checkout = tempfile::tempdir().unwrap();
        let checkout_path = checkout.path().to_string_lossy().into_owned();
        run_git(&["init", "-b", "main"], &checkout_path).await;
        run_git(&["config", "user.name", "Integration Test"], &checkout_path).await;
        run_git(&["config", "user.email", "integration@example.invalid"], &checkout_path).await;
        run_git(&["commit", "--allow-empty", "-m", "initial"], &checkout_path).await;
        let bare_url = bare_path.to_string_lossy().into_owned();
        run_git(&["remote", "add", "origin", &bare_url], &checkout_path).await;
        run_git(&["push", "origin", "HEAD:refs/heads/main"], &checkout_path).await;
        let base_sha = rev_parse(&checkout_path, "HEAD").await;

        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)")
            .bind(repo_id.as_uuid()).bind(system_id.as_uuid()).bind("fixture-spec-sha")
            .execute(&pool).await.unwrap();
        let slug = format!("approved-change-{}", Uuid::new_v4().simple());
        // The change as the importer projects it. In the deleted-branch variant it names no repository at
        // first (as the live proposal did, having no scope.yaml): adoption is blocked, the person deletes the
        // merged branch, and only then does the scope appear.
        let change = |repositories: Vec<Uuid>| spec::ParsedChangeInput {
            slug: slug.clone(),
            title: Some("Approved implementation".to_string()),
            proposal: Some("Implement one real task".to_string()),
            created_from_sha: base_sha.clone(),
            archived_at: None, change_class: None,
            repository_ids: repositories,
            deltas: vec![],
            tasks: vec![spec::ChangeTask::new(Some("Implementation".to_string()), Some("1.1".to_string()), "Implement the accepted behavior".to_string(), false, None)],
        };
        let initial_scope = if delete_branch_after_merge && !edit_after_approval { Vec::new() } else { vec![repo_id.as_uuid()] };
        state.spec.replace_changes(repo_id, system_id.as_uuid(), &[change(initial_scope)]).await.unwrap();
        let spec_change_id: Uuid = sqlx::query_scalar("SELECT id FROM spec_change WHERE system_id = $1 AND slug = $2")
            .bind(system_id.as_uuid()).bind(&slug).fetch_one(&pool).await.unwrap();

        let intent_sha = "intent-version-1";
        let spec_sha = "spec-version-1";
        let session = state.conversations.create_session(metadata::NewConversationSession {
            repo_id, subject: "human-reviewer".to_string(), title: Some("Approve implementation".to_string()),
            mode: metadata::ConversationMode::Intent, intent_sha: Some(intent_sha.to_string()), spec_sha: Some(spec_sha.to_string()),
        }).await.unwrap();
        state.conversations.approve_version(
            session.id, intent_sha, spec_sha, intent_sha, spec_sha, "human-reviewer", "human", "approval-1", None,
            &serde_json::json!({}), &[],
        ).await.unwrap();

        let branch = format!("agent/proposal/{}/{}", session.id, slug);
        let base_oid = common::Oid::new(base_sha.clone()).unwrap();
        let tree = state.git_backend.write_tree_with_files(repo_id, base_oid.clone(), &[git::FileOp::Write {
            path: "openspec/changes/accepted/proposal.md".to_string(), mode: git::FileMode::Regular,
            content: b"approved proposal
".to_vec(),
        }]).await.unwrap();
        let approved_commit = state.git_backend.create_commit(
            repo_id, tree, std::slice::from_ref(&base_oid),
            git::Signature { name: "human-reviewer".to_string(), email: "reviewer@example.invalid".to_string() },
            "approved proposal",
        ).await.unwrap();
        state.git_backend.update_ref(
            repo_id, &format!("refs/heads/{branch}"), common::Oid::new("0".repeat(40)).unwrap(), approved_commit.clone(),
        ).await.unwrap();

        if edit_after_approval {
            // One byte of the approved file changes on the branch after the approval was given.
            let edited_tree = state.git_backend.write_tree_with_files(repo_id, approved_commit.clone(), &[git::FileOp::Write {
                path: "openspec/changes/accepted/proposal.md".to_string(), mode: git::FileMode::Regular,
                content: b"approved proposal, edited
".to_vec(),
            }]).await.unwrap();
            let edited_commit = state.git_backend.create_commit(
                repo_id, edited_tree, std::slice::from_ref(&approved_commit),
                git::Signature { name: "human-reviewer".to_string(), email: "reviewer@example.invalid".to_string() },
                "edit after approval",
            ).await.unwrap();
            state.git_backend.update_ref(repo_id, &format!("refs/heads/{branch}"), approved_commit.clone(), edited_commit.clone()).await.unwrap();
        }

        let mr_id = Uuid::new_v4();
        state.merge_requests.create(
            mr_id, repo_id, "main", repo_id, &branch, "Approved implementation", "", "human-reviewer", false, None,
        ).await.unwrap();
        state.conversations.append_event(metadata::NewConversationEvent {
            session_id: session.id, client_event_id: "proposal-created".to_string(), kind: "provenance".to_string(),
            actor_subject: "human-reviewer".to_string(), payload: serde_json::json!({
                "action": "proposal_created", "session_id": session.id, "branch": branch,
                "commit": approved_commit.to_string(), "merge_request_id": mr_id,
                "intent_sha": intent_sha, "spec_sha": spec_sha,
                "artifact_paths": ["openspec/changes/accepted/proposal.md"]
            }),
        }).await.unwrap();
        if sweep_before_merge {
            // An approved proposal that is not merged yet is a draft: the coordinator's sweep adopts nothing from it,
            // however often it runs.
            crate::proposal_adoption::reconcile_all_merged_proposals(&state).await.unwrap();
            crate::proposal_adoption::reconcile_all_merged_proposals(&state).await.unwrap();
            let held: (String, i32) = sqlx::query_as("SELECT state, attempts FROM proposal_adoption_work WHERE merge_request_id = $1")
                .bind(mr_id).fetch_one(&pool).await.unwrap();
            assert_eq!(held.0, "blocked", "a permanently mismatched approval is held instead of retried");
            crate::proposal_adoption::reconcile_all_merged_proposals(&state).await.unwrap();
            let held_again: (String, i32) = sqlx::query_as("SELECT state, attempts FROM proposal_adoption_work WHERE merge_request_id = $1")
                .bind(mr_id).fetch_one(&pool).await.unwrap();
            assert_eq!(held_again, held, "an unchanged blocked proposal is not claimed again");
            let plans: i64 = sqlx::query_scalar("SELECT count(*) FROM spec_execution_plan WHERE spec_change_id = $1").bind(spec_change_id).fetch_one(&pool).await.unwrap();
            let tasks: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_task WHERE spec_change_task_id IN (SELECT id FROM spec_change_task WHERE spec_change_id = $1)").bind(spec_change_id).fetch_one(&pool).await.unwrap();
            assert_eq!((plans, tasks), (0, 0), "nothing is planned or adopted from a proposal that is not merged");
        }
        let human = authenticated_as(&pool, "human-reviewer").await;
        let app = build_app(state.clone());
        let (merge_status, merge_response) = post_json_as(
            &app,
            Some(&human),
            &format!("/repos/{repo_id}/merge-requests/{mr_id}/merge"),
            serde_json::json!({}),
        ).await;
        assert_eq!(merge_status, StatusCode::OK, "the normal Merge Gate and merge route must perform this proposal merge: {merge_response}");
        assert_eq!(merge_response["status"], "merged");
        if edit_after_approval {
            if delete_branch_after_merge {
                let tip = state.git_backend.list_refs(repo_id).await.unwrap().into_iter().find(|r| r.name == format!("refs/heads/{branch}")).expect("the edited branch still exists after the merge").target;
                state.git_backend.update_ref(repo_id, &format!("refs/heads/{branch}"), tip, common::Oid::new("0".repeat(40)).unwrap()).await.unwrap();
            }
            let mr_uuid = mr_id;
            let refused = crate::proposal_adoption::reconcile_merged_proposal(&state, mr_uuid).await.expect_err("a proposal edited after its approval must not be adopted");
            assert!(refused.to_string().contains("proposal queue is blocked"), "the refusal names the blocked queue: {refused}");
            crate::proposal_adoption::reconcile_all_merged_proposals(&state).await.unwrap();
            let plans: i64 = sqlx::query_scalar("SELECT count(*) FROM spec_execution_plan WHERE spec_change_id = $1").bind(spec_change_id).fetch_one(&pool).await.unwrap();
            let tasks: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_task WHERE spec_change_task_id IN (SELECT id FROM spec_change_task WHERE spec_change_id = $1)").bind(spec_change_id).fetch_one(&pool).await.unwrap();
            assert_eq!((plans, tasks), (0, 0), "nothing is planned or adopted from a proposal that is not what was approved");
            return;
        }
        if delete_branch_after_merge {
            state.git_backend.update_ref(repo_id, &format!("refs/heads/{branch}"), approved_commit.clone(), common::Oid::new("0".repeat(40)).unwrap()).await.unwrap();
            assert!(!state.git_backend.list_refs(repo_id).await.unwrap().iter().any(|r| r.name == format!("refs/heads/{branch}")), "the branch is gone");
            let plans: i64 = sqlx::query_scalar("SELECT count(*) FROM spec_execution_plan WHERE spec_change_id = $1").bind(spec_change_id).fetch_one(&pool).await.unwrap();
            let tasks_before: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_task WHERE spec_change_task_id IN (SELECT id FROM spec_change_task WHERE spec_change_id = $1)").bind(spec_change_id).fetch_one(&pool).await.unwrap();
            assert_eq!(tasks_before, 0, "with no repository scope nothing was adopted (plan rows: {plans})");
            state.spec.replace_changes(repo_id, system_id.as_uuid(), &[change(vec![repo_id.as_uuid()])]).await.unwrap();
        }

        // Re-delivery (or restart recovery) must be safe after any prior partial progress.
        crate::proposal_adoption::reconcile_all_merged_proposals(&state).await.unwrap();
        crate::proposal_adoption::reconcile_all_merged_proposals(&state).await.unwrap();

        let plan_count: i64 = sqlx::query_scalar("SELECT count(*) FROM spec_execution_plan WHERE spec_change_id = $1")
            .bind(spec_change_id).fetch_one(&pool).await.unwrap();
        let task_count: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_task WHERE spec_change_task_id IN (SELECT id FROM spec_change_task WHERE spec_change_id = $1)")
            .bind(spec_change_id).fetch_one(&pool).await.unwrap();
        let dispatch_count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM outbox WHERE topic = $1 AND event_key = (SELECT id::text FROM agent_task WHERE spec_change_task_id IN (SELECT id FROM spec_change_task WHERE spec_change_id = $2) LIMIT 1) AND payload->>'old_status' = 'created' AND payload->>'new_status' = 'open'",
        ).bind(events::TASK_STATUS_CHANGED_TOPIC).bind(spec_change_id).fetch_one(&pool).await.unwrap();
        assert_eq!(plan_count, 1, "reconciliation must create one immutable execution plan");
        assert_eq!(task_count, 1, "reconciliation must adopt the checklist item once");
        assert_eq!(dispatch_count, 1, "reconciliation must publish one claimable-task dispatch event");
        let completed: (String, i32) = sqlx::query_as("SELECT state, attempts FROM proposal_adoption_work WHERE merge_request_id = $1")
            .bind(mr_id).fetch_one(&pool).await.unwrap();
        assert_eq!(completed.0, "completed", "successful adoption has a durable terminal state");
        crate::proposal_adoption::reconcile_all_merged_proposals(&state).await.unwrap();
        let completed_again: (String, i32) = sqlx::query_as("SELECT state, attempts FROM proposal_adoption_work WHERE merge_request_id = $1")
            .bind(mr_id).fetch_one(&pool).await.unwrap();
        assert_eq!(completed_again, completed, "a later sweep does not reprocess a completed proposal");
    }

    /// The proposal repository's System, its owning org, and its path — what a
    /// multi-repository scope test needs before it can add a second member.
    async fn proposal_scope_context(fixture: &ProposalFixture) -> (Uuid, common::OrgId, String) {
        let (system_id, org_id, path): (Uuid, Uuid, String) = sqlx::query_as(
            "SELECT sr.system_id, r.org_id, r.path FROM system_repository sr JOIN repository r ON r.id = sr.repo_id WHERE sr.repo_id = $1 LIMIT 1",
        )
        .bind(fixture.repo_id.as_uuid())
        .fetch_one(&fixture.pool)
        .await
        .unwrap();
        (system_id, common::OrgId::new(org_id), path)
    }

    /// One checklist line per repository, each naming its path in the group.
    fn tasks_bound_to(ids: &[String], paths: &[&str]) -> String {
        let mut out = String::from("## 1. Реализация\n\n");
        for (index, path) in paths.iter().enumerate() {
            out.push_str(&format!(
                "- [ ] 1.{} Показать модель под ответом explorer'а для части {} в этом репозитории (Sonnet; {}; репозиторий: {}; доказательство: тест проверяет; ловушка: нет)\n",
                index + 1,
                index + 1,
                ids[0],
                path
            ));
        }
        out
    }

    /// Client defect: `submit_proposal` always wrote `scope.yaml` with only the
    /// proposal repository. A change that spans several implementation
    /// repositories could not be created through the supported flow at all —
    /// the workaround was to edit the file in Git after approval, which left
    /// the approval pin on an older commit.
    #[tokio::test]
    async fn proposal_scope_declares_every_repository_of_a_system() {
        let fixture = proposal_fixture(true).await;
        the_run_reads_seed_txt(&fixture).await;
        let (system_id, org_id, own_path) = proposal_scope_context(&fixture).await;
        let other_path = format!("impl-{}", Uuid::new_v4().simple());
        let other = create_repo_in_org(&fixture.state, org_id, &other_path).await;
        fixture.state.system_repositories.add(common::OrgId::new(system_id), other, metadata::SystemRepositoryRole::Implementation).await.unwrap();

        let mut proposal = a_real_proposal(&fixture.ids);
        proposal["tasks"] = serde_json::json!(tasks_bound_to(&fixture.ids, &[&own_path, &other_path]));
        proposal["repositories"] = serde_json::json!([fixture.repo_id.as_uuid(), other.as_uuid()]);

        let written = output(&submit(&fixture, "proposal-scope", proposal.clone()).await);
        assert_eq!(written["outcome"], "created", "{written}");
        assert_eq!(written["repositories"], serde_json::json!([fixture.repo_id.as_uuid(), other.as_uuid()]), "{written}");

        let commit = common::Oid::new(written["commit"].as_str().unwrap().to_owned()).unwrap();
        let blob = fixture.git_backend.read_blob_at_path(fixture.repo_id, commit, "openspec/changes/show-model/scope.yaml").await.unwrap().expect("the proposal carries scope.yaml");
        assert_eq!(spec::parse_scope_file(&String::from_utf8_lossy(&blob)).unwrap(), vec![fixture.repo_id.as_uuid(), other.as_uuid()], "scope.yaml names both repositories, in the declared order");

        let retry = output(&submit(&fixture, "proposal-scope", proposal).await);
        assert_eq!(retry["repositories"], written["repositories"], "a lost-response retry reports the same scope");
    }

    /// Naming a repository the System does not own is a repair problem, and a
    /// repair may replace the scope together with its patches — otherwise a
    /// wrong scope would force a whole new run.
    #[tokio::test]
    async fn proposal_scope_repair_drops_a_repository_outside_the_system() {
        let fixture = proposal_fixture(true).await;
        the_run_reads_seed_txt(&fixture).await;
        let (_, org_id, _) = proposal_scope_context(&fixture).await;
        let stray_path = format!("stray-{}", Uuid::new_v4().simple());
        let stray = create_repo_in_org(&fixture.state, org_id, &stray_path).await; // exists, but is in no System

        let mut proposal = a_real_proposal(&fixture.ids);
        proposal["repositories"] = serde_json::json!([fixture.repo_id.as_uuid(), stray.as_uuid()]);
        let first = output(&submit(&fixture, "proposal-stray", proposal).await);
        assert_eq!(first["outcome"], "repair", "{first}");
        assert!(first["problems"].as_array().unwrap().iter().any(|problem| problem["code"] == "repository_scope_outside_system" && problem["subject"] == stray_path), "{first}");

        let second = output(&call_as_run(&fixture, "submit_proposal", serde_json::json!({
            "repo_id": fixture.repo_id.as_uuid(), "session_id": fixture.session_id, "agent_run_id": fixture.run_id,
            "client_event_id": "proposal-stray-repair",
            "repositories": [fixture.repo_id.as_uuid()],
            "repair": { "expected_candidate_hash": first["candidate_hash"], "patches": [] }
        })).await);
        assert_eq!(second["outcome"], "created", "{second}");
        assert_eq!(second["repositories"], serde_json::json!([fixture.repo_id.as_uuid()]), "the repair wrote the corrected scope");
    }

    /// A repository listed twice would make one tasks.md line's position
    /// ambiguous; the scope is refused instead of silently de-duplicated.
    #[tokio::test]
    async fn proposal_scope_refuses_a_repository_declared_twice() {
        let fixture = proposal_fixture(true).await;
        let mut proposal = a_real_proposal(&fixture.ids);
        proposal["repositories"] = serde_json::json!([fixture.repo_id.as_uuid(), fixture.repo_id.as_uuid()]);
        let first = output(&submit(&fixture, "proposal-duplicate", proposal).await);
        assert_eq!(first["outcome"], "repair", "{first}");
        assert!(first["problems"].as_array().unwrap().iter().any(|problem| problem["code"] == "repository_scope_duplicate"), "{first}");
    }

    /// The binding check now runs at submit time, against the scope that will
    /// be written: a line that names no repository fails here with its line
    /// number, instead of surfacing only when adoption cannot place it.
    #[tokio::test]
    async fn proposal_scope_refuses_a_line_without_its_repository_binding() {
        let fixture = proposal_fixture(true).await;
        let (system_id, org_id, _) = proposal_scope_context(&fixture).await;
        let other_path = format!("impl-{}", Uuid::new_v4().simple());
        let other = create_repo_in_org(&fixture.state, org_id, &other_path).await;
        fixture.state.system_repositories.add(common::OrgId::new(system_id), other, metadata::SystemRepositoryRole::Implementation).await.unwrap();

        let mut proposal = a_real_proposal(&fixture.ids);
        proposal["repositories"] = serde_json::json!([fixture.repo_id.as_uuid(), other.as_uuid()]);
        let first = output(&submit(&fixture, "proposal-unbound", proposal).await);
        assert_eq!(first["outcome"], "repair", "{first}");
        let binding = first["problems"].as_array().unwrap().iter().find(|problem| problem["code"] == "task_repository_binding").unwrap_or_else(|| panic!("{first}"));
        assert_eq!(binding["subject"], "tasks.md:3");
        assert!(binding["detail"].as_str().unwrap().contains("repository binding is required"), "{first}");
    }

    /// Client defect, part two: an amendment of a merged multi-repository change
    /// must not silently narrow `scope.yaml` to the proposal repository. The
    /// amendment's own approval is what covers an explicit new scope; omitting
    /// the list means "keep what the change already has".
    #[tokio::test]
    async fn an_amendment_without_a_scope_keeps_the_changes_current_repositories() {
        let fixture = proposal_fixture(true).await;
        the_run_reads_seed_txt(&fixture).await;
        let first = output(&submit(&fixture, "proposal-1", a_real_proposal(&fixture.ids)).await);
        assert_eq!(first["outcome"], "created", "{first}");
        let mr_id = Uuid::parse_str(first["merge_request_id"].as_str().unwrap()).unwrap();
        let base_sha = first["commit"].as_str().unwrap().to_owned();

        // The change is now imported with two repositories and its tasks name both.
        let (system_id, org_id, own_path) = proposal_scope_context(&fixture).await;
        let other_path = format!("impl-{}", Uuid::new_v4().simple());
        let other = create_repo_in_org(&fixture.state, org_id, &other_path).await;
        fixture.state.system_repositories.add(common::OrgId::new(system_id), other, metadata::SystemRepositoryRole::Implementation).await.unwrap();
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)")
            .bind(fixture.repo_id.as_uuid()).bind(system_id).bind(&base_sha).execute(&fixture.pool).await.unwrap();
        fixture.state.spec.replace_changes(fixture.repo_id, system_id, &[spec::ParsedChangeInput {
            slug: "show-model".to_string(),
            title: Some("Показывать модель ответа".to_string()),
            proposal: Some("Показывать модель ответа под сообщением".to_string()),
            created_from_sha: base_sha.clone(),
            archived_at: None, change_class: None,
            repository_ids: vec![fixture.repo_id.as_uuid(), other.as_uuid()],
            deltas: vec![],
            tasks: spec::parse_tasks(&tasks_bound_to(&fixture.ids, &[&own_path, &other_path])).unwrap(),
        }]).await.unwrap();

        // The merged state is the amendment request's precondition; the merge itself
        // is covered by the full amendment test above.
        sqlx::query("UPDATE merge_request SET status = 'merged', merge_commit_oid = $2 WHERE id = $1")
            .bind(mr_id).bind(&base_sha).execute(&fixture.pool).await.unwrap();

        // The merged proposal's current intent/spec pair needs explicit approval before an amendment task is queued.
        let session = fixture.state.conversations.get_session(fixture.session_id).await.unwrap();
        let intent_sha = session.intent_sha.as_deref().expect("the proposal has a current intent version");
        let spec_sha = session.spec_sha.as_deref().expect("the proposal has a current spec version");
        fixture.state.conversations.approve_version(
            session.id,
            intent_sha,
            spec_sha,
            intent_sha,
            spec_sha,
            &fixture.subject,
            "human",
            "approve-merged-proposal-amendment",
            None,
            &serde_json::json!({}),
            &[],
        ).await.unwrap();

        let human = authenticated_as(&fixture.pool, &fixture.subject).await;
        let (status, amendment) = post_json_as(
            &fixture.app,
            Some(&human),
            &format!("/repos/{}/conversations/{}/proposal-request", fixture.repo_id, fixture.session_id),
            serde_json::json!({
                "client_event_id": "amendment-scope-1",
                "instruction": "Expand the accepted plan to the second implementation repository",
                "amendment_target": {"merge_request_id": mr_id, "expected_base_sha": base_sha}
            }),
        ).await;
        assert_eq!(status, StatusCode::CREATED, "{amendment}");
        assert_eq!(amendment["request_mode"], "amendment");
        let amendment_task = Uuid::parse_str(amendment["task_id"].as_str().unwrap()).unwrap();

        let sid = mcp_initialize(&fixture.app).await;
        let claimed = mcp_call_tool(&fixture.app, &sid, Some(&fixture.agent_bearer), "claim_task", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "task_id": amendment_task })).await;
        assert!(claimed["result"]["structuredContent"].is_object(), "{claimed}");
        let operations = fixture.state.spec.ensure_operations_change(fixture.repo_id).await.unwrap();
        let made = mcp_call_tool(&fixture.app, &sid, Some(&fixture.agent_bearer), "create_agent_run", serde_json::json!({
            "repo_id": fixture.repo_id.as_uuid(), "harness": "propose-test", "agent_task_id": amendment_task, "repository_change_id": operations.id
        })).await;
        let run = &made["result"]["structuredContent"];
        let grant = format!("Bearer {}", run["grant_token"].as_str().unwrap_or_else(|| panic!("the amendment run is created: {made}")));
        let run_id = Uuid::parse_str(run["id"].as_str().unwrap()).unwrap();
        read_seed_txt_for_run(&fixture, run_id, &grant).await;

        let mut amended = a_real_proposal(&fixture.ids);
        amended["tasks"] = serde_json::json!(tasks_bound_to(&fixture.ids, &[&own_path, &other_path]));
        amended["proposal"] = serde_json::json!("# Why\nThe accepted plan now covers both implementation repositories.");
        // Deliberately no `repositories`: an amendment keeps the change's current scope.
        let publication = output(&submit_for_run(&fixture, run_id, &grant, "amendment-scope-publish-1", amended).await);
        assert_eq!(publication["outcome"], "created", "{publication}");
        assert_eq!(publication["repositories"], serde_json::json!([fixture.repo_id.as_uuid(), other.as_uuid()]), "the amendment inherited the change's scope: {publication}");

        let commit = common::Oid::new(publication["commit"].as_str().unwrap().to_owned()).unwrap();
        let blob = fixture.git_backend.read_blob_at_path(fixture.repo_id, commit, "openspec/changes/show-model/scope.yaml").await.unwrap().expect("the amendment carries scope.yaml");
        assert_eq!(spec::parse_scope_file(&String::from_utf8_lossy(&blob)).unwrap(), vec![fixture.repo_id.as_uuid(), other.as_uuid()], "an inherited scope is not narrowed by the amendment");
    }
