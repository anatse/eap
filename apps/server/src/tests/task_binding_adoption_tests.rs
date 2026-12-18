//! `task-resource-binding` 1.1 and 1.4 (REQ-TRB-002, REQ-TRB-003, REQ-TRB-004): a change on several repositories puts each
//! line of its checklist in the repository the line names, and refuses a line it cannot place before it creates any task.
//! The tests run the platform's own path: the checklist is read by `spec::parse_tasks`, projected by `replace_changes`, and
//! adopted by `reconcile_merged_proposal` when the approved proposal is merged through the normal merge route.

use super::*;

/// One checklist line: its number, its text, the repository path it names (`None`: it names none) and the line it
/// declares a dependency on (`None`: none).
pub(super) struct Line {
    number: String,
    text: String,
    path: Option<String>,
    after: Option<String>,
}

impl Line {
    pub(super) fn after(mut self, number: &str) -> Self {
        self.after = Some(number.to_owned());
        self
    }
}

pub(super) fn line(number: &str, text: &str, path: Option<&str>) -> Line {
    Line { number: number.to_owned(), text: text.to_owned(), path: path.map(str::to_owned), after: None }
}

fn checklist(lines: &[Line]) -> String {
    let mut out = String::from("## 1. Plan\n\n");
    for Line { number, text, path, after } in lines {
        let mut group = String::from("Sonnet");
        if let Some(path) = path {
            group.push_str(&format!("; репозиторий: {path}"));
        }
        if let Some(after) = after {
            group.push_str(&format!("; зависит от {after}"));
        }
        out.push_str(&format!("- [ ] {number} {text} ({group}; REQ-X-001)\n"));
    }
    out
}

pub(super) struct MergedChange {
    pub(super) state: crate::AppState,
    pub(super) pool: sqlx::PgPool,
    pub(super) system_id: common::OrgId,
    pub(super) backend: RepoId,
    pub(super) frontend: RepoId,
    backend_path: String,
    frontend_path: String,
    third_path: String,
    pub(super) third: RepoId,
    pub(super) slug: String,
    pub(super) spec_change_id: Uuid,
    pub(super) merge_request_id: Uuid,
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

