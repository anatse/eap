//! `managed-mr-ai-review` task 5.5: end-to-end acceptance of the managed process drain.

use super::compile_context_tests::mcp_as;
use super::*;
use crate::ai_review_worker::{AiReviewDrainOutcome, AiReviewWorkerDeps, drain_one};
use metadata::{
    AiReviewProcessTaskRepository, AiReviewRuleRepository, AiReviewRunState, AiReviewSequenceMode,
    PostgresAiReviewFollowUpRepository, PostgresAiReviewProcessTaskRepository,
    PostgresAiReviewRuleRepository, PostgresAiReviewSummaryRepository,
};

const FINDINGS: &str = r#"[{"category":"correctness","severity":"critical","file":"a.rs","line":1,"title":"A real problem","reason":"why it matters","requirement_id":"REQ-CR-020"}]"#;

struct Fixture {
    state: AppState,
    pool: sqlx::PgPool,
    org_id: common::OrgId,
    repo: RepoId,
    mr: Uuid,
    head: String,
    base: String,
    _repo_root: tempfile::TempDir,
}

async fn fixture(_budget: i64) -> Fixture {
    let repo_root = tempfile::tempdir().unwrap();
    let state = test_state_real_db(repo_root.path()).await;
    let pool = state.db_pool.clone();
    let org_id = common::OrgId::generate();
    state
        .organizations
        .create_organization(
            org_id,
            None,
            "Review E2E",
            common::OrgSlug::new(format!("review_e2e_{}", Uuid::new_v4().simple())).unwrap(),
        )
        .await
        .unwrap();
    let repo =
        create_repo_in_org(&state, org_id, &format!("e2e-{}", Uuid::new_v4().simple())).await;
    let disk = state.storage.repo_dir(repo);
    seed_bare_repo(&disk).await;
    let base = crate::merge_requests::resolve_branch_tip(state.git_backend.as_ref(), repo, "main")
        .await
        .unwrap();
    let tree = state
        .git_backend
        .write_tree_with_files(
            repo,
            base.clone(),
            &[git::FileOp::Write {
                path: "a.rs".into(),
                mode: git::FileMode::Regular,
                content: b"work\n".to_vec(),
            }],
        )
        .await
        .unwrap();
    let head = state
        .git_backend
        .create_commit(
            repo,
            tree,
            std::slice::from_ref(&base),
            git::Signature {
                name: "T".into(),
                email: "t@example.invalid".into(),
            },
            "work",
        )
        .await
        .unwrap();
    state
        .git_backend
        .update_ref(
            repo,
            "refs/heads/feature",
            common::Oid::new("0".repeat(40)).unwrap(),
            head.clone(),
        )
        .await
        .unwrap();
    let mr = Uuid::new_v4();
    state
        .merge_requests
        .create(
            mr,
            repo,
            "main",
            repo,
            "feature",
            "A normal merge request",
            "",
            "alice",
            false,
            None,
        )
        .await
        .unwrap();
    Fixture {
        state,
        pool,
        org_id,
        repo,
        mr,
        head: head.to_string(),
        base: base.to_string(),
        _repo_root: repo_root,
    }
}

