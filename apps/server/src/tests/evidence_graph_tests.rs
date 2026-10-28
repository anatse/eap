use super::*;

/// evidence-graph 1.1 (REQ-EVG-003, REQ-EVG-004): a run that ends without any completed check of its commit leaves one
/// piece of evidence, `agent.reported`, and the platform's answer names no statement that it confirms. The run is
/// driven through the real MCP tools (`create_agent_run`, `transition_agent_run`), so the evidence checked is the
/// platform's own record of the run's end and not a row the test wrote: `evidence` is never touched by the test.
///
/// It was red on a master without the evidence endpoint (`GET /repos/{id}/evidence` answered 404); evidence-graph 3.1 added the
/// endpoint and this test runs with the others.
#[tokio::test]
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

/// evidence-graph 3.1 (REQ-EVG-004): a check that no change is linked to is found by its commit and not by a change; the answer is
/// newest first, filtered by type, and says per item what it closes: a passed check closes a question, a failed one closes none.
#[tokio::test]
async fn a_check_without_a_change_is_found_by_its_commit_and_says_what_it_closes() {
    let fixture = proposal_fixture(false).await;
    let repo = fixture.repo_id.as_uuid();
    let basic = |token: &str| format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{token}")));
    let human = basic(&auth::pat::create(&fixture.pool, &fixture.subject, "a person", None).await.unwrap().token);
    let sha = "a".repeat(40);
    let uri = format!("/repos/{repo}/commits/{sha}/check-runs");
    for (context, status, conclusion) in [("ci/build", "completed", Some("failure")), ("ci/build", "completed", Some("success")), ("ci/lint", "in_progress", None)] {
        let (code, body) = post_json_as(&fixture.app, Some(&human), &uri, serde_json::json!({ "context": context, "status": status, "conclusion": conclusion, "details_json": {} })).await;
        assert!(code.is_success(), "{code} {body}");
    }

    let (status, body) = get_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/evidence?sha={sha}")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let items = body["evidence"].as_array().unwrap_or_else(|| panic!("no evidence list in {body}"));
    assert_eq!(items.len(), 2, "two completed reports of one check, and the check still in progress says nothing: {body}");
    assert_eq!(items[0]["predicate"], serde_json::json!({ "context": "ci/build", "conclusion": "success" }), "newest first: {body}");
    assert_eq!(items[0]["satisfies"], serde_json::json!([{ "kind": "check_passed", "context": "ci/build" }]), "{body}");
    assert_eq!(items[1]["predicate"]["conclusion"], "failure", "the earlier verdict is kept: {body}");
    assert_eq!(items[1]["satisfies"], serde_json::json!([]), "a failed check closes nothing: {body}");
    assert!(items.iter().all(|item| item["repository_change_id"].is_null() && item["subject_kind"] == "commit" && item["subject_ref"] == sha.as_str()), "{body}");

    let (_, by_change) = get_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/evidence?repository_change_id={}", Uuid::new_v4())).await;
    assert_eq!(by_change["evidence"], serde_json::json!([]), "no change is linked to these checks, so asking by change does not find them: {by_change}");
    let (_, by_type) = get_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/evidence?sha={sha}&predicate_type=validation.completed")).await;
    assert_eq!(by_type["evidence"], serde_json::json!([]), "{by_type}");
    let (status, _) = get_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/evidence?repository_change_id=not-a-uuid")).await;
    assert!(status.is_client_error(), "a filter that is not a UUID is refused, not ignored: {status}");
}