    /// The task of a line (a line has one task in a change whose lines name their repositories): id, status, blocked reason.
    pub(super) async fn task(&self, number: &str) -> (Uuid, String, Option<String>) {
        sqlx::query_as(
            "SELECT a.id, a.status, a.blocked_reason FROM agent_task a JOIN spec_change_task s ON s.id = a.spec_change_task_id \
             WHERE s.spec_change_id = $1 AND s.number = $2",
        )
        .bind(self.spec_change_id)
        .bind(number)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    /// The dependency edges between the tasks of the change as (dependent line, blocking line).
    async fn edges(&self) -> Vec<(String, String)> {
        sqlx::query_as(
            "SELECT s1.number, s2.number FROM agent_task_dependency d \
             JOIN agent_task a ON a.id = d.blocked_task_id JOIN spec_change_task s1 ON s1.id = a.spec_change_task_id \
             JOIN agent_task b ON b.id = d.blocking_task_id JOIN spec_change_task s2 ON s2.id = b.spec_change_task_id \
             WHERE s1.spec_change_id = $1 ORDER BY s1.number, s2.number",
        )
        .bind(self.spec_change_id)
        .fetch_all(&self.pool)
        .await
        .unwrap()
    }

    /// How many times the task was announced as claimable (`created` -> `open`).
    async fn announced_open(&self, task_id: Uuid) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM outbox WHERE topic = $1 AND event_key = $2 AND payload->>'old_status' = 'created' AND payload->>'new_status' = 'open'")
            .bind(events::TASK_STATUS_CHANGED_TOPIC)
            .bind(task_id.to_string())
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    /// The tasks.md of the change read again from Git at `sha`: the import the platform runs after a merge. `done` names the lines
    /// that are checked off in the new text.
    async fn reimport(&self, lines: &[Line], done: &[&str], sha: &str) {
        let slug: String = sqlx::query_scalar("SELECT slug FROM spec_change WHERE id = $1").bind(self.spec_change_id).fetch_one(&self.pool).await.unwrap();
        let mut text = checklist(lines);
        for number in done {
            text = text.replace(&format!("- [ ] {number} "), &format!("- [x] {number} "));
        }
        let repository_ids = self.state.spec.list_repository_changes(self.system_id.as_uuid(), &slug).await.unwrap().into_iter().map(|c| c.repo_id.as_uuid()).collect();
        self.state.spec.replace_changes(self.backend, self.system_id.as_uuid(), &[spec::ParsedChangeInput {
            slug, title: Some("A change with bound lines".to_string()), proposal: Some("Each line names its repository".to_string()),
            created_from_sha: sha.to_owned(), archived_at: None, change_class: None, repository_ids, deltas: vec![], tasks: spec::parse_tasks(&text).unwrap(),
        }]).await.unwrap();
    }

    /// The versions of the graph written for the change, as (version, source sha, reason).
    async fn versions(&self) -> Vec<(i32, String, String)> {
        sqlx::query_as("SELECT version, source_sha, reason FROM work_graph_version WHERE spec_change_id = $1 ORDER BY version")
            .bind(self.spec_change_id).fetch_all(&self.pool).await.unwrap()
    }

    /// The `definition_changed` events of a task: their data.
    async fn definition_events(&self, task_id: Uuid) -> Vec<serde_json::Value> {
        sqlx::query_scalar("SELECT data FROM agent_task_event WHERE task_id = $1 AND kind = 'definition_changed' ORDER BY seq")
            .bind(task_id).fetch_all(&self.pool).await.unwrap()
    }

    async fn title_and_version(&self, number: &str) -> (String, Option<i32>) {
        sqlx::query_as("SELECT a.title, a.graph_version FROM agent_task a JOIN spec_change_task s ON s.id = a.spec_change_task_id WHERE s.spec_change_id = $1 AND s.number = $2")
            .bind(self.spec_change_id).bind(number).fetch_one(&self.pool).await.unwrap()
    }

    pub(super) async fn task_count(&self) -> i64 {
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
async fn merged_change(lines: impl Fn(&str, &str) -> Vec<Line>, scope_frontend: bool) -> MergedChange {
    merged_change_of(|backend, frontend, _third| lines(backend, frontend), scope_frontend, false).await
}

/// The same with a third repository (`lines` gets its path too), in the scope or only in the System.
pub(super) async fn merged_change_of(lines: impl Fn(&str, &str, &str) -> Vec<Line>, scope_frontend: bool, scope_third: bool) -> MergedChange {
    merged_change_for_target(lines, scope_frontend, scope_third, "main", false).await
}

async fn merged_change_for_target(
    lines: impl Fn(&str, &str, &str) -> Vec<Line>,
    scope_frontend: bool,
    scope_third: bool,
    target: &str,
    inherited: bool,
) -> MergedChange {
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
    let third_path = format!("third-{}", Uuid::new_v4().simple());
    let third = create_repo_in_org(&state, system_id, &third_path).await;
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
    if target != "main" {
        run_git(&["push", "origin", &format!("HEAD:refs/heads/{target}")], &checkout_path).await;
    }
    let base_sha = rev_parse(&checkout_path, "HEAD").await;

    sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)")
        .bind(backend.as_uuid()).bind(system_id.as_uuid()).bind("fixture-spec-sha")
        .execute(&pool).await.unwrap();
    let slug = format!("binding-change-{}", Uuid::new_v4().simple());
    let built = lines(&backend_path, &frontend_path, &third_path);
    let tasks = spec::parse_tasks(&checklist(&built)).unwrap();
    assert_eq!(tasks.len(), built.len(), "the checklist reads as one task per line");
    let mut repository_ids = vec![backend.as_uuid()];
    if scope_frontend {
        repository_ids.push(frontend.as_uuid());
    }
    if scope_third {
        repository_ids.push(third.as_uuid());
    }
    let primary_slug = if inherited { format!("primary-{slug}") } else { slug.clone() };
    state.spec.replace_changes(backend, system_id.as_uuid(), &[spec::ParsedChangeInput {
        slug: primary_slug.clone(),
        title: Some("A change with bound lines".to_string()),
        proposal: Some("Each line names its repository".to_string()),
        created_from_sha: base_sha.clone(),
        archived_at: None, change_class: None,
        repository_ids,
        deltas: vec![],
        tasks,
    }]).await.unwrap();
    let spec_change_id: Uuid = sqlx::query_scalar("SELECT id FROM spec_change WHERE system_id = $1 AND slug = $2")
        .bind(system_id.as_uuid()).bind(&primary_slug).fetch_one(&pool).await.unwrap();

    let intent_sha = "intent-version-1";
    let spec_sha = "spec-version-1";
    let session = state.conversations.create_session(metadata::NewConversationSession {
        repo_id: backend, subject: "human-reviewer".to_string(), title: Some("Approve the change".to_string()),
        mode: metadata::ConversationMode::Intent, intent_sha: Some(intent_sha.to_string()), spec_sha: Some(spec_sha.to_string()),
    }).await.unwrap();
    state.conversations.approve_version(
        session.id, intent_sha, spec_sha, intent_sha, spec_sha, "human-reviewer", "human", "approval-1", None,
        &serde_json::json!({}), &[],
    ).await.unwrap();

    let branch = format!("agent/proposal/{}/{}", session.id, slug);
    let base_oid = common::Oid::new(base_sha.clone()).unwrap();
    let artifact_paths = if inherited {
        state.system_repositories.add(system_id, backend, metadata::SystemRepositoryRole::Spec).await.unwrap();
        state.conversations.append_event(metadata::NewConversationEvent {
            session_id: session.id,
            client_event_id: "inherited-source:v1".into(),
            kind: "provenance".into(),
            actor_subject: "human-reviewer".into(),
            payload: serde_json::json!({
                "action": "inherited_source_pinned",
                "target_ref": format!("refs/heads/{target}"),
                "source_path": "openspec/changes/original/",
                "source_sha": base_sha,
            }),
        }).await.unwrap();
        vec![
            (format!("openspec/changes/{slug}/proposal.md"), b"# Release proposal\n".to_vec()),
            (format!("openspec/changes/{slug}/tasks.md"), b"- [ ] 2.1 Release work\n".to_vec()),
            (format!("openspec/changes/{slug}/scope.yaml"), spec::render_scope_file(&[backend.as_uuid()]).into_bytes()),
        ]
    } else {
        vec![("openspec/changes/accepted/proposal.md".to_owned(), b"approved proposal\n".to_vec())]
    };
    let files: Vec<_> = artifact_paths.iter().map(|(path, content)| git::FileOp::Write {
        path: path.clone(), mode: git::FileMode::Regular, content: content.clone(),
    }).collect();
    let tree = state.git_backend.write_tree_with_files(backend, base_oid.clone(), &files).await.unwrap();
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
        merge_request_id, backend, target, backend, &branch, "A change with bound lines", "", "human-reviewer", false, None,
    ).await.unwrap();
    state.conversations.append_event(metadata::NewConversationEvent {
        session_id: session.id, client_event_id: "proposal-created".to_string(), kind: "provenance".to_string(),
        actor_subject: "human-reviewer".to_string(), payload: serde_json::json!({
            "action": "proposal_created", "session_id": session.id, "branch": branch,
            "commit": approved_commit.to_string(), "merge_request_id": merge_request_id,
            "intent_sha": intent_sha, "spec_sha": spec_sha,
            "artifact_paths": artifact_paths.iter().map(|(path, _)| path).collect::<Vec<_>>()
        }),
    }).await.unwrap();

    let human = authenticated_as(&pool, "human-reviewer").await;
    let app = build_app(state.clone());
    let (merge_status, merge_response) = post_json_as(
        &app, Some(&human), &format!("/repos/{backend}/merge-requests/{merge_request_id}/merge"), serde_json::json!({}),
    ).await;
    assert_eq!(merge_status, StatusCode::OK, "the normal merge route performs the proposal merge: {merge_response}");
    MergedChange { state, pool, system_id, backend, frontend, backend_path, frontend_path, third_path, third, slug, spec_change_id, merge_request_id, _repo_root: repo_root }
}

#[tokio::test]
async fn a_release_proposal_does_not_adopt_the_primary_checklist_with_the_same_slug() {
    let change = merged_change_for_target(
        |backend, _, _| vec![line("1.1", "Primary work", Some(backend))],
        false,
        false,
        "release/2.4",
        false,
    )
    .await;

    let error = crate::proposal_adoption::reconcile_merged_proposal(&change.state, change.merge_request_id)
        .await
        .expect_err("release proposal must not adopt a primary projection");
    assert!(matches!(error, common::Error::Conflict(_)), "{error}");
    assert_eq!(change.task_count().await, 0);
    assert!(change.state.spec.get_execution_plan(change.spec_change_id).await.unwrap().is_none());
}

#[tokio::test]
async fn a_merged_inherited_proposal_imports_only_its_release_change() {
    let change = merged_change_for_target(
        |backend, _, _| vec![line("1.1", "Primary work", Some(backend))],
        false,
        false,
        "release/2.4",
        true,
    )
    .await;
    let repo = change.backend;
    let system = change.system_id.as_uuid();
    let merge = change.state.merge_requests.get(change.merge_request_id).await.unwrap();
    let merge_sha = merge.merge_commit_oid.unwrap().to_string();
    let release = "refs/heads/release/2.4";

    let queued: (Option<Uuid>, String) = sqlx::query_as(
        "SELECT spec_change_id, state FROM proposal_adoption_work WHERE merge_request_id = $1",
    ).bind(change.merge_request_id).fetch_one(&change.pool).await.unwrap();
    let stored = change.state.spec.get_change_for_line(system, release, &change.slug).await.unwrap().expect("the merged release proposal is imported");
    assert_eq!(stored.created_from_sha, merge_sha);
    assert_eq!(stored.tasks[0].text, "Release work");
    let entries = change.state.spec.get_changes_for_line(system, release).await.unwrap();
    assert_eq!(entries.len(), 1);
    let release_scope = change.state.spec.list_repository_changes_for_line(system, release, &change.slug).await.unwrap();
    assert_eq!(release_scope.len(), 1);
    assert_eq!(release_scope[0].repo_id, repo);
    assert_ne!(release_scope[0].spec_change_id, change.spec_change_id);
    assert_eq!(queued, (Some(release_scope[0].spec_change_id), "completed".into()));
    sqlx::query("UPDATE proposal_adoption_work SET state = 'import_processing', lease_until = now() - interval '1 second' WHERE merge_request_id = $1")
        .bind(change.merge_request_id).execute(&change.pool).await.unwrap();
    crate::proposal_adoption::reconcile_all_merged_proposals(&change.state).await.unwrap();
    let recovered: String = sqlx::query_scalar("SELECT state FROM proposal_adoption_work WHERE merge_request_id = $1")
        .bind(change.merge_request_id).fetch_one(&change.pool).await.unwrap();
    assert_eq!(recovered, "completed");
    let retried = change.state.spec.list_repository_changes_for_line(system, release, &change.slug).await.unwrap();
    assert_eq!(retried[0].spec_change_id, release_scope[0].spec_change_id);
    assert!(change.state.spec.get_change(system, &change.slug).await.unwrap().is_none());
    let primary = change.state.spec.get_change(system, &format!("primary-{}", change.slug)).await.unwrap().unwrap();
    assert!(primary.tasks[0].text.starts_with("Primary work"));
    assert_eq!(change.task_count().await, 0);
    assert!(change.state.spec.get_execution_plan(release_scope[0].spec_change_id).await.unwrap().is_none());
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

/// REQ-TRB-005: a line that declares a dependency on a line of another repository gets its edge, whichever of the two
/// repositories the queue adopts first; the dependent waits, is not announced as claimable, and opens when its blocker is done.
async fn a_dependency_across_repositories(blocker_in_backend: bool) {
    let change = merged_change(
        move |backend, frontend| {
            let (blocker_path, dependent_path) = if blocker_in_backend { (backend, frontend) } else { (frontend, backend) };
            vec![line("1.1", "Build the model", Some(blocker_path)), line("2.1", "Add the page", Some(dependent_path)).after("1.1")]
        },
        true,
    ).await;
    crate::proposal_adoption::reconcile_all_merged_proposals(&change.state).await.unwrap();

    assert_eq!(change.edges().await, vec![("2.1".to_string(), "1.1".to_string())], "the dependency across repositories has its edge");
    let (blocker, blocker_status, _) = change.task("1.1").await;
    let (dependent, dependent_status, reason) = change.task("2.1").await;
    assert_eq!((blocker_status.as_str(), dependent_status.as_str(), reason.as_deref()), ("open", "blocked", Some("dependencies")), "the dependent waits for its blocker");
    assert_eq!(change.announced_open(blocker).await, 1, "the blocker is announced as claimable once");
    assert_eq!(change.announced_open(dependent).await, 0, "the dependent is not announced as claimable while it waits");

    change.state.agent_tasks.claim(blocker, "worker").await.unwrap();
    change.state.agent_tasks.complete(blocker, "worker").await.unwrap();
    let opened = change.state.agent_tasks.unblock_dependents(blocker).await.unwrap();
    assert_eq!(opened.iter().map(|task| task.id).collect::<Vec<_>>(), vec![dependent], "closing the blocker opens the dependent in the other repository");
}

#[tokio::test]
async fn a_dependency_on_a_line_of_an_earlier_repository_makes_an_edge_and_the_dependent_waits() {
    a_dependency_across_repositories(true).await;
}

#[tokio::test]
async fn a_dependency_on_a_line_of_a_later_repository_makes_an_edge_before_the_dependent_is_announced() {
    a_dependency_across_repositories(false).await;
}

/// REQ-ENC-002: a dependency cycle across two repositories is refused before any task exists, the refusal names both
/// lines, and a retry gets the same refusal and still creates nothing.
#[tokio::test]
async fn a_dependency_cycle_across_two_repositories_blocks_the_queue_before_any_task() {
    let change = merged_change(
        |backend, frontend| vec![
            line("1.1", "Build the model", Some(backend)).after("2.1"),
            line("2.1", "Add the page", Some(frontend)).after("1.1"),
        ],
        true,
    ).await;
    for attempt in 1..=2 {
        let refused = crate::proposal_adoption::reconcile_merged_proposal(&change.state, change.merge_request_id).await.expect_err("a cycle cannot be adopted");
        let message = refused.to_string();
        assert!(
            message.contains("proposal queue is blocked") && message.contains("cycle") && message.contains("1.1") && message.contains("2.1"),
            "attempt {attempt}: the refusal names the cycle and both lines: {message}",
        );
        assert_eq!(change.task_count().await, 0, "attempt {attempt}: nothing is adopted when the graph has a cycle");
    }
}

// ---- REQ-ENC-001: the graph of a change as one answer -------------------------------------------------------------------

/// A change on three repositories whose lines depend on each other across them, adopted and read as its owner.
async fn adopted_three_repository_change(long_description: usize) -> (MergedChange, axum::Router, String) {
    let filler = "x".repeat(long_description);
    let change = merged_change_of(
        |backend, frontend, third| vec![
            line("1.1", &format!("Build the model {filler}"), Some(backend)),
            line("2.1", &format!("Add the page {filler}"), Some(frontend)).after("1.1"),
            line("3.1", &format!("Document the page {filler}"), Some(third)).after("2.1"),
            line("3.2", &format!("Tidy the docs {filler}"), Some(third)),
        ],
        true,
        true,
    ).await;
    crate::proposal_adoption::reconcile_all_merged_proposals(&change.state).await.unwrap();
    let token = authenticated_as(&change.pool, "human-reviewer").await;
    let app = build_app(change.state.clone());
    (change, app, token)
}

fn graph_uri(change: &MergedChange, slug: &str) -> String {
    format!("/systems/{}/spec/changes/{slug}/work-graph", change.system_id.as_uuid())
}

/// A person's token as the MCP surface wants it (`Bearer`); the REST routes take the same token as `Basic`.
pub(super) async fn bearer_of(pool: &sqlx::PgPool, subject: &str) -> String {
    format!("Bearer {}", auth::pat::create(pool, subject, "a person over MCP", None).await.unwrap().token)
}

async fn slug_of(change: &MergedChange) -> String {
    sqlx::query_scalar("SELECT slug FROM spec_change WHERE id = $1").bind(change.spec_change_id).fetch_one(&change.pool).await.unwrap()
}

#[tokio::test]
async fn the_graph_of_a_change_on_three_repositories_is_one_answer() {
    let (change, app, token) = adopted_three_repository_change(0).await;
    let slug = slug_of(&change).await;
    let (status, graph) = get_json_as(&app, Some(&token), &graph_uri(&change, &slug)).await;
    assert_eq!(status, StatusCode::OK, "{graph}");

    let packages = graph["packages"].as_array().unwrap();
    let by_number = |number: &str| packages.iter().find(|package| package["number"] == number).unwrap_or_else(|| panic!("no package {number}: {graph}"));
    assert_eq!(packages.len(), 4, "one package per line: {graph}");
    let (backend, frontend, third) = (&change.backend_path, &change.frontend_path, &change.third_path);
    assert_eq!(
        [("1.1", backend), ("2.1", frontend), ("3.1", third), ("3.2", third)].map(|(number, path)| (by_number(number)["repository"].as_str().unwrap().to_owned(), path.clone())),
        [("1.1", backend), ("2.1", frontend), ("3.1", third), ("3.2", third)].map(|(_, path)| (path.clone(), path.clone())),
        "each package names its own repository",
    );
    assert_eq!(
        ["1.1", "2.1", "3.1", "3.2"].map(|number| by_number(number)["status"].as_str().unwrap().to_owned()),
        ["open", "blocked", "blocked", "open"].map(str::to_owned),
        "the packages that wait for another repository are blocked",
    );
    let edges: Vec<(String, String)> = graph["edges"].as_array().unwrap().iter().map(|edge| (edge["blocked_number"].as_str().unwrap().to_owned(), edge["blocking_number"].as_str().unwrap().to_owned())).collect();
    assert_eq!(edges.len(), 2, "{graph}");
    assert!(edges.contains(&("2.1".to_owned(), "1.1".to_owned())) && edges.contains(&("3.1".to_owned(), "2.1".to_owned())), "the edges across repositories are in the answer: {edges:?}");
    assert_eq!(graph["hidden_packages"], 0);
}

/// The trap of the task: an answer that repeats `list_change_tasks` is no smaller than it. Descriptions of 5 000 characters
/// must not reach the answer, which stays a fraction of the per-repository task list.
#[tokio::test]
async fn the_size_of_the_graph_does_not_follow_the_length_of_descriptions() {
    let (change, app, token) = adopted_three_repository_change(5_000).await;
    let slug = slug_of(&change).await;
    let uri = graph_uri(&change, &slug);
    let graph_request = axum::http::Request::builder().uri(&uri).header("authorization", &token).body(axum::body::Body::empty()).unwrap();
    let graph_bytes = axum::body::to_bytes(tower::ServiceExt::oneshot(app.clone(), graph_request).await.unwrap().into_body(), usize::MAX).await.unwrap();
    let tasks_request = axum::http::Request::builder().uri(uri.replace("/work-graph", "/tasks")).header("authorization", &token).body(axum::body::Body::empty()).unwrap();
    let tasks_bytes = axum::body::to_bytes(tower::ServiceExt::oneshot(app.clone(), tasks_request).await.unwrap().into_body(), usize::MAX).await.unwrap();

    let graph: serde_json::Value = serde_json::from_slice(&graph_bytes).unwrap();
    for package in graph["packages"].as_array().unwrap() {
        assert!(package["summary"].as_str().unwrap().chars().count() <= spec::WORK_PACKAGE_SUMMARY_CHARS + 1, "a summary is cut: {package}");
    }
    assert!(graph_bytes.len() < 4_000, "the graph of four packages is {} bytes", graph_bytes.len());
    assert!(graph_bytes.len() * 5 < tasks_bytes.len(), "the graph ({} bytes) is a fraction of the per-repository task list ({} bytes)", graph_bytes.len(), tasks_bytes.len());
}

#[tokio::test]
async fn a_package_in_a_repository_the_caller_cannot_read_is_counted_and_not_shown() {
    let (change, app, _owner) = adopted_three_repository_change(0).await;
    let slug = slug_of(&change).await;
    bind_and_invalidate(&change.state, change.system_id, "limited", metadata::Role::Reader, metadata::Effect::Allow).await;
    bind_repo_and_invalidate(&change.state, change.system_id, change.frontend, "limited", metadata::Role::Reader, metadata::Effect::Deny).await;
    let limited = authenticated_as(&change.pool, "limited").await;
    let (status, graph) = get_json_as(&app, Some(&limited), &graph_uri(&change, &slug)).await;
    assert_eq!(status, StatusCode::OK, "{graph}");

    let numbers: Vec<&str> = graph["packages"].as_array().unwrap().iter().map(|package| package["number"].as_str().unwrap()).collect();
    assert_eq!(numbers, vec!["1.1", "3.1", "3.2"], "the frontend package is not shown: {graph}");
    assert_eq!(graph["hidden_packages"], 1, "it is counted");
    assert_eq!(graph["edges"].as_array().unwrap().len(), 0, "the edges that end in the hidden package are not shown either: {graph}");
    assert!(!graph.to_string().contains(&change.frontend_path), "the answer does not name the repository it hides");
}

#[tokio::test]
async fn the_graph_of_a_change_the_system_does_not_have_is_not_found() {
    let (change, app, token) = adopted_three_repository_change(0).await;
    let (status, _) = get_json_as(&app, Some(&token), &graph_uri(&change, "no-such-change")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// A line written into `tasks.md` after the change was adopted is imported as a line without a task: it is a package that no
/// repository has adopted, and it names neither a task nor a repository.
#[tokio::test]
async fn a_line_added_after_the_adoption_is_a_package_that_is_not_adopted() {
    let (change, app, token) = adopted_three_repository_change(0).await;
    sqlx::query("INSERT INTO spec_change_task (id, spec_change_id, section, number, text, done, position) VALUES ($1, $2, 'Plan', '9.9', 'Added later (Sonnet; REQ-X-001)', false, 99)")
        .bind(Uuid::new_v4()).bind(change.spec_change_id).execute(&change.pool).await.unwrap();
    let slug = slug_of(&change).await;
    let (status, graph) = get_json_as(&app, Some(&token), &graph_uri(&change, &slug)).await;
    assert_eq!(status, StatusCode::OK, "{graph}");
    let packages = graph["packages"].as_array().unwrap();
    assert_eq!(packages.len(), 5, "{graph}");
    let added = packages.iter().find(|package| package["number"] == "9.9").expect("the new line is a package");
    assert_eq!(added["status"], "not_adopted", "{added}");
    assert!(added["task_id"].is_null() && added["repository"].is_null(), "a line without a task names no task and no repository: {added}");
    assert_eq!(packages.iter().filter(|package| package["status"] != "not_adopted").count(), 4, "the adopted packages are unchanged");
}

/// The MCP tool and the REST route are one reading: the same graph for the same caller, and the same refusal to show a
/// repository the caller cannot read.
#[tokio::test]
async fn the_mcp_tool_answers_what_the_rest_route_answers_for_the_same_caller() {
    let (change, app, owner) = adopted_three_repository_change(0).await;
    let slug = slug_of(&change).await;
    let session = mcp_initialize(&app).await;
    let arguments = serde_json::json!({ "system_id": change.system_id.as_uuid(), "slug": slug });

    let (_, rest) = get_json_as(&app, Some(&owner), &graph_uri(&change, &slug)).await;
    let owner_bearer = bearer_of(&change.pool, "human-reviewer").await;
    let called = mcp_call_tool(&app, &session, Some(&owner_bearer), "get_work_graph", arguments.clone()).await;
    assert_eq!(output(&called), rest, "the owner reads the same graph on both surfaces");

    bind_and_invalidate(&change.state, change.system_id, "limited", metadata::Role::Reader, metadata::Effect::Allow).await;
    bind_repo_and_invalidate(&change.state, change.system_id, change.frontend, "limited", metadata::Role::Reader, metadata::Effect::Deny).await;
    let limited = authenticated_as(&change.pool, "limited").await;
    let (_, rest_limited) = get_json_as(&app, Some(&limited), &graph_uri(&change, &slug)).await;
    let limited_bearer = bearer_of(&change.pool, "limited").await;
    let called_limited = mcp_call_tool(&app, &session, Some(&limited_bearer), "get_work_graph", arguments).await;
    assert_eq!(output(&called_limited), rest_limited, "the caller who cannot read one repository reads the same graph on both surfaces");
    assert_eq!(output(&called_limited)["hidden_packages"], 1);
}

#[tokio::test]
async fn the_mcp_tool_names_a_change_the_system_does_not_have() {
    let (change, app, _owner) = adopted_three_repository_change(0).await;
    let session = mcp_initialize(&app).await;
    let owner = bearer_of(&change.pool, "human-reviewer").await;
    let called = mcp_call_tool(&app, &session, Some(&owner), "get_work_graph", serde_json::json!({ "system_id": change.system_id.as_uuid(), "slug": "no-such-change" })).await;
    assert!(called["error"]["message"].as_str().is_some_and(|message| message.contains("no-such-change")), "{called}");
}

// ---- REQ-ENC-003: the version of the graph --------------------------------------------------------------------------------

/// A change adopted before graph versions existed has tasks whose `graph_version` is NULL and no version row at all. It reads as
/// version 1, and the migration of the repository is what made the column and the table (the test database is built from it).
#[tokio::test]
async fn a_change_adopted_before_graph_versions_existed_reads_as_version_one() {
    let (change, app, token) = adopted_three_repository_change(0).await;
    let slug = slug_of(&change).await;
    let columns: Vec<(String, String)> = sqlx::query_as("SELECT column_name, is_nullable FROM information_schema.columns WHERE table_name = 'agent_task' AND column_name = 'graph_version'")
        .fetch_all(&change.pool).await.unwrap();
    assert_eq!(columns, vec![("graph_version".to_owned(), "YES".to_owned())], "the migration added a nullable column");
    let versions: i64 = sqlx::query_scalar("SELECT count(*) FROM work_graph_version WHERE spec_change_id = $1").bind(change.spec_change_id).fetch_one(&change.pool).await.unwrap();
    assert_eq!(versions, 0, "the first version is implicit: adoption writes no version row");

    // What a task created before the migration looks like.
    sqlx::query("UPDATE agent_task SET graph_version = NULL WHERE spec_change_task_id IN (SELECT id FROM spec_change_task WHERE spec_change_id = $1)")
        .bind(change.spec_change_id).execute(&change.pool).await.unwrap();
    let (status, graph) = get_json_as(&app, Some(&token), &graph_uri(&change, &slug)).await;
    assert_eq!(status, StatusCode::OK, "{graph}");
    assert_eq!(graph["graph_version"], 1, "{graph}");
    for package in graph["packages"].as_array().unwrap() {
        assert_eq!(package["graph_version"], 1, "a task without a version was created at version 1: {package}");
    }
}

/// Once later versions exist the highest is the current one; a task adopted afterwards carries it, and the tasks adopted before keep
/// the version they were created from.
#[tokio::test]
async fn a_later_version_is_the_current_one_and_a_task_adopted_afterwards_carries_it() {
    let (change, app, token) = adopted_three_repository_change(0).await;
    let slug = slug_of(&change).await;
    for version in [2, 3] {
        sqlx::query("INSERT INTO work_graph_version (spec_change_id, version, source_sha, reason) VALUES ($1, $2, 'fixture-sha', 'definition_changed')")
            .bind(change.spec_change_id).bind(version).execute(&change.pool).await.unwrap();
    }
    // A line written into tasks.md after the first adoption, for the backend repository.
    sqlx::query("INSERT INTO spec_change_task (id, spec_change_id, section, number, text, done, position) VALUES ($1, $2, 'Plan', '9.9', $3, false, 99)")
        .bind(Uuid::new_v4()).bind(change.spec_change_id).bind(format!("Added later (Sonnet; репозиторий: {}; REQ-X-001)", change.backend_path))
        .execute(&change.pool).await.unwrap();
    crate::proposal_adoption::reconcile_all_merged_proposals(&change.state).await.unwrap();

    let (status, graph) = get_json_as(&app, Some(&token), &graph_uri(&change, &slug)).await;
    assert_eq!(status, StatusCode::OK, "{graph}");
    assert_eq!(graph["graph_version"], 3, "the highest version is the current one: {graph}");
    let version_of = |number: &str| graph["packages"].as_array().unwrap().iter().find(|package| package["number"] == number).unwrap_or_else(|| panic!("no package {number}: {graph}"))["graph_version"].clone();
    assert_eq!(version_of("1.1"), 1, "a task adopted at version 1 keeps it");
    assert_eq!(version_of("9.9"), 3, "a task adopted at version 3 carries it");
}

// ---- REQ-ENC-004: a definition that changed in Git ----------------------------------------------------------------------

/// The lines of `adopted_three_repository_change` (its filler is empty, which leaves a trailing space in each text), with the text of the lines named in `changed` replaced.
fn lines_of(change: &MergedChange, changed: &[(&str, &str)]) -> Vec<Line> {
    let text = |number: &str, default: &str| changed.iter().find(|(n, _)| *n == number).map_or(default.to_owned(), |(_, t)| (*t).to_owned());
    vec![
        line("1.1", &text("1.1", "Build the model "), Some(&change.backend_path)),
        line("2.1", &text("2.1", "Add the page "), Some(&change.frontend_path)).after("1.1"),
        line("3.1", &text("3.1", "Document the page "), Some(&change.third_path)).after("2.1"),
        line("3.2", &text("3.2", "Tidy the docs "), Some(&change.third_path)),
    ]
}

async fn set_status(change: &MergedChange, number: &str, status: &str) -> Uuid {
    let (id, _, _) = change.task(number).await;
    sqlx::query("UPDATE agent_task SET status = $2 WHERE id = $1").bind(id).bind(status).execute(&change.pool).await.unwrap();
    id
}

/// An open task of a line whose text changed takes the new definition and the new version in place; the others keep version 1.
#[tokio::test]
async fn a_changed_line_of_an_open_task_makes_a_new_version_and_updates_the_task_in_place() {
    let (change, _app, _token) = adopted_three_repository_change(0).await;
    let (open_id, status, _) = change.task("2.1").await;
    assert!(matches!(status.as_str(), "open" | "blocked"), "the fixture: an adopted task has not started: {status}");
    change.reimport(&lines_of(&change, &[("2.1", "Add the page and its route")]), &[], "sha-after-edit").await;

    assert_eq!(change.versions().await, vec![(2, "sha-after-edit".to_owned(), "definition_changed".to_owned())]);
    let (title, version) = change.title_and_version("2.1").await;
    assert!(title.contains("Add the page and its route"), "the title follows the new text: {title}");
    assert_eq!(version, Some(2));
    assert_eq!(change.title_and_version("1.1").await.1, Some(1), "a line that did not change keeps its version");
    assert_eq!(change.definition_events(open_id).await, vec![serde_json::json!({"graph_version": 2, "updated_in_place": true})]);
    let (untouched, _, _) = change.task("3.2").await;
    assert!(change.definition_events(untouched).await.is_empty(), "an unchanged line gets no event");
}

/// A task that is under way keeps what it was created from; its history says the definition changed.
#[tokio::test]
async fn a_changed_line_of_a_task_under_way_is_not_rewritten_and_its_history_says_so() {
    let (change, _app, _token) = adopted_three_repository_change(0).await;
    let id = set_status(&change, "1.1", "in_progress").await;
    let before = change.title_and_version("1.1").await;
    change.reimport(&lines_of(&change, &[("1.1", "Build the model differently")]), &[], "sha-after-edit").await;

    assert_eq!(change.versions().await.len(), 1, "the new version exists");
    assert_eq!(change.title_and_version("1.1").await, before, "the task under way is not rewritten");
    assert_eq!(change.definition_events(id).await, vec![serde_json::json!({"graph_version": 2, "updated_in_place": false})]);
}

/// A line checked off in Git, with or without a note, is finished work and not a new definition.
#[tokio::test]
async fn a_line_that_is_done_in_git_makes_no_version() {
    let (change, _app, _token) = adopted_three_repository_change(0).await;
    change.reimport(&lines_of(&change, &[("1.1", "Build the model. Сделано: commit abc")]), &["1.1"], "sha-done").await;
    assert!(change.versions().await.is_empty(), "a done note is not a changed definition");
    // A note added to a line that was already done is not one either.
    change.reimport(&lines_of(&change, &[("1.1", "Build the model. Сделано: commit abc, then def")]), &["1.1"], "sha-done-2").await;
    assert!(change.versions().await.is_empty());
}

/// The same text read again makes nothing.
#[tokio::test]
async fn the_same_text_read_again_makes_no_version() {
    let (change, _app, _token) = adopted_three_repository_change(0).await;
    change.reimport(&lines_of(&change, &[]), &[], "sha-same").await;
    assert!(change.versions().await.is_empty());
    let (id, _, _) = change.task("1.1").await;
    assert!(change.definition_events(id).await.is_empty());
}

/// A changed line nobody adopted has no task whose graph could change: there is no version.
#[tokio::test]
async fn a_changed_line_without_a_task_makes_no_version() {
    let (change, _app, _token) = adopted_three_repository_change(0).await;
    sqlx::query("DELETE FROM agent_task WHERE spec_change_task_id IN (SELECT id FROM spec_change_task WHERE spec_change_id = $1 AND number = '3.2')")
        .bind(change.spec_change_id).execute(&change.pool).await.unwrap();
    change.reimport(&lines_of(&change, &[("3.2", "Tidy the docs, all of them")]), &[], "sha-edit").await;
    assert!(change.versions().await.is_empty());
}

/// Two edits in turn make versions 2 and 3, and a task takes the version of the edit that changed it.
#[tokio::test]
async fn two_changes_in_turn_make_versions_two_and_three() {
    let (change, _app, _token) = adopted_three_repository_change(0).await;
    change.reimport(&lines_of(&change, &[("2.1", "Add the page v2")]), &[], "sha-2").await;
    change.reimport(&lines_of(&change, &[("2.1", "Add the page v2"), ("3.2", "Tidy the docs v3")]), &[], "sha-3").await;

    let versions: Vec<i32> = change.versions().await.into_iter().map(|(v, _, _)| v).collect();
    assert_eq!(versions, vec![2, 3]);
    assert_eq!(change.title_and_version("2.1").await.1, Some(2), "the second edit did not touch this line");
    assert_eq!(change.title_and_version("3.2").await.1, Some(3));
}
