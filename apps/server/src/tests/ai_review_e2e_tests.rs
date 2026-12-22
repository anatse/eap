//! `managed-mr-ai-review` task 2.3 (REQ-CR-014, REQ-CR-015): end-to-end acceptance of the drain.
//!
//! These tests run the real pipeline (the one under `ai_review_pipeline`, not a copy), real
//! validation and real publication against PostgreSQL and a real git repository, with a fake model
//! gateway that counts actual HTTP requests. They cover retry, a crash left `running`, a budget
//! refusal with zero model calls, a marker removed before the drain, and a new head that supersedes
//! an older run.

use super::*;
use super::compile_context_tests::mcp_as;
use crate::ai_review_worker::{AiReviewDrainOutcome, AiReviewWorkerDeps, GatewayAiReviewExecutor, drain_one};
use axum::Json;
use axum::routing::post;
use metadata::{
    AiReviewProcessTaskRepository, AiReviewRuleConfig, AiReviewRuleRepository, AiReviewRunState, AiReviewSequenceMode, NewAiReviewReviewer,
    PostgresAiReviewFollowUpRepository, PostgresAiReviewProcessTaskRepository, PostgresAiReviewRuleRepository,
    AgentTaskPriority, AiReviewReviewerJob, AiReviewReviewerKind, AiReviewReviewerRepository,
    PostgresAgentTaskRepository, PostgresAiReviewReviewerRepository,
    PostgresAiReviewSummaryRepository,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const FINDINGS: &str = r#"[{"category":"correctness","severity":"critical","file":"a.rs","line":1,"title":"A real problem","reason":"why it matters","requirement_id":"REQ-CR-020"}]"#;
const FINDINGS_RU: &str = r#"[{"category":"correctness","severity":"critical","file":"a.rs","line":1,"title":"Ошибка в коде","identity_title":"A real problem","reason":"Нарушается инвариант"}]"#;

async fn fake_gateway() -> (String, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    // Only the gateway's real control-plane route exists here: the old `/chat/completions` POST
    // (the bug live verification found) now 404s instead of passing.
    let app = axum::Router::new().route(
        "/v1/deployments/{deployment_id}/diagnostics/{operation_id}/{origin}/chat/completions",
        post(move |axum::extract::Path((_deployment, _operation, origin)): axum::extract::Path<(String, String, String)>, Json(request): Json<serde_json::Value>| {
            let counter = counter.clone();
            async move {
                if origin != "ai_review" {
                    return (axum::http::StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": "invalid_origin" })));
                }
                counter.fetch_add(1, Ordering::SeqCst);
                let findings = if request["messages"][0]["content"].as_str().is_some_and(|prompt| prompt.contains("in Russian")) {
                    FINDINGS_RU
                } else {
                    FINDINGS
                };
                (axum::http::StatusCode::OK, Json(serde_json::json!({ "choices": [{ "message": { "content": findings } }] })))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), calls)
}

struct Fixture {
    state: AppState,
    pool: sqlx::PgPool,
    org_id: common::OrgId,
    repo: RepoId,
    mr: Uuid,
    head: String,
    base: String,
    executor: GatewayAiReviewExecutor,
    calls: Arc<AtomicUsize>,
    _repo_root: tempfile::TempDir,
}

async fn fixture(budget: i64) -> Fixture {
    let repo_root = tempfile::tempdir().unwrap();
    let state = test_state_real_db(repo_root.path()).await;
    let pool = state.db_pool.clone();
    let org_id = common::OrgId::generate();
    state.organizations.create_organization(
        org_id,
        None,
        "Review E2E",
        common::OrgSlug::new(format!("review_e2e_{}", Uuid::new_v4().simple())).unwrap(),
    ).await.unwrap();
    let repo = create_repo_in_org(&state, org_id, &format!("e2e-{}", Uuid::new_v4().simple())).await;
    let disk = state.storage.repo_dir(repo);
    seed_bare_repo(&disk).await;
    let main = crate::merge_requests::resolve_branch_tip(state.git_backend.as_ref(), repo, "main").await.unwrap();
    let tree = state
        .git_backend
        .write_tree_with_files(repo, main.clone(), &[git::FileOp::Write { path: "a.rs".to_owned(), mode: git::FileMode::Regular, content: b"work\n".to_vec() }])
        .await
        .unwrap();
    let head = state
        .git_backend
        .create_commit(repo, tree, std::slice::from_ref(&main), git::Signature { name: "T".to_owned(), email: "t@example.invalid".to_owned() }, "work")
        .await
        .unwrap();
    state.git_backend.update_ref(repo, "refs/heads/feature", common::Oid::new("0".repeat(40)).unwrap(), head.clone()).await.unwrap();
    let mr = Uuid::new_v4();
    state.merge_requests.create(mr, repo, "main", repo, "feature", "AI Review", "", "alice", false, None).await.unwrap();
    let provider_slug = format!("review-provider-{}", Uuid::new_v4().simple());
    let provider = state.model_catalog.create(
        org_id.as_uuid(),
        metadata::CatalogKind::Provider,
        &provider_slug,
        &serde_json::json!({"display_name":"Review provider","kind":"openai-compatible","base_url":"http://127.0.0.1:11434/v1","secret_ref":{"store":"platform","name":"review-key"},"external":false,"enabled":true,"data_residency":"us-east"}),
        "test",
    ).await.unwrap();
    let first_reviewer = format!("reviewer-{}", Uuid::new_v4().simple());
    let second_reviewer = format!("reviewer-{}", Uuid::new_v4().simple());
    let synthesizer = format!("synthesizer-{}", Uuid::new_v4().simple());
    let models = [first_reviewer.clone(), second_reviewer.clone(), synthesizer.clone()];
    for (index, model) in models.iter().enumerate() {
        state.model_catalog.create(
            org_id.as_uuid(),
            metadata::CatalogKind::Deployment,
            model,
            &serde_json::json!({"provider":provider_slug,"model_id":format!("model-{index}"),"compatibility_profile":"openai-chat-completions-v1","max_concurrency":1,"enabled":true}),
            "test",
        ).await.unwrap();
    }
    metadata::ai_review_policy::PostgresAiReviewDataPolicyRepository::new(pool.clone()).save(
        org_id.as_uuid(),
        metadata::ai_review_policy::AiReviewDataPolicyConfig {
            provider_ids: vec![provider.id],
            allowed_regions: vec!["us-east".to_owned()],
            updated_by: "test".to_owned(),
        },
    ).await.unwrap();
    PostgresAiReviewRuleRepository::new(pool.clone())
        .save_rule(
            repo,
            AiReviewRuleConfig {
                enabled: true,
                trigger_mode: metadata::AiReviewTriggerMode::Title,
                sequence_mode: AiReviewSequenceMode::Sequential,
                synthesizer_model: Some(synthesizer),
                token_budget: Some(budget),
                follow_up_tasks: true,
                auto_fix_categories: None,
                reviewers: vec![
                    NewAiReviewReviewer { model: first_reviewer, focus: "correctness".to_owned(), skills: vec![] },
                    NewAiReviewReviewer { model: second_reviewer, focus: "tests".to_owned(), skills: vec![] },
                ],
            },
        )
        .await
        .unwrap();
    let (base, calls) = fake_gateway().await;
    let executor = GatewayAiReviewExecutor::new(base, "token", pool.clone());
    Fixture { state, pool, org_id, repo, mr, head: head.to_string(), base: main.to_string(), executor, calls, _repo_root: repo_root }
}

impl Fixture {
    async fn enqueue(&self, generation: i64, head: &str) -> Uuid {
        self.enqueue_with_base(generation, head, &self.base).await
    }

    async fn enqueue_with_base(&self, generation: i64, head: &str, base: &str) -> Uuid {
        PostgresAiReviewRuleRepository::new(self.pool.clone())
            .enqueue_run(metadata::NewAiReviewRun {
                id: Uuid::new_v4(),
                repo_id: self.repo,
                mr_id: self.mr,
                head_sha: head,
                base_sha: base,
                selected_tag: "AI Review",
                process_id: None,
                process_version: None,
                generation,
            })
            .await
            .unwrap()
            .expect("a fresh identity enqueues one run")
            .id
    }

    async fn drain(&self) -> AiReviewDrainOutcome {
        self.drain_with_validation(None).await
    }

    async fn drain_with_validation(&self, validation: Option<&agentgw::AgentGateway>) -> AiReviewDrainOutcome {
        sqlx::query("UPDATE ai_review_run SET retry_at = now() WHERE repo_id = $1 AND mr_id = $2 AND state = 'queued'")
            .bind(self.repo.as_uuid())
            .bind(self.mr)
            .execute(&self.pool)
            .await
            .unwrap();
        let runs = PostgresAiReviewRuleRepository::new(self.pool.clone());
        let summaries = PostgresAiReviewSummaryRepository::new(self.pool.clone());
        let process_tasks = PostgresAiReviewProcessTaskRepository::new(self.pool.clone());
        let follow_ups = PostgresAiReviewFollowUpRepository::new(self.pool.clone());
        let deps = AiReviewWorkerDeps {
            validation,
            repo: Some(self.repo),
            runs: &runs,
            merge_requests: self.state.merge_requests.as_ref(),
            git_backend: self.state.git_backend.as_ref(),
            comments: self.state.commit_comments.as_ref(),
            summaries: &summaries,
            check_runs: self.state.check_runs.as_ref(),
            branch_protection: self.state.branch_protection.as_ref(),
            agent_tasks: self.state.agent_tasks.as_ref(),
            process_tasks: &process_tasks,
            pool: &self.pool,
            follow_ups: &follow_ups,
            executor: &self.executor,
            follow_up_allowed: true,
        };
        drain_one(&deps).await.unwrap()
    }

    async fn run_state(&self, run_id: Uuid) -> AiReviewRunState {
        PostgresAiReviewRuleRepository::new(self.pool.clone()).get_run(run_id).await.unwrap().unwrap().state
    }

    async fn comments(&self) -> i64 {
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM ai_review_summary WHERE mr_id = $1 AND stale_at IS NULL")
            .bind(self.mr)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn a_bound_review_fix_rechecks_policy_and_merge_base_before_writing_only_the_source() {
    use base64::Engine as _;
    use metadata::agent_run_path_policy::{AgentRunPathPolicyRepository, PostgresAgentRunPathPolicyRepository};

    let mut f = fixture(10_000_000).await;
    let original_head = common::Oid::new(f.head.clone()).unwrap();
    let registry = b"tasks:\n  - id: status-messages\n    type: test\n    command: [sh, -c, 'exit 1']\n    paths: [a.rs]\n";
    let task_graph_tree = f.state.git_backend.write_tree_with_files(f.repo, original_head.clone(), &[git::FileOp::Write {
        path: ".platform/tasks.yaml".into(), mode: git::FileMode::Regular, content: registry.to_vec(),
    }]).await.unwrap();
    let task_graph_head = f.state.git_backend.create_commit(f.repo, task_graph_tree, std::slice::from_ref(&original_head), git::Signature {
        name: "T".into(), email: "t@example.invalid".into(),
    }, "declare failing check").await.unwrap();
    f.state.git_backend.update_ref(f.repo, "refs/heads/feature", original_head, task_graph_head.clone()).await.unwrap();
    f.head = task_graph_head.to_string();
    let owner = "review-fix-test-owner";
    sqlx::query("UPDATE ai_review_rule SET follow_up_tasks = true, auto_fix_categories = ARRAY['correctness'] WHERE repo_id = $1")
        .bind(f.repo.as_uuid()).execute(&f.pool).await.unwrap();
    bind_and_invalidate(&f.state, f.org_id, owner, metadata::Role::Maintainer, metadata::Effect::Allow).await;
    PostgresAgentRunPathPolicyRepository::new(f.pool.clone())
        .set_repo(f.repo, &["a.rs".into()], Some(owner)).await.unwrap();
    let app = build_app(f.state.clone());
    let session = mcp_initialize(&app).await;
    let rules = PostgresAiReviewRuleRepository::new(f.pool.clone());
    let generation = rules.observe_title(f.repo, f.mr, true).await.unwrap().generation;
    let review = f.enqueue(generation, &f.head).await;
    assert!(matches!(f.drain().await, AiReviewDrainOutcome::Published { .. }));
    let comment: Uuid = sqlx::query_scalar("SELECT comment_id FROM ai_review_finding WHERE review_run_id = $1")
        .bind(review).fetch_one(&f.pool).await.unwrap();
    let human = auth::pat::create(&f.pool, owner, "fixture operator", None).await.unwrap();
    let bearer = format!("Bearer {}", human.token);
    let basic = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", human.token)));
    let comments_uri = format!("/repos/{}/merge-requests/{}/comments", f.repo, f.mr);
    let (status, comments) = get_json_as(&app, Some(&basic), &comments_uri).await;
    assert_eq!(status, StatusCode::OK, "{comments}");
    let finding = comments.as_array().unwrap().iter().find(|row| row["id"] == comment.to_string()).unwrap();
    assert_eq!(finding["ai_review_finding"], true);
    assert_eq!(finding["ai_review_confirmed"], false);
    assert_eq!(finding["ai_review_fix_eligible"], true);
    let confirm_uri = format!("/repos/{}/merge-requests/{}/ai-review-findings/{comment}/confirm", f.repo, f.mr);
    let (status, body) = post_json_as(&app, Some(&basic), &confirm_uri, serde_json::json!({})).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    let (status, comments) = get_json_as(&app, Some(&basic), &comments_uri).await;
    assert_eq!(status, StatusCode::OK, "{comments}");
    let finding = comments.as_array().unwrap().iter().find(|row| row["id"] == comment.to_string()).unwrap();
    assert_eq!(finding["ai_review_confirmed"], true);
    let fix_task: Option<Uuid> = sqlx::query_scalar("SELECT fix_task_id FROM ai_review_follow_up WHERE repo_id = $1 AND mr_id = $2")
        .bind(f.repo.as_uuid()).bind(f.mr).fetch_one(&f.pool).await.unwrap();
    assert!(fix_task.is_some(), "the human fallback should dispatch when policy opts in");
    sqlx::query("UPDATE ai_review_rule SET follow_up_tasks = false WHERE repo_id = $1")
        .bind(f.repo.as_uuid()).execute(&f.pool).await.unwrap();
    let run = mcp_call_tool(&app, &session, Some(&bearer), "create_agent_run", serde_json::json!({
        "repo_id": f.repo.as_uuid(), "harness": "codex"
    })).await;
    let run_id: Uuid = serde_json::from_value(run["result"]["structuredContent"]["id"].clone())
        .unwrap_or_else(|_| panic!("could not create test run: {}", run["error"]));
    let started = mcp_call_tool(&app, &session, Some(&bearer), "transition_agent_run", serde_json::json!({
        "repo_id": f.repo.as_uuid(), "run_id": run_id, "status": "running"
    })).await;
    assert_eq!(started["result"]["structuredContent"]["status"], "running", "{started}");
    let scope = agentgw::run_scope_for_task(
        f.repo, &auth::pat::AgentScope::default(), &["ai-review-fix".into()],
        Some(&["apply_review_fix".into()]),
    );
    let grant = auth::pat::create_agent_scoped_for_run(&f.pool, owner, "fixture fix grant", None, scope, run_id).await.unwrap();
    f.state.agent_runs.set_grant_id(run_id, owner, grant.id).await.unwrap();
    let bearer = format!("Bearer {}", grant.token);
    let basic = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", grant.token)));
    let clone_path: String = sqlx::query_scalar(
        "SELECT org.path::text || '/' || repo.path FROM repository repo JOIN organization org ON org.id = repo.org_id WHERE repo.id = $1",
    ).bind(f.repo.as_uuid()).fetch_one(&f.pool).await.unwrap();
    for (service, expected) in [("git-upload-pack", StatusCode::OK), ("git-receive-pack", StatusCode::FORBIDDEN)] {
        let response = app.clone().oneshot(Request::builder()
            .uri(format!("/{clone_path}.git/info/refs?service={service}"))
            .header("authorization", &basic)
            .body(Body::empty()).unwrap()).await.unwrap();
        assert_eq!(response.status(), expected, "{service}");
    }
    let merge_uri = format!("/repos/{}/merge-requests/{}/merge", f.repo, f.mr);
    let (status, body) = post_json_as(&app, Some(&basic), &merge_uri, serde_json::json!({})).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let params = serde_json::json!({
        "repo_id": f.repo.as_uuid(), "merge_request_id": f.mr, "message": "Fix the finding",
        "files": [{"path":"a.rs","content":"corrected\n"}]
    });
    let apply = || mcp_call_tool(&app, &session, Some(&bearer), "apply_review_fix", params.clone());

    let unbound = apply().await;
    assert!(unbound.to_string().contains("no longer authorized"), "{unbound}");
    sqlx::query("INSERT INTO ai_review_fix_attempt (agent_run_id, finding_comment_id) VALUES ($1, $2)")
        .bind(run_id).bind(comment).execute(&f.pool).await.unwrap();
    let checkout = crate::ai_review_fix::checkout_for_run(&f.pool, run_id).await.unwrap().unwrap();
    assert_eq!(serde_json::to_value(checkout).unwrap(), serde_json::json!({
        "merge_request_id": f.mr, "source_branch": "feature", "head_sha": f.head,
        "evidence_execution_id": null, "evidence_commands": [],
    }));
    let denied = apply().await;
    assert!(denied.to_string().contains("no longer authorized"), "{denied}");
    sqlx::query("UPDATE ai_review_rule SET auto_fix_categories = ARRAY['correctness'] WHERE repo_id = $1")
        .bind(f.repo.as_uuid()).execute(&f.pool).await.unwrap();
    sqlx::query("UPDATE ai_review_rule SET follow_up_tasks = false WHERE repo_id = $1")
        .bind(f.repo.as_uuid()).execute(&f.pool).await.unwrap();
    let revoked = apply().await;
    assert!(revoked.to_string().contains("no longer authorized"), "{revoked}");
    sqlx::query("UPDATE ai_review_rule SET follow_up_tasks = true WHERE repo_id = $1")
        .bind(f.repo.as_uuid()).execute(&f.pool).await.unwrap();
    sqlx::query("UPDATE ai_review_finding SET confirmed_at = NULL, confirmed_by = NULL WHERE comment_id = $1")
        .bind(comment).execute(&f.pool).await.unwrap();
    let unconfirmed = apply().await;
    assert!(unconfirmed.to_string().contains("no longer has current confirmation"), "{unconfirmed}");
    crate::ai_review_admin::record_ai_review_confirmation(&f.state, f.repo, f.mr, comment, owner).await.unwrap();
    sqlx::query("UPDATE merge_request SET is_draft = true WHERE id = $1")
        .bind(f.mr).execute(&f.pool).await.unwrap();
    let draft = apply().await;
    assert!(draft.to_string().contains("no longer authorized"), "{draft}");
    sqlx::query("UPDATE merge_request SET is_draft = false WHERE id = $1")
        .bind(f.mr).execute(&f.pool).await.unwrap();
    f.state.merge_requests.close(f.mr).await.unwrap();
    let closed = apply().await;
    assert!(closed.to_string().contains("no longer authorized"), "{closed}");
    f.state.merge_requests.reopen(f.mr).await.unwrap();
    let old_base = common::Oid::new(f.base.clone()).unwrap();
    let old_head = common::Oid::new(f.head.clone()).unwrap();
    f.state.git_backend.update_ref(f.repo, "refs/heads/main", old_base.clone(), old_head.clone()).await.unwrap();
    let stale = apply().await;
    assert!(stale.to_string().contains("head or merge base changed"), "{stale}");
    let feature = || crate::merge_requests::resolve_branch_tip(f.state.git_backend.as_ref(), f.repo, "feature");
    assert_eq!(feature().await.unwrap(), old_head);
    f.state.git_backend.update_ref(f.repo, "refs/heads/main", old_head.clone(), old_base.clone()).await.unwrap();

    f.state.git_backend.update_ref(f.repo, "refs/heads/feature", old_head.clone(), old_base.clone()).await.unwrap();
    let stale_head = apply().await;
    assert!(stale_head.to_string().contains("head or merge base changed"), "{stale_head}");
    assert_eq!(feature().await.unwrap(), old_base);
    f.state.git_backend.update_ref(f.repo, "refs/heads/feature", old_base.clone(), old_head).await.unwrap();

    let execution_id = Uuid::new_v4();
    let executions = metadata::PostgresValidationExecutionRepository::new(f.pool.clone());
    executions.reserve(metadata::NewValidationExecution {
        id: execution_id, repo_id: f.repo, subject: "fixture-verifier".into(), agent_run_id: None,
        implementation_sha: f.head.clone(),
        manifest: serde_json::json!({ "commands": [{"id":"status-messages", "task_type":"test", "command":["sh", "-c", "exit 1"]}] }),
        idempotency_key: format!("declared-check:{execution_id}"), runner: "local".into(),
        deadline_at: Some(chrono::Utc::now() + chrono::Duration::minutes(1)),
    }, 1).await.unwrap();
    let lease = executions.claim(execution_id, 60).await.unwrap().unwrap();
    assert!(executions.finish(execution_id, lease.lease_token, "failed",
        "TASK_RESULT id=status-messages type=test status=started ts=1\nTASK_RESULT id=status-messages type=test status=failure exit_code=1 ts=2\n",
    ).await.unwrap());
    sqlx::query("UPDATE ai_review_finding SET confirmed_at = NULL, confirmed_by = NULL WHERE comment_id = $1")
        .bind(comment).execute(&f.pool).await.unwrap();
    sqlx::query("UPDATE ai_review_fix_attempt SET evidence_execution_id = $2 WHERE agent_run_id = $1")
        .bind(run_id).bind(execution_id).execute(&f.pool).await.unwrap();

    let applied = apply().await;
    let commit = applied["result"]["structuredContent"]["commit"].as_str().unwrap_or_else(|| panic!("{applied}"));
    assert_eq!(feature().await.unwrap().as_str(), commit);
    assert_eq!(crate::merge_requests::resolve_branch_tip(f.state.git_backend.as_ref(), f.repo, "main").await.unwrap(), old_base);
    let repeated = apply().await;
    assert!(repeated.to_string().contains("no longer authorized"), "{repeated}");
    assert_eq!(feature().await.unwrap().as_str(), commit);

    let payload: serde_json::Value = sqlx::query_scalar(
        "SELECT payload FROM outbox WHERE repo_id = $1 AND topic = $2 AND payload->>'new' = $3",
    )
    .bind(f.repo.as_uuid()).bind(crate::events::REPOSITORY_UPDATED_TOPIC).bind(commit)
    .fetch_one(&f.pool).await.unwrap();
    let trigger = crate::ai_review_trigger::AiReviewTriggerDeps {
        rules: &rules,
        check_runs: f.state.check_runs.as_ref(),
        merge_requests: f.state.merge_requests.as_ref(),
        git_backend: f.state.git_backend.as_ref(),
        metadata: f.state.metadata.as_ref(),
        organizations: f.state.organizations.as_ref(),
    };
    assert!(matches!(
        crate::ai_review_trigger::handle(
            &trigger, crate::events::REPOSITORY_UPDATED_TOPIC, &serde_json::to_vec(&payload).unwrap(),
        ).await,
        crate::dlq::HandlerOutcome::Handled
    ));
    let AiReviewDrainOutcome::Published { run_id, .. } = f.drain().await else {
        panic!("a source-branch fix must trigger a new review");
    };
    assert_ne!(run_id, review);
    assert_eq!(rules.get_run(run_id).await.unwrap().unwrap().head_sha, commit);
}

#[tokio::test]
async fn a_published_run_is_real_model_calls_one_summary_and_a_retry_does_nothing() {
    let fixture = fixture(10_000_000).await;
    let rules = PostgresAiReviewRuleRepository::new(fixture.pool.clone());
    let generation = rules.observe_title(fixture.repo, fixture.mr, true).await.unwrap().generation;
    let run = fixture.enqueue(generation, &fixture.head).await;

    match fixture.drain().await {
        AiReviewDrainOutcome::Published { run_id, .. } => assert_eq!(run_id, run),
        other => panic!("expected a published review, got {other:?}"),
    }
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 3, "two reviewers and one synthesizer made real HTTP calls");
    let audited: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_event WHERE event_type = 'managed-review-model-call' AND payload->>'run_id' = $1",
    )
    .bind(run.to_string())
    .fetch_one(&fixture.pool)
    .await
    .unwrap();
    assert_eq!(audited, 3, "each outbound provider call has its own audit event");
    assert_eq!(fixture.comments().await, 1, "one summary comment");
    assert_eq!(fixture.run_state(run).await, AiReviewRunState::Published);
    let checks = fixture.state.check_runs
        .list_check_runs(fixture.repo, &common::Oid::new(fixture.head.clone()).unwrap())
        .await
        .unwrap();
    let check = checks
        .iter()
        .find(|check| check.context == crate::ai_review_check::context(fixture.mr, generation))
        .expect("published review has a Check Run");
    assert_eq!(check.status, metadata::CheckStatus::Completed);
    assert_eq!(check.details["outcome"], "findings");
    assert_eq!(
        check.conclusion,
        Some(metadata::CheckConclusion::Neutral),
        "default advisory checks are neutral"
    );
    assert_eq!(check.details["base_sha"], fixture.base);

    assert!(matches!(fixture.drain().await, AiReviewDrainOutcome::Nothing), "a drained queue has nothing to do");
    assert_eq!(fixture.comments().await, 1, "a retry creates no second summary");
}

#[tokio::test]
async fn ai_review_retention_scrubs_results_and_summary_but_keeps_links_and_call_audit() {
    let fixture = fixture(10_000_000).await;
    let rules = PostgresAiReviewRuleRepository::new(fixture.pool.clone());
    let generation = rules.observe_title(fixture.repo, fixture.mr, true).await.unwrap().generation;
    let run_id = fixture.enqueue(generation, &fixture.head).await;
    assert!(matches!(fixture.drain().await, AiReviewDrainOutcome::Published { .. }));

    let task = PostgresAgentTaskRepository::new(fixture.pool.clone())
        .create(Uuid::new_v4(), fixture.repo, &format!("Retention fixture {}", Uuid::new_v4()),
            "review result retention fixture", AgentTaskPriority::Normal, "alice", None, None, &["reviewer".to_owned()])
        .await.unwrap();
    let reviewers = PostgresAiReviewReviewerRepository::new(fixture.pool.clone());
    let job = AiReviewReviewerJob {
        repo_id: fixture.repo, mr_id: fixture.mr, head_sha: fixture.head.clone(), generation,
        kind: AiReviewReviewerKind::Reviewer, position: 1, agent_task_id: task.id,
    };
    reviewers.create_job(&job).await.unwrap();
    reviewers.record_result(&job, "reviewer result that will expire").await.unwrap();

    sqlx::query("UPDATE organization SET agent_run_journal_retention_days = 1 WHERE id = $1")
        .bind(fixture.org_id.as_uuid()).execute(&fixture.pool).await.unwrap();
    sqlx::query("UPDATE ai_review_reviewer_result SET updated_at = now() - interval '2 days' WHERE repo_id = $1 AND mr_id = $2")
        .bind(fixture.repo.as_uuid()).bind(fixture.mr).execute(&fixture.pool).await.unwrap();
    sqlx::query("UPDATE ai_review_summary SET created_at = now() - interval '2 days' WHERE repo_id = $1 AND mr_id = $2")
        .bind(fixture.repo.as_uuid()).bind(fixture.mr).execute(&fixture.pool).await.unwrap();
    let audit_sql = "SELECT count(*) FROM audit_event WHERE event_type = 'managed-review-model-call' AND payload->>'run_id' = $1";
    let audit_before: i64 = sqlx::query_scalar(audit_sql)
        .bind(run_id.to_string()).fetch_one(&fixture.pool).await.unwrap();
    assert!(audit_before > 0);
    let comment_id: Uuid = sqlx::query_scalar("SELECT comment_id FROM ai_review_summary WHERE repo_id = $1 AND mr_id = $2")
        .bind(fixture.repo.as_uuid()).bind(fixture.mr).fetch_one(&fixture.pool).await.unwrap();

    agent_run_journal_retention::purge_expired(&fixture.pool, &fixture.state.blob_store).await.unwrap();

    let reviewer_bodies: Vec<String> = sqlx::query_scalar("SELECT body FROM ai_review_reviewer_result WHERE repo_id = $1 AND mr_id = $2")
        .bind(fixture.repo.as_uuid()).bind(fixture.mr).fetch_all(&fixture.pool).await.unwrap();
    assert!(!reviewer_bodies.is_empty());
    assert!(reviewer_bodies.iter().all(|body| body == "[AI review content expired]"));
    assert!(reviewers.list_results(fixture.repo, fixture.mr, &fixture.head, generation).await.unwrap().is_empty());
    assert!(matches!(reviewers.record_result(&job, "late result").await, Err(common::Error::Conflict(_))));
    let summary_body: String = sqlx::query_scalar("SELECT body FROM ai_review_summary WHERE repo_id = $1 AND mr_id = $2")
        .bind(fixture.repo.as_uuid()).bind(fixture.mr).fetch_one(&fixture.pool).await.unwrap();
    let comment: (String, Uuid) = sqlx::query_as("SELECT body, id FROM commit_comment WHERE id = $1")
        .bind(comment_id).fetch_one(&fixture.pool).await.unwrap();
    assert_eq!(summary_body, "[AI review content expired]");
    assert_eq!(comment, ("[AI review content expired]".to_owned(), comment_id));
    let audit_after: i64 = sqlx::query_scalar(audit_sql)
        .bind(run_id.to_string()).fetch_one(&fixture.pool).await.unwrap();
    assert_eq!(audit_after, audit_before, "model-call audit remains intact");
}

#[tokio::test]
async fn unverified_critical_findings_are_advisory_under_required_review() {
    let fixture = fixture(10_000_000).await;
    fixture
        .state
        .branch_protection
        .create_rule(
            Uuid::new_v4(),
            fixture.repo,
            "main",
            false,
            true,
            0,
            0,
            &[crate::ai_review_check::REQUIRED_CONTEXT.to_owned()],
            &[],
        )
        .await
        .unwrap();
    let rules = PostgresAiReviewRuleRepository::new(fixture.pool.clone());
    let generation = rules
        .observe_title(fixture.repo, fixture.mr, true)
        .await
        .unwrap()
        .generation;
    let run = fixture.enqueue(generation, &fixture.head).await;

    assert!(
        matches!(fixture.drain().await, AiReviewDrainOutcome::Published { run_id, .. } if run_id == run)
    );
    let checks = fixture
        .state
        .check_runs
        .list_check_runs(
            fixture.repo,
            &common::Oid::new(fixture.head.clone()).unwrap(),
        )
        .await
        .unwrap();
    let check = checks
        .iter()
        .find(|check| check.context == crate::ai_review_check::context(fixture.mr, generation))
        .expect("required review has a Check Run");
    assert_eq!(check.conclusion, Some(metadata::CheckConclusion::Success));
    assert_eq!(check.annotations.len(), 1);
    let mr = fixture.state.merge_requests.get(fixture.mr).await.unwrap();
    let gate = crate::merge_requests::evaluate_merge_gate_for(&fixture.state, &mr)
        .await
        .unwrap();
    assert!(
        gate.allowed,
        "an unverified critical finding must not close the required Merge Gate: {:?}",
        gate.reasons
    );
}

#[tokio::test]
async fn required_review_uses_only_executed_scenario_failures_on_its_head() {
    let f = fixture(10_000_000).await;
    sqlx::query("UPDATE ai_review_rule SET follow_up_tasks = true, auto_fix_categories = ARRAY['correctness'] WHERE repo_id = $1")
        .bind(f.repo.as_uuid()).execute(&f.pool).await.unwrap();
    f.state.branch_protection.create_rule(
        Uuid::new_v4(), f.repo, "main", false, true, 0, 0,
        &[crate::ai_review_check::REQUIRED_CONTEXT.to_owned()], &[],
    ).await.unwrap();
    let executions = metadata::PostgresValidationExecutionRepository::new(f.pool.clone());
    let mut expected = None;
    for (sha, scenario, ran_failed_task) in [
        (f.base.as_str(), "old-head", true),
        (f.head.as_str(), "dependency-only", false),
        (f.head.as_str(), "verified-failure", true),
    ] {
        let id = Uuid::new_v4();
        let task = if ran_failed_task { "review-test" } else { "prepare" };
        executions.reserve(metadata::NewValidationExecution {
            id,
            repo_id: f.repo,
            subject: "test-verifier".into(),
            agent_run_id: None,
            implementation_sha: sha.into(),
            manifest: serde_json::json!({
                "check_context": format!("acceptance/{scenario}/ci/review-test"),
                "acceptance": {
                    "requirement_id": "REQ-CR-020",
                    "scenario_key": scenario,
                    "verification_context": "ci/review-test",
                    "task_id": "review-test",
                },
            }),
            idempotency_key: format!("scenario:{scenario}:{id}"),
            runner: "local".into(),
            deadline_at: Some(chrono::Utc::now() + chrono::Duration::minutes(1)),
        }, 1).await.unwrap();
        let lease = executions.claim(id, 60).await.unwrap().unwrap();
        let diagnostics = format!("TASK_RESULT id={task} status=started\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\nTASK_RESULT id={task} status=failure exit_code=101");
        assert!(executions.finish(id, lease.lease_token, "failed", &diagnostics).await.unwrap());
        if scenario == "verified-failure" {
            expected = Some(id);
        }
    }

    let rules = PostgresAiReviewRuleRepository::new(f.pool.clone());
    let generation = rules.observe_title(f.repo, f.mr, true).await.unwrap().generation;
    let run = f.enqueue(generation, &f.head).await;
    assert!(matches!(f.drain().await, AiReviewDrainOutcome::Published { run_id, .. } if run_id == run));
    let checks = f.state.check_runs.list_check_runs(f.repo, &common::Oid::new(f.head.clone()).unwrap()).await.unwrap();
    let check = checks.iter().find(|check| check.context == crate::ai_review_check::context(f.mr, generation)).unwrap();
    assert_eq!(check.conclusion, Some(metadata::CheckConclusion::Failure));
    assert_eq!(check.details["blocking_evidence"].as_array().unwrap().len(), 1);
    assert_eq!(check.details["blocking_evidence"][0]["execution_id"], expected.unwrap().to_string());
    assert_eq!(check.details["blocking_evidence"][0]["requirement_id"], "REQ-CR-020");
    assert_eq!(check.details["findings_linked_to_failed_scenarios"][0]["path"], "a.rs");
    assert_eq!(check.details["findings_linked_to_failed_scenarios"][0]["line"], 1);
    assert_eq!(check.details["findings_linked_to_failed_scenarios"][0]["consequence"], "why it matters");
    let mr = f.state.merge_requests.get(f.mr).await.unwrap();
    assert!(!crate::merge_requests::evaluate_merge_gate_for(&f.state, &mr).await.unwrap().allowed);

    crate::ai_review_fix::reconcile(&f.state, None).await.unwrap();
    crate::ai_review_fix::enqueue_published(&f.state, run).await.unwrap();
    let (follow_up, task): (Uuid, Uuid) = sqlx::query_as(
        "SELECT task_id, fix_task_id FROM ai_review_follow_up WHERE repo_id = $1 AND mr_id = $2",
    )
    .bind(f.repo.as_uuid()).bind(f.mr).fetch_one(&f.pool).await.unwrap();
    assert_ne!(follow_up, task);
    assert_eq!(f.state.agent_tasks.get(follow_up).await.unwrap().skill_tags, ["ai-review"]);
    let events: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT payload FROM outbox WHERE topic = 'task-status-changed' AND event_key = $1",
    )
    .bind(task.to_string()).fetch_all(&f.pool).await.unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["coding_ready"], true);
    assert_eq!(events[0]["skill_tags"], serde_json::json!(["coding", "ai-review-fix"]));
    let change = f.state.agent_tasks.get(task).await.unwrap().repository_change_id.unwrap();
    let attempt = async || {
        f.state.agent_runs.create(metadata::NewAgentRun {
            id: Uuid::new_v4(), repo_id: f.repo, system_id: None, spec_change_id: None,
            agent_task_id: Some(task), repository_change_id: Some(change), parent_run_id: None,
            subject: "test-coder".into(), token_kind: "agent".into(), harness: "managed".into(),
            provider: None, model_id: None, profile_id: None, profile_version: None,
            deployment_id: None, deployment_catalog_entity_id: None, deployment_version: None,
            model_secret_store: None, model_secret_name: None, model_secret_version: None,
        }).await.unwrap().id
    };
    let first = attempt().await;
    crate::ai_review_fix::bind_attempt(&f.state, f.repo, task, first).await.unwrap();
    let evidence: Uuid = sqlx::query_scalar("SELECT evidence_execution_id FROM ai_review_fix_attempt WHERE agent_run_id = $1")
        .bind(first).fetch_one(&f.pool).await.unwrap();
    assert_eq!(Some(evidence), expected);
    let second = attempt().await;
    assert!(matches!(
        crate::ai_review_fix::bind_attempt(&f.state, f.repo, task, second).await,
        Err(common::Error::Conflict(reason)) if reason.contains("active or applied fix")
    ));
    let fail = async |id| {
        f.state.agent_runs.transition(id, "test-coder", metadata::AgentRunStatus::Failed,
            None, None, &metadata::AgentRunUsageReport::default()).await.unwrap();
    };
    fail(first).await;

    let previous = executions.get(expected.unwrap()).await.unwrap();
    let retry_id = Uuid::new_v4();
    executions.reserve(metadata::NewValidationExecution {
        id: retry_id,
        repo_id: f.repo,
        subject: previous.subject,
        agent_run_id: None,
        implementation_sha: previous.implementation_sha,
        manifest: previous.manifest,
        idempotency_key: format!("scenario-retry:{retry_id}"),
        runner: previous.runner,
        deadline_at: Some(chrono::Utc::now() + chrono::Duration::minutes(1)),
    }, 1).await.unwrap();
    let lease = executions.claim(retry_id, 60).await.unwrap().unwrap();
    assert!(executions.finish(retry_id, lease.lease_token, "succeeded", "").await.unwrap());
    assert!(crate::merge_requests::evaluate_merge_gate_for(&f.state, &mr).await.unwrap().allowed);
    assert!(matches!(
        crate::ai_review_fix::bind_attempt(&f.state, f.repo, task, second).await,
        Err(common::Error::Conflict(reason)) if reason.contains("lacks confirmation")
    ));
    let finding: Uuid = sqlx::query_scalar("SELECT comment_id FROM ai_review_finding WHERE review_run_id = $1")
        .bind(run).fetch_one(&f.pool).await.unwrap();
    crate::ai_review_admin::record_ai_review_confirmation(&f.state, f.repo, f.mr, finding, "alice").await.unwrap();
    crate::ai_review_fix::bind_attempt(&f.state, f.repo, task, second).await.unwrap();
    fail(second).await;
    let third = attempt().await;
    assert!(matches!(
        crate::ai_review_fix::bind_attempt(&f.state, f.repo, task, third).await,
        Err(common::Error::Conflict(reason)) if reason.contains("exhausted its attempts")
    ));

    f.state.agent_tasks.claim(task, "test-controller").await.unwrap();
    let before_reopen = f.state.agent_tasks.get(task).await.unwrap().attempt_generation;
    f.state.agent_tasks.block_for_decomposition(task).await.unwrap();
    let reopened = f.state.agent_tasks.reopen_after_decomposition(task).await.unwrap();
    assert_eq!(reopened.attempt_generation, before_reopen + 1, "a human reopen starts a fresh task attempt generation");
    let fourth = attempt().await;
    crate::ai_review_fix::bind_attempt(&f.state, f.repo, task, fourth).await.unwrap();
    fail(fourth).await;

    sqlx::query("UPDATE agent_run SET outcome = 'review_fix_no_progress' WHERE id = $1")
        .bind(fourth).execute(&f.pool).await.unwrap();
    let fifth = attempt().await;
    assert!(matches!(
        crate::ai_review_fix::bind_attempt(&f.state, f.repo, task, fifth).await,
        Err(common::Error::Conflict(reason)) if reason.contains("stopped without progress")
    ));
    sqlx::query("UPDATE agent_run SET outcome = NULL WHERE id = $1")
        .bind(fourth).execute(&f.pool).await.unwrap();
    for _ in 3..8 {
        let extra = attempt().await;
        sqlx::query("INSERT INTO ai_review_fix_attempt (agent_run_id, finding_comment_id) VALUES ($1, $2)")
            .bind(extra).bind(finding).execute(&f.pool).await.unwrap();
        fail(extra).await;
    }
    assert!(matches!(
        crate::ai_review_fix::bind_attempt(&f.state, f.repo, task, fifth).await,
        Err(common::Error::Conflict(reason)) if reason.contains("exhausted its fix budget")
    ));
}

#[tokio::test]
async fn a_fix_task_requires_opt_in_and_current_evidence() {
    let f = fixture(10_000_000).await;
    let rules = PostgresAiReviewRuleRepository::new(f.pool.clone());
    let generation = rules.observe_title(f.repo, f.mr, true).await.unwrap().generation;
    let run = f.enqueue(generation, &f.head).await;
    assert!(matches!(f.drain().await, AiReviewDrainOutcome::Published { .. }));
    let comment: Uuid = sqlx::query_scalar("SELECT comment_id FROM ai_review_finding WHERE review_run_id = $1")
        .bind(run).fetch_one(&f.pool).await.unwrap();
    let fix_task = async || {
        sqlx::query_scalar::<_, Option<Uuid>>("SELECT fix_task_id FROM ai_review_follow_up WHERE repo_id = $1 AND mr_id = $2")
            .bind(f.repo.as_uuid()).bind(f.mr).fetch_one(&f.pool).await.unwrap()
    };
    crate::ai_review_fix::enqueue_published(&f.state, run).await.unwrap();
    assert_eq!(fix_task().await, None, "auto-fix defaults to off");
    sqlx::query("UPDATE ai_review_rule SET auto_fix_categories = ARRAY['correctness'] WHERE repo_id = $1")
        .bind(f.repo.as_uuid()).execute(&f.pool).await.unwrap();
    crate::ai_review_fix::enqueue_published(&f.state, run).await.unwrap();
    assert_eq!(fix_task().await, None, "policy does not supply evidence");
    sqlx::query("UPDATE ai_review_rule SET follow_up_tasks = false WHERE repo_id = $1")
        .bind(f.repo.as_uuid()).execute(&f.pool).await.unwrap();
    crate::ai_review_admin::record_ai_review_confirmation(&f.state, f.repo, f.mr, comment, "alice").await.unwrap();
    assert_eq!(fix_task().await, None, "a confirmation does not override follow-up policy");
    sqlx::query("UPDATE ai_review_rule SET follow_up_tasks = true WHERE repo_id = $1")
        .bind(f.repo.as_uuid()).execute(&f.pool).await.unwrap();
    crate::ai_review_admin::record_ai_review_confirmation(&f.state, f.repo, f.mr, comment, "alice").await.unwrap();
    let task = fix_task().await.expect("human confirmation must dispatch an eligible finding");
    crate::ai_review_admin::record_ai_review_confirmation(&f.state, f.repo, f.mr, comment, "alice").await.unwrap();
    assert_eq!(fix_task().await, Some(task));
    let dispatched = f.state.agent_tasks.get(task).await.unwrap();
    assert!(dispatched.repository_change_id.is_some());
    assert_eq!(dispatched.merge_request_id, None);
}

#[tokio::test]
async fn a_fix_run_receives_a_failed_declared_check_on_its_exact_head() {
    let f = fixture(10_000_000).await;
    let original_head = common::Oid::new(f.head.clone()).unwrap();
    let task_command = vec!["sh".to_owned(), "-c".to_owned(), "exit 1".to_owned()];
    let registry = b"tasks:\n  - id: status-messages\n    type: test\n    command: [sh, -c, 'exit 1']\n    paths: [a.rs]\n";
    let tree = f.state.git_backend.write_tree_with_files(f.repo, original_head.clone(), &[git::FileOp::Write {
        path: ".platform/tasks.yaml".into(), mode: git::FileMode::Regular, content: registry.to_vec(),
    }]).await.unwrap();
    let head = f.state.git_backend.create_commit(f.repo, tree, std::slice::from_ref(&original_head), git::Signature {
        name: "T".into(), email: "t@example.invalid".into(),
    }, "declare status check").await.unwrap();
    f.state.git_backend.update_ref(f.repo, "refs/heads/feature", original_head, head.clone()).await.unwrap();
    sqlx::query("UPDATE ai_review_rule SET follow_up_tasks = true, auto_fix_categories = ARRAY['correctness'] WHERE repo_id = $1")
        .bind(f.repo.as_uuid()).execute(&f.pool).await.unwrap();

    let rules = PostgresAiReviewRuleRepository::new(f.pool.clone());
    let generation = rules.observe_title(f.repo, f.mr, true).await.unwrap().generation;
    let review = f.enqueue(generation, head.as_str()).await;
    assert!(matches!(f.drain().await, AiReviewDrainOutcome::Published { run_id, .. } if run_id == review));
    crate::ai_review_fix::enqueue_published(&f.state, review).await.unwrap();
    let fix_task: Option<Uuid> = sqlx::query_scalar("SELECT fix_task_id FROM ai_review_follow_up WHERE repo_id = $1 AND mr_id = $2")
        .bind(f.repo.as_uuid()).bind(f.mr).fetch_one(&f.pool).await.unwrap();
    assert_eq!(fix_task, None, "a finding without proof must not create a fix task");

    let execution_id = Uuid::new_v4();
    let executions = metadata::PostgresValidationExecutionRepository::new(f.pool.clone());
    executions.reserve(metadata::NewValidationExecution {
        id: execution_id,
        repo_id: f.repo,
        subject: "fixture-verifier".into(),
        agent_run_id: None,
        implementation_sha: head.to_string(),
        manifest: serde_json::json!({
            "check_context": "build-task/status-messages",
            "commands": [{"id":"status-messages", "task_type":"test", "command":task_command, "contexts":[], "services":[], "runner":"local"}],
        }),
        idempotency_key: format!("declared-check:{execution_id}"),
        runner: "local".into(),
        deadline_at: Some(chrono::Utc::now() + chrono::Duration::minutes(1)),
    }, 1).await.unwrap();
    let lease = executions.claim(execution_id, 60).await.unwrap().unwrap();
    assert!(executions.finish(execution_id, lease.lease_token, "failed",
        "TASK_RESULT id=status-messages type=test status=started ts=1\nTASK_RESULT id=status-messages type=test status=failure exit_code=1 ts=2\n",
    ).await.unwrap());

    assert!(agentgw::review_evidence::declared_check_failures(
        &f.pool, f.repo, &head.to_string(), registry, "b.rs",
    ).await.unwrap().is_empty(), "a failed check outside the finding's declared path is not proof");
    assert!(agentgw::review_evidence::declared_check_failures(
        &f.pool, f.repo, &f.head, registry, "a.rs",
    ).await.unwrap().is_empty(), "a failed check on an older head is not proof");

    crate::ai_review_fix::reconcile(&f.state, None).await.unwrap();
    let task: Uuid = sqlx::query_scalar::<_, Option<Uuid>>("SELECT fix_task_id FROM ai_review_follow_up WHERE repo_id = $1 AND mr_id = $2")
        .bind(f.repo.as_uuid()).bind(f.mr).fetch_one(&f.pool).await.unwrap().unwrap();
    let task_row = f.state.agent_tasks.get(task).await.unwrap();
    let run = f.state.agent_runs.create(metadata::NewAgentRun {
        id: Uuid::new_v4(), repo_id: f.repo, system_id: None, spec_change_id: None,
        agent_task_id: Some(task), repository_change_id: task_row.repository_change_id, parent_run_id: None,
        subject: "test-coder".into(), token_kind: "agent".into(), harness: "managed".into(),
        provider: None, model_id: None, profile_id: None, profile_version: None,
        deployment_id: None, deployment_catalog_entity_id: None, deployment_version: None,
        model_secret_store: None, model_secret_name: None, model_secret_version: None,
    }).await.unwrap();
    crate::ai_review_fix::bind_attempt(&f.state, f.repo, task, run.id).await.unwrap();

    let recorded: Uuid = sqlx::query_scalar("SELECT evidence_execution_id FROM ai_review_fix_attempt WHERE agent_run_id = $1")
        .bind(run.id).fetch_one(&f.pool).await.unwrap();
    assert_eq!(recorded, execution_id);
    let checkout = crate::ai_review_fix::checkout_for_run(&f.pool, run.id).await.unwrap().unwrap();
    let checkout = serde_json::to_value(checkout).unwrap();
    assert_eq!(checkout["evidence_execution_id"], execution_id.to_string());
    assert_eq!(checkout["evidence_commands"], serde_json::json!([task_command]));
}

#[tokio::test]
async fn a_pending_required_review_blocks_until_branch_protection_is_overridden() {
    let fixture = fixture(10_000_000).await;
    let rule = fixture
        .state
        .branch_protection
        .create_rule(
            Uuid::new_v4(),
            fixture.repo,
            "main",
            false,
            true,
            0,
            0,
            &[crate::ai_review_check::REQUIRED_CONTEXT.to_owned()],
            &[],
        )
        .await
        .unwrap();
    let rules = PostgresAiReviewRuleRepository::new(fixture.pool.clone());
    let generation = rules
        .observe_title(fixture.repo, fixture.mr, true)
        .await
        .unwrap()
        .generation;
    let mr = fixture.state.merge_requests.get(fixture.mr).await.unwrap();
    let base = fixture.base.clone();
    crate::ai_review_check::queue(
        fixture.state.check_runs.as_ref(),
        crate::ai_review_check::Identity {
            repo_id: fixture.repo,
            mr_id: fixture.mr,
            head_sha: &fixture.head,
            base_sha: &base,
            selected_tag: "AI Review",
            process_id: None,
            process_version: None,
            generation,
        },
        &mr,
        metadata::AiReviewTriggerMode::Title,
    )
    .await
    .unwrap();

    let gate = crate::merge_requests::evaluate_merge_gate_for(&fixture.state, &mr)
        .await
        .unwrap();
    assert!(!gate.allowed, "a pending required review keeps the gate closed");

    fixture
        .state
        .branch_protection
        .delete_rule(fixture.repo, rule.id)
        .await
        .unwrap();
    let gate = crate::merge_requests::evaluate_merge_gate_for(&fixture.state, &mr)
        .await
        .unwrap();
    assert!(
        gate.allowed,
        "removing the required context is the branch-protection override"
    );
}

#[tokio::test]
async fn a_changed_merge_base_cancels_a_run_even_when_the_head_is_unchanged() {
    let fixture = fixture(10_000_000).await;
    let rules = PostgresAiReviewRuleRepository::new(fixture.pool.clone());
    let generation = rules.observe_title(fixture.repo, fixture.mr, true).await.unwrap().generation;
    let run = fixture.enqueue_with_base(generation, &fixture.head, "different-base").await;

    assert!(matches!(fixture.drain().await, AiReviewDrainOutcome::Refused { run_id, .. } if run_id == run));
    assert_eq!(fixture.run_state(run).await, AiReviewRunState::Cancelled);
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 0, "a run pinned to an old merge base makes no model calls");
}

#[tokio::test]
async fn a_policy_change_after_rule_enablement_blocks_the_run_before_any_model_call() {
    let fixture = fixture(10_000_000).await;
    sqlx::query("UPDATE ai_review_data_policy SET allowed_regions = ARRAY['eu-west'] WHERE org_id = $1")
        .bind(fixture.org_id.as_uuid())
        .execute(&fixture.pool)
        .await
        .unwrap();
    let rules = PostgresAiReviewRuleRepository::new(fixture.pool.clone());
    let generation = rules.observe_title(fixture.repo, fixture.mr, true).await.unwrap().generation;
    let run = fixture.enqueue(generation, &fixture.head).await;

    let outcome = fixture.drain().await;
    let reason = match outcome {
        AiReviewDrainOutcome::Refused { run_id, reason } => {
            assert_eq!(run_id, run);
            reason
        }
        other => format!("unexpected outcome: {other:?}"),
    };
    assert!(reason.contains("residency is not allowed"), "{reason}");
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 0, "a policy violation is rejected before HTTP");
}

