//! `task-resource-binding` 1.1 (REQ-TRB-002): a change on two repositories puts each task of its checklist in the
//! repository the line names, and in no other. The test runs the platform's own path: the checklist is read by
//! `spec::parse_tasks`, projected by `replace_changes`, and adopted by `reconcile_merged_proposal` when the approved
//! proposal is merged through the normal merge route.

use super::*;

const BACKEND_LINES: [(&str, &str); 2] = [("1.1", "Build the model"), ("1.2", "Add the route")];
const FRONTEND_LINES: [(&str, &str); 1] = [("2.1", "Add the page")];

/// The checklist as an author writes it: every line names the repository it is for.
fn checklist(backend_path: &str, frontend_path: &str) -> String {
    let mut out = String::from("## 1. Backend\n\n");
    for (number, text) in BACKEND_LINES {
        out.push_str(&format!("- [ ] {number} {text} (Sonnet; репозиторий: {backend_path}; REQ-X-001)\n"));
    }
    out.push_str("\n## 2. Frontend\n\n");
    for (number, text) in FRONTEND_LINES {
        out.push_str(&format!("- [ ] {number} {text} (Sonnet; репозиторий: {frontend_path}; REQ-X-001)\n"));
    }
    out
}

async fn numbers_in(pool: &sqlx::PgPool, repo_id: RepoId, spec_change_id: Uuid) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT sct.number FROM agent_task t JOIN spec_change_task sct ON sct.id = t.spec_change_task_id \
         WHERE t.repo_id = $1 AND sct.spec_change_id = $2 ORDER BY sct.number",
    )
    .bind(repo_id.as_uuid())
    .bind(spec_change_id)
    .fetch_all(pool)
    .await
    .unwrap()
}

