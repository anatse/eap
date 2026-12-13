//! `managed-mr-ai-review` task 1.2 (REQ-CR-014): durable dispatch of the
//! `AI Review` title marker. These tests drive the trigger's own `handle`
//! with the exact events the consumers receive, against a real database and a
//! real git repository; the marker generation, the run rows and their
//! cancellation are read back from Postgres.

use super::*;
use crate::ai_review_trigger::{AiReviewTriggerDeps, handle};
use crate::dlq::HandlerOutcome;
use metadata::{
    AiReviewRuleConfig, AiReviewRuleRepository, AiReviewSequenceMode, NewAiReviewReviewer,
    PostgresAiReviewRuleRepository,
};

struct Fixture {
    state: AppState,
    pool: sqlx::PgPool,
    repo: RepoId,
    mr: Uuid,
    head: String,
    _repo_root: tempfile::TempDir,
}

fn enabled_rule() -> AiReviewRuleConfig {
    AiReviewRuleConfig {
        enabled: true,
        trigger_mode: metadata::AiReviewTriggerMode::Title,
        sequence_mode: AiReviewSequenceMode::Sequential,
        synthesizer_model: Some("synth".to_owned()),
        token_budget: Some(10_000),
        follow_up_tasks: false,
        auto_fix_categories: None,
        reviewers: vec![NewAiReviewReviewer {
            model: "opus".to_owned(),
            focus: "correctness".to_owned(),
            skills: vec![],
        }],
    }
}