#[tokio::test]
async fn a_budget_that_cannot_cover_the_run_makes_no_model_call_at_all() {
    let fixture = fixture(1).await;
    let rules = PostgresAiReviewRuleRepository::new(fixture.pool.clone());
    let generation = rules.observe_title(fixture.repo, fixture.mr, true).await.unwrap().generation;
    let run = fixture.enqueue(generation, &fixture.head).await;

    match fixture.drain().await {
        AiReviewDrainOutcome::Failed { reason, .. } => assert!(reason.contains("budget"), "{reason}"),
        other => panic!("expected a budget refusal, got {other:?}"),
    }
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 0, "the budget is checked before the first model call");
    assert_eq!(fixture.comments().await, 1, "the failed run publishes one explicit incomplete summary");
    let summary: String = sqlx::query_scalar(
        "SELECT body FROM ai_review_summary WHERE repo_id = $1 AND mr_id = $2 AND head_sha = $3 AND generation = $4 AND stale_at IS NULL",
    )
    .bind(fixture.repo.as_uuid())
    .bind(fixture.mr)
    .bind(&fixture.head)
    .bind(generation)
    .fetch_one(&fixture.pool)
    .await
    .unwrap();
    assert!(summary.contains("Review status: incomplete"), "{summary}");
    assert!(summary.contains("token budget"), "{summary}");
    assert_eq!(fixture.run_state(run).await, AiReviewRunState::Failed);
}