impl Fixture {
    async fn drain(&self) -> AiReviewDrainOutcome {
        self.drain_with_validation(None).await
    }
    async fn drain_with_validation(
        &self,
        validation: Option<&agentgw::AgentGateway>,
    ) -> AiReviewDrainOutcome {
        sqlx::query("UPDATE ai_review_run SET retry_at = now() WHERE repo_id = $1 AND mr_id = $2 AND state = 'queued'").bind(self.repo.as_uuid()).bind(self.mr).execute(&self.pool).await.unwrap();
        let runs = PostgresAiReviewRuleRepository::new(self.pool.clone());
        let summaries = PostgresAiReviewSummaryRepository::new(self.pool.clone());
        let process_tasks = PostgresAiReviewProcessTaskRepository::new(self.pool.clone());
        let follow_ups = PostgresAiReviewFollowUpRepository::new(self.pool.clone());
        let deps = AiReviewWorkerDeps {
            repo: Some(self.repo),
            runs: &runs,
            merge_requests: self.state.merge_requests.as_ref(),
            git_backend: self.state.git_backend.as_ref(),
            comments: self.state.commit_comments.as_ref(),
            summaries: &summaries,
            agent_tasks: self.state.agent_tasks.as_ref(),
            process_tasks: &process_tasks,
            pool: &self.pool,
            follow_ups: &follow_ups,
            check_runs: self.state.check_runs.as_ref(),
            branch_protection: self.state.branch_protection.as_ref(),
            validation,
            follow_up_allowed: false,
        };
        drain_one(&deps).await.unwrap()
    }
    async fn run_state(&self, id: Uuid) -> AiReviewRunState {
        PostgresAiReviewRuleRepository::new(self.pool.clone())
            .get_run(id)
            .await
            .unwrap()
            .unwrap()
            .state
    }
    async fn comments(&self) -> i64 {
        sqlx::query_scalar(
            "SELECT COUNT(*) FROM ai_review_summary WHERE mr_id = $1 AND stale_at IS NULL",
        )
        .bind(self.mr)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }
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
    assert_eq!(
        tasks.len(),
        expected_count,
        "stage {stage} {kind:?} task count"
    );
    let trace = f.state.spec.ensure_operations_change(f.repo).await.unwrap();
    for process_task in tasks {
        let task = f
            .state
            .agent_tasks
            .get(process_task.agent_task_id)
            .await
            .unwrap();
        let profile_slug: String =
            sqlx::query_scalar("SELECT slug FROM catalog_entity WHERE id = $1")
                .bind(process_task.profile_id)
                .fetch_one(&f.pool)
                .await
                .unwrap();
        assert!(
            task.skill_tags
                .contains(&format!("product-process-profile:{profile_slug}@1")),
            "the process task must pin the controller's profile identity and version: {:?}",
            task.skill_tags
        );
        let claimed = mcp_as(
            app,
            caller,
            "claim_task",
            serde_json::json!({
            "repo_id": f.repo.as_uuid(), "task_id": process_task.agent_task_id,
            }),
        )
        .await;
        assert!(
            claimed["error"].is_null(),
            "review task claim failed: {claimed}"
        );
        let run = mcp_as(
            app,
            caller,
            "create_agent_run",
            serde_json::json!({
            "repo_id": f.repo.as_uuid(), "harness": "review-test",
            "agent_task_id": process_task.agent_task_id, "repository_change_id": trace.id,
            }),
        )
        .await;
        let run = &run["result"]["structuredContent"];
        let run_id = run["id"].as_str().expect("review AgentRun id");
        let grant = format!(
            "Bearer {}",
            run["grant_token"].as_str().expect("review grant")
        );
        let pack = mcp_as(
            app,
            &grant,
            "create_context_pack",
            serde_json::json!({
            "repo_id": f.repo.as_uuid(), "run_id": run_id,
            }),
        )
        .await;
        assert!(
            pack["error"].is_null(),
            "review Context Pack failed: {pack}"
        );
        let result = mcp_as(
            app,
            &grant,
            "publish_reviewer_result",
            serde_json::json!({
            "repo_id": f.repo.as_uuid(), "agent_run_id": run_id, "body": body,
            }),
        )
        .await;
        assert!(
            result["error"].is_null(),
            "review result publication failed: {result}"
        );
        let started = mcp_as(
            app,
            &grant,
            "transition_agent_run",
            serde_json::json!({
            "repo_id": f.repo.as_uuid(), "run_id": run_id, "status": "running",
            }),
        )
        .await;
        assert!(
            started["error"].is_null(),
            "review Agent Run failed to start: {started}"
        );
        let completed = mcp_as(app, &grant, "transition_agent_run", serde_json::json!({
            "repo_id": f.repo.as_uuid(), "run_id": run_id, "status": "completed",
            "input_tokens": 12, "output_tokens": 7, "reported_cost_micros": 15, "usage_source": "review-test",
        })).await;
        assert!(
            completed["error"].is_null(),
            "review Agent Run failed to finish: {completed}"
        );
        assert_eq!(
            f.state
                .agent_tasks
                .get(process_task.agent_task_id)
                .await
                .unwrap()
                .status,
            metadata::AgentTaskStatus::Done,
        );
    }
}

async fn prepare_managed_review(f: &Fixture, tag: &str) -> (axum::Router, String, common::Oid) {
    bind_and_invalidate(
        &f.state,
        f.org_id,
        "process-reviewer",
        metadata::Role::Developer,
        metadata::Effect::Allow,
    )
    .await;
    let agent = auth::pat::create_agent(&f.pool, "process-reviewer", "process-reviewer", None)
        .await
        .unwrap();
    let caller = format!("Bearer {}", agent.token);
    let app = build_app(f.state.clone());
    let business_description = "## Business goals\n\nValidate managed review stages.\n";
    f.state
        .merge_requests
        .update_fields_with_tags(
            f.mr,
            Some("Validate managed review"),
            Some(business_description),
            Some(&[tag.to_owned()]),
        )
        .await
        .unwrap();
    let original_head = common::Oid::new(f.head.clone()).unwrap();
    let tasks_yaml = "tasks:\n  - id: review-context\n    type: test\n    command: [\"true\"]\n";
    let tree = f
        .state
        .git_backend
        .write_tree_with_files(
            f.repo,
            original_head.clone(),
            &[git::FileOp::Write {
                path: ".platform/tasks.yaml".into(),
                mode: git::FileMode::Regular,
                content: tasks_yaml.as_bytes().to_vec(),
            }],
        )
        .await
        .unwrap();
    let head = f
        .state
        .git_backend
        .create_commit(
            f.repo,
            tree,
            std::slice::from_ref(&original_head),
            git::Signature {
                name: "T".into(),
                email: "t@example.invalid".into(),
            },
            "Add review checks",
        )
        .await
        .unwrap();
    f.state
        .git_backend
        .update_ref(f.repo, "refs/heads/feature", original_head, head.clone())
        .await
        .unwrap();

    (app, caller, head)
}