/// REQ-EVG-004: asking without the right to read the repository gets no data.
#[tokio::test]
async fn evidence_of_a_repository_is_not_readable_without_the_right_to_read_it() {
    let fixture = proposal_fixture(false).await;
    let repo = fixture.repo_id.as_uuid();
    let basic = |token: &str| format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{token}")));
    let owner = basic(&auth::pat::create(&fixture.pool, &fixture.subject, "a person", None).await.unwrap().token);
    let sha = "a".repeat(40);
    let (code, body) = post_json_as(&fixture.app, Some(&owner), &format!("/repos/{repo}/commits/{sha}/check-runs"), serde_json::json!({ "context": "ci/secret-context", "status": "completed", "conclusion": "success", "details_json": {} })).await;
    assert!(code.is_success(), "{code} {body}");
    let uri = format!("/repos/{repo}/evidence?sha={sha}");
    let (status, body) = get_json_as(&fixture.app, Some(&owner), &uri).await;
    assert_eq!((status, body["evidence"].as_array().map(Vec::len)), (StatusCode::OK, Some(1)), "{body}");

    let stranger = basic(&auth::pat::create(&fixture.pool, &format!("stranger-{}", Uuid::new_v4()), "a stranger", None).await.unwrap().token);
    let (status, body) = get_json_as(&fixture.app, Some(&stranger), &uri).await;
    assert!(status == StatusCode::FORBIDDEN || status == StatusCode::NOT_FOUND, "{status} {body}");
    assert!(!body.to_string().contains("secret-context"), "the refusal carries no evidence: {body}");
    let (status, _) = get_json_as(&fixture.app, None, &uri).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "no credentials, no answer");
}

/// The MCP tool `list_evidence` gives the answer REST gives: the same rows in the same order with the same `satisfies`, the filters
/// narrow the same way, and a caller without the right to read the repository gets no statement. The checks are posted through the real
/// REST route, so the rows are the platform's own.
///
/// It was red on a master without the tool: `tools/call` answered an error for an unknown tool.
#[tokio::test]
async fn the_mcp_tool_reads_the_same_evidence_as_rest_and_refuses_a_stranger() {
    let fixture = proposal_fixture(false).await;
    let repo = fixture.repo_id.as_uuid();
    let basic = |token: &str| format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{token}")));
    let owner_token = auth::pat::create(&fixture.pool, &fixture.subject, "a person", None).await.unwrap().token;
    let owner_rest = basic(&owner_token);
    let sha = "b".repeat(40);
    let uri = format!("/repos/{repo}/commits/{sha}/check-runs");
    for (context, conclusion) in [("ci/build", "failure"), ("ci/build", "success")] {
        let (code, body) = post_json_as(&fixture.app, Some(&owner_rest), &uri, serde_json::json!({ "context": context, "status": "completed", "conclusion": conclusion, "details_json": {} })).await;
        assert!(code.is_success(), "{code} {body}");
    }

    let session = mcp_initialize(&fixture.app).await;
    let owner_mcp = format!("Bearer {owner_token}");
    let (status, rest) = get_json_as(&fixture.app, Some(&owner_rest), &format!("/repos/{repo}/evidence?sha={sha}")).await;
    assert_eq!(status, StatusCode::OK, "{rest}");
    let mcp = output(&mcp_call_tool(&fixture.app, &session, Some(&owner_mcp), "list_evidence", serde_json::json!({ "repo_id": repo, "sha": sha })).await);
    assert_eq!(mcp, rest, "REST and MCP give one answer");
    assert_eq!(mcp["evidence"].as_array().map(Vec::len), Some(2), "{mcp}");
    assert_eq!(mcp["evidence"][0]["satisfies"], serde_json::json!([{ "kind": "check_passed", "context": "ci/build" }]), "{mcp}");

    let by_type = output(&mcp_call_tool(&fixture.app, &session, Some(&owner_mcp), "list_evidence", serde_json::json!({ "repo_id": repo, "sha": sha, "predicate_type": "validation.completed" })).await);
    assert_eq!(by_type["evidence"], serde_json::json!([]), "{by_type}");
    let limited = output(&mcp_call_tool(&fixture.app, &session, Some(&owner_mcp), "list_evidence", serde_json::json!({ "repo_id": repo, "sha": sha, "limit": 1 })).await);
    assert_eq!(limited["evidence"].as_array().map(Vec::len), Some(1), "{limited}");

    let stranger_token = auth::pat::create(&fixture.pool, &format!("stranger-{}", Uuid::new_v4()), "a stranger", None).await.unwrap().token;
    let denied = mcp_call_tool(&fixture.app, &session, Some(&format!("Bearer {stranger_token}")), "list_evidence", serde_json::json!({ "repo_id": repo, "sha": sha })).await;
    assert!(denied["error"].is_object() || denied["result"]["isError"] == serde_json::json!(true), "{denied}");
    assert!(!denied.to_string().contains("ci/build"), "the refusal carries no evidence: {denied}");
}