#[tokio::test]
async fn a_marker_removed_before_the_drain_cancels_without_a_model_call() {
    let fixture = fixture(10_000_000).await;
    let rules = PostgresAiReviewRuleRepository::new(fixture.pool.clone());
    let generation = rules.observe_title(fixture.repo, fixture.mr, true).await.unwrap().generation;
    let run = fixture.enqueue(generation, &fixture.head).await;
    fixture.state.merge_requests.update_fields(fixture.mr, Some("Plain title"), None).await.unwrap();

    assert!(matches!(fixture.drain().await, AiReviewDrainOutcome::Refused { .. }));
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 0);
    assert_eq!(fixture.comments().await, 0);
    assert_eq!(fixture.run_state(run).await, AiReviewRunState::Cancelled);
}

#[tokio::test]
async fn a_new_head_cancels_the_old_run_and_reviews_the_new_one() {
    let fixture = fixture(10_000_000).await;
    let rules = PostgresAiReviewRuleRepository::new(fixture.pool.clone());
    let generation = rules.observe_title(fixture.repo, fixture.mr, true).await.unwrap().generation;
    let old_run = fixture.enqueue(generation, &fixture.head).await;

    let tip = common::Oid::new(fixture.head.clone()).unwrap();
    let tree = fixture
        .state
        .git_backend
        .write_tree_with_files(fixture.repo, tip.clone(), &[git::FileOp::Write { path: "b.rs".to_owned(), mode: git::FileMode::Regular, content: b"more\n".to_vec() }])
        .await
        .unwrap();
    let next = fixture
        .state
        .git_backend
        .create_commit(fixture.repo, tree, std::slice::from_ref(&tip), git::Signature { name: "T".to_owned(), email: "t@example.invalid".to_owned() }, "advance")
        .await
        .unwrap();
    fixture.state.git_backend.update_ref(fixture.repo, "refs/heads/feature", tip, next.clone()).await.unwrap();
    let new_run = fixture.enqueue(generation, next.as_str()).await;

    assert!(matches!(fixture.drain().await, AiReviewDrainOutcome::Refused { .. }), "the stale head is not reviewed");
    assert_eq!(fixture.run_state(old_run).await, AiReviewRunState::Cancelled);
    match fixture.drain().await {
        AiReviewDrainOutcome::Published { run_id, .. } => assert_eq!(run_id, new_run),
        other => panic!("expected the new head's review, got {other:?}"),
    }
    assert_eq!(fixture.comments().await, 1);
}

