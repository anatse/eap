//! `managed-mr-ai-review` task 1.6 (REQ-CR-014, D6): a reviewer run publishes its findings over
//! its own Agent Run, bound to the job identity (MR, head SHA, generation) its task was given —
//! no conversation session, and no argument can retarget the result.

use super::*;
use metadata::{AiReviewReviewerJob, AiReviewReviewerKind, AiReviewReviewerRepository, AiReviewRuleRepository, PostgresAiReviewReviewerRepository, PostgresAiReviewRuleRepository};

#[tokio::test]
async fn a_reviewer_run_publishes_its_findings_for_its_own_bound_identity() {
    let repo_root = tempfile::tempdir().unwrap();
    let state = test_state_real_db(repo_root.path()).await;
    let pool = state.db_pool.clone();
    let org_id = common::OrgId::generate();
    state.organizations.create_organization(org_id, None, "Review Org", common::OrgSlug::new(format!("review_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
    let repo_id = create_repo_in_org(&state, org_id, &format!("review-{}", Uuid::new_v4().simple())).await;
    bind_and_invalidate(&state, org_id, "review-agent", metadata::Role::Developer, metadata::Effect::Allow).await;

    let mr_id = Uuid::new_v4();
    state.merge_requests.create(mr_id, repo_id, "master", repo_id, "feature", "AI Review", "", "alice", false, None).await.unwrap();
    let generation = PostgresAiReviewRuleRepository::new(pool.clone()).observe_title(repo_id, mr_id, true).await.unwrap().generation;
    let operations = state.spec.ensure_operations_change(repo_id).await.unwrap();
    let task_id = Uuid::new_v4();
    state
        .agent_tasks
        .create(task_id, repo_id, "Review the merge request", "read-only review", metadata::AgentTaskPriority::Normal, "alice", None, Some(operations.id), &["reviewer".to_owned()])
        .await
        .unwrap();
    let reviewers = PostgresAiReviewReviewerRepository::new(pool.clone());
    let job = AiReviewReviewerJob { repo_id, mr_id, head_sha: "a".repeat(40), generation, kind: AiReviewReviewerKind::Reviewer, position: 1, agent_task_id: task_id };
    reviewers.create_job(&job).await.unwrap();

    let agent_token = auth::pat::create_agent(&pool, "review-agent", "reviewer", None).await.unwrap();
    let agent = format!("Bearer {}", agent_token.token);
    let app = build_app(state.clone());

    let created = mcp_call_tool(&app, &mcp_initialize(&app).await, Some(&agent), "create_agent_run", serde_json::json!({ "repo_id": repo_id.as_uuid(), "harness": "review-test", "agent_task_id": task_id, "repository_change_id": operations.id })).await;
    let run_id = Uuid::parse_str(created["result"]["structuredContent"]["id"].as_str().unwrap_or_else(|| panic!("create_agent_run failed: {created}"))).unwrap();
    let grant = format!("Bearer {}", created["result"]["structuredContent"]["grant_token"].as_str().unwrap());

    let published = mcp_call_tool(&app, &mcp_initialize(&app).await, Some(&grant), "publish_reviewer_result", serde_json::json!({
        "repo_id": repo_id.as_uuid(),
        "agent_run_id": run_id,
        "body": "crates/x.rs:10 — a real finding",
    })).await;
    let structured = &published["result"]["structuredContent"];
    assert!(structured.is_object(), "the reviewer run must publish its findings: {published}");
    assert_eq!(structured["mr_id"], mr_id.to_string());
    assert_eq!(structured["generation"], generation);
    assert_eq!(structured["kind"], "reviewer");
    assert_eq!(structured["position"], 1);

    let stored = reviewers.list_results(repo_id, mr_id, &job.head_sha, generation).await.unwrap();
    assert_eq!(stored.len(), 1, "the result is durable and keyed by the job's generation");
    assert_eq!(stored[0].body, "crates/x.rs:10 — a real finding");

    // A run with no reviewer job has nowhere to publish: the channel is the task binding, not the
    // caller's arguments.
    let stray = mcp_call_tool(&app, &mcp_initialize(&app).await, Some(&agent), "create_agent_run", serde_json::json!({ "repo_id": repo_id.as_uuid(), "harness": "review-stray" })).await;
    let stray_run = Uuid::parse_str(stray["result"]["structuredContent"]["id"].as_str().unwrap()).unwrap();
    let stray_grant = format!("Bearer {}", stray["result"]["structuredContent"]["grant_token"].as_str().unwrap());
    let refused = mcp_call_tool(&app, &mcp_initialize(&app).await, Some(&stray_grant), "publish_reviewer_result", serde_json::json!({
        "repo_id": repo_id.as_uuid(),
        "agent_run_id": stray_run,
        "body": "unbound finding",
    })).await;
    assert!(refused["error"].is_object(), "an unbound run must not publish: {refused}");
}
