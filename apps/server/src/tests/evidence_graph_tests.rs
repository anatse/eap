use super::*;

/// evidence-graph 1.1 (REQ-EVG-003, REQ-EVG-004): a run that ends without any completed check of its commit leaves one
/// piece of evidence, `agent.reported`, and the platform's answer names no statement that it confirms. The run is
/// driven through the real MCP tools (`create_agent_run`, `transition_agent_run`), so the evidence checked is the
/// platform's own record of the run's end and not a row the test wrote: `evidence` is never touched by the test.
///
/// It is red on a master without the evidence endpoint (`GET /repos/{id}/evidence` answers 404); evidence-graph 3.1
/// adds the endpoint and removes the `ignore`. Run it with
/// `cargo test -p server --bin server evidence_graph -- --ignored`.
#[tokio::test]
#[ignore = "evidence-graph 3.1: the evidence endpoint does not exist yet"]
async fn a_run_that_ended_without_completed_checks_leaves_only_what_the_agent_reported_and_it_confirms_nothing() {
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
    let change_id = output(&operations)["repository_change_id"].as_str().unwrap_or_else(|| panic!("{operations}")).to_owned();
    let created = call(agent.clone(), "create_task", serde_json::json!({"repo_id": repo, "title": "an agent says it is done", "repository_change_id": change_id})).await;
    let task_id: Uuid = output(&created)["id"].as_str().unwrap_or_else(|| panic!("{created}")).parse().unwrap();
    output(&call(agent.clone(), "claim_task", serde_json::json!({"repo_id": repo, "task_id": task_id})).await);
    let run = output(&call(agent.clone(), "create_agent_run", serde_json::json!({"repo_id": repo, "harness": "evg-test", "repository_change_id": change_id, "agent_task_id": task_id})).await);
    let grant = format!("Bearer {}", run["grant_token"].as_str().unwrap_or_else(|| panic!("{run}")));
    let run_id = run["id"].as_str().unwrap().to_owned();
    output(&call(grant.clone(), "transition_agent_run", serde_json::json!({"repo_id": repo, "run_id": run_id, "status": "running"})).await);
    let ended = call(grant, "transition_agent_run", serde_json::json!({"repo_id": repo, "run_id": run_id, "status": "completed", "summary": "all done, tests pass", "outcome": "verified"})).await;
    assert_eq!(output(&ended)["status"], "completed", "{ended}");

    // REST takes a PAT as git-style Basic credentials. No check of this repository was ever completed.
    let basic = |token: &str| format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{token}")));
    let human = basic(&auth::pat::create(&fixture.pool, &fixture.subject, "a person", None).await.unwrap().token);
    let (status, body) = get_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/evidence?repository_change_id={change_id}")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let items = body["evidence"].as_array().unwrap_or_else(|| panic!("no evidence list in {body}"));
    assert_eq!(items.len(), 1, "the end of the run is the only evidence the change has: {body}");
    let item = &items[0];
    assert_eq!(item["predicate_type"], "agent.reported", "{item}");
    assert_eq!((item["subject_kind"].as_str(), item["subject_ref"].as_str()), (Some("agent_run"), Some(run_id.as_str())), "{item}");
    assert_eq!(item["satisfies"], serde_json::json!([]), "what an agent says confirms no statement about a check, a build or an execution: {item}");

    // The filter is real: another change has no evidence, so the answer above is not every row of the repository.
    let (status, other) = get_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/evidence?repository_change_id={}", Uuid::new_v4())).await;
    assert_eq!(status, StatusCode::OK, "{other}");
    assert_eq!(other["evidence"], serde_json::json!([]), "{other}");
}