#[tokio::test]
async fn a_run_left_running_by_a_crash_is_claimed_again() {
    let fixture = fixture(10_000_000).await;
    let rules = PostgresAiReviewRuleRepository::new(fixture.pool.clone());
    let generation = rules.observe_title(fixture.repo, fixture.mr, true).await.unwrap().generation;
    let run = fixture.enqueue(generation, &fixture.head).await;
    sqlx::query("UPDATE ai_review_run SET state = 'running', updated_at = now() - interval '1 hour' WHERE id = $1")
        .bind(run)
        .execute(&fixture.pool)
        .await
        .unwrap();

    assert!(matches!(fixture.drain().await, AiReviewDrainOutcome::Published { .. }), "a crashed running run is retried");
    assert_eq!(fixture.run_state(run).await, AiReviewRunState::Published);
}

#[tokio::test]
async fn review_tasks_share_one_pinned_context_pack_and_block_without_goals() {
    let f = fixture(100_000).await;
    bind_and_invalidate(&f.state, f.org_id, "pack-reader", metadata::Role::Developer, metadata::Effect::Allow).await;
    let agent = auth::pat::create_agent(&f.pool, "pack-reader", "pack-reader", None).await.unwrap();
    let caller = format!("Bearer {}", agent.token);
    let app = build_app(f.state.clone());
    let operations = f.state.spec.ensure_operations_change(f.repo).await.unwrap();
    let generation = PostgresAiReviewRuleRepository::new(f.pool.clone())
        .observe_title(f.repo, f.mr, true).await.unwrap().generation;
    let incomplete = f.enqueue(generation, &f.head).await;
    let image = seed_image(&f.state.model_catalog, f.org_id.as_uuid()).await;
    let profile = f.state.model_catalog.create(
        f.org_id.as_uuid(),
        metadata::CatalogKind::Profile,
        "review-context-fixture",
        &serde_json::json!({"display_name":"Review","purpose":"Review","ready":true,"capabilities":["reviewer"],"allowed_tools":["get_file_content"],"isolation":"standard","image":image,"service_account":"worker","cpu_limit":"1","memory_limit":"1Gi","deadline_seconds":600,"max_model_rounds":4,"max_tool_calls":8}),
        "test",
    ).await.unwrap();
    let bindings = PostgresAiReviewProcessTaskRepository::new(f.pool.clone());
    let start = |review_id, kind: metadata::AiReviewProcessTaskKind| {
        let (f, app, caller, bindings) = (&f, &app, &caller, &bindings);
        let trace = operations.id;
        let profile_id = profile.id;
        async move {
            let task_id = Uuid::new_v4();
            f.state.agent_tasks.create(
                task_id, f.repo, "Review", "stage details", metadata::AgentTaskPriority::Normal, "ai-review",
                Some(f.mr), Some(trace), &[kind.as_str().to_owned()],
            ).await.unwrap();
            metadata::AiReviewProcessTaskRepository::bind_task(bindings, &metadata::AiReviewProcessTask {
                review_run_id: review_id, stage: 0, stage_id: None, kind, position: 0, profile_id,
                agent_task_id: task_id, result_body: None,
            }).await.unwrap();
            let claimed = mcp_as(app, caller, "claim_task", serde_json::json!({
                "repo_id": f.repo.as_uuid(), "task_id": task_id,
            })).await;
            assert!(claimed["error"].is_null(), "review task claim failed: {claimed}");
            let run = mcp_as(app, caller, "create_agent_run", serde_json::json!({
                "repo_id": f.repo.as_uuid(), "harness": "review-test", "agent_task_id": task_id,
                "repository_change_id": trace,
            })).await;
            let run = &run["result"]["structuredContent"];
            let grant = format!("Bearer {}", run["grant_token"].as_str().expect("review grant"));
            (task_id, run["id"].clone(), grant)
        }
    };
    let create_pack = |id: serde_json::Value, grant: String| {
        let (app, f) = (&app, &f);
        async move {
            mcp_as(app, &grant, "create_context_pack", serde_json::json!({
                "repo_id": f.repo.as_uuid(), "run_id": id,
            })).await
        }
    };
    use metadata::AiReviewProcessTaskKind::{Reviewer, Supervisor};
    let (_, id, grant) = start(incomplete, Reviewer).await;
    let blocked = create_pack(id, grant).await;
    assert!(blocked.to_string().contains("review context blocked"), "{blocked}");
    let blocker: String = sqlx::query_scalar("SELECT context_blocker FROM ai_review_run WHERE id = $1")
        .bind(incomplete).fetch_one(&f.pool).await.unwrap();
    assert!(blocker.contains("no active requirement or recorded business goal"));

    sqlx::query("UPDATE merge_request SET description = $1 WHERE id = $2")
        .bind("## Business goals\n\nALLOW THE WORKFLOW\n")
        .bind(f.mr).execute(&f.pool).await.unwrap();
    let original_head = common::Oid::new(f.head.clone()).unwrap();
    let tasks = "tasks:\n  - id: review-context\n    type: test\n    command: [\"true\"]\n";
    let tree = f.state.git_backend.write_tree_with_files(f.repo, original_head.clone(), &[git::FileOp::Write {
        path: ".platform/tasks.yaml".into(), mode: git::FileMode::Regular, content: tasks.as_bytes().to_vec(),
    }]).await.unwrap();
    let head = f.state.git_backend.create_commit(f.repo, tree, std::slice::from_ref(&original_head),
        git::Signature { name: "T".into(), email: "t@example.invalid".into() }, "Set checks for the new head",
    ).await.unwrap();
    f.state.git_backend.update_ref(f.repo, "refs/heads/feature", original_head, head.clone()).await.unwrap();
    let review_id = PostgresAiReviewRuleRepository::new(f.pool.clone()).manual_rerun(metadata::ManualAiReviewRerun {
        id: Uuid::new_v4(), repo_id: f.repo, mr_id: f.mr, head_sha: head.as_str(), base_sha: &f.base,
        selected_tag: "AI Review", process_id: None, process_version: None, idempotency_key: "new-goals",
        trigger_mode: metadata::AiReviewTriggerMode::Title,
    }).await.unwrap().id;
    let (reviewer_task_id, reviewer_id, reviewer_grant) = start(review_id, Reviewer).await;
    let first = create_pack(reviewer_id.clone(), reviewer_grant.clone()).await;
    let manifest = &first["result"]["structuredContent"]["manifest"];
    assert_eq!(manifest["schema_version"], 3, "the review uses the standard compiled pack");
    let item = &manifest["items"][0];
    assert_eq!(item["key"], "review");
    assert_eq!(item["lane"], "deterministic");
    assert_eq!(item["source"]["version"], head.as_str());
    let payload = &manifest["authoritative"]["review"];
    let digest = {
        use sha2::{Digest, Sha256};
        Sha256::digest(metadata::canonical_json_bytes(payload))
            .iter().map(|byte| format!("{byte:02x}")).collect::<String>()
    };
    assert_eq!(item["digest"], digest);
    assert_eq!(manifest["left_out"], serde_json::json!([]));
    assert_eq!(manifest["authoritative"]["review"]["business_goals"], "ALLOW THE WORKFLOW", "{first}");
    assert_eq!(payload["source"]["source_sha"], head.as_str());
    assert_eq!(payload["source"]["base_sha"], f.base);
    let code = payload["files"].as_array().unwrap().iter().find(|file| file["path"] == "a.rs").unwrap();
    assert_eq!(code["code"]["content"], "work\n");

    let run_id = reviewer_id.as_str().unwrap();
    let token = reviewer_grant.strip_prefix("Bearer ").unwrap();
    let basic = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{token}")));
    let event_url = format!("/repos/{}/agent-runs/{run_id}/events", f.repo);
    let (audit_status, event) = post_json_as(&app, Some(&basic), &event_url, serde_json::json!({
        "event": "review_input_redacted",
        "data": { "round": 1, "redacted_values": 2, "raw": "must-not-enter-the-audit" },
    })).await;
    assert_eq!(
        (&payload["repository_checks"]["tasks"]["source_sha"], audit_status),
        (&serde_json::json!(head.as_str()), StatusCode::OK),
        "the repository checks must be from the head and the redaction must be recorded: {event}",
    );
    assert_eq!(payload["repository_checks"]["tasks"]["content"], tasks);
    assert_eq!(event["recorded"], true);
    let audit: serde_json::Value = sqlx::query_scalar(
        "SELECT payload FROM audit_event WHERE event_type = 'managed-review-model-call' AND payload->>'agent_run_id' = $1",
    ).bind(run_id).fetch_one(&f.pool).await.unwrap();
    assert_eq!(audit["redacted_values"], 2);
    assert_eq!(audit["run_id"], review_id.to_string());
    assert_eq!(audit["round"], 1);
    assert!(audit.get("raw").is_none());

    // Later stages retain the snapshot even when the MR description changes.
    sqlx::query("UPDATE merge_request SET description = 'edited after snapshot' WHERE id = $1")
        .bind(f.mr).execute(&f.pool).await.unwrap();
    let (_, supervisor_id, supervisor_grant) = start(review_id, Supervisor).await;
    let second = create_pack(supervisor_id, supervisor_grant).await;
    let first = &first["result"]["structuredContent"];
    let second = &second["result"]["structuredContent"];
    assert_eq!(second["manifest"], first["manifest"]);
    assert_eq!(second["manifest_hash"], first["manifest_hash"]);
    assert_ne!(second["id"], first["id"], "each AgentRun has its own Context Pack record");
    let repeated = create_pack(reviewer_id.clone(), reviewer_grant.clone()).await;
    assert_eq!(repeated["result"]["structuredContent"]["id"], first["id"]);

    let read = mcp_as(&app, &reviewer_grant, "get_file_content", serde_json::json!({
        "repo_id": f.repo.as_uuid(), "ref": head.as_str(), "path": "a.rs",
    })).await;
    assert_eq!(read["result"]["structuredContent"]["content"], "work\n");

    let result = mcp_as(&app, &reviewer_grant, "publish_reviewer_result", serde_json::json!({
        "repo_id": f.repo.as_uuid(), "agent_run_id": reviewer_id, "body": FINDINGS,
    })).await;
    assert!(result["error"].is_null(), "publishing reviewer result failed: {result}");
    assert_eq!(f.state.agent_tasks.get(reviewer_task_id).await.unwrap().status, metadata::AgentTaskStatus::Done);
    let repeated = mcp_as(&app, &reviewer_grant, "publish_reviewer_result", serde_json::json!({
        "repo_id": f.repo.as_uuid(), "agent_run_id": reviewer_id, "body": FINDINGS,
    })).await;
    assert!(repeated["error"].is_null(), "repeated publication failed: {repeated}");
}