#[tokio::test]
async fn managed_review_waits_for_pinned_preflight_and_selects_specialist() {
    use metadata::ai_review::{
        AiReviewBlock, AiReviewBranchCase, AiReviewCondition, AiReviewPreflight,
    };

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
    let process = rules
        .save_process(metadata::AiReviewProcessConfig {
            policy: Default::default(),
            preflight: Some(AiReviewPreflight {
                image: image.into(),
                tasks: vec!["review-context".into()],
            }),
            org_id: None,
            repo_id: Some(f.repo),
            tag: tag.into(),
            stages: vec![],
            tree: Some(AiReviewBlock::Branch {
                cases: vec![AiReviewBranchCase {
                    condition: AiReviewCondition::ChangedPath {
                        prefix: ".platform/tasks.yaml".into(),
                    },
                    block: stage(specialist),
                }],
                default: Box::new(stage(fallback)),
            }),
            supervisor_profile_id: supervisor,
            updated_by: "test".into(),
        })
        .await
        .unwrap();
    sqlx::query("UPDATE ai_review_rule SET trigger_mode = 'tags' WHERE repo_id = $1")
        .bind(f.repo.as_uuid())
        .execute(&f.pool)
        .await
        .unwrap();
    let generation = rules
        .observe_selection(metadata::AiReviewSelection {
            repo_id: f.repo,
            mr_id: f.mr,
            trigger_mode: metadata::AiReviewTriggerMode::Tags,
            selected_tag: Some(tag),
            process_id: Some(process.id),
            process_version: Some(process.version),
            active: true,
        })
        .await
        .unwrap()
        .generation;
    let run = rules
        .enqueue_run(metadata::NewAiReviewRun {
            id: Uuid::new_v4(),
            repo_id: f.repo,
            mr_id: f.mr,
            head_sha: head.as_str(),
            base_sha: &f.base,
            selected_tag: tag,
            process_id: Some(process.id),
            process_version: Some(process.version),
            generation,
        })
        .await
        .unwrap()
        .unwrap();

    let tasks = PostgresAiReviewProcessTaskRepository::new(f.pool.clone());
    for _ in 0..2 {
        assert!(matches!(
            f.drain_with_validation(Some(&gateway)).await,
            AiReviewDrainOutcome::Nothing
        ));
        assert!(tasks.list_stage(run.id, 0).await.unwrap().is_empty());
    }
    let records: Vec<(Uuid, String, serde_json::Value)> = sqlx::query_as(
        "SELECT id, implementation_sha, manifest FROM validation_execution WHERE repo_id = $1",
    )
    .bind(f.repo.as_uuid())
    .fetch_all(&f.pool)
    .await
    .unwrap();
    assert_eq!(records.len(), 1);
    let (execution_id, sha, manifest) = &records[0];
    assert_eq!(sha, head.as_str());
    assert_eq!(manifest["commands"].as_array().unwrap().len(), 1);
    assert_eq!(manifest["commands"][0]["id"], "review-context");
    let executions = metadata::PostgresValidationExecutionRepository::new(f.pool.clone());
    let lease = executions.claim(*execution_id, 60).await.unwrap().unwrap();
    assert!(
        executions
            .finish(*execution_id, lease.lease_token, "succeeded", "")
            .await
            .unwrap()
    );

    assert!(matches!(
        f.drain_with_validation(Some(&gateway)).await,
        AiReviewDrainOutcome::Nothing
    ));
    let stage = tasks.list_stage(run.id, 0).await.unwrap();
    assert_eq!(stage.len(), 1);
    assert_eq!(stage[0].profile_id, specialist);
    let coverage: serde_json::Value =
        sqlx::query_scalar("SELECT mr_snapshot->'coverage' FROM ai_review_run WHERE id = $1")
            .bind(run.id)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(coverage["head_sha"], head.as_str());
    assert_eq!(
        coverage["preflight"][0]["execution_id"],
        execution_id.to_string()
    );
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
        profile_ids.push(
            add_process_profile(
                &f.pool,
                f.org_id,
                &format!("{name}-{}", Uuid::new_v4().simple()),
            )
            .await,
        );
    }
    let rules = PostgresAiReviewRuleRepository::new(f.pool.clone());
    let process = rules
        .save_process(metadata::AiReviewProcessConfig {
            policy: Default::default(),
            preflight: None,
            org_id: None,
            repo_id: Some(f.repo),
            tag: tag.to_owned(),
            stages: vec![
                metadata::AiReviewProcessStage {
                    profiles: profile_ids[..2].to_vec(),
                    mode: AiReviewSequenceMode::Parallel,
                },
                metadata::AiReviewProcessStage {
                    profiles: profile_ids[2..4].to_vec(),
                    mode: AiReviewSequenceMode::Parallel,
                },
            ],
            tree: None,
            supervisor_profile_id: profile_ids[4],
            updated_by: "test".to_owned(),
        })
        .await
        .unwrap();
    sqlx::query("UPDATE ai_review_rule SET trigger_mode = 'tags' WHERE repo_id = $1")
        .bind(f.repo.as_uuid())
        .execute(&f.pool)
        .await
        .unwrap();
    let generation = rules
        .observe_selection(metadata::AiReviewSelection {
            repo_id: f.repo,
            mr_id: f.mr,
            trigger_mode: metadata::AiReviewTriggerMode::Tags,
            selected_tag: Some(tag),
            process_id: Some(process.id),
            process_version: Some(process.version),
            active: true,
        })
        .await
        .unwrap()
        .generation;
    let run_id = rules
        .enqueue_run(metadata::NewAiReviewRun {
            id: Uuid::new_v4(),
            repo_id: f.repo,
            mr_id: f.mr,
            head_sha: head.as_str(),
            base_sha: &f.base,
            selected_tag: tag,
            process_id: Some(process.id),
            process_version: Some(process.version),
            generation,
        })
        .await
        .unwrap()
        .unwrap()
        .id;

    assert!(matches!(f.drain().await, AiReviewDrainOutcome::Nothing));
    let process_tasks = PostgresAiReviewProcessTaskRepository::new(f.pool.clone());
    let stage = process_tasks.list_stage(run_id, 0).await.unwrap();
    assert_eq!(stage.len(), 2);
    for binding in &stage {
        sqlx::query("UPDATE agent_task SET skill_tags = ARRAY['reviewer', $2] WHERE id = $1")
            .bind(binding.agent_task_id)
            .bind(format!("product-process-profile:{}@1", binding.profile_id))
            .execute(&f.pool)
            .await
            .unwrap();
    }
    sqlx::query("INSERT INTO catalog_entity (org_id, kind, slug, current_version, created_by) VALUES ($1, 'skillset', 'security-review', 1, 'test')")
        .bind(f.org_id.as_uuid())
        .execute(&f.pool)
        .await
        .unwrap();
    let skillset_id: Uuid = sqlx::query_scalar("SELECT id FROM catalog_entity WHERE org_id = $1 AND kind = 'skillset' AND slug = 'security-review'")
        .bind(f.org_id.as_uuid())
        .fetch_one(&f.pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO catalog_entity_version (entity_id, version, body, changed_by) VALUES ($1, 1, '{\"notes\":\"inspect authorization boundaries\",\"tools\":[\"mcp__get_diff\"]}'::jsonb, 'test')")
        .bind(skillset_id)
        .execute(&f.pool)
        .await
        .unwrap();
    let pinned_profile = profile_ids[0];
    sqlx::query("UPDATE catalog_entity_version SET body = $2 WHERE entity_id = $1 AND version = 1")
        .bind(pinned_profile)
        .bind(serde_json::json!({
            "ready": true,
            "instructions": "Check authorization boundaries.",
            "review_skillsets": [{"skillset": "security-review", "version": 1}]
        }))
        .execute(&f.pool)
        .await
        .unwrap();
    let pinned_task = stage.iter().find(|binding| binding.profile_id == pinned_profile).unwrap();
    sqlx::raw_sql(include_str!(
        "../../../../db/changelogs/0265-ai-review-controller-profile-pin.sql"
    ))
    .execute(&f.pool)
    .await
    .unwrap();
    let rest_auth = format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!(
            "git:{}",
            caller.strip_prefix("Bearer ").unwrap()
        ))
    );
    let (status, task_details) = get_json_as(
        &app,
        Some(&rest_auth),
        &format!("/repos/{}/tasks/{}", f.repo.as_uuid(), pinned_task.agent_task_id),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "profile-pinned task details: {task_details}");
    assert_eq!(task_details["review_instructions"], "Check authorization boundaries.");
    assert_eq!(task_details["resolved_skillsets"][0]["skillset"], "security-review");
    assert_eq!(task_details["resolved_skillsets"][0]["version"], 1);
    assert_eq!(task_details["resolved_skillsets"][0]["content"]["notes"], "inspect authorization boundaries");
    assert!(!task_details["description"].as_str().unwrap().contains("Check authorization boundaries."));
    publish_process_stage(
        &f,
        &app,
        &caller,
        run_id,
        0,
        metadata::AiReviewProcessTaskKind::Reviewer,
        2,
        FINDINGS,
    )
    .await;
    assert!(matches!(f.drain().await, AiReviewDrainOutcome::Nothing));
    publish_process_stage(
        &f,
        &app,
        &caller,
        run_id,
        0,
        metadata::AiReviewProcessTaskKind::Supervisor,
        1,
        FINDINGS,
    )
    .await;
    assert!(matches!(f.drain().await, AiReviewDrainOutcome::Nothing));
    assert_eq!(
        rules.get_run(run_id).await.unwrap().unwrap().current_stage,
        1
    );
    assert!(matches!(f.drain().await, AiReviewDrainOutcome::Nothing));

    let task_store = PostgresAiReviewProcessTaskRepository::new(f.pool.clone());
    let first_stage = task_store.list_stage(run_id, 0).await.unwrap();
    let second_stage = task_store.list_stage(run_id, 1).await.unwrap();
    sqlx::query(
        "UPDATE ai_review_run SET created_at = now() - interval '11 minutes' WHERE id = $1",
    )
    .bind(run_id)
    .execute(&f.pool)
    .await
    .unwrap();
    assert!(
        matches!(f.drain().await, AiReviewDrainOutcome::Failed { run_id: failed, .. } if failed == run_id)
    );
    let reader = authenticated_as(&f.pool, "process-reviewer").await;
    let retry_path = format!(
        "/repos/{}/merge-requests/{}/ai-review-stage-retries",
        f.repo, f.mr
    );
    for _ in 0..2 {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(&retry_path)
                    .header("authorization", &reader)
                    .header("content-type", "application/json")
                    .header("idempotency-key", "retry-one-stage")
                    .body(axum::body::Body::from(
                        serde_json::json!({
                        "run_id": run_id, "stage_id": process.tree.stage_ids()[1],
                                })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        assert_eq!(
            status,
            StatusCode::NO_CONTENT,
            "{}",
            String::from_utf8_lossy(&body)
        );
    }
    let retries: i64 =
        sqlx::query_scalar("SELECT count(*) FROM ai_review_stage_retry WHERE run_id = $1")
            .bind(run_id)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(retries, 1);
    assert!(matches!(f.drain().await, AiReviewDrainOutcome::Nothing));
    let preserved = task_store.list_stage(run_id, 0).await.unwrap();
    for (before, after) in first_stage.iter().zip(&preserved) {
        assert_eq!(before.agent_task_id, after.agent_task_id);
        assert_eq!(before.result_body, after.result_body);
    }
    let retried = task_store.list_stage(run_id, 1).await.unwrap();
    assert_eq!(
        retried
            .iter()
            .map(|task| task.agent_task_id)
            .collect::<Vec<_>>(),
        second_stage
            .iter()
            .map(|task| task.agent_task_id)
            .collect::<Vec<_>>()
    );
    publish_process_stage(
        &f,
        &app,
        &caller,
        run_id,
        1,
        metadata::AiReviewProcessTaskKind::Reviewer,
        2,
        FINDINGS,
    )
    .await;
    assert!(matches!(f.drain().await, AiReviewDrainOutcome::Nothing));
    publish_process_stage(
        &f,
        &app,
        &caller,
        run_id,
        1,
        metadata::AiReviewProcessTaskKind::Supervisor,
        1,
        FINDINGS,
    )
    .await;
    assert!(
        matches!(f.drain().await, AiReviewDrainOutcome::Published { run_id: published, .. } if published == run_id)
    );
    assert_eq!(f.run_state(run_id).await, AiReviewRunState::Published);
    assert_eq!(f.comments().await, 1);

    let child: Uuid = sqlx::query_scalar(
        "SELECT run.id FROM agent_run run
         JOIN ai_review_process_task task ON task.agent_task_id = run.agent_task_id
         WHERE task.review_run_id = $1 AND task.stage = 1 AND task.kind = 'supervisor'",
    )
    .bind(run_id)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    let (status, graph) = get_json_as(
        &app,
        Some(&reader),
        &format!("/repos/{}/merge-requests/{}/ai-review-runs", f.repo, f.mr),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{graph}");
    assert_eq!(graph["run_id"], run_id.to_string());
    assert_eq!(graph["tree"]["type"], "sequence");
    assert_eq!(graph["blocks"][0]["status"], "done");
    assert_eq!(graph["attempts"].as_array().unwrap().len(), 6);
    let attempt = graph["attempts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|attempt| attempt["run_id"] == child.to_string())
        .expect("supervisor journal run");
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
    let task_type = || AiReviewCondition::TaskType {
        value: "bugfix".into(),
    };
    let outcome = || AiReviewCondition::StageOutcome {
        stage_id: first,
        is: "completed".into(),
    };
    let tree = AiReviewBlock::Sequence {
        blocks: vec![
            AiReviewBlock::Parallel {
                blocks: vec![
                    stage(first),
                    AiReviewBlock::Branch {
                        cases: vec![
                            AiReviewBranchCase {
                                condition: task_type(),
                                block: stage(Uuid::new_v4()),
                            },
                            AiReviewBranchCase {
                                condition: task_type(),
                                block: stage(Uuid::new_v4()),
                            },
                        ],
                        default: Box::new(stage(Uuid::new_v4())),
                    },
                ],
            },
            AiReviewBlock::Branch {
                cases: vec![
                    AiReviewBranchCase {
                        condition: outcome(),
                        block: stage(terminal),
                    },
                    AiReviewBranchCase {
                        condition: outcome(),
                        block: stage(Uuid::new_v4()),
                    },
                ],
                default: Box::new(stage(Uuid::new_v4())),
            },
        ],
    };
    let rules = PostgresAiReviewRuleRepository::new(f.pool.clone());
    let process = rules
        .save_process(metadata::AiReviewProcessConfig {
            policy: Default::default(),
            preflight: None,
            org_id: None,
            repo_id: Some(f.repo),
            tag: tag.into(),
            stages: vec![],
            tree: Some(tree),
            supervisor_profile_id: supervisor,
            updated_by: "test".into(),
        })
        .await
        .unwrap();
    sqlx::query("UPDATE ai_review_rule SET trigger_mode = 'tags' WHERE repo_id = $1")
        .bind(f.repo.as_uuid())
        .execute(&f.pool)
        .await
        .unwrap();
    let generation = rules
        .observe_selection(metadata::AiReviewSelection {
            repo_id: f.repo,
            mr_id: f.mr,
            trigger_mode: metadata::AiReviewTriggerMode::Tags,
            selected_tag: Some(tag),
            process_id: Some(process.id),
            process_version: Some(process.version),
            active: true,
        })
        .await
        .unwrap()
        .generation;
    let run = rules
        .enqueue_run(metadata::NewAiReviewRun {
            id: Uuid::new_v4(),
            repo_id: f.repo,
            mr_id: f.mr,
            head_sha: head.as_str(),
            base_sha: &f.base,
            selected_tag: tag,
            process_id: Some(process.id),
            process_version: Some(process.version),
            generation,
        })
        .await
        .unwrap()
        .unwrap();

    sqlx::query("UPDATE merge_request SET change_intent = 'feature' WHERE id = $1")
        .bind(f.mr)
        .execute(&f.pool)
        .await
        .unwrap();
    let process_tasks = PostgresAiReviewProcessTaskRepository::new(f.pool.clone());
    assert!(matches!(f.drain().await, AiReviewDrainOutcome::Nothing));
    assert_eq!(process_tasks.list_stage(run.id, 0).await.unwrap().len(), 1);
    assert_eq!(process_tasks.list_stage(run.id, 1).await.unwrap().len(), 1);
    assert!(
        process_tasks
            .list_stage(run.id, 4)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(matches!(f.drain().await, AiReviewDrainOutcome::Nothing));
    let choices: Vec<(Vec<i32>, String, Option<i32>)> = sqlx::query_as(
        "SELECT block_path, status, selected_case FROM ai_review_block_task
         WHERE run_id = $1 AND block_path IN (ARRAY[0,1], ARRAY[0,1,1], ARRAY[0,1,2])
         ORDER BY block_path",
    )
    .bind(run.id)
    .fetch_all(&f.pool)
    .await
    .unwrap();
    assert_eq!(
        choices,
        vec![
            (vec![0, 1], "running".into(), Some(0)),
            (vec![0, 1, 1], "skipped".into(), None),
            (vec![0, 1, 2], "skipped".into(), None),
        ]
    );

    publish_process_stage(
        &f,
        &app,
        &caller,
        run.id,
        0,
        AiReviewProcessTaskKind::Reviewer,
        1,
        FINDINGS,
    )
    .await;
    f.drain().await;
    publish_process_stage(
        &f,
        &app,
        &caller,
        run.id,
        0,
        AiReviewProcessTaskKind::Supervisor,
        1,
        FINDINGS,
    )
    .await;
    f.drain().await;
    assert!(
        process_tasks
            .list_stage(run.id, 4)
            .await
            .unwrap()
            .is_empty()
    );
    publish_process_stage(
        &f,
        &app,
        &caller,
        run.id,
        1,
        AiReviewProcessTaskKind::Reviewer,
        1,
        FINDINGS,
    )
    .await;
    f.drain().await;
    publish_process_stage(
        &f,
        &app,
        &caller,
        run.id,
        1,
        AiReviewProcessTaskKind::Supervisor,
        1,
        FINDINGS,
    )
    .await;
    f.drain().await;
    f.drain().await;
    let tasks = process_tasks.list_stage(run.id, 4).await.unwrap();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].stage_id, Some(terminal));
    assert!(
        process_tasks
            .list_stage(run.id, 5)
            .await
            .unwrap()
            .is_empty()
    );
    let task_id = tasks[0].agent_task_id;
    let trace = f.state.spec.ensure_operations_change(f.repo).await.unwrap();
    let created = mcp_as(
        &app,
        &caller,
        "create_agent_run",
        serde_json::json!({
        "repo_id": f.repo.as_uuid(), "harness": "review-test",
        "agent_task_id": task_id, "repository_change_id": trace.id,
        }),
    )
    .await;
    let child: Uuid = serde_json::from_value(created["result"]["structuredContent"]["id"].clone())
        .unwrap_or_else(|error| panic!("{error}: {created}"));

    let next_base = head.as_str();
    assert_eq!(
        rules
            .cancel_runs_except_identity(f.repo, f.mr, head.as_str(), next_base, generation, tag,)
            .await
            .unwrap(),
        1
    );
    assert_eq!(f.run_state(run.id).await, AiReviewRunState::Cancelled);
    assert_eq!(
        f.state.agent_tasks.get(task_id).await.unwrap().status,
        metadata::AgentTaskStatus::Cancelled
    );
    assert_eq!(
        f.state.agent_runs.get(child).await.unwrap().status,
        metadata::AgentRunStatus::Cancelled
    );
    assert_eq!(f.comments().await, 0);
}

#[tokio::test]
async fn historical_dry_run_replays_managed_snapshot_without_mr_side_effects() {
    use metadata::{
        AiReviewProcessStage, AiReviewProcessTaskKind, AiReviewSelection, AiReviewTriggerMode,
    };

    let f = fixture(100_000).await;
    let tag = "AI Review";
    let (app, caller, head) = prepare_managed_review(&f, tag).await;
    let api_caller = authenticated_as(&f.pool, "process-reviewer").await;
    let reviewer = add_process_profile(&f.pool, f.org_id, "historical-reviewer").await;
    let supervisor = add_process_profile(&f.pool, f.org_id, "historical-supervisor").await;
    let rules = PostgresAiReviewRuleRepository::new(f.pool.clone());
    let process_config = |profiles| metadata::AiReviewProcessConfig {
        policy: Default::default(),
        preflight: None,
        org_id: None,
        repo_id: Some(f.repo),
        tag: tag.into(),
        stages: vec![AiReviewProcessStage {
            profiles,
            mode: AiReviewSequenceMode::Sequential,
        }],
        tree: None,
        supervisor_profile_id: supervisor,
        updated_by: "test".into(),
    };
    let original = rules
        .save_process(process_config(vec![reviewer]))
        .await
        .unwrap();
    let generation = rules
        .observe_selection(AiReviewSelection {
            repo_id: f.repo,
            mr_id: f.mr,
            trigger_mode: AiReviewTriggerMode::Tags,
            selected_tag: Some(tag),
            process_id: Some(original.id),
            process_version: Some(original.version),
            active: true,
        })
        .await
        .unwrap()
        .generation;
    let source = rules
        .enqueue_run(metadata::NewAiReviewRun {
            id: Uuid::new_v4(),
            repo_id: f.repo,
            mr_id: f.mr,
            head_sha: head.as_str(),
            base_sha: &f.base,
            selected_tag: tag,
            process_id: Some(original.id),
            process_version: Some(original.version),
            generation,
        })
        .await
        .unwrap()
        .unwrap();
    // The historical review row is the input to this test; the replay itself runs through the worker.
    assert!(
        rules
            .set_run_state(
                source.id,
                Some(AiReviewRunState::Queued),
                AiReviewRunState::Published
            )
            .await
            .unwrap()
    );

    let newer_reviewer = add_process_profile(&f.pool, f.org_id, "replacement-reviewer").await;
    let newer = rules
        .save_process(process_config(vec![newer_reviewer]))
        .await
        .unwrap();
    assert_ne!(newer.version, original.version);
    let old_base = common::Oid::new(f.base.clone()).unwrap();
    let tree = f
        .state
        .git_backend
        .write_tree_with_files(
            f.repo,
            head.clone(),
            &[git::FileOp::Delete {
                path: "a.rs".into(),
            }],
        )
        .await
        .unwrap();
    let live_head = f
        .state
        .git_backend
        .create_commit(
            f.repo,
            tree,
            std::slice::from_ref(&head),
            git::Signature {
                name: "T".into(),
                email: "t@example.invalid".into(),
            },
            "Remove the reviewed file",
        )
        .await
        .unwrap();
    f.state
        .git_backend
        .update_ref(f.repo, "refs/heads/main", old_base.clone(), head.clone())
        .await
        .unwrap();
    f.state
        .git_backend
        .update_ref(
            f.repo,
            "refs/heads/feature",
            head.clone(),
            live_head.clone(),
        )
        .await
        .unwrap();
    f.state
        .merge_requests
        .update_fields_with_tags(
            f.mr,
            Some("Changed MR"),
            Some("No business goals here"),
            Some(&[]),
        )
        .await
        .unwrap();
    f.state.merge_requests.close(f.mr).await.unwrap();
    sqlx::query("UPDATE ai_review_rule SET enabled = false WHERE repo_id = $1")
        .bind(f.repo.as_uuid())
        .execute(&f.pool)
        .await
        .unwrap();

    let path = format!(
        "/repos/{}/merge-requests/{}/ai-review-dry-runs",
        f.repo, f.mr
    );
    let post = || {
        Request::builder()
            .method("POST")
            .uri(&path)
            .header("authorization", &api_caller)
            .header("content-type", "application/json")
            .header("idempotency-key", "historical-replay")
            .body(axum::body::Body::from(
                serde_json::json!({ "source_run_id": source.id }).to_string(),
            ))
            .unwrap()
    };
    let response = app.clone().oneshot(post()).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let queued: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    let run_id: Uuid = serde_json::from_value(queued["run_id"].clone()).unwrap();
    assert_eq!(queued["head_sha"], head.as_str());
    assert_eq!(queued["base_sha"], f.base);
    assert_eq!(queued["process_version"], original.version);
    assert_eq!(
        app.clone().oneshot(post()).await.unwrap().status(),
        StatusCode::OK
    );

    let tasks = PostgresAiReviewProcessTaskRepository::new(f.pool.clone());
    assert!(matches!(f.drain().await, AiReviewDrainOutcome::Nothing));
    let stage = tasks.list_stage(run_id, 0).await.unwrap();
    assert_eq!(stage.len(), 1);
    assert_eq!(stage[0].profile_id, reviewer);
    publish_process_stage(
        &f,
        &app,
        &caller,
        run_id,
        0,
        AiReviewProcessTaskKind::Reviewer,
        1,
        FINDINGS,
    )
    .await;
    assert!(matches!(f.drain().await, AiReviewDrainOutcome::Nothing));
    publish_process_stage(
        &f,
        &app,
        &caller,
        run_id,
        0,
        AiReviewProcessTaskKind::Supervisor,
        1,
        FINDINGS,
    )
    .await;
    assert!(
        matches!(f.drain().await, AiReviewDrainOutcome::DryRunComplete { run_id: completed } if completed == run_id)
    );
    assert!(matches!(f.drain().await, AiReviewDrainOutcome::Nothing));

    let (status, result) = get_json_as(
        &app,
        Some(&api_caller),
        &format!("/repos/{}/ai-review-dry-runs/{run_id}", f.repo),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["state"], "dry_run_completed");
    assert_eq!(result["audit"]["source_run_id"], source.id.to_string());
    assert_eq!(result["audit"]["requested_by"], "process-reviewer");
    assert_eq!(result["selected_blocks"][0]["status"], "done");
    assert_eq!(result["findings"][0]["file"], "a.rs");
    assert_eq!(result["findings"][0]["line"], 1);
    assert_eq!(
        result["usage"],
        serde_json::json!({
        "agent_runs": 2, "runs_with_cost": 2, "input_tokens": 24, "output_tokens": 14, "cost_micros": 30,
        })
    );
    assert!(
        f.state
            .commit_comments
            .list_comments_for_mr(f.mr)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        f.state
            .check_runs
            .list_check_runs(f.repo, &head)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        f.state
            .check_runs
            .list_check_runs(f.repo, &live_head)
            .await
            .unwrap()
            .is_empty()
    );
    let follow_ups: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM ai_review_follow_up WHERE mr_id = $1")
            .bind(f.mr)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(follow_ups, 0);
}
