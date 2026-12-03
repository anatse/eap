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
    change.state.merge_requests.create(merge_request_id, repo_id, "main", repo_id, branch, &format!("MR of {number}"), "", "trace-agent", false, None).await.unwrap();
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
async fn a_change_without_a_merge_request_has_an_empty_set_and_that_is_not_an_error() {
    let change = adopted_change().await;

    let (status, set) = read_set(&change).await;

    assert_eq!(status, StatusCode::OK, "an empty set is an answer: {set}");
    assert_eq!(set["members"], serde_json::json!([]), "{set}");
}

async fn set_status(change: &MergedChange, merge_request_id: Uuid, status: &str) {
    sqlx::query("UPDATE merge_request SET status = $2 WHERE id = $1").bind(merge_request_id).bind(status).execute(&change.pool).await.unwrap();
}

/// The same merge requests read as a set of a coordinated workspace: the rows `create_workspace` and `open_change_set` leave, read through the route that
/// carries a change with its workspaces.
async fn read_workspace_set(change: &MergedChange, members: &[(RepoId, Uuid, Uuid)]) -> serde_json::Value {
    let workspace_id = Uuid::new_v4();
    sqlx::query("INSERT INTO agent_workspace (id, system_id, spec_change_id, workspace_key, branch_prefix, status, created_by) VALUES ($1, $2, $3, 'parity', 'agent/workspace', 'READY', 'human-reviewer')")
        .bind(workspace_id).bind(change.system_id.as_uuid()).bind(change.spec_change_id).execute(&change.pool).await.unwrap();
    for (repo_id, repository_change_id, merge_request_id) in members {
        sqlx::query("INSERT INTO agent_workspace_repository (workspace_id, repository_change_id, repo_id, branch_name, status, merge_request_id, mr_status) VALUES ($1, $2, $3, 'agent/workspace/x', 'CREATED', $4, 'OPENED')")
            .bind(workspace_id).bind(repository_change_id).bind(repo_id.as_uuid()).bind(merge_request_id).execute(&change.pool).await.unwrap();
    }
    let reader = authenticated_as(&change.pool, "human-reviewer").await;
    let app = build_app(change.state.clone());
    let (status, body) = get_json_as(&app, Some(&reader), &format!("/systems/{}/spec/changes/{}", change.system_id.as_uuid(), change.slug)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["workspaces"].as_array().and_then(|all| all.iter().find(|workspace| workspace["id"] == workspace_id.to_string())).cloned().unwrap_or_else(|| panic!("the workspace is on the change: {body}"))
}

/// REQ-MRO-002: two sets that hold the same merge requests in the same states read the same, whichever way they were made. One merge request is merged,
/// so the answer is not the trivial one.
#[tokio::test]
async fn a_set_from_the_trace_and_a_set_from_a_workspace_with_the_same_merge_requests_read_the_same() {
    let change = adopted_change().await;
    let mut workspace_members = Vec::new();
    let mut backend_request = None;
    for (repo_id, number, branch) in [(change.backend, "1.1", "agent/managed/a"), (change.frontend, "2.1", "agent/managed/b"), (change.third, "3.1", "agent/managed/c")] {
        let (merge_request_id, repository_change_id) = open_traced_merge_request(&change, repo_id, number, branch).await;
        workspace_members.push((repo_id, repository_change_id, merge_request_id));
        backend_request.get_or_insert(merge_request_id);
    }
    set_status(&change, backend_request.unwrap(), "merged").await;

    let (status, from_trace) = read_set(&change).await;
    let from_workspace = read_workspace_set(&change, &workspace_members).await;

    assert_eq!(status, StatusCode::OK, "{from_trace}");
    assert_eq!(from_trace["readiness"], "PARTIALLY_MERGED", "one of three merged: {from_trace}");
    assert_eq!(from_trace["readiness"], from_workspace["readiness"], "trace {from_trace} workspace {from_workspace}");
    assert_eq!(from_trace["outstanding"], from_workspace["outstanding"], "the same repositories are outstanding for the same reasons");
}

/// REQ-MRO-001: a merge request traced to another change is not in this change's set, even in the same repository.
#[tokio::test]
async fn a_merge_request_traced_to_another_change_is_not_in_the_set() {
    let change = adopted_change().await;
    let other = adopted_change().await;
    let (own, _) = open_traced_merge_request(&change, change.backend, "1.1", "agent/managed/own").await;
    let (foreign, _) = open_traced_merge_request(&other, other.backend, "1.1", "agent/managed/foreign").await;

    let (status, set) = read_set(&change).await;

    assert_eq!(status, StatusCode::OK, "{set}");
    let ids: Vec<&str> = set["members"].as_array().unwrap().iter().filter_map(|member| member["merge_request_id"].as_str()).collect();
    assert_eq!(ids, vec![own.to_string().as_str()], "only the merge request traced to this change (not {foreign}): {set}");
}

/// MRO-D4: a merge request closed without merging is shown with its status and blocks nothing; its repository, with no live merge request, is named as
/// one that has none yet.
#[tokio::test]
async fn a_closed_merge_request_is_listed_and_its_repository_is_named_as_having_none() {
    let change = adopted_change().await;
    let (closed, _) = open_traced_merge_request(&change, change.backend, "1.1", "agent/managed/closed").await;
    set_status(&change, closed, "closed").await;

    let (status, set) = read_set(&change).await;

    assert_eq!(status, StatusCode::OK, "{set}");
    assert_eq!(set["members"][0]["merge_request_status"], "closed", "the closed merge request is shown: {set}");
    let backend = change.backend.as_uuid().to_string();
    let states: Vec<(&str, &str)> = set["outstanding"].as_array().unwrap().iter().map(|entry| (entry["repo_id"].as_str().unwrap(), entry["state"].as_str().unwrap())).collect();
    assert!(states.contains(&(backend.as_str(), "NO_MERGE_REQUEST")), "a repository whose only merge request is closed has none that lives: {set}");
    assert!(!states.iter().any(|(_, state)| *state == "CLOSED"), "a closed merge request is not an outstanding one in a set from the trace: {set}");
}

/// The other half of MRO-D4, so that a set from a workspace is not quietly read like a set from the trace: a merge request closed without merging
/// leaves the repository of a workspace set unfinished.
#[tokio::test]
async fn a_closed_merge_request_still_blocks_a_set_from_a_workspace() {
    let change = adopted_change().await;
    let (closed, repository_change_id) = open_traced_merge_request(&change, change.backend, "1.1", "agent/managed/closed").await;
    set_status(&change, closed, "closed").await;

    let workspace = read_workspace_set(&change, &[(change.backend, repository_change_id, closed)]).await;

    let states: Vec<&str> = workspace["outstanding"].as_array().unwrap().iter().filter_map(|entry| entry["state"].as_str()).collect();
    assert_eq!(states, vec!["CLOSED"], "{workspace}");
    assert_eq!(workspace["readiness"], "BLOCKED", "{workspace}");
}

async fn single_repository_change() -> MergedChange {
    let change = super::task_binding_adoption_tests::merged_change_of(|_, _, _| vec![line("1.1", "Build the model", None)], false, false).await;
    crate::proposal_adoption::reconcile_all_merged_proposals(&change.state).await.unwrap();
    assert_eq!(change.task_count().await, 1);
    change
}

/// A branch with a commit of its own in the backend repository, so that the merge request on it has a source the Merge Gate can read.
async fn push_branch_with_a_commit(change: &MergedChange, branch: &str) {
    push_branch_in(change, change.backend, branch, &format!("{branch}.txt"), "change\n").await;
}

/// A branch off `main` of `repo_id` with one file written on it.
async fn push_branch_in(change: &MergedChange, repo_id: RepoId, branch: &str, path: &str, content: &str) {
    let base = crate::merge_requests::resolve_branch_tip(change.state.git_backend.as_ref(), repo_id, "main").await.unwrap();
    let tree = change.state.git_backend.write_tree_with_files(repo_id, base.clone(), &[git::FileOp::Write { path: path.into(), mode: git::FileMode::Regular, content: content.as_bytes().to_vec() }]).await.unwrap();
    let commit = change.state.git_backend.create_commit(repo_id, tree, std::slice::from_ref(&base), git::Signature { name: "trace-agent".into(), email: "agent@example.invalid".into() }, "work").await.unwrap();
    change.state.git_backend.update_ref(repo_id, &format!("refs/heads/{branch}"), common::Oid::new("0".repeat(40)).unwrap(), commit).await.unwrap();
}

/// REQ-MRO-002 on the real Merge Gate: a merge request whose gate allows it makes the set READY and is listed as OPEN, and one the gate refuses (here a
/// task linked to it is not closed) blocks the set and keeps the gate's own reason.
#[tokio::test]
async fn a_set_whose_gate_allows_its_merge_request_is_ready_and_one_the_gate_refuses_is_blocked_with_its_reason() {
    let change = single_repository_change().await;
    push_branch_with_a_commit(&change, "agent/managed/ready").await;
    let (merge_request_id, _) = open_traced_merge_request(&change, change.backend, "1.1", "agent/managed/ready").await;

    let (status, ready) = read_set(&change).await;

    assert_eq!(status, StatusCode::OK, "{ready}");
    assert_eq!(ready["readiness"], "READY", "an open merge request the gate allows: {ready}");
    assert_eq!(ready["outstanding"][0]["state"], "OPEN", "{ready}");

    let (task_id, _, _) = change.task("1.1").await;
    sqlx::query("UPDATE agent_task SET merge_request_id = $2 WHERE id = $1").bind(task_id).bind(merge_request_id).execute(&change.pool).await.unwrap();
    let (_, blocked) = read_set(&change).await;
    assert_eq!(blocked["readiness"], "BLOCKED", "{blocked}");
    let reasons = blocked["outstanding"][0]["reasons"].to_string();
    assert!(reasons.contains("linked task not yet closed"), "the gate's own reason is kept: {blocked}");
}

// ---- the MCP tool: the same set, read by an agent ---------------------------------------------------------------------------

async fn read_set_by_mcp(change: &MergedChange, subject: &str) -> serde_json::Value {
    let app = build_app(change.state.clone());
    let session = mcp_initialize(&app).await;
    let bearer = super::task_binding_adoption_tests::bearer_of(&change.pool, subject).await;
    mcp_call_tool(&app, &session, Some(&bearer), "get_change_set", serde_json::json!({ "system_id": change.system_id.as_uuid(), "slug": change.slug })).await
}

async fn read_set_by_rest(change: &MergedChange, subject: &str) -> serde_json::Value {
    let reader = authenticated_as(&change.pool, subject).await;
    let app = build_app(change.state.clone());
    let (status, body) = get_json_as(&app, Some(&reader), &format!("/systems/{}/spec/changes/{}/set", change.system_id.as_uuid(), change.slug)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

/// REQ-MRO-001, REQ-MRO-002: the tool and the route are one reading. A set whose gate allows its merge request, and then one the gate refuses, read the same on both
/// surfaces: the members, the readiness, and the gate's own reasons.
#[tokio::test]
async fn the_mcp_tool_reads_the_set_the_rest_route_reads_ready_and_blocked() {
    let change = single_repository_change().await;
    push_branch_with_a_commit(&change, "agent/managed/ready").await;
    let (merge_request_id, _) = open_traced_merge_request(&change, change.backend, "1.1", "agent/managed/ready").await;

    let rest = read_set_by_rest(&change, "human-reviewer").await;
    let mcp = read_set_by_mcp(&change, "human-reviewer").await;
    assert_eq!(rest["readiness"], "READY", "{rest}");
    assert_eq!(output(&mcp), rest, "the same set on both surfaces: {mcp}");

    let (task_id, _, _) = change.task("1.1").await;
    sqlx::query("UPDATE agent_task SET merge_request_id = $2 WHERE id = $1").bind(task_id).bind(merge_request_id).execute(&change.pool).await.unwrap();
    let rest = read_set_by_rest(&change, "human-reviewer").await;
    let mcp = read_set_by_mcp(&change, "human-reviewer").await;
    assert_eq!(rest["readiness"], "BLOCKED", "{rest}");
    assert_eq!(output(&mcp), rest, "the gate's reasons are the same on both surfaces: {mcp}");

    // MRO-D4 on both surfaces: the merge request is closed without merging, it is listed and the repository is named as having none.
    set_status(&change, merge_request_id, "closed").await;
    let rest = read_set_by_rest(&change, "human-reviewer").await;
    let mcp = read_set_by_mcp(&change, "human-reviewer").await;
    assert_eq!(rest["outstanding"][0]["state"], "NO_MERGE_REQUEST", "{rest}");
    assert_eq!(output(&mcp), rest, "a closed merge request reads the same on both surfaces: {mcp}");
}

/// A caller who cannot read one repository gets the set without it, with the omission counted, on both surfaces.
#[tokio::test]
async fn a_caller_who_cannot_read_a_repository_gets_the_set_without_it_and_the_omission_counted() {
    let change = adopted_change().await;
    for (repo_id, number, branch) in [(change.backend, "1.1", "agent/managed/a"), (change.frontend, "2.1", "agent/managed/b"), (change.third, "3.1", "agent/managed/c")] {
        open_traced_merge_request(&change, repo_id, number, branch).await;
    }
    bind_and_invalidate(&change.state, change.system_id, "limited", metadata::Role::Reader, metadata::Effect::Allow).await;
    bind_repo_and_invalidate(&change.state, change.system_id, change.frontend, "limited", metadata::Role::Reader, metadata::Effect::Deny).await;

    let rest = read_set_by_rest(&change, "limited").await;
    let mcp = read_set_by_mcp(&change, "limited").await;

    assert_eq!(rest["omitted_repositories"], 1, "{rest}");
    let repos: Vec<&str> = rest["members"].as_array().unwrap().iter().filter_map(|member| member["repo_id"].as_str()).collect();
    assert_eq!(repos.len(), 2, "the repository the caller cannot read is not listed: {rest}");
    assert!(!repos.contains(&change.frontend.as_uuid().to_string().as_str()), "{rest}");
    // The branches of these merge requests do not exist, so the gate cannot be evaluated and each surface words that error its own way: the reasons are left
    // out of this comparison (the test above compares them where the gate does answer).
    let states = |set: &serde_json::Value| -> Vec<(String, String)> { set["outstanding"].as_array().unwrap().iter().map(|entry| (entry["repo_id"].to_string(), entry["state"].to_string())).collect() };
    let mcp = output(&mcp);
    assert_eq!((&mcp["members"], &mcp["readiness"], &mcp["omitted_repositories"], states(&mcp)), (&rest["members"], &rest["readiness"], &rest["omitted_repositories"], states(&rest)), "the same on the MCP surface: {mcp}");
}

#[tokio::test]
async fn the_mcp_tool_names_a_change_the_system_does_not_have() {
    let change = adopted_change().await;
    let app = build_app(change.state.clone());
    let session = mcp_initialize(&app).await;
    let bearer = super::task_binding_adoption_tests::bearer_of(&change.pool, "human-reviewer").await;
    let called = mcp_call_tool(&app, &session, Some(&bearer), "get_change_set", serde_json::json!({ "system_id": change.system_id.as_uuid(), "slug": "no-such-change" })).await;
    assert!(called["error"]["message"].as_str().is_some_and(|message| message.contains("no-such-change")), "{called}");
}

/// REQ-MRO-001, "through its tasks or through the trace": a merge request that only a task of the change is linked to, with no `agent_provenance` row, is in the set.
#[tokio::test]
async fn a_merge_request_that_only_a_task_is_linked_to_is_in_the_set() {
    let change = single_repository_change().await;
    let merge_request_id = Uuid::new_v4();
    change.state.merge_requests.create(merge_request_id, change.backend, "main", change.backend, "agent/managed/linked", "Linked", "", "trace-agent", false, None).await.unwrap();
    let (task_id, _, _) = change.task("1.1").await;
    sqlx::query("UPDATE agent_task SET merge_request_id = $2 WHERE id = $1").bind(task_id).bind(merge_request_id).execute(&change.pool).await.unwrap();

    let set = read_set_by_rest(&change, "human-reviewer").await;

    let ids: Vec<&str> = set["members"].as_array().unwrap().iter().filter_map(|member| member["merge_request_id"].as_str()).collect();
    assert_eq!(ids, vec![merge_request_id.to_string().as_str()], "{set}");
}

/// The members follow the order `scope.yaml` declared (`repository_change.position`), not the order of the ids of the repositories.
#[tokio::test]
async fn the_members_follow_the_order_scope_declared_and_not_the_order_of_the_ids() {
    let change = adopted_change().await;
    let mut opened = Vec::new();
    for (repo_id, number, branch) in [(change.backend, "1.1", "agent/managed/a"), (change.frontend, "2.1", "agent/managed/b"), (change.third, "3.1", "agent/managed/c")] {
        let (merge_request_id, _) = open_traced_merge_request(&change, repo_id, number, branch).await;
        opened.push((repo_id, merge_request_id));
    }
    // Declared the other way round: the third repository first, the backend last.
    for (position, repo_id) in [(0, change.third), (1, change.frontend), (2, change.backend)] {
        sqlx::query("UPDATE repository_change SET position = $3 WHERE spec_change_id = $1 AND repo_id = $2").bind(change.spec_change_id).bind(repo_id.as_uuid()).bind(position).execute(&change.pool).await.unwrap();
    }

    let set = read_set_by_rest(&change, "human-reviewer").await;

    let order: Vec<String> = set["members"].as_array().unwrap().iter().filter_map(|member| member["repo_id"].as_str().map(str::to_owned)).collect();
    let expected: Vec<String> = [change.third, change.frontend, change.backend].iter().map(|repo| repo.as_uuid().to_string()).collect();
    assert_eq!(order, expected, "{set}");
}

/// `multi-repo-orchestration` 2.1 (REQ-MRO-003): the edges the merge order follows are the dependencies the adoption wrote between the tasks of
/// different repositories, read as the repository of the dependent task and the repository of the task it waits for.
#[tokio::test]
async fn the_edges_between_repositories_are_the_dependencies_between_their_tasks() {
    let change = adopted_change().await;

    let edges = change.state.spec.merge_edges(change.spec_change_id).await.unwrap();

    assert_eq!(edges, vec![spec::merge_order::MergeEdge { dependent: change.frontend.as_uuid(), prerequisite: change.backend.as_uuid() }], "the frontend page waits for the backend model, and the unrelated third repository has no edge");
    let order = spec::merge_order::merge_order(&[change.backend.as_uuid(), change.frontend.as_uuid(), change.third.as_uuid()], &edges).unwrap();
    assert_eq!(order, vec![change.backend.as_uuid(), change.frontend.as_uuid(), change.third.as_uuid()]);
    // Declared the other way round, the edge still puts the backend ahead of the frontend.
    let order = spec::merge_order::merge_order(&[change.frontend.as_uuid(), change.third.as_uuid(), change.backend.as_uuid()], &edges).unwrap();
    assert_eq!(order, vec![change.third.as_uuid(), change.backend.as_uuid(), change.frontend.as_uuid()]);
}

// ---- 2.2: the set merged by one operation ------------------------------------------------------------------------------------

/// A merge request in each of the three repositories, every one mergeable. The frontend page waits for the backend model (the edge of the adoption).
/// Returns the merge requests as (repo, merge request).
async fn three_mergeable_merge_requests(change: &MergedChange) -> Vec<(RepoId, Uuid)> {
    seed_main(change, change.frontend).await;
    seed_main(change, change.third).await;
    let mut opened = Vec::new();
    for (repo_id, number, branch) in [(change.backend, "1.1", "agent/managed/a"), (change.frontend, "2.1", "agent/managed/b"), (change.third, "3.1", "agent/managed/c")] {
        push_branch_in(change, repo_id, branch, &format!("{branch}.txt"), "change\n").await;
        opened.push((repo_id, open_traced_merge_request(change, repo_id, number, branch).await.0));
    }
    opened
}

/// `main` with one empty commit in a repository that has none yet (the fixture seeds the backend only).
async fn seed_main(change: &MergedChange, repo_id: RepoId) {
    let checkout = tempfile::tempdir().unwrap();
    let path = checkout.path().to_string_lossy().into_owned();
    run_git(&["init", "-b", "main"], &path).await;
    run_git(&["config", "user.name", "Integration Test"], &path).await;
    run_git(&["config", "user.email", "integration@example.invalid"], &path).await;
    run_git(&["commit", "--allow-empty", "-m", "initial"], &path).await;
    run_git(&["remote", "add", "origin", &change.state.storage.repo_dir(repo_id).to_string_lossy()], &path).await;
    run_git(&["push", "origin", "HEAD:refs/heads/main"], &path).await;
}

async fn declare_positions(change: &MergedChange, order: [RepoId; 3]) {
    for (position, repo_id) in order.iter().enumerate() {
        sqlx::query("UPDATE repository_change SET position = $3 WHERE spec_change_id = $1 AND repo_id = $2").bind(change.spec_change_id).bind(repo_id.as_uuid()).bind(position as i32).execute(&change.pool).await.unwrap();
    }
}

async fn status_of(change: &MergedChange, merge_request_id: Uuid) -> String {
    sqlx::query_scalar("SELECT status FROM merge_request WHERE id = $1").bind(merge_request_id).fetch_one(&change.pool).await.unwrap()
}

async fn merge_set(change: &MergedChange, body: serde_json::Value) -> (StatusCode, serde_json::Value) {
    let writer = authenticated_as(&change.pool, "human-reviewer").await;
    let app = build_app(change.state.clone());
    post_json_as(&app, Some(&writer), &format!("/systems/{}/spec/changes/{}/set/merge", change.system_id.as_uuid(), change.slug), body).await
}

fn uuids(value: &serde_json::Value) -> Vec<String> {
    value.as_array().unwrap_or_else(|| panic!("a list of repositories: {value}")).iter().map(|repo| repo.as_str().unwrap_or_default().to_owned()).collect()
}

/// REQ-MRO-003, REQ-MRO-004: the set merges in the order of the dependencies and not in the order of `position`. The positions declare the frontend
/// first, the backend last; the frontend waits for the backend, so the backend merges before it, and the repository nothing waits for keeps its place.
#[tokio::test]
async fn a_set_merges_in_the_order_of_the_dependencies_and_not_the_order_of_position() {
    let change = adopted_change().await;
    let opened = three_mergeable_merge_requests(&change).await;
    declare_positions(&change, [change.frontend, change.third, change.backend]).await;

    let (status, merged) = merge_set(&change, serde_json::json!({})).await;

    assert_eq!(status, StatusCode::OK, "{merged}");
    let expected: Vec<String> = [change.third, change.backend, change.frontend].iter().map(|repo| repo.as_uuid().to_string()).collect();
    assert_eq!(uuids(&merged["merged"]), expected, "the third repository is free and first by position; the backend goes before the frontend that waits for it: {merged}");
    assert_eq!(merged["readiness"], "MERGED", "{merged}");
    for (_, merge_request_id) in opened {
        assert_eq!(status_of(&change, merge_request_id).await, "merged");
    }
}

/// REQ-MRO-004: a set with a repository the gate blocks is refused before any repository merges, and the blocking repository is named.
#[tokio::test]
async fn a_set_that_is_not_ready_merges_nothing() {
    let change = adopted_change().await;
    let opened = three_mergeable_merge_requests(&change).await;
    let (task_id, _, _) = change.task("3.1").await;
    sqlx::query("UPDATE agent_task SET merge_request_id = $2 WHERE id = $1").bind(task_id).bind(opened[2].1).execute(&change.pool).await.unwrap();

    let (status, refused) = merge_set(&change, serde_json::json!({})).await;

    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert!(refused.to_string().contains(&change.third.as_uuid().to_string()), "the blocking repository is named: {refused}");
    for (_, merge_request_id) in opened {
        assert_eq!(status_of(&change, merge_request_id).await, "open", "nothing merged");
    }
}

/// REQ-MRO-003: asking for the frontend alone while the backend it waits for is not merged is refused naming the backend; asking for the backend works,
/// and then the frontend does.
#[tokio::test]
async fn a_repository_cannot_merge_before_the_one_it_waits_for() {
    let change = adopted_change().await;
    let opened = three_mergeable_merge_requests(&change).await;

    let (status, refused) = merge_set(&change, serde_json::json!({ "repo_id": change.frontend.as_uuid() })).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert!(refused.to_string().contains(&change.backend.as_uuid().to_string()), "the repository to merge first is named: {refused}");
    assert_eq!(status_of(&change, opened[1].1).await, "open");

    let (status, merged) = merge_set(&change, serde_json::json!({ "repo_id": change.backend.as_uuid() })).await;
    assert_eq!(status, StatusCode::OK, "{merged}");
    assert_eq!(uuids(&merged["merged"]), vec![change.backend.as_uuid().to_string()], "only the repository asked for: {merged}");
    assert_eq!(status_of(&change, opened[2].1).await, "open", "the third was not asked for");

    let (status, merged) = merge_set(&change, serde_json::json!({ "repo_id": change.frontend.as_uuid() })).await;
    assert_eq!(status, StatusCode::OK, "{merged}");
}

/// REQ-MRO-004: a merge that fails in the second repository stops there, the third is untouched, the first stays merged and is not rolled back; the
/// repeat skips the merged one and goes on from the one that failed.
#[tokio::test]
async fn the_merge_stops_at_the_first_failure_and_the_repeat_goes_on_from_the_unmerged() {
    let change = adopted_change().await;
    // The frontend branch and the head of the frontend both add the same file with different content: a real conflict at the moment of the merge.
    seed_main(&change, change.frontend).await;
    seed_main(&change, change.third).await;
    push_branch_in(&change, change.backend, "agent/managed/a", "a.txt", "change\n").await;
    push_branch_in(&change, change.frontend, "agent/managed/b", "clash.txt", "from the branch\n").await;
    push_branch_in(&change, change.third, "agent/managed/c", "c.txt", "change\n").await;
    let mut opened = Vec::new();
    for (repo_id, number, branch) in [(change.backend, "1.1", "agent/managed/a"), (change.frontend, "2.1", "agent/managed/b"), (change.third, "3.1", "agent/managed/c")] {
        opened.push(open_traced_merge_request(&change, repo_id, number, branch).await.0);
    }
    let main_before = crate::merge_requests::resolve_branch_tip(change.state.git_backend.as_ref(), change.frontend, "main").await.unwrap();
    let tree = change.state.git_backend.write_tree_with_files(change.frontend, main_before.clone(), &[git::FileOp::Write { path: "clash.txt".into(), mode: git::FileMode::Regular, content: b"from main\n".to_vec() }]).await.unwrap();
    let head = change.state.git_backend.create_commit(change.frontend, tree, std::slice::from_ref(&main_before), git::Signature { name: "t".into(), email: "t@example.invalid".into() }, "clash").await.unwrap();
    change.state.git_backend.update_ref(change.frontend, "refs/heads/main", main_before.clone(), head.clone()).await.unwrap();

    let (status, stopped) = merge_set(&change, serde_json::json!({})).await;

    assert_eq!(status, StatusCode::CONFLICT, "{stopped}");
    assert_eq!(uuids(&stopped["merged"]), vec![change.backend.as_uuid().to_string()], "{stopped}");
    assert_eq!(stopped["failed"]["repo_id"], change.frontend.as_uuid().to_string(), "the second repository is named: {stopped}");
    assert_eq!(status_of(&change, opened[0]).await, "merged", "the first stays merged");
    assert_eq!(status_of(&change, opened[1]).await, "open");
    assert_eq!(status_of(&change, opened[2]).await, "open", "the third is not touched");

    // The conflict goes away: the head of the frontend is as it was.
    change.state.git_backend.update_ref(change.frontend, "refs/heads/main", head, main_before).await.unwrap();
    let (status, resumed) = merge_set(&change, serde_json::json!({})).await;

    assert_eq!(status, StatusCode::OK, "{resumed}");
    assert_eq!(uuids(&resumed["merged"]), vec![change.frontend.as_uuid().to_string(), change.third.as_uuid().to_string()], "the merged repository is skipped: {resumed}");
    assert_eq!(resumed["readiness"], "MERGED", "{resumed}");
}

/// REQ-MRO-004: a caller who may write but cannot read one repository of the set cannot have it judged ready or merged: the repository left out could be
/// the one that blocks. Nothing merges.
#[tokio::test]
async fn a_caller_who_cannot_read_a_repository_of_the_set_merges_nothing() {
    let change = adopted_change().await;
    let opened = three_mergeable_merge_requests(&change).await;
    bind_and_invalidate(&change.state, change.system_id, "limited-writer", metadata::Role::Owner, metadata::Effect::Allow).await;
    bind_repo_and_invalidate(&change.state, change.system_id, change.frontend, "limited-writer", metadata::Role::Reader, metadata::Effect::Deny).await;
    let writer = authenticated_as(&change.pool, "limited-writer").await;
    let app = build_app(change.state.clone());

    let (status, refused) = post_json_as(&app, Some(&writer), &format!("/systems/{}/spec/changes/{}/set/merge", change.system_id.as_uuid(), change.slug), serde_json::json!({})).await;

    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    for (_, merge_request_id) in opened {
        assert_eq!(status_of(&change, merge_request_id).await, "open", "nothing merged");
    }
}

/// REQ-MRO-003: a repository with one merge request merged and another still open has not landed, so the repository that waits for it is still refused.
#[tokio::test]
async fn a_repository_with_a_merge_request_still_open_has_not_landed_for_the_one_that_waits_for_it() {
    let change = adopted_change().await;
    let opened = three_mergeable_merge_requests(&change).await;
    // A second merge request of the backend, traced to the same task, stays open while the first merges.
    push_branch_in(&change, change.backend, "agent/managed/a2", "a2.txt", "change\n").await;
    open_traced_merge_request(&change, change.backend, "1.1", "agent/managed/a2").await;
    set_status(&change, opened[0].1, "merged").await;

    let (status, refused) = merge_set(&change, serde_json::json!({ "repo_id": change.frontend.as_uuid() })).await;

    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert!(refused.to_string().contains(&change.backend.as_uuid().to_string()), "the backend still has a merge request open: {refused}");
}

// ---- a draft merge request does not make a set ready -----------------------------------------------------------------------

async fn make_draft(change: &MergedChange, merge_request_id: Uuid) {
    sqlx::query("UPDATE merge_request SET is_draft = true WHERE id = $1").bind(merge_request_id).execute(&change.pool).await.unwrap();
}

/// REQ-MRO-002, REQ-MRO-004 (found by the live run of 3.2): the Merge Gate does not look at the draft flag and the merge refuses a draft, so a set of drafts
/// read `READY` and was refused only after the merge had started. A draft blocks the set and says so, on both surfaces.
#[tokio::test]
async fn a_set_with_a_draft_merge_request_is_blocked_on_both_surfaces_and_names_the_draft() {
    let change = adopted_change().await;
    let opened = three_mergeable_merge_requests(&change).await;
    let ready = read_set_by_rest(&change, "human-reviewer").await;
    assert_eq!(ready["readiness"], "READY", "the control: without a draft the set is ready: {ready}");

    make_draft(&change, opened[0].1).await;
    let rest = read_set_by_rest(&change, "human-reviewer").await;
    let mcp = read_set_by_mcp(&change, "human-reviewer").await;

    assert_eq!(rest["readiness"], "BLOCKED", "{rest}");
    let blocked: Vec<&serde_json::Value> = rest["outstanding"].as_array().unwrap().iter().filter(|entry| entry["state"] == "BLOCKED").collect();
    assert_eq!(blocked.len(), 1, "only the draft blocks: {rest}");
    assert_eq!(blocked[0]["repo_id"], opened[0].0.as_uuid().to_string(), "{rest}");
    assert!(blocked[0]["reasons"].to_string().contains("draft"), "the reason names the draft: {rest}");
    assert_eq!(output(&mcp), rest, "the same on the MCP surface: {mcp}");
}

/// REQ-MRO-004: a set with a draft is refused before anything merges, and the answer is the refusal of an unready set, not a failure in the middle of the merge.
#[tokio::test]
async fn a_set_with_a_draft_merge_request_is_refused_before_the_merge_starts() {
    let change = adopted_change().await;
    let opened = three_mergeable_merge_requests(&change).await;
    make_draft(&change, opened[2].1).await;

    let (status, refused) = merge_set(&change, serde_json::json!({})).await;

    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert!(refused.is_string() && refused.as_str().unwrap().contains("not ready to merge") && refused.as_str().unwrap().contains("draft"), "refused as an unready set, naming the draft: {refused}");
    for (_, merge_request_id) in opened {
        assert_eq!(status_of(&change, merge_request_id).await, "open", "nothing merged");
    }
}
