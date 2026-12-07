use super::*;

/// managed-agent-operability 3.1 (REQ-MAR-002): a human recovery request is
/// idempotent and leaves the active task frozen until the controller confirms
/// that its operation has stopped.
#[tokio::test]
async fn managed_recovery_is_human_only_idempotent_and_waits_for_controller_confirmation() {
    let fixture = proposal_fixture(false).await;
    let repo = fixture.repo_id.as_uuid();
    let call = |token: String, name: &'static str, args: serde_json::Value| {
        let app = fixture.app.clone();
        async move {
            let session = mcp_initialize(&app).await;
            mcp_call_tool(&app, &session, Some(&token), name, args).await
        }
    };
    let change_id = output(&call(fixture.agent_bearer.clone(), "ensure_operations_change", serde_json::json!({"repo_id": repo})).await)
        ["repository_change_id"].as_str().unwrap().to_owned();
    let task_id = output(&call(fixture.agent_bearer.clone(), "create_task", serde_json::json!({"repo_id": repo, "title": "recover managed execution", "repository_change_id": change_id})).await)
        ["id"].as_str().unwrap().to_owned();
    output(&call(fixture.agent_bearer.clone(), "claim_task", serde_json::json!({"repo_id": repo, "task_id": task_id})).await);
    let run = output(&call(fixture.agent_bearer.clone(), "create_agent_run", serde_json::json!({"repo_id": repo, "harness": "recovery-test", "repository_change_id": change_id, "agent_task_id": task_id})).await).clone();
    let run_id = run["id"].as_str().unwrap().to_owned();
    sqlx::query("INSERT INTO managed_job_intent (repo_id, task_id, dedup_key, operation_key, profile_id, profile_version, state, run_id) VALUES ($1, $2, $3, $3, 'recovery-test', 1, 'run_created', $4)")
        .bind(repo).bind(task_id.parse::<Uuid>().unwrap()).bind(format!("managed:{repo}:{task_id}")).bind(run_id.parse::<Uuid>().unwrap())
        .execute(&fixture.pool).await.unwrap();
    let revision: i64 = sqlx::query_scalar("SELECT revision FROM agent_task WHERE id = $1").bind(task_id.parse::<Uuid>().unwrap()).fetch_one(&fixture.pool).await.unwrap();
    let idempotency_key = format!("recovery-{}", Uuid::new_v4());
    let request = serde_json::json!({"expected_revision": revision, "run_id": run_id, "idempotency_key": idempotency_key, "reason": "lost submit response; stop before retry"});
    let path = format!("/repos/{repo}/tasks/{task_id}/recoveries");
    let agent_rest = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", fixture.agent_bearer.strip_prefix("Bearer ").unwrap())));
    let (status, refused) = post_json_as(&fixture.app, Some(&agent_rest), &path, request.clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "a managed run cannot issue human recovery: {refused}");

    let human = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!(
        "git:{}", auth::pat::create(&fixture.pool, &fixture.subject, "recovery operator", None).await.unwrap().token
    )));
    let (status, recovery) = post_json_as(&fixture.app, Some(&human), &path, request.clone()).await;
    assert_eq!(status, StatusCode::ACCEPTED, "reserve recovery without prematurely reopening: {recovery}");
    assert_eq!(recovery["status"], "requested", "{recovery}");
    assert_eq!(recovery["run_id"], run_id, "{recovery}");
    let confirmation_path = format!("{path}/{}/confirmation", recovery["id"].as_str().unwrap());
    let (status, refusal) = post_json_as(&fixture.app, Some(&human), &confirmation_path, serde_json::json!({})).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "a human PAT cannot impersonate the controller stop acknowledgement: {refusal}");
    let (status, repeated) = post_json_as(&fixture.app, Some(&human), &path, request).await;
    assert_eq!(status, StatusCode::ACCEPTED, "same idempotency key returns same recovery: {repeated}");
    assert_eq!(repeated["id"], recovery["id"], "{repeated}");
    let (task_status, claimant): (String, Option<String>) = sqlx::query_as("SELECT status, claimed_by FROM agent_task WHERE id = $1")
        .bind(task_id.parse::<Uuid>().unwrap()).fetch_one(&fixture.pool).await.unwrap();
    assert_eq!((task_status.as_str(), claimant.as_deref()), ("in_progress", Some(fixture.subject.as_str())), "controller confirmation owns the release boundary");
}

/// managed-agent-operability 2.2 (REQ-MAR-001): one backend projection for REST, MCP and the UI.
/// The task's whole current diagnostic picture in one answer: the chain's state with its honest
/// last_error and retry time, the latest diagnostic fact of every operation (found without paging
/// through the history), and every run of the task, a manual run marked as one. Traps: a `created`
/// run stays `created` however old it is, a task that has no run yet still reads, and no catalog
/// snapshot or other private detail travels with the safe facts.
#[tokio::test]
async fn the_task_diagnostics_projection_answers_rest_and_mcp_with_the_same_picture() {
    let fixture = proposal_fixture(false).await;
    let repo = fixture.repo_id.as_uuid();
    let call = |token: String, name: &'static str, args: serde_json::Value| {
        let app = fixture.app.clone();
        async move {
            let session = mcp_initialize(&app).await;
            mcp_call_tool(&app, &session, Some(&token), name, args).await
        }
    };
    let change_id = output(&call(fixture.agent_bearer.clone(), "ensure_operations_change", serde_json::json!({"repo_id": repo})).await)
        ["repository_change_id"].as_str().unwrap().to_owned();
    let task = output(&call(fixture.agent_bearer.clone(), "create_task", serde_json::json!({"repo_id": repo, "title": "diagnostics projection", "repository_change_id": change_id})).await)
        ["id"].as_str().unwrap().parse::<Uuid>().unwrap();
    output(&call(fixture.agent_bearer.clone(), "claim_task", serde_json::json!({"repo_id": repo, "task_id": task})).await);

    // A chain waiting for the model provider, with a reserved retry that has not come due yet.
    let operation_key = format!("managed:{repo}:{task}");
    // A managed run still in `created` -- two days old: its age must not be read as a failure.
    let managed_run = Uuid::new_v4();
    sqlx::query("INSERT INTO agent_run (id, repo_id, agent_task_id, subject, token_kind, harness, status, created_at) \
                 VALUES ($1, $2, $3, 'controller', 'agent', 'managed', 'created', now() - interval '2 days')")
        .bind(managed_run).bind(repo).bind(task).execute(&fixture.pool).await.unwrap();
    let intent = Uuid::new_v4();
    sqlx::query("INSERT INTO managed_job_intent (id, repo_id, task_id, dedup_key, operation_key, profile_id, profile_version, attempt, state, run_id, last_error) \
                 VALUES ($1, $2, $3, $4, $4, 'weak', 1, 1, 'blocked', $5, $6)")
        .bind(intent).bind(repo).bind(task).bind(&operation_key).bind(managed_run)
        .bind("the model provider's limit is reached; this attempt starts in 3600 seconds")
        .execute(&fixture.pool).await.unwrap();
    sqlx::query("INSERT INTO managed_job_retry (intent_id, repo_id, task_id, attempt, parent_run_id, child_run_id, operation_key, profile_id, profile_version, profile_attempt, escalation_level, root_profile_id, root_profile_version, state, not_before) \
                 VALUES ($1, $2, $3, 2, $4, $5, $6, 'strong', 2, 1, 1, 'weak', 1, 'reserved', now() + interval '1 hour')")
        .bind(intent).bind(repo).bind(task).bind(managed_run).bind(Uuid::new_v4()).bind(&operation_key)
        .execute(&fixture.pool).await.unwrap();
    // The honest fact of the attempt that stopped, through the real write path.
    metadata::agent_task_event::record_start_diagnostic(
        &fixture.pool, repo, task, "managed-controller", None,
        &agent_controller_core::start_diagnostics::StartDiagnosticRequest {
            operation_key: operation_key.clone(),
            code: agent_controller_core::start_diagnostics::StartDiagnosticCode::JobSubmitUnknown,
            run_id: None,
        },
    ).await.unwrap();
    // A manual run beside the managed chain: visible, and marked as what it is.
    let manual_run = Uuid::new_v4();
    sqlx::query("INSERT INTO agent_run (id, repo_id, agent_task_id, subject, token_kind, harness, status) \
                 VALUES ($1, $2, $3, 'a-person-session', 'human', 'opencode', 'failed')")
        .bind(manual_run).bind(repo).bind(task).execute(&fixture.pool).await.unwrap();

    let human = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!(
        "git:{}", auth::pat::create(&fixture.pool, &fixture.subject, "diagnostics reader", None).await.unwrap().token
    )));
    let (status, body) = get_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/tasks/{task}/diagnostics")).await;
    assert_eq!(status, StatusCode::OK, "the REST projection answers: {body}");
    assert_eq!(body["task_id"], task.to_string(), "{body}");
    assert_eq!(body["task_status"], "in_progress", "{body}");
    assert_eq!(body["chain"]["state"], "blocked", "{body}");
    assert!(body["chain"]["last_error"].as_str().unwrap().contains("model provider"), "the honest reason travels: {body}");
    assert!(body["chain"]["retry_at"].is_string(), "the reserved retry's time travels: {body}");
    assert_eq!(body["chain"]["profile_id"], "strong", "the next attempt's profile: {body}");
    let facts = body["facts"].as_array().unwrap();
    assert_eq!(facts.len(), 1, "the latest fact per operation, no paging: {body}");
    assert_eq!((facts[0]["code"].as_str(), facts[0]["stage"].as_str(), facts[0]["next_action"].as_str(), facts[0]["operation_key"].as_str()),
        (Some("job_submit_unknown"), Some("job_submit"), Some("lookup_operation"), Some(operation_key.as_str())), "{body}");
    assert_eq!(facts[0]["retryable"], serde_json::json!(false), "{body}");
    assert!(facts[0]["observed_at"].is_string(), "when the fact was seen: {body}");
    let runs = body["runs"].as_array().unwrap();
    let managed = runs.iter().find(|run| run["id"] == managed_run.to_string()).expect("the managed run is listed");
    let manual = runs.iter().find(|run| run["id"] == manual_run.to_string()).expect("the manual run is listed");
    assert_eq!((managed["status"].as_str(), managed["manual"].as_bool()), (Some("created"), Some(false)), "a created run stays created, however old: {body}");
    assert_eq!((manual["status"].as_str(), manual["manual"].as_bool()), (Some("failed"), Some(true)), "a manual run is visible and marked as manual: {body}");
    assert!(!body.to_string().contains("catalog_snapshot"), "no catalog snapshot or other private detail travels: {body}");

    // The MCP tool answers with the same picture through the same projection.
    let answer = output(&call(fixture.agent_bearer.clone(), "get_task_diagnostics", serde_json::json!({"repo_id": repo, "task_id": task})).await);
    assert_eq!(answer["chain"]["state"], body["chain"]["state"], "MCP and REST share one projection: {answer}");
    assert_eq!(answer["chain"]["last_error"], body["chain"]["last_error"], "{answer}");
    assert_eq!(answer["facts"], body["facts"], "the same facts: {answer}");
    assert_eq!(answer["runs"], body["runs"], "the same runs, the manual one marked: {answer}");
}