async fn add_process_profile(pool: &sqlx::PgPool, org_id: common::OrgId, slug: &str) -> Uuid {
    let profile = sqlx::query_scalar::<_, Uuid>(
        "INSERT INTO catalog_entity (org_id, kind, slug, current_version, created_by) \
         VALUES ($1, 'profile', $2, 1, 'test') RETURNING id",
    )
    .bind(org_id.as_uuid())
    .bind(slug)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO catalog_entity_version (entity_id, version, body, changed_by) \
         VALUES ($1, 1, '{\"ready\":true}'::jsonb, 'test')",
    )
    .bind(profile)
    .execute(pool)
    .await
    .unwrap();
    profile
}

// The stage identity and expected result are deliberately explicit at each call site.
#[allow(clippy::too_many_arguments)]
async fn publish_process_stage(
    f: &Fixture,
    app: &axum::Router,
    caller: &str,
    run_id: Uuid,
    stage: i16,
    kind: metadata::AiReviewProcessTaskKind,
    expected_count: usize,
    body: &str,
) {
    let process_tasks = PostgresAiReviewProcessTaskRepository::new(f.pool.clone());
    let tasks = process_tasks.list_stage(run_id, stage).await.unwrap();
    let tasks: Vec<_> = tasks.into_iter().filter(|task| task.kind == kind).collect();
    assert_eq!(tasks.len(), expected_count, "stage {stage} {kind:?} task count");
    let trace = f.state.spec.ensure_operations_change(f.repo).await.unwrap();
    for process_task in tasks {
        let task = f.state.agent_tasks.get(process_task.agent_task_id).await.unwrap();
        let profile_slug: String = sqlx::query_scalar("SELECT slug FROM catalog_entity WHERE id = $1")
            .bind(process_task.profile_id)
            .fetch_one(&f.pool)
            .await
            .unwrap();
        assert!(
            task.skill_tags.contains(&format!("product-process-profile:{profile_slug}@1")),
            "the process task must pin the controller's profile identity and version: {:?}",
            task.skill_tags
        );
        let claimed = mcp_as(app, caller, "claim_task", serde_json::json!({
            "repo_id": f.repo.as_uuid(), "task_id": process_task.agent_task_id,
        })).await;
        assert!(claimed["error"].is_null(), "review task claim failed: {claimed}");
        let run = mcp_as(app, caller, "create_agent_run", serde_json::json!({
            "repo_id": f.repo.as_uuid(), "harness": "review-test",
            "agent_task_id": process_task.agent_task_id, "repository_change_id": trace.id,
        })).await;
        let run = &run["result"]["structuredContent"];
        let run_id = run["id"].as_str().expect("review AgentRun id");
        let grant = format!("Bearer {}", run["grant_token"].as_str().expect("review grant"));
        let pack = mcp_as(app, &grant, "create_context_pack", serde_json::json!({
            "repo_id": f.repo.as_uuid(), "run_id": run_id,
        })).await;
        assert!(pack["error"].is_null(), "review Context Pack failed: {pack}");
        let result = mcp_as(app, &grant, "publish_reviewer_result", serde_json::json!({
            "repo_id": f.repo.as_uuid(), "agent_run_id": run_id, "body": body,
        })).await;
        assert!(result["error"].is_null(), "review result publication failed: {result}");
        let started = mcp_as(app, &grant, "transition_agent_run", serde_json::json!({
            "repo_id": f.repo.as_uuid(), "run_id": run_id, "status": "running",
        })).await;
        assert!(started["error"].is_null(), "review Agent Run failed to start: {started}");
        let completed = mcp_as(app, &grant, "transition_agent_run", serde_json::json!({
            "repo_id": f.repo.as_uuid(), "run_id": run_id, "status": "completed",
            "input_tokens": 12, "output_tokens": 7, "reported_cost_micros": 15, "usage_source": "review-test",
        })).await;
        assert!(completed["error"].is_null(), "review Agent Run failed to finish: {completed}");
        assert_eq!(
            f.state.agent_tasks.get(process_task.agent_task_id).await.unwrap().status,
            metadata::AgentTaskStatus::Done,
        );
    }
}

