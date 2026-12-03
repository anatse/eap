//! `evidence-human-kinds` 4.1 (REQ-EVK-001): the approval of a specification is a statement in Evidence about the approved proposal
//! commit, written in the transaction of the execution plan. The tests run the platform's own path: the proposal is merged through the
//! merge route and `reconcile_merged_proposal` creates the plan; no plan or statement is inserted by hand.

use super::task_binding_adoption_tests::{line, merged_change_of};
use super::*;

async fn approvals_of(pool: &sqlx::PgPool, spec_change_id: Uuid) -> Vec<(String, String, serde_json::Value)> {
    sqlx::query_as("SELECT subject_ref, produced_by_kind, predicate FROM evidence WHERE predicate_type = 'spec.approved' AND predicate->>'spec_change_id' = $1 ORDER BY produced_at, id")
        .bind(spec_change_id.to_string())
        .fetch_all(pool)
        .await
        .unwrap()
}

async fn plan_commits(pool: &sqlx::PgPool, spec_change_id: Uuid) -> Vec<String> {
    sqlx::query_scalar("SELECT approved_proposal_commit_sha FROM spec_execution_plan WHERE spec_change_id = $1 ORDER BY version")
        .bind(spec_change_id)
        .fetch_all(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn the_plan_of_a_merged_proposal_comes_with_the_statement_that_the_specification_was_approved() {
    let change = merged_change_of(|backend, _frontend, _third| vec![line("1.1", "Build the model", Some(backend))], false, false).await;
    // The merge route reconciles the proposal itself; calling it again below is the redelivery.
    let commits = plan_commits(&change.pool, change.spec_change_id).await;
    assert_eq!(commits.len(), 1, "the reconcile created the plan");
    let approvals = approvals_of(&change.pool, change.spec_change_id).await;
    assert_eq!(approvals.len(), 1, "one plan, one approval: {approvals:?}");
    let (subject, produced_by, predicate) = &approvals[0];
    assert_eq!(subject, &commits[0], "the statement is about the approved proposal commit of the plan");
    assert_eq!(produced_by, "human");
    assert_eq!(predicate["author_kind"], "human");
    assert_eq!(predicate["proposal_merge_request_id"], change.merge_request_id.to_string());

    crate::proposal_adoption::reconcile_merged_proposal(&change.state, change.merge_request_id).await.unwrap();
    assert_eq!(approvals_of(&change.pool, change.spec_change_id).await.len(), 1, "the same approved version again adds no row");
}