/// managed-agent-operability 2.2: the projection reads a task that has no run yet -- the history
/// is not hidden until a Run appears.
#[tokio::test]
async fn the_task_diagnostics_projection_reads_a_task_before_any_run_exists() {    let fixture = proposal_fixture(false).await;
    let repo = fixture.repo_id.as_uuid();
    let call = |token: String, name: &'static str, args: serde_json::Value| {
        let app = fixture.app.clone();
        async move {
            let session = mcp_initialize(&app).await;
            mcp_call_tool(&app, &session, Some(&token), name, args).await
        }
    };
    let change_id = output(&call(fixture.agent_bearer.clone(), "ensure_operations_change", serde_json::json!({"repo_id": repo})).await)
        ["repository_change_id"].as_str().unwrap().to_owned();
    let task = output(&call(fixture.agent_bearer.clone(), "create_task", serde_json::json!({"repo_id": repo, "title": "no runs yet", "repository_change_id": change_id})).await)
        ["id"].as_str().unwrap().parse::<Uuid>().unwrap();
    output(&call(fixture.agent_bearer.clone(), "claim_task", serde_json::json!({"repo_id": repo, "task_id": task})).await);

    let human = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!(
        "git:{}", auth::pat::create(&fixture.pool, &fixture.subject, "diagnostics reader", None).await.unwrap().token
    )));
    let (status, body) = get_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/tasks/{task}/diagnostics")).await;
    assert_eq!(status, StatusCode::OK, "a task with no run and no chain still reads: {body}");
    assert_eq!(body["task_status"], "in_progress", "{body}");
    assert!(body["chain"].is_null(), "no managed chain is honestly absent, not an error: {body}");
    assert_eq!(body["facts"].as_array().unwrap().len(), 0, "{body}");
    assert_eq!(body["runs"].as_array().unwrap().len(), 0, "{body}");
    assert!(body["recovery"].is_null(), "no recovery requested is honestly absent: {body}");
}