async fn prepare_managed_review(f: &Fixture, tag: &str) -> (axum::Router, String, common::Oid) {
    bind_and_invalidate(&f.state, f.org_id, "process-reviewer", metadata::Role::Developer, metadata::Effect::Allow).await;
    let agent = auth::pat::create_agent(&f.pool, "process-reviewer", "process-reviewer", None).await.unwrap();
    let caller = format!("Bearer {}", agent.token);
    let app = build_app(f.state.clone());
    let business_description = "## Business goals\n\nValidate managed review stages.\n";
    f.state.merge_requests.update_fields_with_tags(
        f.mr, Some("Validate managed review"), Some(business_description), Some(&[tag.to_owned()]),
    ).await.unwrap();
    let original_head = common::Oid::new(f.head.clone()).unwrap();
    let tasks_yaml = "tasks:\n  - id: review-context\n    type: test\n    command: [\"true\"]\n";
    let tree = f.state.git_backend.write_tree_with_files(f.repo, original_head.clone(), &[git::FileOp::Write {
        path: ".platform/tasks.yaml".into(), mode: git::FileMode::Regular, content: tasks_yaml.as_bytes().to_vec(),
    }]).await.unwrap();
    let head = f.state.git_backend.create_commit(f.repo, tree, std::slice::from_ref(&original_head),
        git::Signature { name: "T".into(), email: "t@example.invalid".into() }, "Add review checks",
    ).await.unwrap();
    f.state.git_backend.update_ref(f.repo, "refs/heads/feature", original_head, head.clone()).await.unwrap();

    (app, caller, head)
}

#[tokio::test]
async fn managed_review_waits_for_pinned_preflight_and_selects_specialist() {
    use metadata::ai_review::{AiReviewBlock, AiReviewBranchCase, AiReviewCondition, AiReviewPreflight};

    let mut f = fixture(100_000).await;
    let tag = "AI preflight";
    let (_app, _caller, head) = prepare_managed_review(&f, tag).await;
    let image = "registry/rust:1";
    f.state.validation_image_allowlist = vec![image.into()];
    let gateway = crate::background_tasks::plain_agent_gateway(&f.state);
    let specialist = add_process_profile(&f.pool, f.org_id, "manifest-specialist").await;
    let fallback = add_process_profile(&f.pool, f.org_id, "fallback-reviewer").await;
    let supervisor = add_process_profile(&f.pool, f.org_id, "preflight-supervisor").await;
    let stage = |profile| AiReviewBlock::Stage {
        id: Uuid::new_v4(),
        reviewers: metadata::AiReviewProcessStage {
            profiles: vec![profile],
            mode: AiReviewSequenceMode::Parallel,
        },
        supervisor_profile_id: supervisor,
    };
    let rules = PostgresAiReviewRuleRepository::new(f.pool.clone());
    let process = rules.save_process(metadata::AiReviewProcessConfig {
        preflight: Some(AiReviewPreflight { image: image.into(), tasks: vec!["review-context".into()] }),
        org_id: None,
        repo_id: Some(f.repo),
        tag: tag.into(),
        stages: vec![],
        tree: Some(AiReviewBlock::Branch {
            cases: vec![AiReviewBranchCase {
                condition: AiReviewCondition::ChangedPath { prefix: ".platform/tasks.yaml".into() },
                block: stage(specialist),
            }],
            default: Box::new(stage(fallback)),
        }),
        supervisor_profile_id: supervisor,
        updated_by: "test".into(),
    }).await.unwrap();
    sqlx::query("UPDATE ai_review_rule SET trigger_mode = 'tags' WHERE repo_id = $1")
        .bind(f.repo.as_uuid()).execute(&f.pool).await.unwrap();
    let generation = rules.observe_selection(metadata::AiReviewSelection {
        repo_id: f.repo, mr_id: f.mr, trigger_mode: metadata::AiReviewTriggerMode::Tags,
        selected_tag: Some(tag), process_id: Some(process.id), process_version: Some(process.version),
        active: true,
    }).await.unwrap().generation;
    let run = rules.enqueue_run(metadata::NewAiReviewRun {
        id: Uuid::new_v4(), repo_id: f.repo, mr_id: f.mr, head_sha: head.as_str(), base_sha: &f.base,
        selected_tag: tag, process_id: Some(process.id), process_version: Some(process.version),
        generation,
    }).await.unwrap().unwrap();

    let tasks = PostgresAiReviewProcessTaskRepository::new(f.pool.clone());
    for _ in 0..2 {
        assert!(matches!(f.drain_with_validation(Some(&gateway)).await, AiReviewDrainOutcome::Nothing));
        assert!(tasks.list_stage(run.id, 0).await.unwrap().is_empty());
    }
    let records: Vec<(Uuid, String, serde_json::Value)> = sqlx::query_as(
        "SELECT id, implementation_sha, manifest FROM validation_execution WHERE repo_id = $1",
    ).bind(f.repo.as_uuid()).fetch_all(&f.pool).await.unwrap();
    assert_eq!(records.len(), 1);
    let (execution_id, sha, manifest) = &records[0];
    assert_eq!(sha, head.as_str());
    assert_eq!(manifest["commands"].as_array().unwrap().len(), 1);
    assert_eq!(manifest["commands"][0]["id"], "review-context");
    let executions = metadata::PostgresValidationExecutionRepository::new(f.pool.clone());
    let lease = executions.claim(*execution_id, 60).await.unwrap().unwrap();
    assert!(executions.finish(*execution_id, lease.lease_token, "succeeded", "").await.unwrap());

    assert!(matches!(f.drain_with_validation(Some(&gateway)).await, AiReviewDrainOutcome::Nothing));
    let stage = tasks.list_stage(run.id, 0).await.unwrap();
    assert_eq!(stage.len(), 1);
    assert_eq!(stage[0].profile_id, specialist);
    let coverage: serde_json::Value = sqlx::query_scalar("SELECT mr_snapshot->'coverage' FROM ai_review_run WHERE id = $1")
        .bind(run.id).fetch_one(&f.pool).await.unwrap();
    assert_eq!(coverage["head_sha"], head.as_str());
    assert_eq!(coverage["preflight"][0]["execution_id"], execution_id.to_string());
    assert_eq!(coverage["preflight"][0]["status"], "succeeded");
}

