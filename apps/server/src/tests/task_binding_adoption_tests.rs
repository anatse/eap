//! `task-resource-binding` 1.1 and 1.4 (REQ-TRB-002, REQ-TRB-003, REQ-TRB-004): a change on several repositories puts each
//! line of its checklist in the repository the line names, and refuses a line it cannot place before it creates any task.
//! The tests run the platform's own path: the checklist is read by `spec::parse_tasks`, projected by `replace_changes`, and
//! adopted by `reconcile_merged_proposal` when the approved proposal is merged through the normal merge route.

use super::*;

/// One checklist line: its number, its text and the repository path it names (`None`: it names none).
type Line<'a> = (&'a str, &'a str, Option<&'a str>);

fn checklist(lines: &[Line]) -> String {
    let mut out = String::from("## 1. Plan\n\n");
    for (number, text, path) in lines {
        match path {
            Some(path) => out.push_str(&format!("- [ ] {number} {text} (Sonnet; репозиторий: {path}; REQ-X-001)\n")),
            None => out.push_str(&format!("- [ ] {number} {text} (Sonnet; REQ-X-001)\n")),
        }
    }
    out
}

struct MergedChange {
    state: crate::AppState,
    pool: sqlx::PgPool,
    backend: RepoId,
    frontend: RepoId,
    backend_path: String,
    frontend_path: String,
    spec_change_id: Uuid,
    merge_request_id: Uuid,
    _repo_root: tempfile::TempDir,
}

impl MergedChange {
    async fn numbers_in(&self, repo_id: RepoId) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT sct.number FROM agent_task t JOIN spec_change_task sct ON sct.id = t.spec_change_task_id \
             WHERE t.repo_id = $1 AND sct.spec_change_id = $2 ORDER BY sct.number",
        )
        .bind(repo_id.as_uuid())
        .bind(self.spec_change_id)
        .fetch_all(&self.pool)
        .await
        .unwrap()
    }

    async fn task_count(&self) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM agent_task WHERE spec_change_task_id IN (SELECT id FROM spec_change_task WHERE spec_change_id = $1)")
            .bind(self.spec_change_id)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }
}