/// managed-agent-operability 3.2 (REQ-MAR-002): the projection carries the task's human recovery
/// with its state, so a person sees stopping/unknown/confirmed where they already look -- the same
/// answer the UI controls read. The projection never invents the state: it shows what the recovery
/// ledger says, and the newest row, so a confirmed one stays visible as history after the reopen.
#[tokio::test]
async fn the_task_diagnostics_projection_carries_the_human_recovery_with_its_state() {
    let fixture = proposal_fixture(false).await;
    let repo = fixture.repo_id.as_uuid();
    let call = |token: String, name: &'static str, args: serde_json::Value| {
        let app = fixture.app.clone();
        async move {
            let session = mcp_initialize(&app).await;
            mcp_call_tool(&app, &session, Some(&token), name, args).await
        }
    };
    let change_id = output(&call(fixture.agent_bearer.clone(), "ensure_operations_change", serde_json::json!({"repo_id": repo})).await)
        ["repository_change_id"].as_str().unwrap().to_owned();
    let task = output(&call(fixture.agent_bearer.clone(), "create_task", serde_json::json!({"repo_id": repo, "title": "recovery picture", "repository_change_id": change_id})).await)
        ["id"].as_str().unwrap().parse::<Uuid>().unwrap();
    output(&call(fixture.agent_bearer.clone(), "claim_task", serde_json::json!({"repo_id": repo, "task_id": task})).await);
    let run = Uuid::new_v4();
    sqlx::query("INSERT INTO agent_run (id, repo_id, agent_task_id, subject, token_kind, harness, status) \
                 VALUES ($1, $2, $3, 'controller', 'agent', 'managed', 'running')")
        .bind(run).bind(repo).bind(task).execute(&fixture.pool).await.unwrap();
    let operation_key = format!("managed:{repo}:{task}");
    sqlx::query("INSERT INTO managed_job_intent (id, repo_id, task_id, dedup_key, operation_key, profile_id, profile_version, attempt, state, run_id) \
                 VALUES ($1, $2, $3, $4, $4, 'weak', 1, 1, 'run_created', $5)")
        .bind(Uuid::new_v4()).bind(repo).bind(task).bind(&operation_key).bind(run)
        .execute(&fixture.pool).await.unwrap();
    // A person asked to stop the chain; the controller has not acknowledged the stop yet.
    let recovery = Uuid::new_v4();
    sqlx::query("INSERT INTO managed_task_recovery (id, repo_id, task_id, run_id, operation_key, expected_revision, attempt_generation, idempotency_key, requester, reason, status) \
                 VALUES ($1, $2, $3, $4, $5, 1, 1, 'recovery-key-1', $6, 'lost submit response; stop before retry', 'stopping')")
        .bind(recovery).bind(repo).bind(task).bind(run).bind(&operation_key)
        .bind(fixture.subject.as_str())
        .execute(&fixture.pool).await.unwrap();

    let human = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!(
        "git:{}", auth::pat::create(&fixture.pool, &fixture.subject, "recovery reader", None).await.unwrap().token
    )));
    let (status, body) = get_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/tasks/{task}/diagnostics")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["recovery"]["id"], recovery.to_string(), "the newest recovery row travels: {body}");
    assert_eq!(body["recovery"]["status"], "stopping", "the state is what the ledger says, not an invented outcome: {body}");
    assert_eq!(body["recovery"]["run_id"], run.to_string(), "{body}");
    assert!(body["recovery"]["reason"].as_str().unwrap().contains("lost submit response"), "the person's own reason travels: {body}");
    assert_eq!(body["recovery"]["requester"], fixture.subject, "{body}");

    // The MCP tool answers with the same picture through the same projection.
    let answer = output(&call(fixture.agent_bearer.clone(), "get_task_diagnostics", serde_json::json!({"repo_id": repo, "task_id": task})).await);
    assert_eq!(answer["recovery"], body["recovery"], "MCP and REST share one projection: {answer}");
}

    #[tokio::test]
    async fn repeated_initial_task_dispatch_publication_is_deduplicated() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let repo_name = format!("initial-task-dispatch-{}", Uuid::new_v4());
        let (repo_id, _) = create_test_repo(&state, &repo_name).await;
        let task = state
            .agent_tasks
            .create(
                Uuid::new_v4(),
                repo_id,
                "initial dispatch",
                "exercise the durable first-dispatch event",
                metadata::AgentTaskPriority::Normal,
                "alice",
                None,
                None,
                &[],
            )
            .await
            .unwrap();

        agent_tasks::publish_task_status_changed(&state, &task, "created").await;
        agent_tasks::publish_task_status_changed(&state, &task, "created").await;

        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM outbox WHERE repo_id = $1 AND topic = $2 AND event_key = $3 AND payload->>'old_status' = 'created' AND payload->>'new_status' = 'open'",
        )
        .bind(repo_id.as_uuid())
        .bind(events::TASK_STATUS_CHANGED_TOPIC)
        .bind(task.id.to_string())
        .fetch_one(&state.db_pool)
        .await
        .unwrap();
        assert_eq!(count, 1, "reconciliation must leave one durable initial dispatch event");
    }

    /// A person can take a task out of the queue; a run cannot. (Live stand 2026-09-26: after a controller
    /// restart every open task without a tag was dispatched to a coding agent, and the only way to empty
    /// the queue was one click per task.)
    #[tokio::test]
    async fn a_person_can_cancel_a_queued_task_and_an_agent_run_cannot() {
        let fixture = proposal_fixture(false).await;
        // A person's own token (not an agent's): the MCP surface takes it as a bearer.
        let human = format!("Bearer {}", auth::pat::create(&fixture.pool, &fixture.subject, "a person over MCP", None).await.unwrap().token);
        let sid = mcp_initialize(&fixture.app).await;
        let created = mcp_call_tool(&fixture.app, &sid, Some(&fixture.agent_bearer), "create_task", serde_json::json!({"repo_id": fixture.repo_id.as_uuid(), "title": "stale task"})).await;
        let task_id = output(&created)["id"].as_str().unwrap_or_else(|| panic!("{created}")).to_owned();
        let args = serde_json::json!({"repo_id": fixture.repo_id.as_uuid(), "task_id": task_id});

        let refused = mcp_call_tool(&fixture.app, &sid, Some(&fixture.agent_bearer), "cancel_task", args.clone()).await;
        assert!(refused["error"]["message"].as_str().unwrap_or_default().contains("only a person"), "{refused}");
        let (status,): (String,) = sqlx::query_as("SELECT status FROM agent_task WHERE id = $1").bind(task_id.parse::<Uuid>().unwrap()).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!(status, "open", "an agent's refused call changed nothing");

        let sid = mcp_initialize(&fixture.app).await;
        let cancelled = mcp_call_tool(&fixture.app, &sid, Some(&human), "cancel_task", args.clone()).await;
        assert_eq!(output(&cancelled)["status"], "cancelled", "{cancelled}");
        let (status,): (String,) = sqlx::query_as("SELECT status FROM agent_task WHERE id = $1").bind(task_id.parse::<Uuid>().unwrap()).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!(status, "cancelled");

        let again = mcp_call_tool(&fixture.app, &sid, Some(&human), "cancel_task", args).await;
        assert!(again["error"].is_object() || again["result"]["isError"] == serde_json::json!(true), "a cancelled task cannot be cancelled again: {again}");
    }

    /// A task closed with the merge request that delivered it keeps that link, and the link of a task born with one is not
    /// cleared by a completion that names none. (Found 2026-10-26: `complete_task` was called with a merge request id, which its
    /// schema did not have, and the id was dropped without an error.)
    #[tokio::test]
    async fn a_task_closed_with_its_merge_request_keeps_the_link() {
        let fixture = proposal_fixture(false).await;
        let sid = mcp_initialize(&fixture.app).await;
        let repo = fixture.repo_id.as_uuid();
        let call = |tool: &'static str, args: serde_json::Value| { let (app, sid, bearer) = (fixture.app.clone(), sid.clone(), fixture.agent_bearer.clone()); async move { mcp_call_tool(&app, &sid, Some(&bearer), tool, args).await } };
        let new_task = |title: &'static str, merge_request_id: Option<Uuid>| async move {
            let created = call("create_task", serde_json::json!({"repo_id": repo, "title": title, "merge_request_id": merge_request_id})).await;
            let task_id = output(&created)["id"].as_str().unwrap_or_else(|| panic!("{created}")).to_owned();
            output(&call("claim_task", serde_json::json!({"repo_id": repo, "task_id": task_id})).await);
            task_id
        };
        let merge_request = |branch: &'static str| { let pool = fixture.pool.clone(); async move {
            let id = Uuid::new_v4();
            sqlx::query("INSERT INTO merge_request (id, target_repo_id, source_repo_id, target_branch, source_branch, title, author_subject, status) VALUES ($1,$2,$2,'main',$3,'Delivered','alice','merged')")
                .bind(id).bind(repo).bind(branch).execute(&pool).await.unwrap();
            id
        } };
        let stored = |task_id: String| { let pool = fixture.pool.clone(); async move {
            sqlx::query_as::<_, (String, Option<Uuid>)>("SELECT status, merge_request_id FROM agent_task WHERE id = $1").bind(task_id.parse::<Uuid>().unwrap()).fetch_one(&pool).await.unwrap()
        } };

        let delivered = merge_request("agent/delivered").await;
        let task = new_task("delivered", None).await;
        let done = call("complete_task", serde_json::json!({"repo_id": repo, "task_id": task, "merge_request_id": delivered})).await;
        assert_eq!(output(&done)["merge_request_id"], delivered.to_string(), "the response carries the link: {done}");
        assert_eq!(stored(task).await, ("done".to_owned(), Some(delivered)), "the task row carries the link");

        // A merge request that does not exist in this repository is refused and the task stays open for work.
        let task = new_task("wrong link", None).await;
        let refused = call("complete_task", serde_json::json!({"repo_id": repo, "task_id": task, "merge_request_id": Uuid::new_v4()})).await;
        assert!(refused["error"].is_object() || refused["result"]["isError"] == serde_json::json!(true), "{refused}");
        assert_eq!(stored(task).await, ("in_progress".to_owned(), None), "a refused link does not close the task");

        // No merge request named: the one the task was born with stays.
        let follow_up = merge_request("agent/follow-up").await;
        let task = new_task("follow-up", Some(follow_up)).await;
        output(&call("complete_task", serde_json::json!({"repo_id": repo, "task_id": task})).await);
        assert_eq!(stored(task).await, ("done".to_owned(), Some(follow_up)));
    }

    /// `agent-coding-iteration` REQ-ACI-017 (ACI27): a chain that stops because the task is too large
    /// takes the task out of dispatch as `blocked` for decomposition, shows the request its run wrote
    /// on the change page with that run, and only a person -- not an agent token -- returns it to the
    /// queue. A bare `needs_decomposition` without the refused plan's class is refused.
    #[tokio::test]
    async fn a_chain_stopped_for_decomposition_blocks_its_task_until_a_person_reopens_it() {
        let fixture = proposal_fixture(false).await;
        let repo = fixture.repo_id.as_uuid();
        let call = |bearer: String, tool: &'static str, args: serde_json::Value| {
            let app = fixture.app.clone();
            async move {
                let session = mcp_initialize(&app).await;
                mcp_call_tool(&app, &session, Some(&bearer), tool, args).await
            }
        };
        let agent = fixture.agent_bearer.clone();
        let operations = call(agent.clone(), "ensure_operations_change", serde_json::json!({"repo_id": repo})).await;
        let change_id = output(&operations)["repository_change_id"].as_str().unwrap().to_owned();
        let created = call(agent.clone(), "create_task", serde_json::json!({"repo_id": repo, "title": "rewrite everything", "repository_change_id": change_id})).await;
        let task_id: Uuid = output(&created)["id"].as_str().unwrap().parse().unwrap();
        output(&call(agent.clone(), "claim_task", serde_json::json!({"repo_id": repo, "task_id": task_id})).await);
        let run = output(&call(agent.clone(), "create_agent_run", serde_json::json!({"repo_id": repo, "harness": "aci-test", "repository_change_id": change_id, "agent_task_id": task_id})).await);
        let grant = format!("Bearer {}", run["grant_token"].as_str().unwrap());
        let run_id = run["id"].as_str().unwrap().to_owned();
        output(&call(grant.clone(), "transition_agent_run", serde_json::json!({"repo_id": repo, "run_id": run_id, "status": "running"})).await);

        // Neither an unrelated class nor `plan_invalid` lets the run stop its own chain: two refused
        // plans are the platform's call when it reserves the next attempt (task 4.6).
        for class in ["no_edit", "plan_invalid"] {
            let bare = call(grant.clone(), "transition_agent_run", serde_json::json!({"repo_id": repo, "run_id": run_id, "status": "failed", "summary": "x", "outcome": "needs_decomposition", "failure": {"class": class, "data": {}}})).await;
            assert!(bare["error"].is_object() || bare["result"]["isError"] == serde_json::json!(true), "{class}: {bare}");
        }
        let task_status = || sqlx::query_as::<_, (String, Option<String>, Option<String>)>("SELECT status, blocked_reason, claimed_by FROM agent_task WHERE id = $1").bind(task_id).fetch_one(&fixture.pool);
        assert_eq!(task_status().await.unwrap().0, "in_progress", "a refused report changes nothing");

        let request = "Задача слишком велика для одной попытки: план назвал 9 мест правки. Разбейте задачу.";
        let stopped = call(grant, "transition_agent_run", serde_json::json!({"repo_id": repo, "run_id": run_id, "status": "failed", "summary": request, "outcome": "needs_decomposition", "failure": {"class": "task_too_large", "data": {"places": 9, "max": 8}}})).await;
        assert_eq!(output(&stopped)["status"], "failed", "{stopped}");
        assert_eq!(task_status().await.unwrap(), ("blocked".to_owned(), Some("decomposition".to_owned()), None), "the stopped task leaves dispatch and its claim is cleared");

        // REST takes a PAT as git-style Basic credentials.
        let basic = |token: &str| format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{token}")));
        let human = basic(&auth::pat::create(&fixture.pool, &fixture.subject, "a person", None).await.unwrap().token);
        let agent_rest = basic(agent.strip_prefix("Bearer ").unwrap());
        let (status, view) = get_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/changes/{change_id}/view")).await;
        assert_eq!(status, StatusCode::OK, "{view}");
        let blocker = view["blockers"].as_array().unwrap().iter().find(|b| b["kind"] == "task" && b["id"] == serde_json::json!(task_id.to_string())).unwrap_or_else(|| panic!("the stopped task must be a blocker: {view}"));
        assert_eq!((blocker["reason"].as_str(), blocker["run_id"].as_str()), (Some(request), Some(run_id.as_str())), "{blocker}");

        let reopen = format!("/repos/{repo}/tasks/{task_id}/reopen");
        let (status, body) = post_json_as(&fixture.app, Some(&agent_rest), &reopen, serde_json::json!({})).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "an agent token must not undo the stop: {body}");
        assert_eq!(task_status().await.unwrap().0, "blocked");
        let (status, body) = post_json_as(&fixture.app, Some(&human), &reopen, serde_json::json!({})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!((body["status"].as_str(), body.get("blocked_reason")), (Some("open"), None), "{body}");
    }

    /// public-dialogs (REQ-DLG-018): the conversations the change page lists follow the same rule as every other read of a
    /// conversation. The owner sees its own and the public ones; another person's private conversation is not listed, not even by
    /// id and title.
    #[tokio::test]
    async fn the_change_page_lists_only_the_conversations_its_reader_may_see() {
        let fixture = proposal_fixture(false).await;
        let repo = fixture.repo_id.as_uuid();
        let call = |bearer: String, tool: &'static str, args: serde_json::Value| {
            let app = fixture.app.clone();
            async move {
                let session = mcp_initialize(&app).await;
                mcp_call_tool(&app, &session, Some(&bearer), tool, args).await
            }
        };
        let operations = call(fixture.agent_bearer.clone(), "ensure_operations_change", serde_json::json!({"repo_id": repo})).await;
        let change_id = output(&operations)["repository_change_id"].as_str().unwrap().to_owned();
        let mut sessions = std::collections::BTreeMap::new();
        for (name, owner, visibility) in [("mine", fixture.subject.as_str(), "private"), ("theirs_public", "bob", "public"), ("theirs_private", "bob", "private")] {
            let id = Uuid::new_v4();
            sqlx::query("INSERT INTO conversation_session (id, repo_id, subject, title, visibility) VALUES ($1, $2, $3, $4, $5)")
                .bind(id).bind(repo).bind(owner).bind(format!("title of {name}")).bind(visibility).execute(&fixture.pool).await.unwrap();
            sqlx::query("INSERT INTO conversation_event (id, session_id, sequence, client_event_id, kind, actor_subject, payload) VALUES ($1, $2, 1, 'e1', 'message', $3, $4)")
                .bind(Uuid::new_v4()).bind(id).bind(owner).bind(serde_json::json!({"repository_change_id": change_id})).execute(&fixture.pool).await.unwrap();
            sessions.insert(name, id.to_string());
        }
        let basic = |token: &str| format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{token}")));
        let human = basic(&auth::pat::create(&fixture.pool, &fixture.subject, "a person", None).await.unwrap().token);
        let (status, view) = get_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/changes/{change_id}/view")).await;
        assert_eq!(status, StatusCode::OK, "{view}");
        let listed: Vec<String> = view["conversations"].as_array().unwrap_or_else(|| panic!("the view has a conversations list: {view}"))
            .iter().map(|conversation| conversation["id"].as_str().unwrap().to_owned()).collect();
        assert!(listed.contains(&sessions["mine"]), "the reader's own private conversation is listed: {view}");
        assert!(listed.contains(&sessions["theirs_public"]), "a public conversation of another person is listed: {view}");
        assert!(!listed.contains(&sessions["theirs_private"]), "another person's private conversation is not listed: {view}");
        assert!(!view.to_string().contains("title of theirs_private"), "its title is not told either: {view}");
    }

    /// A task closed by mistake (`done`) is returned to the queue by a person, over REST, like a cancelled one: an agent token is
    /// refused, a person gets it back `open` with no owner and no completion time, and the history says it came back from `done`.
    #[tokio::test]
    async fn a_person_can_return_a_task_closed_by_mistake() {
        let fixture = proposal_fixture(false).await;
        let repo = fixture.repo_id.as_uuid();
        let agent = fixture.agent_bearer.clone();
        let call = |tool: &'static str, args: serde_json::Value| {
            let (app, agent) = (fixture.app.clone(), agent.clone());
            async move {
                let session = mcp_initialize(&app).await;
                mcp_call_tool(&app, &session, Some(&agent), tool, args).await
            }
        };
        let operations = call("ensure_operations_change", serde_json::json!({"repo_id": repo})).await;
        let change_id = output(&operations)["repository_change_id"].as_str().unwrap().to_owned();
        let created = call("create_task", serde_json::json!({"repo_id": repo, "title": "closed by mistake", "repository_change_id": change_id})).await;
        let task_id: Uuid = output(&created)["id"].as_str().unwrap().parse().unwrap();
        output(&call("claim_task", serde_json::json!({"repo_id": repo, "task_id": task_id})).await);
        output(&call("complete_task", serde_json::json!({"repo_id": repo, "task_id": task_id})).await);

        let basic = |token: &str| format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{token}")));
        let human = basic(&auth::pat::create(&fixture.pool, &fixture.subject, "a person", None).await.unwrap().token);
        let agent_rest = basic(agent.strip_prefix("Bearer ").unwrap());
        let reopen = format!("/repos/{repo}/tasks/{task_id}/reopen");
        let (status, refused) = post_json_as(&fixture.app, Some(&agent_rest), &reopen, serde_json::json!({})).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "an agent token must not return a finished task: {refused}");
        let (status, back) = post_json_as(&fixture.app, Some(&human), &reopen, serde_json::json!({})).await;
        assert_eq!(status, StatusCode::OK, "{back}");
        assert_eq!(back["status"], "open", "{back}");
        assert!(back["claimed_by"].is_null() && back["completed_at"].is_null(), "no owner, no completion time: {back}");
        let from: String = sqlx::query_scalar("SELECT data->>'from' FROM agent_task_event WHERE task_id = $1 AND kind = 'reopened'")
            .bind(task_id).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!(from, "done");
        let (status, again) = post_json_as(&fixture.app, Some(&human), &reopen, serde_json::json!({})).await;
        assert_eq!(status, StatusCode::CONFLICT, "an open task is not returned again: {again}");
    }

    /// `propose-onto-existing-branch` 1.3 (REQ-PEB-002): the append mode carries its trace like the creation of a branch. Where a trace is
    /// required, an append without a run and an adopted task is refused and leaves the branch alone; one that carries them is recorded
    /// with its run, task and change, the branch, the tip it was built on and the commit it made, which is what the change trace reads.
    #[tokio::test]
    async fn an_append_to_a_branch_carries_its_trace_and_records_the_tip_it_was_built_on() {
        use metadata::AgentWriteTracePolicyRepository as _;
        let fixture = proposal_fixture(false).await;
        let repo = fixture.repo_id.as_uuid();
        let call = |tool: &'static str, args: serde_json::Value| {
            let (app, bearer) = (fixture.app.clone(), fixture.agent_bearer.clone());
            async move {
                let session = mcp_initialize(&app).await;
                mcp_call_tool(&app, &session, Some(&bearer), tool, args).await
            }
        };
        let is_error = |reply: &serde_json::Value| reply["error"].is_object() || reply["result"]["isError"] == serde_json::json!(true);
        let change_id = output(&call("ensure_operations_change", serde_json::json!({"repo_id": repo})).await)["repository_change_id"].as_str().unwrap().to_owned();
        let task_id = output(&call("create_task", serde_json::json!({"repo_id": repo, "title": "append", "repository_change_id": change_id})).await)["id"].as_str().unwrap().to_owned();
        output(&call("claim_task", serde_json::json!({"repo_id": repo, "task_id": task_id})).await);
        let run = output(&call("create_agent_run", serde_json::json!({"repo_id": repo, "harness": "peb-test", "repository_change_id": change_id, "agent_task_id": task_id})).await);
        let run_id = run["id"].as_str().unwrap().to_owned();
        let grant = format!("Bearer {}", run["grant_token"].as_str().unwrap());
        let call_as_run = |tool: &'static str, args: serde_json::Value| {
            let (app, bearer) = (fixture.app.clone(), grant.clone());
            async move {
                let session = mcp_initialize(&app).await;
                mcp_call_tool(&app, &session, Some(&bearer), tool, args).await
            }
        };
        metadata::PostgresAgentWriteTracePolicyRepository::new(fixture.pool.clone()).set_repo(fixture.repo_id, true, Some("test")).await.unwrap();

        let traced = |mut args: serde_json::Value| {
            args["repo_id"] = serde_json::json!(repo);
            args["author_name"] = serde_json::json!("A");
            args["author_email"] = serde_json::json!("a@example.com");
            args["agent_run_id"] = serde_json::json!(run_id);
            args["repository_change_id"] = serde_json::json!(change_id);
            args["agent_task_id"] = serde_json::json!(task_id);
            args
        };
        let created = output(&call_as_run("propose_file_change", traced(serde_json::json!({"new_branch": "agent/peb/trace", "files": [{"path": "app/src/notes.rs", "content": "one\n"}], "message": "seed"}))).await);
        let tip = created["commit"].as_str().unwrap().to_owned();
        output(&call_as_run("open_merge_request", traced(serde_json::json!({"source_branch": "agent/peb/trace", "target_branch": "main", "title": "trace"}))).await);

        // No trace on the append: refused, the branch stays at its tip.
        let bare = call("propose_file_change", serde_json::json!({"repo_id": repo, "update_branch": "agent/peb/trace", "expected_old_sha": tip, "files": [{"path": "app/src/notes.rs", "content": "two\n"}], "message": "bare", "author_name": "A", "author_email": "a@example.com"})).await;
        assert!(is_error(&bare), "an append without its trace must be refused where a trace is required: {bare}");
        let tip_now = |branch: &'static str| {
            let git_backend = fixture.git_backend.clone();
            let repo_id = fixture.repo_id;
            async move { git_backend.list_refs(repo_id).await.unwrap().into_iter().find(|r| r.name == format!("refs/heads/{branch}")).unwrap().target.to_string() }
        };
        assert_eq!(tip_now("agent/peb/trace").await, tip, "the refused append left the branch where it was");

        // With the trace: recorded under the run, task and change, with the tip it was built on and the commit it made.
        let appended = output(&call_as_run("propose_file_change", traced(serde_json::json!({"update_branch": "agent/peb/trace", "expected_old_sha": tip, "files": [{"path": "app/src/notes.rs", "content": "two\n"}], "message": "append"}))).await);
        let new_tip = appended["commit"].as_str().unwrap().to_owned();
        type TraceRow = (String, String, Option<String>, Option<String>, Option<Uuid>, Option<Uuid>, Option<Uuid>);
        let rows: Vec<TraceRow> = sqlx::query_as(
            "SELECT action, resource_ref, commit_sha, previous_commit_sha, repository_change_id, agent_task_id, agent_run_id FROM agent_provenance WHERE repo_id = $1 AND action = 'propose_file_change' ORDER BY created_at",
        )
        .bind(repo)
        .fetch_all(&fixture.pool)
        .await
        .unwrap();
        assert_eq!(rows.len(), 2, "the creation and the append: {rows:?}");
        let (change, task, run_uuid) = (Uuid::parse_str(&change_id).unwrap(), Uuid::parse_str(&task_id).unwrap(), Uuid::parse_str(&run_id).unwrap());
        assert_eq!(rows[0], ("propose_file_change".into(), "agent/peb/trace".into(), Some(tip.clone()), None, Some(change), Some(task), Some(run_uuid)), "the creation builds on no tip");
        assert_eq!(rows[1], ("propose_file_change".into(), "agent/peb/trace".into(), Some(new_tip), Some(tip), Some(change), Some(task), Some(run_uuid)), "the append names the branch, the tip it was built on, and its own commit");
    }

    /// `propose-onto-existing-branch` 2.1 (REQ-PEB-003): a merge is judged by its resolutions, not by what it brings in, and its trace names the
    /// second parent. The path policy of the repository lets a run write `app/src/conflict.rs` only. `main` then moves with a conflict there and
    /// a change in `vendor/lib.rs`, outside the policy. The run writing `vendor/lib.rs` itself is refused, so the policy is in force. The merge
    /// that resolves only the conflict is allowed and brings `vendor/lib.rs` in. The provenance row of the merge names the tip it was built on, its
    /// second parent and its own commit, and the row of the creation names no second parent.
    #[tokio::test]
    async fn a_merge_is_judged_by_its_resolutions_and_traced_with_its_second_parent() {
        use metadata::AgentRunPathPolicyRepository as _;
        let fixture = proposal_fixture(false).await;
        let repo = fixture.repo_id.as_uuid();
        let call = |tool: &'static str, args: serde_json::Value| {
            let (app, bearer) = (fixture.app.clone(), fixture.agent_bearer.clone());
            async move {
                let session = mcp_initialize(&app).await;
                mcp_call_tool(&app, &session, Some(&bearer), tool, args).await
            }
        };
        let is_error = |reply: &serde_json::Value| reply["error"].is_object() || reply["result"]["isError"] == serde_json::json!(true);
        metadata::PostgresAgentRunPathPolicyRepository::new(fixture.pool.clone()).set_repo(fixture.repo_id, &["app/src/conflict.rs".to_string()], Some("test")).await.unwrap();
        let change_id = output(&call("ensure_operations_change", serde_json::json!({"repo_id": repo})).await)["repository_change_id"].as_str().unwrap().to_owned();
        let task_id = output(&call("create_task", serde_json::json!({"repo_id": repo, "title": "merge", "repository_change_id": change_id})).await)["id"].as_str().unwrap().to_owned();
        output(&call("claim_task", serde_json::json!({"repo_id": repo, "task_id": task_id})).await);
        let run = output(&call("create_agent_run", serde_json::json!({"repo_id": repo, "harness": "peb-test", "repository_change_id": change_id, "agent_task_id": task_id})).await);
        let run_id = run["id"].as_str().unwrap().to_owned();
        let grant = format!("Bearer {}", run["grant_token"].as_str().unwrap());
        let call_as_run = |tool: &'static str, args: serde_json::Value| {
            let (app, bearer) = (fixture.app.clone(), grant.clone());
            async move {
                let session = mcp_initialize(&app).await;
                mcp_call_tool(&app, &session, Some(&bearer), tool, args).await
            }
        };
        let traced = |mut args: serde_json::Value| {
            args["repo_id"] = serde_json::json!(repo);
            args["author_name"] = serde_json::json!("A");
            args["author_email"] = serde_json::json!("a@example.com");
            args["agent_run_id"] = serde_json::json!(run_id);
            args["repository_change_id"] = serde_json::json!(change_id);
            args["agent_task_id"] = serde_json::json!(task_id);
            args
        };
        // The teammate's commits on `main`, made behind the platform's back.
        let advance_main = |ops: Vec<git::FileOp>| {
            let backend = fixture.git_backend.clone();
            let repo_id = fixture.repo_id;
            async move {
                let old = backend.list_refs(repo_id).await.unwrap().into_iter().find(|r| r.name == "refs/heads/main").unwrap().target;
                let tree = backend.write_tree_with_files(repo_id, old.clone(), &ops).await.unwrap();
                let commit = backend.create_commit(repo_id, tree, std::slice::from_ref(&old), git::Signature { name: "T".into(), email: "t@example.com".into() }, "advance").await.unwrap();
                backend.update_ref(repo_id, "refs/heads/main", old, commit.clone()).await.unwrap();
                commit.to_string()
            }
        };
        let file = |path: &str, content: &str| git::FileOp::Write { path: path.into(), mode: git::FileMode::Regular, content: content.as_bytes().to_vec() };

        advance_main(vec![file("app/src/conflict.rs", "base\n")]).await;
        let created = output(&call_as_run("propose_file_change", traced(serde_json::json!({"new_branch": "agent/peb/merge", "base_ref": "main", "files": [{"path": "app/src/conflict.rs", "content": "mine\n"}], "message": "seed"}))).await);
        let tip = created["commit"].as_str().unwrap().to_owned();
        output(&call_as_run("open_merge_request", traced(serde_json::json!({"source_branch": "agent/peb/merge", "target_branch": "main", "title": "merge"}))).await);
        let main_tip = advance_main(vec![file("app/src/conflict.rs", "theirs\n"), file("vendor/lib.rs", "v\n")]).await;

        // The policy is in force: the run writing the path outside it, by an append, is refused and the branch stays.
        let outside = call_as_run("propose_file_change", traced(serde_json::json!({"update_branch": "agent/peb/merge", "expected_old_sha": tip, "files": [{"path": "vendor/lib.rs", "content": "mine\n"}], "message": "outside"}))).await;
        assert!(is_error(&outside), "the run may write app/src/conflict.rs only, got {outside}");

        // The merge brings that path in with the resolution of the conflict, and is allowed.
        let merged = output(&call_as_run("propose_file_change", traced(serde_json::json!({"update_branch": "agent/peb/merge", "expected_old_sha": tip, "merge_parent": "main", "files": [{"path": "app/src/conflict.rs", "content": "both\n"}], "message": "merge main"}))).await);
        let commit = merged["commit"].as_str().unwrap().to_owned();
        assert_eq!(merged["merged_paths"], serde_json::json!(["vendor/lib.rs"]), "the path outside the policy came in with the merge: {merged}");

        type TraceRow = (Option<String>, Option<String>, Option<String>);
        let rows: Vec<TraceRow> = sqlx::query_as("SELECT commit_sha, previous_commit_sha, merge_parent_sha FROM agent_provenance WHERE repo_id = $1 AND action = 'propose_file_change' ORDER BY created_at")
            .bind(repo)
            .fetch_all(&fixture.pool)
            .await
            .unwrap();
        assert_eq!(rows, [(Some(tip.clone()), None, None), (Some(commit), Some(tip), Some(main_tip))], "the merge row names the tip, the second parent and its own commit; the creation names no second parent");
    }

    /// reopen-cancelled-task (REQ-RCT-001/002): a person brings a cancelled task back, an agent token cannot; the task is `open`
    /// again with no owner, the keys of the intent the cancel ended are free (a new reservation for the task makes a new intent
    /// and the old row stays as history), the start time is kept, a run under way refuses the return, and a task whose blocker is
    /// not closed comes back `blocked`, not `open`.
    #[tokio::test]
    async fn a_person_returns_a_cancelled_task_to_the_queue_and_an_agent_cannot() {
        let fixture = proposal_fixture(false).await;
        let repo = fixture.repo_id.as_uuid();
        let call = |bearer: String, tool: &'static str, args: serde_json::Value| {
            let app = fixture.app.clone();
            async move {
                let session = mcp_initialize(&app).await;
                mcp_call_tool(&app, &session, Some(&bearer), tool, args).await
            }
        };
        let agent = fixture.agent_bearer.clone();
        let operations = call(agent.clone(), "ensure_operations_change", serde_json::json!({"repo_id": repo})).await;
        let change_id = output(&operations)["repository_change_id"].as_str().unwrap().to_owned();
        let basic = |token: &str| format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{token}")));
        let human = basic(&auth::pat::create(&fixture.pool, &fixture.subject, "a person", None).await.unwrap().token);
        let agent_rest = basic(agent.strip_prefix("Bearer ").unwrap());
        let start = (chrono::Utc::now() + chrono::Duration::hours(5)).to_rfc3339();
        let new_task = |title: &'static str| {
            let (agent, change_id, start) = (agent.clone(), change_id.clone(), start.clone());
            async move {
                let created = call(agent, "create_task", serde_json::json!({"repo_id": repo, "title": title, "repository_change_id": change_id, "start_not_before": start})).await;
                output(&created)["id"].as_str().unwrap().parse::<Uuid>().unwrap()
            }
        };
        let cancel = |task_id: Uuid| {
            let (app, human) = (fixture.app.clone(), human.clone());
            async move { post_json_as(&app, Some(&human), &format!("/repos/{repo}/tasks/{task_id}/cancel"), serde_json::json!({})).await }
        };
        let reopen = |bearer: String, task_id: Uuid| {
            let app = fixture.app.clone();
            async move { post_json_as(&app, Some(&bearer), &format!("/repos/{repo}/tasks/{task_id}/reopen"), serde_json::json!({})).await }
        };

        // A task cancelled with its waiting intent.
        let task_id = new_task("to be cancelled by mistake").await;
        let key = format!("managed:{repo}:{task_id}");
        sqlx::query("INSERT INTO managed_job_intent (repo_id, task_id, dedup_key, operation_key, profile_id, profile_version, selection_explanation, max_concurrency) VALUES ($1, $2, $3, $3, 'p', 1, '{}', 1)")
            .bind(repo).bind(task_id).bind(&key).execute(&fixture.pool).await.unwrap();
        let (status, cancelled) = cancel(task_id).await;
        assert_eq!(status, StatusCode::OK, "{cancelled}");
        let (intent_state,): (String,) = sqlx::query_as("SELECT state FROM managed_job_intent WHERE task_id = $1").bind(task_id).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!(intent_state, "blocked", "the cancel ended the waiting intent");

        let (status, refused) = reopen(agent_rest.clone(), task_id).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "an agent token must not return a cancelled task: {refused}");
        let (status, back) = reopen(human.clone(), task_id).await;
        assert_eq!(status, StatusCode::OK, "{back}");
        assert_eq!(back["status"], "open", "{back}");
        assert!(back["claimed_by"].is_null() && back["claimed_at"].is_null() && back["completed_at"].is_null(), "no owner, no completion time: {back}");
        assert!(back["start_not_before"].is_string(), "the start time is kept: {back}");
        // The key is free: the same reservation makes a new intent, the closed one stays as history.
        let inserted = sqlx::query("INSERT INTO managed_job_intent (repo_id, task_id, dedup_key, operation_key, profile_id, profile_version, selection_explanation, max_concurrency) VALUES ($1, $2, $3, $3, 'p', 1, '{}', 1)")
            .bind(repo).bind(task_id).bind(&key).execute(&fixture.pool).await;
        assert!(inserted.is_ok(), "the closed intent's key is free for a new intent: {inserted:?}");
        let (intents, old): (i64, i64) = sqlx::query_as("SELECT count(*), count(*) FILTER (WHERE state = 'blocked' AND dedup_key LIKE '%:returned:%') FROM managed_job_intent WHERE task_id = $1")
            .bind(task_id).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!((intents, old), (2, 1), "the old row stays as history under a freed key");
        let (status, again) = reopen(human.clone(), task_id).await;
        assert_eq!(status, StatusCode::CONFLICT, "an open task is not returned again: {again}");

        // A run under way refuses the return.
        let busy = new_task("cancelled with a run under way").await;
        sqlx::query("INSERT INTO agent_run (id, repo_id, agent_task_id, repository_change_id, subject, token_kind, harness, status) VALUES (gen_random_uuid(), $1, $2, $3, 'alice', 'agent', 'test', 'running')")
            .bind(repo).bind(busy).bind(change_id.parse::<Uuid>().unwrap()).execute(&fixture.pool).await.unwrap();
        assert_eq!(cancel(busy).await.0, StatusCode::OK);
        let (status, refused) = reopen(human.clone(), busy).await;
        assert_eq!(status, StatusCode::CONFLICT, "a task with a run under way cannot return: {refused}");
        let (state,): (String,) = sqlx::query_as("SELECT status FROM agent_task WHERE id = $1").bind(busy).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!(state, "cancelled", "a refused return changes nothing");

        // A blocker that is not closed keeps the returned task blocked.
        let blocker = new_task("the blocker").await;
        let dependent = new_task("the dependent").await;
        sqlx::query("INSERT INTO agent_task_dependency (blocked_task_id, blocking_task_id, created_by) VALUES ($1, $2, 'test')").bind(dependent).bind(blocker).execute(&fixture.pool).await.unwrap();
        sqlx::query("UPDATE agent_task SET status = 'cancelled' WHERE id = $1").bind(dependent).execute(&fixture.pool).await.unwrap();
        let (status, back) = reopen(human.clone(), dependent).await;
        assert_eq!(status, StatusCode::OK, "{back}");
        assert_eq!((back["status"].as_str(), back["blocked_reason"].as_str()), (Some("blocked"), Some("dependencies")), "a return does not skip a dependency: {back}");
    }

    /// stale-created-runs (REQ-SCR-001/002): a run made and never started for more than a day is not under way. It does not refuse
    /// a change of the start time or the return of a cancelled task; a younger `created` run and a `running` run of any age still do.
    #[tokio::test]
    async fn an_abandoned_created_run_does_not_hold_back_a_task_but_a_fresh_or_a_running_one_does() {
        let fixture = proposal_fixture(false).await;
        let repo = fixture.repo_id.as_uuid();
        let call = |bearer: String, tool: &'static str, args: serde_json::Value| {
            let app = fixture.app.clone();
            async move {
                let session = mcp_initialize(&app).await;
                mcp_call_tool(&app, &session, Some(&bearer), tool, args).await
            }
        };
        let agent = fixture.agent_bearer.clone();
        let operations = call(agent.clone(), "ensure_operations_change", serde_json::json!({"repo_id": repo})).await;
        let change_id: Uuid = output(&operations)["repository_change_id"].as_str().unwrap().parse().unwrap();
        let basic = |token: &str| format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{token}")));
        let human = basic(&auth::pat::create(&fixture.pool, &fixture.subject, "a person", None).await.unwrap().token);
        let new_task = |title: &'static str| {
            let (call, agent) = (call, agent.clone());
            async move {
                let created = call(agent, "create_task", serde_json::json!({"repo_id": repo, "title": title, "repository_change_id": change_id})).await;
                output(&created)["id"].as_str().unwrap().parse::<Uuid>().unwrap()
            }
        };
        let add_run = |task_id: Uuid, status: &'static str, hours_ago: i64| {
            let pool = fixture.pool.clone();
            async move {
                let run_id = Uuid::new_v4();
                sqlx::query("INSERT INTO agent_run (id, repo_id, agent_task_id, repository_change_id, subject, token_kind, harness, status, created_at) VALUES ($6, $1, $2, $3, 'alice', 'agent', 'test', $4, now() - ($5::bigint * interval '1 hour'))")
                    .bind(repo).bind(task_id).bind(change_id).bind(status).bind(hours_ago).bind(run_id).execute(&pool).await.unwrap();
                run_id
            }
        };
        // The controller's own record of a run it made: an intent in `run_created` that names the run.
        let add_intent = |task_id: Uuid, run_id: Uuid| {
            let pool = fixture.pool.clone();
            async move {
                sqlx::query("INSERT INTO managed_job_intent (repo_id, task_id, dedup_key, operation_key, profile_id, profile_version, selection_explanation, max_concurrency, state, run_id) VALUES ($1, $2, $3, $3, 'p', 1, '{}', 1, 'run_created', $4)")
                    .bind(repo).bind(task_id).bind(format!("scr:{task_id}")).bind(run_id).execute(&pool).await.unwrap();
            }
        };
        let patch_start = |task_id: Uuid| {
            let (app, human) = (fixture.app.clone(), human.clone());
            let start = (chrono::Utc::now() + chrono::Duration::hours(3)).to_rfc3339();
            async move { patch_json_as(&app, Some(&human), &format!("/repos/{repo}/tasks/{task_id}"), serde_json::json!({"start_not_before": start})).await }
        };
        let cancel_and_reopen = |task_id: Uuid| {
            let (app, human) = (fixture.app.clone(), human.clone());
            async move {
                let (status, _) = post_json_as(&app, Some(&human), &format!("/repos/{repo}/tasks/{task_id}/cancel"), serde_json::json!({})).await;
                assert_eq!(status, StatusCode::OK);
                post_json_as(&app, Some(&human), &format!("/repos/{repo}/tasks/{task_id}/reopen"), serde_json::json!({})).await
            }
        };

        // A run created 25 hours ago and never started does not hold the start time back.
        let forgotten = new_task("forgotten run").await;
        add_run(forgotten, "created", 25).await;
        let (status, moved) = patch_start(forgotten).await;
        assert_eq!(status, StatusCode::OK, "an abandoned run does not refuse a new start time: {moved}");
        // The same task, cancelled, returns to the queue.
        let (status, back) = cancel_and_reopen(forgotten).await;
        assert_eq!((status, back["status"].as_str()), (StatusCode::OK, Some("open")), "an abandoned run does not refuse the return: {back}");

        // A run created an hour ago refuses both.
        let fresh = new_task("fresh run").await;
        add_run(fresh, "created", 1).await;
        assert_eq!(patch_start(fresh).await.0, StatusCode::CONFLICT, "a fresh created run is under way");
        assert_eq!(cancel_and_reopen(fresh).await.0, StatusCode::CONFLICT, "a fresh created run refuses the return");

        // The controller's intent in `run_created` follows its run: abandoned with it, under way while the run is.
        let stuck = new_task("intent of a forgotten run").await;
        let stuck_run = add_run(stuck, "created", 26).await;
        add_intent(stuck, stuck_run).await;
        assert_eq!(patch_start(stuck).await.0, StatusCode::OK, "an intent whose run was never started for a day does not refuse either");
        let live_intent = new_task("intent of a fresh run").await;
        let live_run = add_run(live_intent, "created", 1).await;
        add_intent(live_intent, live_run).await;
        assert_eq!(patch_start(live_intent).await.0, StatusCode::CONFLICT, "an intent of a fresh run is under way");

        // A running run counts however long it has been running.
        let long = new_task("long run").await;
        add_run(long, "running", 30).await;
        assert_eq!(patch_start(long).await.0, StatusCode::CONFLICT, "a running run is under way, however old");
        assert_eq!(cancel_and_reopen(long).await.0, StatusCode::CONFLICT);
    }

    /// Task 5.1: the milestones of an attempt are recorded by the run itself on a fixed list, in order and up to a
    /// cap, never for a run that is over, and the chain view shows them under the attempt that recorded them.
    #[tokio::test]
    async fn the_milestones_a_run_records_show_under_its_attempt_in_order_and_within_the_list_and_the_cap() {
        let fixture = proposal_fixture(false).await;
        let repo = fixture.repo_id.as_uuid();
        let call = |bearer: String, tool: &'static str, args: serde_json::Value| {
            let app = fixture.app.clone();
            async move {
                let session = mcp_initialize(&app).await;
                mcp_call_tool(&app, &session, Some(&bearer), tool, args).await
            }
        };
        let agent = fixture.agent_bearer.clone();
        let change_id = output(&call(agent.clone(), "ensure_operations_change", serde_json::json!({"repo_id": repo})).await)["repository_change_id"].as_str().unwrap().to_owned();
        let task_id: Uuid = output(&call(agent.clone(), "create_task", serde_json::json!({"repo_id": repo, "title": "staged", "repository_change_id": change_id})).await)["id"].as_str().unwrap().parse().unwrap();
        output(&call(agent.clone(), "claim_task", serde_json::json!({"repo_id": repo, "task_id": task_id})).await);
        let run = output(&call(agent.clone(), "create_agent_run", serde_json::json!({"repo_id": repo, "harness": "stage-test", "repository_change_id": change_id, "agent_task_id": task_id})).await);
        let run_id = run["id"].as_str().unwrap().to_owned();
        let basic = |token: &str| format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{token}")));
        let grant = basic(run["grant_token"].as_str().unwrap());
        let human = basic(&auth::pat::create(&fixture.pool, &fixture.subject, "a person", None).await.unwrap().token);
        let events = format!("/repos/{repo}/agent-runs/{run_id}/events");
        let record = |event: &'static str, data: serde_json::Value| {
            let (app, grant, events) = (fixture.app.clone(), grant.clone(), events.clone());
            async move { post_json_as(&app, Some(&grant), &events, serde_json::json!({"event": event, "data": data})).await }
        };

        let (status, body) = record("plan_accepted", serde_json::json!({"places": 3})).await;
        assert_eq!((status, &body["recorded"]), (StatusCode::OK, &serde_json::json!(true)), "{body}");
        let (status, _) = record("skill_variant", serde_json::json!({"stage": "edit", "variant": "edit-compiler"})).await;
        assert_eq!(status, StatusCode::OK);
        let (status, body) = record("tool_started", serde_json::json!({})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "an event off the list is refused: {body}");
        let (status, _) = record("plan_accepted", serde_json::json!({"blob": "x".repeat(9_000)})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "an oversized event is refused");

        let attempts = || async {
            let (status, view) = get_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/tasks/{task_id}/attempts")).await;
            assert_eq!(status, StatusCode::OK, "{view}");
            view["chains"][0][0]["events"].clone()
        };
        let shown = attempts().await;
        let names: Vec<&str> = shown.as_array().unwrap().iter().map(|e| e["event"].as_str().unwrap()).collect();
        assert_eq!(names, ["plan_accepted", "skill_variant"], "{shown}");
        assert_eq!((shown[0]["seq"].as_i64(), shown[0]["data"]["places"].as_i64()), (Some(1), Some(3)));

        // The cap: the rest are refused, said so, and what was kept stays.
        sqlx::query("INSERT INTO agent_run_event (run_id, seq, event, data) SELECT $1, n, 'stage_skipped', '{}'::jsonb FROM generate_series(3, 199) AS n")
            .bind(Uuid::parse_str(&run_id).unwrap()).execute(&fixture.pool).await.unwrap();
        let (_, last) = record("stage_skipped", serde_json::json!({"stage": "plan"})).await;
        assert_eq!(last["recorded"], true, "the 200th milestone is the last one kept: {last}");
        let (_, over) = record("stage_skipped", serde_json::json!({})).await;
        assert_eq!(over["recorded"], false, "the 201st milestone is not kept: {over}");
        assert_eq!(attempts().await.as_array().unwrap().len(), 200);

        // A run that is over records nothing.
        sqlx::query("UPDATE agent_run SET status = 'completed' WHERE id = $1").bind(Uuid::parse_str(&run_id).unwrap()).execute(&fixture.pool).await.unwrap();
        let (status, _) = record("finished", serde_json::json!({})).await;
        assert_eq!(status, StatusCode::CONFLICT);
    }

    /// A task a chain stopped for clarification (`unclear_task`) returns to the queue only by a person:
    /// the route accepts it with human credentials and refuses an agent token. Before, only a task blocked
    /// for decomposition could be reopened, and an adopted task with no conversation behind it could only be
    /// cancelled (live stand 2026-10-01, task 8.7).
    #[tokio::test]
    async fn a_task_stopped_for_clarification_is_reopened_by_a_person_and_not_by_an_agent() {
        let fixture = proposal_fixture(false).await;
        let repo = fixture.repo_id.as_uuid();
        let call = |bearer: String, tool: &'static str, args: serde_json::Value| {
            let app = fixture.app.clone();
            async move {
                let session = mcp_initialize(&app).await;
                mcp_call_tool(&app, &session, Some(&bearer), tool, args).await
            }
        };
        let agent = fixture.agent_bearer.clone();
        let change_id = output(&call(agent.clone(), "ensure_operations_change", serde_json::json!({"repo_id": repo})).await)["repository_change_id"].as_str().unwrap().to_owned();
        let created = call(agent.clone(), "create_task", serde_json::json!({"repo_id": repo, "title": "unclear", "repository_change_id": change_id})).await;
        let task_id: Uuid = output(&created)["id"].as_str().unwrap().parse().unwrap();
        output(&call(agent.clone(), "claim_task", serde_json::json!({"repo_id": repo, "task_id": task_id})).await);
        fixture.state.agent_tasks.block_for_clarification(task_id).await.unwrap();
        let task_status = || sqlx::query_as::<_, (String, Option<String>)>("SELECT status, blocked_reason FROM agent_task WHERE id = $1").bind(task_id).fetch_one(&fixture.pool);
        assert_eq!(task_status().await.unwrap(), ("blocked".to_owned(), Some("clarification".to_owned())));

        let basic = |token: &str| format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{token}")));
        let human = basic(&auth::pat::create(&fixture.pool, &fixture.subject, "a person", None).await.unwrap().token);
        let agent_rest = basic(agent.strip_prefix("Bearer ").unwrap());
        let reopen = format!("/repos/{repo}/tasks/{task_id}/reopen");
        let (status, body) = post_json_as(&fixture.app, Some(&agent_rest), &reopen, serde_json::json!({})).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "an agent token must not undo the stop: {body}");
        assert_eq!(task_status().await.unwrap().0, "blocked");
        let (status, body) = post_json_as(&fixture.app, Some(&human), &reopen, serde_json::json!({})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(task_status().await.unwrap(), ("open".to_owned(), None), "{body}");
        // A task that is not blocked is not reopened: the route is not a way to reset any task.
        let (status, body) = post_json_as(&fixture.app, Some(&human), &reopen, serde_json::json!({})).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
    }

    /// `managed-retry-handoff` 1.1 (REQ-ACI-034): a task of the operations change has no spec change, so its
    /// run's Context Pack is built by v1 (`build_context_pack`). The run that continues a failed attempt of
    /// the same task still finds that attempt's class and run in `authoritative.previous_attempt` -- the
    /// same field v2 fills -- so the lesson reaches the retry on this path too.
    #[tokio::test]
    async fn a_retry_of_an_operations_task_finds_the_previous_attempt_in_its_v1_pack() {
        let fixture = proposal_fixture(false).await;
        let repo = fixture.repo_id.as_uuid();
        let call = |bearer: String, tool: &'static str, args: serde_json::Value| {
            let app = fixture.app.clone();
            async move {
                let session = mcp_initialize(&app).await;
                mcp_call_tool(&app, &session, Some(&bearer), tool, args).await
            }
        };
        let agent = fixture.agent_bearer.clone();
        let change_id = output(&call(agent.clone(), "ensure_operations_change", serde_json::json!({"repo_id": repo})).await)["repository_change_id"].as_str().unwrap().to_owned();
        let task_id = output(&call(agent.clone(), "create_task", serde_json::json!({"repo_id": repo, "title": "name a web test", "repository_change_id": change_id})).await)["id"].as_str().unwrap().to_owned();
        output(&call(agent.clone(), "claim_task", serde_json::json!({"repo_id": repo, "task_id": task_id})).await);
        let parent = output(&call(agent.clone(), "create_agent_run", serde_json::json!({"repo_id": repo, "harness": "mrh-test", "repository_change_id": change_id, "agent_task_id": task_id})).await).clone();
        assert!(parent["spec_change_id"].is_null(), "an operations task has no spec change: {parent}");
        let parent_grant = format!("Bearer {}", parent["grant_token"].as_str().unwrap());
        let first_pack = output(&call(parent_grant.clone(), "create_context_pack", serde_json::json!({"repo_id": repo, "run_id": parent["id"]})).await).clone();
        assert_eq!(first_pack["manifest"]["schema_version"], 1, "this test is about the v1 pack: {first_pack}");
        assert!(first_pack["manifest"]["authoritative"]["previous_attempt"].is_null(), "a first attempt has no previous one: {first_pack}");
        output(&call(parent_grant.clone(), "transition_agent_run", serde_json::json!({"repo_id": repo, "run_id": parent["id"], "status": "running"})).await);
        let data = serde_json::json!({"reason": "no test named", "stage": "write_test"});
        output(&call(parent_grant, "transition_agent_run", serde_json::json!({"repo_id": repo, "run_id": parent["id"], "status": "failed", "outcome": "failed", "failure": {"class": "test_not_red", "data": data}})).await);

        let retry = output(&call(agent.clone(), "create_agent_run", serde_json::json!({"repo_id": repo, "harness": "mrh-test", "repository_change_id": change_id, "agent_task_id": task_id, "parent_run_id": parent["id"]})).await).clone();
        let retry_grant = format!("Bearer {}", retry["grant_token"].as_str().unwrap());
        let pack = output(&call(retry_grant.clone(), "create_context_pack", serde_json::json!({"repo_id": repo, "run_id": retry["id"]})).await).clone();
        assert_eq!(pack["manifest"]["schema_version"], 1, "{pack}");
        let previous = &pack["manifest"]["authoritative"]["previous_attempt"];
        assert_eq!((previous["class"].as_str(), previous["run_id"].as_str()), (Some("test_not_red"), parent["id"].as_str()), "{pack}");
        assert_eq!(previous["data"], data, "{previous}");
        // The stored pack is read back as it was built: the lesson is platform data, not a repository entry the
        // reader must find provenance for.
        let read = call(retry_grant, "get_context_pack", serde_json::json!({"repo_id": repo, "pack_id": pack["id"]})).await;
        assert_eq!(read["result"]["structuredContent"]["manifest"]["authoritative"]["previous_attempt"]["class"], "test_not_red", "{read}");
    }

    /// A parent attempt of an operations task that took a checkpoint of `artifacts` (each `(path, bytes)`) on the head of the
    /// repository, held `model_key` as its model's key, and stopped with `failure_data`. Returns the `previous_attempt` of the pack its
    /// retry is given -- the platform's own answer, through the same tools a worker calls.
    async fn previous_attempt_after_a_checkpointed_failure(fixture: &ProposalFixture, model_key: &str, artifacts: &[(&str, Vec<u8>)], failure_data: serde_json::Value) -> serde_json::Value {
        let repo = fixture.repo_id.as_uuid();
        let call = |bearer: String, tool: &'static str, args: serde_json::Value| {
            let app = fixture.app.clone();
            async move {
                let session = mcp_initialize(&app).await;
                mcp_call_tool(&app, &session, Some(&bearer), tool, args).await
            }
        };
        let agent = fixture.agent_bearer.clone();
        let change_id = output(&call(agent.clone(), "ensure_operations_change", serde_json::json!({"repo_id": repo})).await)["repository_change_id"].as_str().unwrap().to_owned();
        let task_id = output(&call(agent.clone(), "create_task", serde_json::json!({"repo_id": repo, "title": "name a web test", "repository_change_id": change_id})).await)["id"].as_str().unwrap().to_owned();
        output(&call(agent.clone(), "claim_task", serde_json::json!({"repo_id": repo, "task_id": task_id})).await);
        let parent = output(&call(agent.clone(), "create_agent_run", serde_json::json!({"repo_id": repo, "harness": "mrh-test", "repository_change_id": change_id, "agent_task_id": task_id})).await).clone();
        let parent_id: Uuid = parent["id"].as_str().unwrap().parse().unwrap();
        // The key of the parent's model is a value of the platform's secret store, in the shape a real key has: nothing a pattern could recognise.
        let org_id: Uuid = sqlx::query_scalar("SELECT org_id FROM repository WHERE id = $1").bind(repo).fetch_one(&fixture.pool).await.unwrap();
        let secret_name = format!("model-key-{}", Uuid::new_v4().simple());
        let secret_id = fixture.state.secret_store.put_secret(model_key.as_bytes()).await.unwrap();
        sqlx::query("INSERT INTO catalog_secret (org_id, name, secret_id, version, created_by, updated_by) VALUES ($1, $2, $3, 1, 'test', 'test')")
            .bind(org_id).bind(&secret_name).bind(secret_id.as_uuid()).execute(&fixture.pool).await.unwrap();
        sqlx::query("UPDATE agent_run SET deployment_id = 'run-dep', deployment_version = 1, model_secret_store = 'platform', model_secret_name = $2, model_secret_version = 1 WHERE id = $1")
            .bind(parent_id).bind(&secret_name).execute(&fixture.pool).await.unwrap();
        let parent_grant = format!("Bearer {}", parent["grant_token"].as_str().unwrap());
        output(&call(parent_grant.clone(), "transition_agent_run", serde_json::json!({"repo_id": repo, "run_id": parent_id, "status": "running"})).await);
        let base = String::from_utf8(tokio::process::Command::new("git").args(["rev-parse", "main"]).current_dir(fixture.state.storage.repo_dir(fixture.repo_id)).output().await.unwrap().stdout).unwrap().trim().to_owned();
        let artifacts: Vec<serde_json::Value> = artifacts.iter().map(|(path, bytes)| serde_json::json!({"path": path, "content_base64": base64::engine::general_purpose::STANDARD.encode(bytes), "required": true})).collect();
        output(&call(parent_grant.clone(), "create_checkpoint", serde_json::json!({"repo_id": repo, "run_id": parent_id, "task_id": task_id, "schema_version": 1, "manifest": {"repository": {"source_sha": base}}, "artifacts": artifacts})).await);
        output(&call(parent_grant, "transition_agent_run", serde_json::json!({"repo_id": repo, "run_id": parent_id, "status": "failed", "outcome": "failed", "failure": {"class": "test_not_red", "data": failure_data}})).await);
        let retry = output(&call(agent, "create_agent_run", serde_json::json!({"repo_id": repo, "harness": "mrh-test", "repository_change_id": change_id, "agent_task_id": task_id, "parent_run_id": parent_id})).await).clone();
        let retry_grant = format!("Bearer {}", retry["grant_token"].as_str().unwrap());
        output(&call(retry_grant, "create_context_pack", serde_json::json!({"repo_id": repo, "run_id": retry["id"]})).await)["manifest"]["authoritative"]["previous_attempt"].clone()
    }

    /// `managed-retry-handoff` 1.2 (REQ-ACI-034): the retry is shown what the previous attempt left, measured by the platform from the last
    /// checkpoint of that attempt -- the files the checkpoint holds with their status against its base, and the diff -- and not what the
    /// worker says it did. The key of the parent's model, in a file it wrote and in its last reply, is masked by the function that
    /// masks the run's journal.
    #[tokio::test]
    async fn the_handoff_lists_the_files_of_the_checkpoint_and_masks_the_key_of_the_parent() {
        let fixture = proposal_fixture(false).await;
        let model_key = format!("plain-model-key-{}", Uuid::new_v4().simple());
        let artifacts = [
            ("seed.txt", b"seed\nchanged\n".to_vec()),
            ("web/x.test.ts", format!("const KEY = \"{model_key}\";\n").into_bytes()),
        ];
        let data = serde_json::json!({"stage": "write_test", "reason": "ghost.rs does not exist", "reply_tail": format!("I used {model_key}")});
        let previous = previous_attempt_after_a_checkpointed_failure(&fixture, &model_key, &artifacts, data).await;
        let handoff = &previous["handoff"];
        assert!(handoff.is_object(), "{previous}");
        // The files are the checkpoint's own: both of them, with the status each has against the base, and not the file the worker only named.
        let files: Vec<(&str, &str)> = handoff["files"].as_array().unwrap().iter().map(|file| (file["path"].as_str().unwrap(), file["status"].as_str().unwrap())).collect();
        assert_eq!(files, [("seed.txt", "M"), ("web/x.test.ts", "A")], "{handoff}");
        assert!(!handoff["files"].to_string().contains("ghost.rs"), "a file named only in the failure data is not a file of the attempt: {handoff}");
        assert_eq!((handoff["stage"].as_str(), handoff["reason"].as_str()), (Some("write_test"), Some("ghost.rs does not exist")), "{handoff}");
        // The diff is computed from the stored content against git, not taken from the failure data.
        let diff = handoff["diff"].as_str().unwrap();
        assert!(diff.contains("--- a/seed.txt") && diff.contains("+changed") && diff.contains("--- /dev/null") && diff.contains("+++ b/web/x.test.ts"), "{diff}");
        assert_eq!((handoff["truncated"]["diff"].as_bool(), handoff["truncated"]["files"].as_bool()), (Some(false), Some(false)), "{handoff}");
        // The key is nowhere in what the retry is shown; the line it stood in is.
        assert!(!previous.to_string().contains(&model_key), "the key of the parent's model reached the next attempt: {previous}");
        assert!(diff.contains("+const KEY = \"***\";"), "{diff}");
        assert_eq!(handoff["reply_tail"], "I used ***", "{handoff}");
    }

    #[tokio::test]
    async fn a_diff_larger_than_the_handoff_keeps_is_cut_and_reports_its_size() {
        let fixture = proposal_fixture(false).await;
        let big: String = (0..800).map(|n| format!("line {n:04} of a file the attempt wrote\n")).collect();
        let previous = previous_attempt_after_a_checkpointed_failure(&fixture, "unused-model-key-0001", &[("big.txt", big.clone().into_bytes())], serde_json::json!({"stage": "write_test"})).await;
        let handoff = &previous["handoff"];
        let diff = handoff["diff"].as_str().unwrap();
        assert!(big.len() > 20 * 1024, "the file must make a diff larger than the cut");
        assert_eq!(diff.len(), 8 * 1024, "{}", diff.len());
        assert_eq!(handoff["truncated"]["diff"], true, "{handoff}");
        assert!(handoff["truncated"]["original_bytes"].as_u64().unwrap() > big.len() as u64, "the size before the cut is reported: {handoff}");
        assert!(diff.starts_with("--- /dev/null"), "the cut keeps the head of the diff: {diff}");
    }

