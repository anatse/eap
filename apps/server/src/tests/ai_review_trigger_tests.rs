//! `managed-mr-ai-review` task 5.5: only a selected managed process may dispatch a review.

use super::*;
use crate::ai_review_trigger::{AiReviewTriggerDeps, handle};
use crate::dlq::HandlerOutcome;
use metadata::{AiReviewRuleRepository, PostgresAiReviewRuleRepository};

struct Fixture {
    state: AppState,
    pool: sqlx::PgPool,
    org_id: common::OrgId,
    repo: RepoId,
    mr: Uuid,
    head: String,
    _repo_root: tempfile::TempDir,
}

async fn fixture(draft: bool, title: &str) -> Fixture {
    let repo_root = tempfile::tempdir().unwrap();
    let state = test_state_real_db(repo_root.path()).await;
    let pool = state.db_pool.clone();
    let org_id = common::OrgId::generate();
    state
        .organizations
        .create_organization(
            org_id,
            None,
            "Review Trigger",
            common::OrgSlug::new(format!("review_trigger_{}", Uuid::new_v4().simple())).unwrap(),
        )
        .await
        .unwrap();
    let repo = create_repo_in_org(
        &state,
        org_id,
        &format!("trigger-{}", Uuid::new_v4().simple()),
    )
    .await;
    let disk = state.storage.repo_dir(repo);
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
                path: "feature.txt".into(),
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
                name: "Test".into(),
                email: "test@example.invalid".into(),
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
    Fixture {
        state,
        pool,
        org_id,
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

async fn run_rows(f: &Fixture) -> Vec<(Uuid, Option<Uuid>, Option<i32>, String)> {
    sqlx::query_as("SELECT id, process_id, process_version, state FROM ai_review_run WHERE repo_id = $1 AND mr_id = $2 ORDER BY created_at, id")
        .bind(f.repo.as_uuid()).bind(f.mr).fetch_all(&f.pool).await.unwrap()
}

#[tokio::test]
async fn title_marker_does_not_create_a_run_or_change_review_history() {
    let f = fixture(false, "AI Review: still just a title").await;
    let event = opened(&f);
    for _ in 0..2 {
        assert!(matches!(
            fire(&f, crate::events::MERGE_REQUEST_OPENED_TOPIC, event.clone()).await,
            HandlerOutcome::Handled
        ));
    }
    assert!(run_rows(&f).await.is_empty());
    assert!(
        f.state
            .commit_comments
            .list_comments_for_mr(f.mr)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn process_tag_dispatches_without_repo_rule_and_repeated_push_keeps_one_identity() {
    let f = fixture(false, "A normal merge request").await;
    let profile = sqlx::query_scalar::<_, Uuid>("INSERT INTO catalog_entity (org_id, kind, slug, current_version, created_by) VALUES ($1, 'profile', $2, 1, 'test') RETURNING id")
        .bind(f.org_id.as_uuid()).bind(format!("reviewer-{}", Uuid::new_v4().simple())).fetch_one(&f.pool).await.unwrap();
    sqlx::query(r#"INSERT INTO catalog_entity_version (entity_id, version, body, changed_by) VALUES ($1, 1, '{"ready":true}'::jsonb, 'test')"#)
        .bind(profile).execute(&f.pool).await.unwrap();
    let rules = PostgresAiReviewRuleRepository::new(f.pool.clone());
    let process = rules
        .save_process(metadata::AiReviewProcessConfig {
            preflight: None,
            org_id: Some(f.org_id.as_uuid()),
            repo_id: None,
            tag: "managed-review".to_owned(),
            stages: vec![metadata::AiReviewProcessStage {
                profiles: vec![profile],
                mode: metadata::AiReviewSequenceMode::Parallel,
            }],
            tree: None,
            supervisor_profile_id: profile,
            updated_by: "test".to_owned(),
        })
        .await
        .unwrap();
    f.state
        .merge_requests
        .update_fields_with_tags(f.mr, None, None, Some(&["managed-review".to_owned()]))
        .await
        .unwrap();
    assert!(matches!(
        fire(&f, crate::events::MERGE_REQUEST_OPENED_TOPIC, opened(&f)).await,
        HandlerOutcome::Handled
    ));
    let first = run_rows(&f).await;
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].1, Some(process.id));
    assert_eq!(first[0].2, Some(process.version));
    let push = serde_json::json!({"repo": f.repo.to_string(), "ref": "refs/heads/feature", "old": f.head, "new": f.head});
    assert!(matches!(
        fire(&f, crate::events::REPOSITORY_UPDATED_TOPIC, push).await,
        HandlerOutcome::Handled
    ));
    assert_eq!(run_rows(&f).await, first);
    assert!(
        f.state
            .commit_comments
            .list_comments_for_mr(f.mr)
            .await
            .unwrap()
            .is_empty()
    );
}