#[tokio::test]
async fn a_legacy_managed_process_drains_in_order_through_its_supervisors() {
    let f = fixture(100_000).await;
    let tag = "AI Review";
    let (app, caller, head) = prepare_managed_review(&f, tag).await;

    let profiles = ["dba", "architect", "support", "cybersec", "supervisor"];
    let mut profile_ids = Vec::with_capacity(profiles.len());
    for name in profiles {
        profile_ids.push(add_process_profile(&f.pool, f.org_id, &format!("{name}-{}", Uuid::new_v4().simple())).await);
    }
    let rules = PostgresAiReviewRuleRepository::new(f.pool.clone());
    let process = rules.save_process(metadata::AiReviewProcessConfig {
        preflight: None,
        org_id: None,
        repo_id: Some(f.repo),
        tag: tag.to_owned(),
        stages: vec![
            metadata::AiReviewProcessStage { profiles: profile_ids[..2].to_vec(), mode: AiReviewSequenceMode::Parallel },
            metadata::AiReviewProcessStage { profiles: profile_ids[2..4].to_vec(), mode: AiReviewSequenceMode::Parallel },
        ],
        tree: None,
        supervisor_profile_id: profile_ids[4],
        updated_by: "test".to_owned(),
    }).await.unwrap();
    sqlx::query("UPDATE ai_review_rule SET trigger_mode = 'tags' WHERE repo_id = $1")
        .bind(f.repo.as_uuid()).execute(&f.pool).await.unwrap();
    let generation = rules.observe_selection(metadata::AiReviewSelection {
        repo_id: f.repo,
        mr_id: f.mr,
        trigger_mode: metadata::AiReviewTriggerMode::Tags,
        selected_tag: Some(tag),
        process_id: Some(process.id),
        process_version: Some(process.version),
        active: true,
    }).await.unwrap().generation;
    let run_id = rules.enqueue_run(metadata::NewAiReviewRun {
        id: Uuid::new_v4(), repo_id: f.repo, mr_id: f.mr, head_sha: head.as_str(), base_sha: &f.base,
        selected_tag: tag, process_id: Some(process.id), process_version: Some(process.version), generation,
    }).await.unwrap().unwrap().id;

    assert!(matches!(f.drain().await, AiReviewDrainOutcome::Nothing));
    let process_tasks = PostgresAiReviewProcessTaskRepository::new(f.pool.clone());
    let stage = process_tasks.list_stage(run_id, 0).await.unwrap();
    assert_eq!(stage.len(), 2);
    for binding in stage {
        sqlx::query("UPDATE agent_task SET skill_tags = ARRAY['reviewer', $2] WHERE id = $1")
            .bind(binding.agent_task_id)
            .bind(format!("product-process-profile:{}@1", binding.profile_id))
            .execute(&f.pool)
            .await
            .unwrap();
    }
    sqlx::raw_sql(include_str!("../../../../db/changelogs/0265-ai-review-controller-profile-pin.sql"))
        .execute(&f.pool)
        .await
        .unwrap();
    publish_process_stage(&f, &app, &caller, run_id, 0, metadata::AiReviewProcessTaskKind::Reviewer, 2, FINDINGS).await;
    assert!(matches!(f.drain().await, AiReviewDrainOutcome::Nothing));
    publish_process_stage(&f, &app, &caller, run_id, 0, metadata::AiReviewProcessTaskKind::Supervisor, 1, FINDINGS).await;
    assert!(matches!(f.drain().await, AiReviewDrainOutcome::Nothing));
    assert_eq!(rules.get_run(run_id).await.unwrap().unwrap().current_stage, 1);
    assert!(matches!(f.drain().await, AiReviewDrainOutcome::Nothing));

    let task_store = PostgresAiReviewProcessTaskRepository::new(f.pool.clone());
    let first_stage = task_store.list_stage(run_id, 0).await.unwrap();
    let second_stage = task_store.list_stage(run_id, 1).await.unwrap();
    sqlx::query("UPDATE ai_review_run SET created_at = now() - interval '11 minutes' WHERE id = $1")
        .bind(run_id).execute(&f.pool).await.unwrap();
    assert!(matches!(f.drain().await, AiReviewDrainOutcome::Failed { run_id: failed, .. } if failed == run_id));
    let reader = authenticated_as(&f.pool, "process-reviewer").await;
    let retry_path = format!("/repos/{}/merge-requests/{}/ai-review-stage-retries", f.repo, f.mr);
    for _ in 0..2 {
        let response = app.clone().oneshot(Request::builder().method("POST").uri(&retry_path)
            .header("authorization", &reader).header("content-type", "application/json")
            .header("idempotency-key", "retry-one-stage")
            .body(axum::body::Body::from(serde_json::json!({
                "run_id": run_id, "stage_id": process.tree.stage_ids()[1],
            }).to_string())).unwrap()).await.unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 1024).await.unwrap();
        assert_eq!(status, StatusCode::NO_CONTENT, "{}", String::from_utf8_lossy(&body));
    }
    let retries: i64 = sqlx::query_scalar("SELECT count(*) FROM ai_review_stage_retry WHERE run_id = $1")
        .bind(run_id).fetch_one(&f.pool).await.unwrap();
    assert_eq!(retries, 1);
    assert!(matches!(f.drain().await, AiReviewDrainOutcome::Nothing));
    let preserved = task_store.list_stage(run_id, 0).await.unwrap();
    for (before, after) in first_stage.iter().zip(&preserved) {
        assert_eq!(before.agent_task_id, after.agent_task_id);
        assert_eq!(before.result_body, after.result_body);
    }
    let retried = task_store.list_stage(run_id, 1).await.unwrap();
    assert_eq!(retried.iter().map(|task| task.agent_task_id).collect::<Vec<_>>(),
               second_stage.iter().map(|task| task.agent_task_id).collect::<Vec<_>>());
    publish_process_stage(&f, &app, &caller, run_id, 1, metadata::AiReviewProcessTaskKind::Reviewer, 2, FINDINGS).await;
    assert!(matches!(f.drain().await, AiReviewDrainOutcome::Nothing));
    publish_process_stage(&f, &app, &caller, run_id, 1, metadata::AiReviewProcessTaskKind::Supervisor, 1, FINDINGS).await;
    assert!(matches!(f.drain().await, AiReviewDrainOutcome::Published { run_id: published, .. } if published == run_id));
    assert_eq!(f.run_state(run_id).await, AiReviewRunState::Published);
    assert_eq!(f.comments().await, 1);
    assert_eq!(f.calls.load(Ordering::SeqCst), 0, "tag-triggered review uses managed process tasks, not direct gateway calls");

    let child: Uuid = sqlx::query_scalar(
        "SELECT run.id FROM agent_run run
         JOIN ai_review_process_task task ON task.agent_task_id = run.agent_task_id
         WHERE task.review_run_id = $1 AND task.stage = 1 AND task.kind = 'supervisor'",
    ).bind(run_id).fetch_one(&f.pool).await.unwrap();
    let (status, graph) = get_json_as(
        &app, Some(&reader), &format!("/repos/{}/merge-requests/{}/ai-review-runs", f.repo, f.mr),
    ).await;
    assert_eq!(status, StatusCode::OK, "{graph}");
    assert_eq!(graph["run_id"], run_id.to_string());
    assert_eq!(graph["tree"]["type"], "sequence");
    assert_eq!(graph["blocks"][0]["status"], "done");
    assert_eq!(graph["attempts"].as_array().unwrap().len(), 6);
    let attempt = graph["attempts"].as_array().unwrap().iter()
        .find(|attempt| attempt["run_id"] == child.to_string()).expect("supervisor journal run");
    assert_eq!(attempt["run_status"], "completed");
    assert_eq!(attempt["profile_id"], profile_ids[4].to_string());
    assert!(attempt["started_at"].is_string());
    assert!(attempt["finished_at"].is_string());
    assert_eq!(attempt["cost_micros"], 15);
}