/// REQ-ECI-001/005 (ECI-R1): the MCP create path cannot add an execution pin
/// for an agent either. A human may still create a pinned task.
#[tokio::test]
async fn an_agent_cannot_create_a_task_with_an_execution_pin_over_mcp() {
    let fixture = proposal_fixture(false).await;
    let repo = fixture.repo_id.as_uuid();
    let call = |token: String, args: serde_json::Value| {
        let app = fixture.app.clone();
        async move {
            let session = mcp_initialize(&app).await;
            mcp_call_tool(&app, &session, Some(&token), "create_task", args).await
        }
    };
    let is_error = |reply: &serde_json::Value| reply["error"].is_object() || reply["result"]["isError"] == serde_json::json!(true);

    let refused = call(fixture.agent_bearer.clone(), serde_json::json!({
        "repo_id": repo, "title": "agent pinned task",
        "skill_tags": ["coding", "product-process-profile:bench@7"]
    })).await;
    assert!(is_error(&refused), "an agent adding a pin over MCP must be refused: {refused}");
    assert!(refused.to_string().contains("execution pin"), "{refused}");

    let normal = call(fixture.agent_bearer.clone(), serde_json::json!({
        "repo_id": repo, "title": "agent ordinary task", "skill_tags": ["coding", "docs"]
    })).await;
    assert!(!is_error(&normal), "ordinary tags still work over MCP: {normal}");

    let human = format!("Bearer {}", auth::pat::create(&fixture.pool, &fixture.subject, "pin operator", None).await.unwrap().token);
    let created = call(human, serde_json::json!({
        "repo_id": repo, "title": "human pinned task",
        "skill_tags": ["coding", "product-process-profile:bench@7"]
    })).await;
    assert!(!is_error(&created), "a person may create a pinned task over MCP: {created}");

    let full_pin = "product-process-deployment:35d1dfe1-facc-47f8-9bf3-1e8db708fbbd@2";
    assert_eq!(full_pin.chars().count(), 65, "a real Full Pin is longer than the old 64-character cap");
    let human = format!("Bearer {}", auth::pat::create(&fixture.pool, &fixture.subject, "full-pin operator", None).await.unwrap().token);
    let created = call(human, serde_json::json!({
        "repo_id": repo, "title": "human full-pin task",
        "skill_tags": ["coding", "product-process-profile:bench@7", full_pin]
    })).await;
    assert!(!is_error(&created), "a person may create a Full Pin with a UUID deployment over MCP: {created}");
}