/// A System with a backend and a frontend repository and a change whose checklist `lines` builds from the two paths. The
/// scope names the frontend too, or the backend only. The proposal is approved and merged through the merge route; what
/// adopts it is left to the caller.
async fn merged_change(lines: impl Fn(&str, &str) -> Vec<(String, String, Option<String>)>, scope_frontend: bool) -> MergedChange {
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
    // The queue visits the repositories of a change in the order of their ids, so the backend is the repository with the
    // smaller id: a test about "earlier repositories already got their tasks" would otherwise depend on a random order.
    let first_path = format!("backend-{}", Uuid::new_v4().simple());
    let second_path = format!("frontend-{}", Uuid::new_v4().simple());
    let first = create_repo_in_org(&state, system_id, &first_path).await;
    let second = create_repo_in_org(&state, system_id, &second_path).await;
    let ((backend, backend_path), (frontend, frontend_path)) = if first.as_uuid() < second.as_uuid() { ((first, first_path), (second, second_path)) } else { ((second, second_path), (first, first_path)) };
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
    let slug = format!("binding-change-{}", Uuid::new_v4().simple());
    let built = lines(&backend_path, &frontend_path);
    let borrowed: Vec<Line> = built.iter().map(|(number, text, path)| (number.as_str(), text.as_str(), path.as_deref())).collect();
    let tasks = spec::parse_tasks(&checklist(&borrowed)).unwrap();
    assert_eq!(tasks.len(), built.len(), "the checklist reads as one task per line");
    let mut repository_ids = vec![backend.as_uuid()];
    if scope_frontend {
        repository_ids.push(frontend.as_uuid());
    }
    state.spec.replace_changes(backend, system_id.as_uuid(), &[spec::ParsedChangeInput {
        slug: slug.clone(),
        title: Some("A change with bound lines".to_string()),
        proposal: Some("Each line names its repository".to_string()),
        created_from_sha: base_sha.clone(),
        archived_at: None,
        repository_ids,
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
    let merge_request_id = Uuid::new_v4();
    state.merge_requests.create(
        merge_request_id, backend, "main", backend, &branch, "A change with bound lines", "", "human-reviewer", false, None,
    ).await.unwrap();
    state.conversations.append_event(metadata::NewConversationEvent {
        session_id: session.id, client_event_id: "proposal-created".to_string(), kind: "provenance".to_string(),
        actor_subject: "human-reviewer".to_string(), payload: serde_json::json!({
            "action": "proposal_created", "session_id": session.id, "branch": branch,
            "commit": approved_commit.to_string(), "merge_request_id": merge_request_id,
            "intent_sha": intent_sha, "spec_sha": spec_sha,
            "artifact_paths": ["openspec/changes/accepted/proposal.md"]
        }),
    }).await.unwrap();

    let human = authenticated_as(&pool, "human-reviewer").await;
    let app = build_app(state.clone());
    let (merge_status, merge_response) = post_json_as(
        &app, Some(&human), &format!("/repos/{backend}/merge-requests/{merge_request_id}/merge"), serde_json::json!({}),
    ).await;
    assert_eq!(merge_status, StatusCode::OK, "the normal merge route performs the proposal merge: {merge_response}");
    MergedChange { state, pool, backend, frontend, backend_path, frontend_path, spec_change_id, merge_request_id, _repo_root: repo_root }
}

fn line(number: &str, text: &str, path: Option<&str>) -> (String, String, Option<String>) {
    (number.to_owned(), text.to_owned(), path.map(str::to_owned))
}

/// REQ-TRB-002: each repository holds the lines that name it and no other.
#[tokio::test]
async fn a_merged_change_on_two_repositories_gives_each_repository_only_the_lines_that_name_it() {
    let change = merged_change(
        |backend, frontend| vec![line("1.1", "Build the model", Some(backend)), line("1.2", "Add the route", Some(backend)), line("2.1", "Add the page", Some(frontend))],
        true,
    ).await;
    crate::proposal_adoption::reconcile_all_merged_proposals(&change.state).await.unwrap();

    assert_eq!(
        (change.numbers_in(change.backend).await, change.numbers_in(change.frontend).await),
        (vec!["1.1".to_string(), "1.2".to_string()], vec!["2.1".to_string()]),
        "each repository holds the lines that name it and no other (backend {}, frontend {})", change.backend_path, change.frontend_path,
    );
}

/// REQ-TRB-003: with several repositories a line that names none is refused, the refusal names every such line, and no
/// task of the change exists afterwards.
#[tokio::test]
async fn a_line_without_a_repository_in_a_change_on_two_repositories_blocks_the_queue_before_any_task() {
    let change = merged_change(
        |backend, frontend| vec![line("1.1", "Build the model", Some(backend)), line("1.2", "Add the route", None), line("2.1", "Add the page", Some(frontend)), line("2.2", "Polish the page", None)],
        true,
    ).await;
    let refused = crate::proposal_adoption::reconcile_merged_proposal(&change.state, change.merge_request_id).await.expect_err("the change cannot be placed");
    let message = refused.to_string();
    assert!(message.contains("proposal queue is blocked"), "the queue is blocked: {message}");
    assert!(message.contains("task 1.2") && message.contains("task 2.2"), "every unbound line is named: {message}");
    assert!(!message.contains("task 1.1") && !message.contains("task 2.1"), "a bound line is not named: {message}");
    assert_eq!(change.task_count().await, 0, "nothing is adopted when a line cannot be placed");
}

/// REQ-TRB-004: a path outside the scope (a repository renamed since the line was written) is refused with the line and
/// the path, and the lines that are fine are not adopted either.
#[tokio::test]
async fn a_line_naming_a_path_outside_the_scope_blocks_the_queue_before_any_task() {
    let change = merged_change(
        |backend, frontend| vec![line("1.1", "Build the model", Some(backend)), line("2.1", "Add the page", Some(frontend)), line("2.2", "Ship the page", Some("renamed-away"))],
        true,
    ).await;
    let refused = crate::proposal_adoption::reconcile_merged_proposal(&change.state, change.merge_request_id).await.expect_err("the path is outside the scope");
    let message = refused.to_string();
    assert!(message.contains("proposal queue is blocked") && message.contains("task 2.2") && message.contains("renamed-away"), "the line and its path are named: {message}");
    assert_eq!(change.task_count().await, 0, "the lines that are fine are not adopted either");
}

/// REQ-TRB-003: a repository in the scope that no line names blocks the queue before the other repository gets its tasks.
#[tokio::test]
async fn a_repository_in_the_scope_that_no_line_names_blocks_the_queue_before_any_task() {
    let change = merged_change(
        |backend, _frontend| vec![line("1.1", "Build the model", Some(backend)), line("1.2", "Add the route", Some(backend))],
        true,
    ).await;
    let refused = crate::proposal_adoption::reconcile_merged_proposal(&change.state, change.merge_request_id).await.expect_err("the frontend has no line");
    let message = refused.to_string();
    assert!(message.contains("proposal queue is blocked") && message.contains(&change.frontend.to_string()), "the repository without a line is named: {message}");
    assert_eq!(change.task_count().await, 0, "the backend got no task before the frontend was found empty");
}

/// REQ-TRB-003, the case that must not change: one repository in the scope, lines without a binding go to it.
#[tokio::test]
async fn lines_without_a_repository_in_a_change_on_one_repository_all_go_to_it() {
    let change = merged_change(
        |_backend, _frontend| vec![line("1.1", "Build the model", None), line("1.2", "Add the route", None), line("2.1", "Add the page", None)],
        false,
    ).await;
    crate::proposal_adoption::reconcile_all_merged_proposals(&change.state).await.unwrap();

    assert_eq!(change.numbers_in(change.backend).await, vec!["1.1".to_string(), "1.2".to_string(), "2.1".to_string()]);
    assert_eq!(change.numbers_in(change.frontend).await, Vec::<String>::new(), "a repository outside the scope gets nothing");
}