/// One repository with `main`, a `feature` branch one commit ahead of it, one
/// merge request from `feature`, and an enabled AI-review rule.
async fn fixture(draft: bool, title: &str) -> Fixture {
    let repo_root = tempfile::tempdir().unwrap();
    let state = test_state_real_db(repo_root.path()).await;
    let pool = state.db_pool.clone();
    let (repo, disk) =
        create_test_repo(&state, &format!("ai-review-{}", Uuid::new_v4().simple())).await;
    seed_bare_repo(&disk).await;
    let main = crate::merge_requests::resolve_branch_tip(state.git_backend.as_ref(), repo, "main")
        .await
        .unwrap();
    let tree = state
        .git_backend
        .write_tree_with_files(
            repo,
            main.clone(),
            &[git::FileOp::Write {
                path: "feature.txt".to_owned(),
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
            std::slice::from_ref(&main),
            git::Signature {
                name: "Test".to_owned(),
                email: "test@example.invalid".to_owned(),
            },
            "feature work",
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
            mr, repo, "main", repo, "feature", title, "", "alice", draft, None,
        )
        .await
        .unwrap();
    PostgresAiReviewRuleRepository::new(pool.clone())
        .save_rule(repo, enabled_rule())
        .await
        .unwrap();
    Fixture {
        state,
        pool,
        repo,
        mr,
        head: head.to_string(),
        _repo_root: repo_root,
    }
}

async fn fire(fixture: &Fixture, topic: &str, payload: serde_json::Value) -> HandlerOutcome {
    let rules = PostgresAiReviewRuleRepository::new(fixture.pool.clone());
    let check_runs = metadata::PostgresCheckRunRepository::new(fixture.pool.clone());
    let deps = AiReviewTriggerDeps {
        rules: &rules,
        check_runs: &check_runs,
        merge_requests: fixture.state.merge_requests.as_ref(),
        git_backend: fixture.state.git_backend.as_ref(),
        metadata: fixture.state.metadata.as_ref(),
        organizations: fixture.state.organizations.as_ref(),
    };
    handle(&deps, topic, &serde_json::to_vec(&payload).unwrap()).await
}

fn opened(fixture: &Fixture) -> serde_json::Value {
    serde_json::json!({
        "mr_id": fixture.mr.to_string(),
        "target_repo_id": fixture.repo.to_string(),
        "target_branch": "main",
        "source_repo_id": fixture.repo.to_string(),
        "source_branch": "feature",
    })
}

fn updated(fixture: &Fixture, status: &str) -> serde_json::Value {
    serde_json::json!({ "mr_id": fixture.mr.to_string(), "repo_id": fixture.repo.to_string(), "status": status })
}

fn push(fixture: &Fixture, old: &str, new: &str) -> serde_json::Value {
    serde_json::json!({ "repo": fixture.repo.to_string(), "ref": "refs/heads/feature", "old": old, "new": new })
}

/// `(head_sha, state, generation)`, oldest first.
async fn runs(fixture: &Fixture) -> Vec<(String, String, i64)> {
    sqlx::query_as("SELECT head_sha, state, generation FROM ai_review_run WHERE repo_id = $1 AND mr_id = $2 ORDER BY created_at, id")
        .bind(fixture.repo.as_uuid())
        .bind(fixture.mr)
        .fetch_all(&fixture.pool)
        .await
        .unwrap()
}

async fn generation(fixture: &Fixture) -> i64 {
    sqlx::query_scalar(
        "SELECT generation FROM ai_review_generation WHERE repo_id = $1 AND mr_id = $2",
    )
    .bind(fixture.repo.as_uuid())
    .bind(fixture.mr)
    .fetch_one(&fixture.pool)
    .await
    .unwrap()
}

/// The trap task 1.2 names: any title edit starting a run. Only the marker
/// transition does; an edit that keeps it present changes nothing, and a
/// re-delivered event cannot create a second run.
#[tokio::test]
async fn a_marker_queues_one_run_and_repeated_events_do_not_queue_another() {
    let fixture = fixture(false, "Add a thing AI Review").await;
    assert!(matches!(
        fire(
            &fixture,
            crate::events::MERGE_REQUEST_OPENED_TOPIC,
            opened(&fixture)
        )
        .await,
        HandlerOutcome::Handled
    ));

    let first = runs(&fixture).await;
    assert_eq!(
        first.len(),
        1,
        "the marker on an open non-draft MR queues one run: {first:?}"
    );
    assert_eq!(
        (first[0].0.as_str(), first[0].1.as_str(), first[0].2),
        (fixture.head.as_str(), "queued", 1)
    );

    assert!(matches!(
        fire(
            &fixture,
            crate::events::MERGE_REQUEST_OPENED_TOPIC,
            opened(&fixture)
        )
        .await,
        HandlerOutcome::Handled
    ));
    assert_eq!(
        runs(&fixture).await.len(),
        1,
        "a re-delivered event is the same run identity"
    );

    fixture
        .state
        .merge_requests
        .update_fields(fixture.mr, Some("Add a thing AI Review (v2)"), None)
        .await
        .unwrap();
    assert!(matches!(
        fire(
            &fixture,
            crate::events::MERGE_REQUEST_UPDATED_TOPIC,
            updated(&fixture, "open")
        )
        .await,
        HandlerOutcome::Handled
    ));
    assert_eq!(
        runs(&fixture).await.len(),
        1,
        "a title edit that keeps the marker must not start another review"
    );
    assert_eq!(generation(&fixture).await, 1);
}

/// The marker is matched case-insensitively, but a draft is not reviewed until
/// it is marked ready — and the draft's marker is still the generation the
/// ready run uses.
#[tokio::test]
async fn a_draft_queues_only_when_it_becomes_ready() {
    let fixture = fixture(true, "Add a thing ai review").await;
    assert!(matches!(
        fire(
            &fixture,
            crate::events::MERGE_REQUEST_OPENED_TOPIC,
            opened(&fixture)
        )
        .await,
        HandlerOutcome::Handled
    ));
    assert_eq!(runs(&fixture).await.len(), 0, "a draft is never reviewed");
    assert_eq!(
        generation(&fixture).await,
        1,
        "the marker itself still opened a generation"
    );

    fixture
        .state
        .merge_requests
        .mark_ready(fixture.mr)
        .await
        .unwrap();
    assert!(matches!(
        fire(
            &fixture,
            crate::events::MERGE_REQUEST_UPDATED_TOPIC,
            updated(&fixture, "open")
        )
        .await,
        HandlerOutcome::Handled
    ));
    let queued = runs(&fixture).await;
    assert_eq!(
        queued.len(),
        1,
        "marking ready publishes the queued review: {queued:?}"
    );
    assert_eq!(queued[0].2, 1, "the generation does not move on mark_ready");
}

#[tokio::test]
async fn an_active_review_publishes_a_pending_mr_scoped_check_run() {
    let fixture = fixture(false, "Add a thing AI Review").await;
    assert!(matches!(
        fire(
            &fixture,
            crate::events::MERGE_REQUEST_OPENED_TOPIC,
            opened(&fixture)
        )
        .await,
        HandlerOutcome::Handled
    ));

    let checks = fixture
        .state
        .check_runs
        .list_check_runs(
            fixture.repo,
            &common::Oid::new(fixture.head.clone()).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(checks.len(), 1);
    assert_eq!(
        checks[0].context,
        crate::ai_review_check::context(fixture.mr, 1)
    );
    assert_eq!(checks[0].status, metadata::CheckStatus::Queued);
    assert_eq!(checks[0].details["mr_id"], fixture.mr.to_string());
    assert!(
        checks[0].details["base_sha"]
            .as_str()
            .is_some_and(|sha| !sha.is_empty())
    );
}

#[tokio::test]
async fn removing_the_marker_cancels_the_queued_run_and_queues_nothing() {
    let fixture = fixture(false, "Add a thing AI Review").await;
    fire(
        &fixture,
        crate::events::MERGE_REQUEST_OPENED_TOPIC,
        opened(&fixture),
    )
    .await;
    assert_eq!(runs(&fixture).await.len(), 1);

    fixture
        .state
        .merge_requests
        .update_fields(fixture.mr, Some("Add a thing"), None)
        .await
        .unwrap();
    assert!(matches!(
        fire(
            &fixture,
            crate::events::MERGE_REQUEST_UPDATED_TOPIC,
            updated(&fixture, "open")
        )
        .await,
        HandlerOutcome::Handled
    ));
    let after = runs(&fixture).await;
    assert_eq!(after.len(), 1, "removing the marker starts no review");
    assert_eq!(
        after[0].1, "cancelled",
        "the queued review of the old state is cancelled"
    );
    assert_eq!(
        generation(&fixture).await,
        1,
        "removing the marker is not a generation"
    );
}

#[tokio::test]
async fn a_new_head_supersedes_the_previous_run_and_redelivery_is_a_no_op() {
    let fixture = fixture(false, "Add a thing AI Review").await;
    fire(
        &fixture,
        crate::events::MERGE_REQUEST_OPENED_TOPIC,
        opened(&fixture),
    )
    .await;

    let tree = fixture
        .state
        .git_backend
        .write_tree_with_files(
            fixture.repo,
            common::Oid::new(fixture.head.clone()).unwrap(),
            &[git::FileOp::Write {
                path: "more.txt".to_owned(),
                mode: git::FileMode::Regular,
                content: b"more\n".to_vec(),
            }],
        )
        .await
        .unwrap();
    let new_head = fixture
        .state
        .git_backend
        .create_commit(
            fixture.repo,
            tree,
            &[common::Oid::new(fixture.head.clone()).unwrap()],
            git::Signature {
                name: "Test".to_owned(),
                email: "test@example.invalid".to_owned(),
            },
            "advance",
        )
        .await
        .unwrap();
    fixture
        .state
        .git_backend
        .update_ref(
            fixture.repo,
            "refs/heads/feature",
            common::Oid::new(fixture.head.clone()).unwrap(),
            new_head.clone(),
        )
        .await
        .unwrap();
    let new_head = new_head.to_string();

    assert!(matches!(
        fire(
            &fixture,
            crate::events::REPOSITORY_UPDATED_TOPIC,
            push(&fixture, &fixture.head, &new_head)
        )
        .await,
        HandlerOutcome::Handled
    ));
    let after_push = runs(&fixture).await;
    assert_eq!(
        after_push.len(),
        2,
        "a new head is a new run identity: {after_push:?}"
    );
    let old = after_push.iter().find(|run| run.0 == fixture.head).unwrap();
    let current = after_push.iter().find(|run| run.0 == new_head).unwrap();
    assert_eq!(old.1, "cancelled", "the superseded head must not publish");
    assert_eq!(current.1, "queued");
    assert_eq!(
        current.2, 1,
        "a new head does not move the marker generation"
    );
    assert_eq!(generation(&fixture).await, 1);

    assert!(matches!(
        fire(
            &fixture,
            crate::events::REPOSITORY_UPDATED_TOPIC,
            push(&fixture, &fixture.head, &new_head)
        )
        .await,
        HandlerOutcome::Handled
    ));
    assert_eq!(
        runs(&fixture).await.len(),
        2,
        "a re-delivered push creates no third run"
    );
}

#[tokio::test]
async fn target_push_requeues_the_same_head_at_its_new_merge_base() {
    let fixture = fixture(false, "Add a thing AI Review").await;
    let git = fixture.state.git_backend.as_ref();
    let base = crate::merge_requests::resolve_branch_tip(git, fixture.repo, "main")
        .await
        .unwrap();
    let intermediate = common::Oid::new(fixture.head.clone()).unwrap();
    let tree = git
        .write_tree_with_files(
            fixture.repo,
            intermediate.clone(),
            &[git::FileOp::Write {
                path: "more.txt".to_owned(),
                mode: git::FileMode::Regular,
                content: b"source-only work\n".to_vec(),
            }],
        )
        .await
        .unwrap();
    let head = git
        .create_commit(
            fixture.repo,
            tree,
            std::slice::from_ref(&intermediate),
            git::Signature {
                name: "Test".to_owned(),
                email: "test@example.invalid".to_owned(),
            },
            "source-only work",
        )
        .await
        .unwrap();
    git.update_ref(fixture.repo, "refs/heads/feature", intermediate.clone(), head.clone())
        .await
        .unwrap();
    assert!(matches!(
        fire(&fixture, crate::events::MERGE_REQUEST_OPENED_TOPIC, opened(&fixture)).await,
        HandlerOutcome::Handled
    ));

    git.update_ref(fixture.repo, "refs/heads/main", base.clone(), intermediate.clone())
        .await
        .unwrap();
    let event = serde_json::json!({
        "repo": fixture.repo.to_string(), "ref": "refs/heads/main",
        "old": base.as_str(), "new": intermediate.as_str(),
    });
    for _ in 0..2 {
        assert!(matches!(
            fire(&fixture, crate::events::REPOSITORY_UPDATED_TOPIC, event.clone()).await,
            HandlerOutcome::Handled
        ));
    }

    let snapshots: Vec<(String, String, String, i64)> = sqlx::query_as(
        "SELECT head_sha, base_sha, state, generation FROM ai_review_run WHERE mr_id = $1",
    )
    .bind(fixture.mr)
    .fetch_all(&fixture.pool)
    .await
    .unwrap();
    assert_eq!(snapshots.len(), 2, "target push must queue one replacement: {snapshots:?}");
    assert!(snapshots.contains(&(head.to_string(), base.to_string(), "cancelled".to_owned(), 1)));
    assert!(snapshots.contains(&(head.to_string(), intermediate.to_string(), "queued".to_owned(), 1)));
}

#[tokio::test]
async fn reopening_with_the_marker_queues_a_run() {
    let fixture = fixture(false, "Add a thing AI Review").await;
    fixture
        .state
        .merge_requests
        .close(fixture.mr)
        .await
        .unwrap();
    fire(
        &fixture,
        crate::events::MERGE_REQUEST_UPDATED_TOPIC,
        updated(&fixture, "closed"),
    )
    .await;
    assert_eq!(runs(&fixture).await.len(), 0);

    fixture
        .state
        .merge_requests
        .reopen(fixture.mr)
        .await
        .unwrap();
    assert!(matches!(
        fire(
            &fixture,
            crate::events::MERGE_REQUEST_UPDATED_TOPIC,
            updated(&fixture, "open")
        )
        .await,
        HandlerOutcome::Handled
    ));
    let queued = runs(&fixture).await;
    assert_eq!(
        queued.len(),
        1,
        "a reopened marked MR is queued: {queued:?}"
    );
    assert_eq!(
        (queued[0].0.as_str(), queued[0].1.as_str(), queued[0].2),
        (fixture.head.as_str(), "queued", 1)
    );
}

#[tokio::test]
async fn closing_the_merge_request_cancels_the_queued_run() {
    let fixture = fixture(false, "Add a thing AI Review").await;
    fire(
        &fixture,
        crate::events::MERGE_REQUEST_OPENED_TOPIC,
        opened(&fixture),
    )
    .await;
    fixture
        .state
        .merge_requests
        .close(fixture.mr)
        .await
        .unwrap();

    assert!(matches!(
        fire(
            &fixture,
            crate::events::MERGE_REQUEST_UPDATED_TOPIC,
            updated(&fixture, "closed")
        )
        .await,
        HandlerOutcome::Handled
    ));
    let after = runs(&fixture).await;
    assert_eq!(after.len(), 1);
    assert_eq!(
        after[0].1, "cancelled",
        "a closed merge request's queued review is cancelled"
    );
}
