//! `managed-mr-ai-review` task 2.3 (REQ-CR-014, REQ-CR-015): end-to-end acceptance of the drain.
//!
//! These tests run the real pipeline (the one under `ai_review_pipeline`, not a copy), real
//! validation and real publication against PostgreSQL and a real git repository, with a fake model
//! gateway that counts actual HTTP requests. They cover retry, a crash left `running`, a budget
//! refusal with zero model calls, a marker removed before the drain, and a new head that supersedes
//! an older run.

use super::*;
use crate::ai_review_worker::{AiReviewDrainOutcome, AiReviewWorkerDeps, GatewayAiReviewExecutor, drain_one};
use axum::Json;
use axum::routing::post;
use metadata::{
    AiReviewRuleConfig, AiReviewRuleRepository, AiReviewRunState, AiReviewSequenceMode, NewAiReviewReviewer,
    PostgresAiReviewFollowUpRepository, PostgresAiReviewRuleRepository, PostgresAiReviewSummaryRepository,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const FINDINGS: &str = r#"[{"category":"correctness","severity":"critical","file":"a.rs","line":1,"title":"A real problem","reason":"why it matters"}]"#;

async fn fake_gateway() -> (String, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    // Only the gateway's real control-plane route exists here: the old `/chat/completions` POST
    // (the bug live verification found) now 404s instead of passing.
    let app = axum::Router::new().route(
        "/v1/deployments/{deployment_id}/diagnostics/{operation_id}/{origin}/chat/completions",
        post(move |axum::extract::Path((_deployment, _operation, origin)): axum::extract::Path<(String, String, String)>| {
            let counter = counter.clone();
            async move {
                if origin != "ai_review" {
                    return (axum::http::StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": "invalid_origin" })));
                }
                counter.fetch_add(1, Ordering::SeqCst);
                (axum::http::StatusCode::OK, Json(serde_json::json!({ "choices": [{ "message": { "content": FINDINGS } }] })))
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
    repo: RepoId,
    mr: Uuid,
    head: String,
    executor: GatewayAiReviewExecutor,
    calls: Arc<AtomicUsize>,
    _repo_root: tempfile::TempDir,
}

async fn fixture(budget: i64) -> Fixture {
    let repo_root = tempfile::tempdir().unwrap();
    let state = test_state_real_db(repo_root.path()).await;
    let pool = state.db_pool.clone();
    let (repo, disk) = create_test_repo(&state, &format!("e2e-{}", Uuid::new_v4().simple())).await;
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
    PostgresAiReviewRuleRepository::new(pool.clone())
        .save_rule(
            repo,
            AiReviewRuleConfig {
                enabled: true,
                sequence_mode: AiReviewSequenceMode::Sequential,
                synthesizer_model: Some(Uuid::new_v4().to_string()),
                token_budget: Some(budget),
                follow_up_tasks: true,
                reviewers: vec![
                    NewAiReviewReviewer { model: Uuid::new_v4().to_string(), focus: "correctness".to_owned(), skills: vec![] },
                    NewAiReviewReviewer { model: Uuid::new_v4().to_string(), focus: "tests".to_owned(), skills: vec![] },
                ],
            },
        )
        .await
        .unwrap();
    let (base, calls) = fake_gateway().await;
    let executor = GatewayAiReviewExecutor::new(base, "token", pool.clone());
    Fixture { state, pool, repo, mr, head: head.to_string(), executor, calls, _repo_root: repo_root }
}

impl Fixture {
    async fn enqueue(&self, generation: i64, head: &str) -> Uuid {
        PostgresAiReviewRuleRepository::new(self.pool.clone())
            .enqueue_run(Uuid::new_v4(), self.repo, self.mr, head, generation)
            .await
            .unwrap()
            .expect("a fresh identity enqueues one run")
            .id
    }

    async fn drain(&self) -> AiReviewDrainOutcome {
        let runs = PostgresAiReviewRuleRepository::new(self.pool.clone());
        let summaries = PostgresAiReviewSummaryRepository::new(self.pool.clone());
        let follow_ups = PostgresAiReviewFollowUpRepository::new(self.pool.clone());
        let deps = AiReviewWorkerDeps {
            repo: Some(self.repo),
            runs: &runs,
            merge_requests: self.state.merge_requests.as_ref(),
            git_backend: self.state.git_backend.as_ref(),
            comments: self.state.commit_comments.as_ref(),
            summaries: &summaries,
            agent_tasks: self.state.agent_tasks.as_ref(),
            follow_ups: &follow_ups,
            executor: &self.executor,
            follow_up_allowed: true,
        };
        drain_one(&deps).await.unwrap()
    }

    async fn run_state(&self, run_id: Uuid) -> AiReviewRunState {
        PostgresAiReviewRuleRepository::new(self.pool.clone()).get_run(run_id).await.unwrap().unwrap().state
    }

    async fn comments(&self) -> usize {
        self.state.commit_comments.list_comments_for_mr(self.mr).await.unwrap().len()
    }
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
    assert_eq!(fixture.comments().await, 1, "one summary comment");
    assert_eq!(fixture.run_state(run).await, AiReviewRunState::Published);

    assert!(matches!(fixture.drain().await, AiReviewDrainOutcome::Nothing), "a drained queue has nothing to do");
    assert_eq!(fixture.comments().await, 1, "a retry creates no second summary");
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
    assert_eq!(fixture.comments().await, 0);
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