/// Red on purpose until task 1.4 of `task-resource-binding`: `adopt` ignores the marker and gives each repository all
/// three lines. Run it with `cargo test -p server task_binding_adoption -- --ignored`; task 1.4 removes the `ignore`.
#[tokio::test]
#[ignore = "red until task 1.4 of task-resource-binding: adopt does not read the repository marker yet"]
async fn a_merged_change_on_two_repositories_gives_each_repository_only_the_lines_that_name_it() {
    let repo_root = tempfile::tempdir().unwrap();
    let state = test_state_real_db(repo_root.path()).await;
    let pool = state.db_pool.clone();
    let system_id = common::OrgId::generate();
    state.organizations.create_organization(
        system_id, None, "Task binding test system",
        common::OrgSlug::new(format!("binding_test_{}", Uuid::new_v4().simple())).unwrap(),
    ).await.unwrap();
    state.organizations.update_project_fields(system_id, metadata::OrgKind::System, None).await.unwrap();

    // The backend repository also holds the proposal. The frontend repository is a second implementation repository.
    let backend_path = format!("backend-{}", Uuid::new_v4().simple());
    let frontend_path = format!("frontend-{}", Uuid::new_v4().simple());
    let backend = create_repo_in_org(&state, system_id, &backend_path).await;
    let frontend = create_repo_in_org(&state, system_id, &frontend_path).await;
    bind_and_invalidate(&state, system_id, "human-reviewer", metadata::Role::Owner, metadata::Effect::Allow).await;

    let checkout = tempfile::tempdir().unwrap();
    let checkout_path = checkout.path().to_string_lossy().into_owned();
    run_git(&["init", "-b", "main"], &checkout_path).await;
    run_git(&["config", "user.name", "Integration Test"], &checkout_path).await;
    run_git(&["config", "user.email", "integration@example.invalid"], &checkout_path).await;
    run_git(&["commit", "--allow-empty", "-m", "initial"], &checkout_path).await;
    let bare_url = state.storage.repo_dir(backend).to_string_lossy().into_owned();
    run_git(&["remote", "add", "origin", &bare_url], &checkout_path).await;
    run_git(&["push", "origin", "HEAD:refs/heads/main"], &checkout_path).await;
    let base_sha = rev_parse(&checkout_path, "HEAD").await;

    sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)")
        .bind(backend.as_uuid()).bind(system_id.as_uuid()).bind("fixture-spec-sha")
        .execute(&pool).await.unwrap();
    let slug = format!("two-repository-change-{}", Uuid::new_v4().simple());
    let tasks = spec::parse_tasks(&checklist(&backend_path, &frontend_path)).unwrap();
    assert_eq!(tasks.len(), 3, "the checklist reads as three lines");
    state.spec.replace_changes(backend, system_id.as_uuid(), &[spec::ParsedChangeInput {
        slug: slug.clone(),
        title: Some("A change on two repositories".to_string()),
        proposal: Some("Each line names its repository".to_string()),
        created_from_sha: base_sha.clone(),
        archived_at: None,
        repository_ids: vec![backend.as_uuid(), frontend.as_uuid()],
        deltas: vec![],
        tasks,
    }]).await.unwrap();
    let spec_change_id: Uuid = sqlx::query_scalar("SELECT id FROM spec_change WHERE system_id = $1 AND slug = $2")
        .bind(system_id.as_uuid()).bind(&slug).fetch_one(&pool).await.unwrap();

    let intent_sha = "intent-version-1";
    let spec_sha = "spec-version-1";
    let session = state.conversations.create_session(metadata::NewConversationSession {
        repo_id: backend, subject: "human-reviewer".to_string(), title: Some("Approve the change".to_string()),
        mode: metadata::ConversationMode::Intent, intent_sha: Some(intent_sha.to_string()), spec_sha: Some(spec_sha.to_string()),
    }).await.unwrap();
    state.conversations.approve_version(
        session.id, intent_sha, spec_sha, intent_sha, spec_sha, "human-reviewer", "approval-1", None,
        &serde_json::json!({}), &[],
    ).await.unwrap();

    let branch = format!("agent/proposal/{}/{}", session.id, slug);
    let base_oid = common::Oid::new(base_sha.clone()).unwrap();
    let tree = state.git_backend.write_tree_with_files(backend, base_oid.clone(), &[git::FileOp::Write {
        path: "openspec/changes/accepted/proposal.md".to_string(), mode: git::FileMode::Regular,
        content: b"approved proposal\n".to_vec(),
    }]).await.unwrap();
    let approved_commit = state.git_backend.create_commit(
        backend, tree, std::slice::from_ref(&base_oid),
        git::Signature { name: "human-reviewer".to_string(), email: "reviewer@example.invalid".to_string() },
        "approved proposal",
    ).await.unwrap();
    state.git_backend.update_ref(
        backend, &format!("refs/heads/{branch}"), common::Oid::new("0".repeat(40)).unwrap(), approved_commit.clone(),
    ).await.unwrap();
    let mr_id = Uuid::new_v4();
    state.merge_requests.create(
        mr_id, backend, "main", backend, &branch, "A change on two repositories", "", "human-reviewer", false, None,
    ).await.unwrap();
    state.conversations.append_event(metadata::NewConversationEvent {
        session_id: session.id, client_event_id: "proposal-created".to_string(), kind: "provenance".to_string(),
        actor_subject: "human-reviewer".to_string(), payload: serde_json::json!({
            "action": "proposal_created", "session_id": session.id, "branch": branch,
            "commit": approved_commit.to_string(), "merge_request_id": mr_id,
            "intent_sha": intent_sha, "spec_sha": spec_sha,
            "artifact_paths": ["openspec/changes/accepted/proposal.md"]
        }),
    }).await.unwrap();

    let human = authenticated_as(&pool, "human-reviewer").await;
    let app = build_app(state.clone());
    let (merge_status, merge_response) = post_json_as(
        &app, Some(&human), &format!("/repos/{backend}/merge-requests/{mr_id}/merge"), serde_json::json!({}),
    ).await;
    assert_eq!(merge_status, StatusCode::OK, "the normal merge route performs the proposal merge: {merge_response}");
    crate::proposal_adoption::reconcile_all_merged_proposals(&state).await.unwrap();

    let backend_tasks = numbers_in(&pool, backend, spec_change_id).await;
    let frontend_tasks = numbers_in(&pool, frontend, spec_change_id).await;
    assert_eq!(
        (backend_tasks, frontend_tasks),
        (vec!["1.1".to_string(), "1.2".to_string()], vec!["2.1".to_string()]),
        "each repository holds the lines that name it and no other (backend {backend_path}, frontend {frontend_path})",
    );
}
