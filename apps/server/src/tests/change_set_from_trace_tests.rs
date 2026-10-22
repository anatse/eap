//! `multi-repo-orchestration` 1.1 (REQ-MRO-001): the merge requests of an EngineeringChange are read as one set from the trace its tasks left,
//! with no coordinated workspace. The change is the platform's own: a proposal merged through the merge route and adopted by the queue, on three
//! repositories. The trace is the one the gateway writes when an agent opens a merge request (`agent_provenance`, action `open_merge_request`).

use super::task_binding_adoption_tests::{line, merged_change_of, Line, MergedChange};
use super::*;

fn three_repositories(backend: &str, frontend: &str, third: &str) -> Vec<Line> {
    vec![line("1.1", "Build the model", Some(backend)), line("2.1", "Add the page", Some(frontend)).after("1.1"), line("3.1", "Add the report", Some(third))]
}

async fn adopted_change() -> MergedChange {
    let change = merged_change_of(three_repositories, true, true).await;
    crate::proposal_adoption::reconcile_all_merged_proposals(&change.state).await.unwrap();
    assert_eq!(change.task_count().await, 3, "the change is adopted: one task per line");
    change
}

/// The merge request an agent run opened for the task of `number`, traced as the gateway traces it.
async fn open_traced_merge_request(change: &MergedChange, repo_id: RepoId, number: &str, branch: &str) -> (Uuid, Uuid) {
    let repository_change_id: Uuid = sqlx::query_scalar("SELECT id FROM repository_change WHERE spec_change_id = $1 AND repo_id = $2")
        .bind(change.spec_change_id).bind(repo_id.as_uuid()).fetch_one(&change.pool).await.unwrap();
    let (task_id, _, _) = change.task(number).await;
    let merge_request_id = Uuid::new_v4();
    change.state.merge_requests.create(merge_request_id, repo_id, "main", repo_id, branch, &format!("MR of {number}"), "", "trace-agent", true, None).await.unwrap();
    sqlx::query("INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, repository_change_id, agent_task_id, merge_request_id) VALUES ($1, 'trace-agent', 'agent', 'open_merge_request', $2, $3, $4, $5)")
        .bind(repo_id.as_uuid()).bind(merge_request_id.to_string()).bind(repository_change_id).bind(task_id).bind(merge_request_id)
        .execute(&change.pool).await.unwrap();
    (merge_request_id, repository_change_id)
}

async fn read_set(change: &MergedChange) -> (StatusCode, serde_json::Value) {
    let reader = authenticated_as(&change.pool, "human-reviewer").await;
    let app = build_app(change.state.clone());
    // The control: the same reader reads the graph of the same change, so a failure below is about the set and not about who asks.
    let (graph_status, graph) = get_json_as(&app, Some(&reader), &format!("/systems/{}/spec/changes/{}/work-graph", change.system_id.as_uuid(), change.slug)).await;
    assert_eq!(graph_status, StatusCode::OK, "the reader can read the change: {graph}");
    get_json_as(&app, Some(&reader), &format!("/systems/{}/spec/changes/{}/set", change.system_id.as_uuid(), change.slug)).await
}

/// REQ-MRO-001: three repositories, one merge request each, opened by the runs of the three tasks. One request answers with the three, each with
/// its repository and repository change, and a merge request that has no trace of this change is not among them.
#[tokio::test]
#[ignore = "red until multi-repo-orchestration 1.2 adds the set route; see evidence/1.1-set-from-trace.md"]
async fn the_merge_requests_of_a_change_on_three_repositories_are_read_as_one_set_from_the_trace() {
    let change = adopted_change().await;
    let mut expected = Vec::new();
    for (repo_id, number, branch) in [(change.backend, "1.1", "agent/managed/a"), (change.frontend, "2.1", "agent/managed/b"), (change.third, "3.1", "agent/managed/c")] {
        let (merge_request_id, repository_change_id) = open_traced_merge_request(&change, repo_id, number, branch).await;
        expected.push((repo_id.as_uuid().to_string(), repository_change_id.to_string(), merge_request_id.to_string()));
    }
    // A human's merge request in the same repository, opened without any trace of the change.
    change.state.merge_requests.create(Uuid::new_v4(), change.backend, "main", change.backend, "human/unrelated", "Unrelated", "", "human-reviewer", false, None).await.unwrap();

    let (status, set) = read_set(&change).await;

    assert_eq!(status, StatusCode::OK, "the set of the change is readable: {set}");
    let mut members: Vec<(String, String, String)> = set["members"].as_array().unwrap_or_else(|| panic!("the set lists its members: {set}")).iter()
        .map(|member| (member["repo_id"].as_str().unwrap_or_default().to_owned(), member["repository_change_id"].as_str().unwrap_or_default().to_owned(), member["merge_request_id"].as_str().unwrap_or_default().to_owned()))
        .collect();
    members.sort();
    expected.sort();
    assert_eq!(members, expected, "exactly the three traced merge requests, one per repository, and not the unrelated one: {set}");
}

/// REQ-MRO-001: a change whose tasks opened no merge request has an empty set, and asking for it is not an error.
#[tokio::test]
#[ignore = "red until multi-repo-orchestration 1.2 adds the set route; see evidence/1.1-set-from-trace.md"]
async fn a_change_without_a_merge_request_has_an_empty_set_and_that_is_not_an_error() {
    let change = adopted_change().await;

    let (status, set) = read_set(&change).await;

    assert_eq!(status, StatusCode::OK, "an empty set is an answer: {set}");
    assert_eq!(set["members"], serde_json::json!([]), "{set}");
}