#[tokio::test]
async fn managed_tree_uses_saved_conditions_waits_for_parallel_and_cancels_active_children() {
    use metadata::{AiReviewBlock, AiReviewBranchCase, AiReviewCondition, AiReviewProcessTaskKind};

    let f = fixture(100_000).await;
    let tag = "AI Review";
    let (app, caller, head) = prepare_managed_review(&f, tag).await;
    sqlx::query("UPDATE merge_request SET change_intent = 'bugfix' WHERE id = $1")
        .bind(f.mr)
        .execute(&f.pool)
        .await
        .unwrap();
    let reviewer = add_process_profile(&f.pool, f.org_id, "tree-reviewer").await;
    let supervisor = add_process_profile(&f.pool, f.org_id, "tree-supervisor").await;
    let first = Uuid::new_v4();
    let terminal = Uuid::new_v4();
    let stage = |id| AiReviewBlock::Stage {
        id,
        reviewers: metadata::AiReviewProcessStage {
            profiles: vec![reviewer],
            mode: AiReviewSequenceMode::Sequential,
        },
        supervisor_profile_id: supervisor,
    };
    let task_type = || AiReviewCondition::TaskType { value: "bugfix".into() };
    let outcome = || AiReviewCondition::StageOutcome { stage_id: first, is: "completed".into() };
    let tree = AiReviewBlock::Sequence {
        blocks: vec![
            AiReviewBlock::Parallel {
                blocks: vec![
                    stage(first),
                    AiReviewBlock::Branch {
                        cases: vec![
                            AiReviewBranchCase { condition: task_type(), block: stage(Uuid::new_v4()) },
                            AiReviewBranchCase { condition: task_type(), block: stage(Uuid::new_v4()) },
                        ],
                        default: Box::new(stage(Uuid::new_v4())),
                    },
                ],
            },
            AiReviewBlock::Branch {
                cases: vec![
                    AiReviewBranchCase { condition: outcome(), block: stage(terminal) },
                    AiReviewBranchCase { condition: outcome(), block: stage(Uuid::new_v4()) },
                ],
                default: Box::new(stage(Uuid::new_v4())),
            },
        ],
    };
    let rules = PostgresAiReviewRuleRepository::new(f.pool.clone());
    let process = rules.save_process(metadata::AiReviewProcessConfig {
        preflight: None,
        org_id: None, repo_id: Some(f.repo), tag: tag.into(), stages: vec![],
        tree: Some(tree), supervisor_profile_id: supervisor, updated_by: "test".into(),
    }).await.unwrap();
    sqlx::query("UPDATE ai_review_rule SET trigger_mode = 'tags' WHERE repo_id = $1")
        .bind(f.repo.as_uuid()).execute(&f.pool).await.unwrap();
    let generation = rules.observe_selection(metadata::AiReviewSelection {
        repo_id: f.repo, mr_id: f.mr, trigger_mode: metadata::AiReviewTriggerMode::Tags,
        selected_tag: Some(tag), process_id: Some(process.id),
        process_version: Some(process.version), active: true,
    }).await.unwrap().generation;
    let run = rules.enqueue_run(metadata::NewAiReviewRun {
        id: Uuid::new_v4(), repo_id: f.repo, mr_id: f.mr, head_sha: head.as_str(),
        base_sha: &f.base, selected_tag: tag, process_id: Some(process.id),
        process_version: Some(process.version), generation,
    }).await.unwrap().unwrap();

    sqlx::query("UPDATE merge_request SET change_intent = 'feature' WHERE id = $1")
        .bind(f.mr).execute(&f.pool).await.unwrap();
    let process_tasks = PostgresAiReviewProcessTaskRepository::new(f.pool.clone());
    assert!(matches!(f.drain().await, AiReviewDrainOutcome::Nothing));
    assert_eq!(process_tasks.list_stage(run.id, 0).await.unwrap().len(), 1);
    assert_eq!(process_tasks.list_stage(run.id, 1).await.unwrap().len(), 1);
    assert!(process_tasks.list_stage(run.id, 4).await.unwrap().is_empty());
    assert!(matches!(f.drain().await, AiReviewDrainOutcome::Nothing));
    let choices: Vec<(Vec<i32>, String, Option<i32>)> = sqlx::query_as(
        "SELECT block_path, status, selected_case FROM ai_review_block_task
         WHERE run_id = $1 AND block_path IN (ARRAY[0,1], ARRAY[0,1,1], ARRAY[0,1,2])
         ORDER BY block_path",
    ).bind(run.id).fetch_all(&f.pool).await.unwrap();
    assert_eq!(choices, vec![
        (vec![0, 1], "running".into(), Some(0)),
        (vec![0, 1, 1], "skipped".into(), None),
        (vec![0, 1, 2], "skipped".into(), None),
    ]);

    publish_process_stage(&f, &app, &caller, run.id, 0, AiReviewProcessTaskKind::Reviewer, 1, FINDINGS).await;
    f.drain().await;
    publish_process_stage(&f, &app, &caller, run.id, 0, AiReviewProcessTaskKind::Supervisor, 1, FINDINGS).await;
    f.drain().await;
    assert!(process_tasks.list_stage(run.id, 4).await.unwrap().is_empty());
    publish_process_stage(&f, &app, &caller, run.id, 1, AiReviewProcessTaskKind::Reviewer, 1, FINDINGS).await;
    f.drain().await;
    publish_process_stage(&f, &app, &caller, run.id, 1, AiReviewProcessTaskKind::Supervisor, 1, FINDINGS).await;
    f.drain().await;
    f.drain().await;
    let tasks = process_tasks.list_stage(run.id, 4).await.unwrap();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].stage_id, Some(terminal));
    assert!(process_tasks.list_stage(run.id, 5).await.unwrap().is_empty());
    let task_id = tasks[0].agent_task_id;
    let trace = f.state.spec.ensure_operations_change(f.repo).await.unwrap();
    let created = mcp_as(&app, &caller, "create_agent_run", serde_json::json!({
        "repo_id": f.repo.as_uuid(), "harness": "review-test",
        "agent_task_id": task_id, "repository_change_id": trace.id,
    })).await;
    let child: Uuid = serde_json::from_value(created["result"]["structuredContent"]["id"].clone())
        .unwrap_or_else(|error| panic!("{error}: {created}"));

    let next_base = head.as_str();
    assert_eq!(rules.cancel_runs_except_identity(
        f.repo, f.mr, head.as_str(), next_base, generation, tag,
    ).await.unwrap(), 1);
    assert_eq!(f.run_state(run.id).await, AiReviewRunState::Cancelled);
    assert_eq!(f.state.agent_tasks.get(task_id).await.unwrap().status, metadata::AgentTaskStatus::Cancelled);
    assert_eq!(f.state.agent_runs.get(child).await.unwrap().status, metadata::AgentRunStatus::Cancelled);
    assert_eq!(f.comments().await, 0);
}

#[tokio::test]
async fn historical_dry_run_replays_managed_snapshot_without_mr_side_effects() {
    use metadata::{AiReviewProcessStage, AiReviewProcessTaskKind, AiReviewSelection, AiReviewTriggerMode};

    let f = fixture(100_000).await;
    let tag = "AI Review";
    let (app, caller, head) = prepare_managed_review(&f, tag).await;
    let api_caller = authenticated_as(&f.pool, "process-reviewer").await;
    let reviewer = add_process_profile(&f.pool, f.org_id, "historical-reviewer").await;
    let supervisor = add_process_profile(&f.pool, f.org_id, "historical-supervisor").await;
    let rules = PostgresAiReviewRuleRepository::new(f.pool.clone());
    let process_config = |profiles| metadata::AiReviewProcessConfig {
        preflight: None,
        org_id: None, repo_id: Some(f.repo), tag: tag.into(),
        stages: vec![AiReviewProcessStage { profiles, mode: AiReviewSequenceMode::Sequential }],
        tree: None, supervisor_profile_id: supervisor, updated_by: "test".into(),
    };
    let original = rules.save_process(process_config(vec![reviewer])).await.unwrap();
    let generation = rules.observe_selection(AiReviewSelection {
        repo_id: f.repo, mr_id: f.mr, trigger_mode: AiReviewTriggerMode::Tags, selected_tag: Some(tag),
        process_id: Some(original.id), process_version: Some(original.version), active: true,
    }).await.unwrap().generation;
    let source = rules.enqueue_run(metadata::NewAiReviewRun {
        id: Uuid::new_v4(), repo_id: f.repo, mr_id: f.mr, head_sha: head.as_str(),
        base_sha: &f.base, selected_tag: tag, process_id: Some(original.id),
        process_version: Some(original.version), generation,
    }).await.unwrap().unwrap();
    // The historical review row is the input to this test; the replay itself runs through the worker.
    assert!(rules.set_run_state(source.id, Some(AiReviewRunState::Queued), AiReviewRunState::Published).await.unwrap());

    let newer_reviewer = add_process_profile(&f.pool, f.org_id, "replacement-reviewer").await;
    let newer = rules.save_process(process_config(vec![newer_reviewer])).await.unwrap();
    assert_ne!(newer.version, original.version);
    let old_base = common::Oid::new(f.base.clone()).unwrap();
    let tree = f.state.git_backend.write_tree_with_files(f.repo, head.clone(), &[git::FileOp::Delete {
        path: "a.rs".into(),
    }]).await.unwrap();
    let live_head = f.state.git_backend.create_commit(
        f.repo, tree, std::slice::from_ref(&head),
        git::Signature { name: "T".into(), email: "t@example.invalid".into() }, "Remove the reviewed file",
    ).await.unwrap();
    f.state.git_backend.update_ref(f.repo, "refs/heads/main", old_base.clone(), head.clone()).await.unwrap();
    f.state.git_backend.update_ref(f.repo, "refs/heads/feature", head.clone(), live_head.clone()).await.unwrap();
    f.state.merge_requests.update_fields_with_tags(f.mr, Some("Changed MR"), Some("No business goals here"), Some(&[])).await.unwrap();
    f.state.merge_requests.close(f.mr).await.unwrap();
    sqlx::query("UPDATE ai_review_rule SET enabled = false WHERE repo_id = $1")
        .bind(f.repo.as_uuid()).execute(&f.pool).await.unwrap();

    let path = format!("/repos/{}/merge-requests/{}/ai-review-dry-runs", f.repo, f.mr);
    let post = || Request::builder().method("POST").uri(&path).header("authorization", &api_caller)
        .header("content-type", "application/json").header("idempotency-key", "historical-replay")
        .body(axum::body::Body::from(serde_json::json!({ "source_run_id": source.id }).to_string())).unwrap();
    let response = app.clone().oneshot(post()).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let queued: serde_json::Value = serde_json::from_slice(&axum::body::to_bytes(response.into_body(), 1024 * 1024).await.unwrap()).unwrap();
    let run_id: Uuid = serde_json::from_value(queued["run_id"].clone()).unwrap();
    assert_eq!(queued["head_sha"], head.as_str());
    assert_eq!(queued["base_sha"], f.base);
    assert_eq!(queued["process_version"], original.version);
    assert_eq!(app.clone().oneshot(post()).await.unwrap().status(), StatusCode::OK);

    let tasks = PostgresAiReviewProcessTaskRepository::new(f.pool.clone());
    assert!(matches!(f.drain().await, AiReviewDrainOutcome::Nothing));
    let stage = tasks.list_stage(run_id, 0).await.unwrap();
    assert_eq!(stage.len(), 1);
    assert_eq!(stage[0].profile_id, reviewer);
    publish_process_stage(&f, &app, &caller, run_id, 0, AiReviewProcessTaskKind::Reviewer, 1, FINDINGS).await;
    assert!(matches!(f.drain().await, AiReviewDrainOutcome::Nothing));
    publish_process_stage(&f, &app, &caller, run_id, 0, AiReviewProcessTaskKind::Supervisor, 1, FINDINGS).await;
    assert!(matches!(f.drain().await, AiReviewDrainOutcome::DryRunComplete { run_id: completed } if completed == run_id));
    assert!(matches!(f.drain().await, AiReviewDrainOutcome::Nothing));

    let (status, result) = get_json_as(&app, Some(&api_caller), &format!("/repos/{}/ai-review-dry-runs/{run_id}", f.repo)).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["state"], "dry_run_completed");
    assert_eq!(result["audit"]["source_run_id"], source.id.to_string());
    assert_eq!(result["audit"]["requested_by"], "process-reviewer");
    assert_eq!(result["selected_blocks"][0]["status"], "done");
    assert_eq!(result["findings"][0]["file"], "a.rs");
    assert_eq!(result["findings"][0]["line"], 1);
    assert_eq!(result["usage"], serde_json::json!({
        "agent_runs": 2, "runs_with_cost": 2, "input_tokens": 24, "output_tokens": 14, "cost_micros": 30,
    }));
    assert!(f.state.commit_comments.list_comments_for_mr(f.mr).await.unwrap().is_empty());
    assert!(f.state.check_runs.list_check_runs(f.repo, &head).await.unwrap().is_empty());
    assert!(f.state.check_runs.list_check_runs(f.repo, &live_head).await.unwrap().is_empty());
    let follow_ups: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ai_review_follow_up WHERE mr_id = $1")
        .bind(f.mr).fetch_one(&f.pool).await.unwrap();
    assert_eq!(follow_ups, 0);
    assert_eq!(f.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn organization_review_language_is_pinned_and_preserves_finding_identity() {
    let f = fixture(100_000).await;
    bind_and_invalidate(&f.state, f.org_id, "language-owner", metadata::Role::Owner, metadata::Effect::Allow).await;
    let owner = authenticated_as(&f.pool, "language-owner").await;
    let app = build_app(f.state.clone());
    let rules = PostgresAiReviewRuleRepository::new(f.pool.clone());
    let first = rules.observe_title(f.repo, f.mr, true).await.unwrap().generation;
    f.enqueue(first, &f.head).await;
    let path = format!("/orgs/{}/ai-review-language", f.org_id.as_uuid());
    let (status, settings) = get_json_as(&app, Some(&owner), &path).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(settings["language"], "en");
    let (status, saved) = put_json_as(&app, Some(&owner), &path, serde_json::json!({ "language": "ru" })).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(saved["language"], "ru");
    assert!(matches!(f.drain().await, AiReviewDrainOutcome::Published { .. }));
    let summary: String = sqlx::query_scalar("SELECT body FROM ai_review_summary WHERE mr_id = $1 AND stale_at IS NULL")
        .bind(f.mr).fetch_one(&f.pool).await.unwrap();
    assert!(summary.contains("A real problem"));
    assert!(summary.contains("a.rs:1"));
    let first_tasks: Vec<Uuid> = sqlx::query_scalar("SELECT task_id FROM ai_review_follow_up WHERE mr_id = $1")
        .bind(f.mr).fetch_all(&f.pool).await.unwrap();
    assert_eq!(first_tasks.len(), 1);

    rules.observe_title(f.repo, f.mr, false).await.unwrap();
    let next = rules.observe_title(f.repo, f.mr, true).await.unwrap().generation;
    f.enqueue(next, &f.head).await;
    assert!(matches!(f.drain().await, AiReviewDrainOutcome::Published { .. }));
    let localized: String = sqlx::query_scalar("SELECT body FROM ai_review_summary WHERE mr_id = $1 AND stale_at IS NULL")
        .bind(f.mr).fetch_one(&f.pool).await.unwrap();
    assert!(localized.contains("AI-ревью — поколение"));
    assert!(localized.contains("Ошибка в коде"));
    assert!(localized.contains("Нарушается инвариант"));
    assert!(localized.contains("a.rs:1"));
    let next_tasks: Vec<Uuid> = sqlx::query_scalar("SELECT task_id FROM ai_review_follow_up WHERE mr_id = $1")
        .bind(f.mr).fetch_all(&f.pool).await.unwrap();
    assert_eq!(next_tasks, first_tasks);
}
