//! Re-adopting a change after cancelled tasks were removed from `tasks.md`. The projection keeps
//! a `spec_change_task` row that still has an `agent_task` (history stays), so the store carries a
//! line the file no longer has. The adopt check must not read a row whose tasks are all cancelled
//! as drift; a row with a live task is still a line nobody approved away.

use super::*;

fn checklist(numbers: &[&str]) -> String {
    let mut out = String::from("## 1. Plan\n\n");
    for number in numbers {
        out.push_str(&format!("- [ ] {number} Task {number} (Sonnet; REQ-X-001)\n"));
    }
    out
}

struct Change {
    state: crate::AppState,
    pool: sqlx::PgPool,
    system_id: common::OrgId,
    repo: RepoId,
    slug: String,
    human: String,
    app: axum::Router,
    base: String,
    _repo_root: tempfile::TempDir,
    _checkout: tempfile::TempDir,
}

impl Change {
    /// A change imported at a commit whose `tasks.md` lists `numbers`, with no proposal
    /// provenance, so the pin is the import commit (`created_from_sha`).
    async fn imported(numbers: &[&str]) -> Change {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let system_id = common::OrgId::generate();
        state.organizations.create_organization(system_id, None, "Adopt cancelled rows system", common::OrgSlug::new(format!("adopt_cancelled_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        state.organizations.update_project_fields(system_id, metadata::OrgKind::System, None).await.unwrap();
        let repo = create_repo_in_org(&state, system_id, &format!("adopt-cancelled-{}", Uuid::new_v4().simple())).await;
        bind_and_invalidate(&state, system_id, "human-owner", metadata::Role::Owner, metadata::Effect::Allow).await;
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)").bind(repo.as_uuid()).bind(system_id.as_uuid()).bind("fixture-spec-sha").execute(&pool).await.unwrap();

        let checkout = tempfile::tempdir().unwrap();
        let checkout_path = checkout.path().to_string_lossy().into_owned();
        run_git(&["init", "-b", "main"], &checkout_path).await;
        run_git(&["config", "user.name", "Integration Test"], &checkout_path).await;
        run_git(&["config", "user.email", "integration@example.invalid"], &checkout_path).await;
        run_git(&["commit", "--allow-empty", "-m", "initial"], &checkout_path).await;
        let bare_url = state.storage.repo_dir(repo).to_string_lossy().into_owned();
        run_git(&["remote", "add", "origin", &bare_url], &checkout_path).await;
        run_git(&["push", "origin", "HEAD:refs/heads/main"], &checkout_path).await;

        let human = format!("Bearer {}", auth::pat::create(&pool, "human-owner", "a person over MCP", None).await.unwrap().token);
        let app = build_app(state.clone());
        let base = rev_parse(&checkout_path, "HEAD").await;
        let change = Change { state, pool, system_id, repo, slug: format!("adopt-cancelled-{}", Uuid::new_v4().simple()), human, app, base, _repo_root: repo_root, _checkout: checkout };
        change.import_at_new_commit(numbers, &[]).await;
        change
    }

    /// The file changes in git and the real projection re-imports it, as a pushed edit does.
    async fn import_at_new_commit(&self, numbers: &[&str], also_in: &[RepoId]) -> String {
        let parent = common::Oid::new(self.base.clone()).unwrap();
        let ops = [git::FileOp::Write { path: format!("openspec/changes/{}/tasks.md", self.slug), mode: git::FileMode::Regular, content: checklist(numbers).into_bytes() }];
        let tree = self.state.git_backend.write_tree_with_files(self.repo, parent.clone(), &ops).await.unwrap();
        let commit = self.state.git_backend.create_commit(self.repo, tree, std::slice::from_ref(&parent), git::Signature { name: "human-owner".into(), email: "owner@example.invalid".into() }, "tasks.md").await.unwrap();
        self.state.spec.replace_changes(self.repo, self.system_id.as_uuid(), &[spec::ParsedChangeInput {
            slug: self.slug.clone(),
            title: Some("A change re-adopted after cancellation".into()),
            proposal: Some("proposal".into()),
            created_from_sha: commit.to_string(),
            archived_at: None, change_class: None,
            repository_ids: std::iter::once(self.repo).chain(also_in.iter().copied()).map(|repo| repo.as_uuid()).collect(),
            deltas: vec![],
            tasks: spec::parse_tasks(&checklist(numbers)).unwrap(),
        }]).await.unwrap();
        commit.to_string()
    }

    async fn mcp(&self, tool: &str, arguments: serde_json::Value) -> serde_json::Value {
        let session = mcp_initialize(&self.app).await;
        mcp_call_tool(&self.app, &session, Some(&self.human), tool, arguments).await
    }

    async fn adopt(&self) -> serde_json::Value {
        self.mcp("adopt_spec_change", serde_json::json!({"system_id": self.system_id.as_uuid(), "slug": self.slug, "repo_id": self.repo.as_uuid()})).await
    }

    async fn task_of(&self, number: &str) -> Uuid {
        sqlx::query_scalar("SELECT t.id FROM agent_task t JOIN spec_change_task sct ON sct.id = t.spec_change_task_id WHERE t.repo_id = $1 AND sct.number = $2 ORDER BY t.created_at LIMIT 1")
            .bind(self.repo.as_uuid()).bind(number).fetch_one(&self.pool).await.unwrap()
    }

    async fn cancel(&self, task: Uuid) {
        let cancelled = self.mcp("cancel_task", serde_json::json!({"repo_id": self.repo.as_uuid(), "task_id": task})).await;
        assert_eq!(cancelled["result"]["structuredContent"]["status"], "cancelled", "{cancelled}");
    }

    async fn store_rows(&self) -> Vec<String> {
        sqlx::query_scalar("SELECT number FROM spec_change_task sct JOIN spec_change sc ON sc.id = sct.spec_change_id WHERE sc.slug = $1 ORDER BY sct.position").bind(&self.slug).fetch_all(&self.pool).await.unwrap()
    }

    async fn preview_blockers(&self) -> Vec<String> {
        let preview = self.mcp("preview_spec_change_adoption", serde_json::json!({"system_id": self.system_id.as_uuid(), "slug": self.slug, "repo_id": self.repo.as_uuid()})).await;
        preview["result"]["structuredContent"]["blockers"].as_array().unwrap_or_else(|| panic!("{preview}")).iter().filter_map(|b| b["code"].as_str().map(str::to_owned)).collect()
    }
}

/// adopt, cancel one task, drop its line from `tasks.md`: the row stays in the store (it has an
/// `agent_task`), and re-adopting must still be accepted.
#[tokio::test]
async fn a_row_whose_tasks_are_all_cancelled_does_not_block_a_re_adopt() {
    let change = Change::imported(&["1.1", "1.2"]).await;
    let adopted = change.adopt().await;
    assert!(adopted["result"]["structuredContent"].is_object(), "the first adopt: {adopted}");
    change.cancel(change.task_of("1.2").await).await;

    let head = change.import_at_new_commit(&["1.1"], &[]).await;
    assert_eq!(change.store_rows().await, vec!["1.1", "1.2"], "the projection keeps the row that has a task; history stays (fixture at {head})");
    assert_eq!(change.preview_blockers().await, Vec::<String>::new(), "a cancelled-only row is not drift");
    let again = change.adopt().await;
    assert!(again["result"]["structuredContent"].is_object(), "re-adopt after the line left tasks.md: {again}");
}

/// The same line, but the row also carries a live task: the file dropped a line somebody can
/// still work, and that stays a blocker.
#[tokio::test]
async fn a_row_with_a_cancelled_and_an_open_task_still_blocks() {
    let change = Change::imported(&["1.1", "1.2"]).await;
    let adopted = change.adopt().await;
    assert!(adopted["result"]["structuredContent"].is_object(), "the first adopt: {adopted}");
    let cancelled_task = change.task_of("1.2").await;
    change.cancel(cancelled_task).await;
    // The schema allows one task per line per repository change, so a second live task on the
    // same line exists when the change spans a second repository.
    let second_repo = create_repo_in_org(&change.state, change.system_id, &format!("adopt-cancelled-second-{}", Uuid::new_v4().simple())).await;
    let second_change = Uuid::new_v4();
    sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) SELECT $1, spec_change_id, $2, 'IN_PROGRESS' FROM repository_change WHERE repo_id = $3 AND spec_change_id = (SELECT id FROM spec_change WHERE slug = $4)")
        .bind(second_change).bind(second_repo.as_uuid()).bind(change.repo.as_uuid()).bind(&change.slug).execute(&change.pool).await.unwrap();
    sqlx::query("INSERT INTO agent_task (repo_id, title, author_subject, spec_change_task_id, repository_change_id) SELECT $2, title, author_subject, spec_change_task_id, $3 FROM agent_task WHERE id = $1")
        .bind(cancelled_task).bind(second_repo.as_uuid()).bind(second_change).execute(&change.pool).await.unwrap();

    change.import_at_new_commit(&["1.1"], &[second_repo]).await;
    assert!(change.preview_blockers().await.contains(&"source_out_of_sync".to_owned()), "a row with an open task is a real mismatch");
}

/// The third case the two above leave open: the line STAYS in `tasks.md` while its only adopted
/// task was cancelled. The work the line names is still ahead, so this is not drift either, and
/// a re-adopt gives the line a fresh task -- the cancelled task keeps its cancellation and
/// retires its line link into plain history instead of blocking the one slot the schema allows
/// (one task per line per repository change). Live scan of the platform: change
/// `managed-agent-operability` carried two such lines (3.2, 8.1) from 2026-11-12 and had been
/// un-re-adoptable since, with a blocker whose words ("is not what the change stored") named a
/// drift that was not there.
#[tokio::test]
async fn a_line_that_stays_after_its_only_task_was_cancelled_is_not_drift_and_gets_a_fresh_task() {
    let change = Change::imported(&["1.1", "1.2"]).await;
    let adopted = change.adopt().await;
    assert!(adopted["result"]["structuredContent"].is_object(), "the first adopt: {adopted}");
    let cancelled_task = change.task_of("1.2").await;
    change.cancel(cancelled_task).await;

    let head = change.import_at_new_commit(&["1.1", "1.2"], &[]).await;
    assert_eq!(change.store_rows().await, vec!["1.1", "1.2"], "the line stayed in the file (fixture at {head})");
    assert_eq!(change.preview_blockers().await, Vec::<String>::new(), "a line whose only task was cancelled is work still ahead, not drift");

    let again = change.adopt().await;
    assert!(again["result"]["structuredContent"].is_object(), "re-adopt with the line still present: {again}");
    let fresh_task = change.task_of("1.2").await;
    assert_ne!(fresh_task, cancelled_task, "the line gets a fresh task; the cancelled one is never resurrected");
    let fresh: (String, bool) = sqlx::query_as("SELECT status, spec_change_task_id IS NOT NULL FROM agent_task WHERE id = $1")
        .bind(fresh_task).fetch_one(&change.pool).await.unwrap();
    assert_eq!(fresh, ("open".to_owned(), true), "the fresh task of a still-open line starts open, carrying the line's trace");
    let retired: (String, bool) = sqlx::query_as("SELECT status, spec_change_task_id IS NOT NULL FROM agent_task WHERE id = $1")
        .bind(cancelled_task).fetch_one(&change.pool).await.unwrap();
    assert_eq!(retired, ("cancelled".to_owned(), false), "the cancellation stays: the old task keeps its status with its line link retired");
}
