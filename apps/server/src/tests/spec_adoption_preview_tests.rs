//! `managed-agent-operability` 4.1 (REQ-MAR-003): one adoption surface for REST and MCP over
//! the approved immutable source — preview (identity, DAG diff, blockers) and a pinned apply.
//! The fence verifies the approved exact intent/spec pair and the content of `tasks.md` at the
//! pinned commit; the branch is a navigation name, never the authority.

use super::*;

fn checklist(lines: &[(&str, &str)]) -> String {
    let mut out = String::from("## 1. Plan\n\n");
    for (number, text) in lines {
        out.push_str(&format!("- [ ] {number} {text} (GPT-6; REQ-X-001)\n"));
    }
    out
}

struct FencedChange {
    state: crate::AppState,
    pool: sqlx::PgPool,
    system_id: common::OrgId,
    repo: RepoId,
    slug: String,
    spec_change_id: Uuid,
    approved_commit: String,
    merge_commit: String,
    branch: String,
    _repo_root: tempfile::TempDir,
    _checkout: tempfile::TempDir,
}

/// One approved conversation proposal merged through the normal merge route, with its
/// `tasks.md` and `proposal.md` in git. The provenance event is appended after the merge, so
/// the queue is adopted only through the REST/MCP surface under test.
async fn fenced_change(checklist_lines: &[(&str, &str)]) -> FencedChange {
    fenced_change_from(checklist(checklist_lines), vec![]).await
}

/// The same, with the whole `tasks.md` given and more files committed beside it (delta specs, accepted specs, task graph); `{slug}` in a path is the change's slug.
async fn fenced_change_from(tasks_md: String, extra_files: Vec<(String, Vec<u8>)>) -> FencedChange {
    let repo_root = tempfile::tempdir().unwrap();
    let state = test_state_real_db(repo_root.path()).await;
    let pool = state.db_pool.clone();
    let system_id = common::OrgId::generate();
    state.organizations.create_organization(
        system_id, None, "Spec adoption preview test system",
        common::OrgSlug::new(format!("spec_adoption_{}", Uuid::new_v4().simple())).unwrap(),
    ).await.unwrap();
    state.organizations.update_project_fields(system_id, metadata::OrgKind::System, None).await.unwrap();

    let repo = create_repo_in_org(&state, system_id, &format!("adopt-{}", Uuid::new_v4().simple())).await;
    bind_and_invalidate(&state, system_id, "human-reviewer", metadata::Role::Owner, metadata::Effect::Allow).await;

    let checkout = tempfile::tempdir().unwrap();
    let checkout_path = checkout.path().to_string_lossy().into_owned();
    run_git(&["init", "-b", "main"], &checkout_path).await;
    run_git(&["config", "user.name", "Integration Test"], &checkout_path).await;
    run_git(&["config", "user.email", "integration@example.invalid"], &checkout_path).await;
    run_git(&["commit", "--allow-empty", "-m", "initial"], &checkout_path).await;
    let bare_url = state.storage.repo_dir(repo).to_string_lossy().into_owned();
    run_git(&["remote", "add", "origin", &bare_url], &checkout_path).await;
    run_git(&["push", "origin", "HEAD:refs/heads/main"], &checkout_path).await;
    let base_sha = rev_parse(&checkout_path, "HEAD").await;

    sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)")
        .bind(repo.as_uuid()).bind(system_id.as_uuid()).bind("fixture-spec-sha")
        .execute(&pool).await.unwrap();

    let slug = format!("adopt-checklist-{}", Uuid::new_v4().simple());
    state.spec.replace_changes(repo, system_id.as_uuid(), &[spec::ParsedChangeInput {
        slug: slug.clone(),
        title: Some("A change adopted over preview".to_string()),
        proposal: Some("Adopted from the pinned commit".to_string()),
        created_from_sha: base_sha.clone(),
        archived_at: None, change_class: None,
        repository_ids: vec![repo.as_uuid()],
        deltas: vec![],
        tasks: spec::parse_tasks(&tasks_md).unwrap(),
    }]).await.unwrap();
    let spec_change_id: Uuid = sqlx::query_scalar("SELECT id FROM spec_change WHERE system_id = $1 AND slug = $2")
        .bind(system_id.as_uuid()).bind(&slug).fetch_one(&pool).await.unwrap();

    let intent_sha = "intent-version-1";
    let spec_sha = "spec-version-1";
    let session = state.conversations.create_session(metadata::NewConversationSession {
        repo_id: repo, subject: "human-reviewer".to_string(), title: Some("Approve the change".to_string()),
        mode: metadata::ConversationMode::Intent, intent_sha: Some(intent_sha.to_string()), spec_sha: Some(spec_sha.to_string()),
    }).await.unwrap();
    state.conversations.approve_version(
        session.id, intent_sha, spec_sha, intent_sha, spec_sha, "human-reviewer", "human", "approval-1", None,
        &serde_json::json!({}), &[],
    ).await.unwrap();

    let proposal_md = "approved proposal\n".to_string();
    let mut files: Vec<(String, Vec<u8>)> = vec![
        (format!("openspec/changes/{slug}/tasks.md"), tasks_md.into_bytes()),
        (format!("openspec/changes/{slug}/proposal.md"), proposal_md.into_bytes()),
    ];
    let repo_uuid = repo.as_uuid().to_string();
    files.extend(extra_files.into_iter().map(|(path, content)| {
        (
            path.replace("{slug}", &slug).replace("{repo}", &repo_uuid),
            String::from_utf8_lossy(&content).replace("{repo}", &repo_uuid).into_bytes(),
        )
    }));
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut ops: Vec<git::FileOp> = Vec::new();
    for (path, content) in &files {
        ops.push(git::FileOp::Write { path: path.clone(), mode: git::FileMode::Regular, content: content.clone() });
    }
    let base_oid = common::Oid::new(base_sha.clone()).unwrap();
    let tree = state.git_backend.write_tree_with_files(repo, base_oid.clone(), &ops).await.unwrap();
    let approved_commit = state.git_backend.create_commit(
        repo, tree, std::slice::from_ref(&base_oid),
        git::Signature { name: "human-reviewer".to_string(), email: "reviewer@example.invalid".to_string() },
        "approved proposal",
    ).await.unwrap();
    let branch = format!("agent/proposal/{}/{}", session.id, slug);
    state.git_backend.update_ref(
        repo, &format!("refs/heads/{branch}"), common::Oid::new("0".repeat(40)).unwrap(), approved_commit.clone(),
    ).await.unwrap();
    let merge_request_id = Uuid::new_v4();
    state.merge_requests.create(
        merge_request_id, repo, "main", repo, &branch, "A change adopted over preview", "", "human-reviewer", false, None,
    ).await.unwrap();

    // The CAG merge gate resolves a change's delta to a merge request through
    // `agent_provenance` (REQ-CAG-002/007). A real proposal is written by an agent task and its
    // merge request is opened by that task, so the fixture records both rows BEFORE merging --
    // the same order production takes. The gate itself is untouched.
    let fixture_repository_change_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM repository_change WHERE spec_change_id = $1 AND repo_id = $2",
    )
    .bind(spec_change_id).bind(repo.as_uuid()).fetch_one(&pool).await.unwrap();
    let fixture_task_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO agent_task (id, repo_id, title, status, priority, author_subject, repository_change_id) \
         VALUES ($1, $2, 'fixture proposal task', 'done', 'normal', 'human-reviewer', $3)",
    )
    .bind(fixture_task_id).bind(repo.as_uuid()).bind(fixture_repository_change_id).execute(&pool).await.unwrap();
    sqlx::query(
        "INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, repository_change_id, agent_task_id, merge_request_id, commit_sha) \
         VALUES ($1, 'human-reviewer', 'human', 'open_merge_request', $2, $3, $4, $5, $6)",
    )
    .bind(repo.as_uuid()).bind(merge_request_id.to_string()).bind(fixture_repository_change_id)
    .bind(fixture_task_id).bind(merge_request_id).bind(approved_commit.to_string())
    .execute(&pool).await.unwrap();

    let human = authenticated_as(&pool, "human-reviewer").await;
    let app = build_app(state.clone());
    let (merge_status, merge_response) = post_json_as(
        &app, Some(&human), &format!("/repos/{repo}/merge-requests/{merge_request_id}/merge"), serde_json::json!({}),
    ).await;
    assert_eq!(merge_status, StatusCode::OK, "the normal merge route performs the proposal merge: {merge_response}");
    let merge_commit: String = sqlx::query_scalar("SELECT merge_commit_oid FROM merge_request WHERE id = $1")
        .bind(merge_request_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    // The two rows above exist only to let the gate resolve the merge. They are scaffolding for
    // this fixture, not queue entries of the change, so they leave with the merge.
    sqlx::query("DELETE FROM agent_provenance WHERE merge_request_id = $1").bind(merge_request_id).execute(&pool).await.unwrap();
    sqlx::query("DELETE FROM agent_task WHERE id = $1").bind(fixture_task_id).execute(&pool).await.unwrap();

    state.conversations.append_event(metadata::NewConversationEvent {
        session_id: session.id, client_event_id: "proposal-created".to_string(), kind: "provenance".to_string(),
        actor_subject: "human-reviewer".to_string(), payload: serde_json::json!({
            "action": "proposal_created", "session_id": session.id, "branch": branch,
            "commit": approved_commit.to_string(), "merge_request_id": merge_request_id,
            "intent_sha": intent_sha, "spec_sha": spec_sha,
            "artifact_paths": [format!("openspec/changes/{slug}/tasks.md"), format!("openspec/changes/{slug}/proposal.md")]
        }),
    }).await.unwrap();

    FencedChange {
        state, pool, system_id, repo, slug, spec_change_id, approved_commit: approved_commit.to_string(), merge_commit, branch,
        _repo_root: repo_root, _checkout: checkout,
    }
}

impl FencedChange {
    /// Records an accepted amendment of this change: a commit on the change's line that rewrites
    /// only its delta spec (never `tasks.md`), plus the lifecycle row a merge leaves behind. A real
    /// merge route cannot be used for a delta carrying `acceptance: required` -- that would demand
    /// trusted acceptance evidence, which a fixture must not invent -- so the merge record is
    /// written the way a merge writes it. `merged = false` records an MR that names the commit
    /// without merging it: an amendment the platform cannot prove.
    async fn amend_delta(&self, delta: Vec<u8>, merged: bool) -> String {
        let refs = self.state.git_backend.list_refs(self.repo).await.unwrap();
        let head = refs.into_iter().find(|reference| reference.name == "refs/heads/main").unwrap().target;
        let path = format!("openspec/changes/{}/specs/demo/spec.md", self.slug);
        let ops = vec![git::FileOp::Write { path, mode: git::FileMode::Regular, content: delta }];
        let tree = self.state.git_backend.write_tree_with_files(self.repo, head.clone(), &ops).await.unwrap();
        let commit = self.state.git_backend.create_commit(
            self.repo, tree, std::slice::from_ref(&head),
            git::Signature { name: "human-reviewer".to_string(), email: "reviewer@example.invalid".to_string() },
            "amendment",
        ).await.unwrap();
        self.state.git_backend.update_ref(self.repo, "refs/heads/main", head, commit.clone()).await.unwrap();
        let amendment_mr = Uuid::new_v4();
        self.state.merge_requests.create(
            amendment_mr, self.repo, "main", self.repo, &format!("amend/{}", self.slug),
            "An accepted amendment", "", "human-reviewer", false, None,
        ).await.unwrap();
        if merged {
            self.state.merge_requests.merge_into(amendment_mr, commit.clone()).await.unwrap();
        } else {
            sqlx::query("UPDATE merge_request SET merge_commit_oid = $2 WHERE id = $1")
                .bind(amendment_mr).bind(commit.as_str()).execute(&self.pool).await.unwrap();
        }
        sqlx::query("UPDATE spec_change SET created_from_sha = $2 WHERE id = $1")
            .bind(self.spec_change_id).bind(commit.as_str()).execute(&self.pool).await.unwrap();
        commit.to_string()
    }

    async fn numbers_adopted(&self) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT sct.number FROM agent_task t JOIN spec_change_task sct ON sct.id = t.spec_change_task_id \
             JOIN spec_change sc ON sc.id = sct.spec_change_id \
             WHERE t.repo_id = $1 AND sc.slug = $2 AND sct.number IS NOT NULL ORDER BY sct.number",
        )
        .bind(self.repo.as_uuid())
        .bind(&self.slug)
        .fetch_all(&self.pool)
        .await
        .unwrap()
    }

    async fn adopted_task_count(&self) -> i64 {
        sqlx::query_scalar(
            "SELECT count(*) FROM agent_task WHERE repository_change_id IN (SELECT rc.id FROM repository_change rc JOIN spec_change sc ON sc.id = rc.spec_change_id WHERE sc.slug = $1)",
        )
            .bind(&self.slug)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    /// Moves the source branch tip forward onto a commit whose `tasks.md` is not what was approved.
    /// A moved branch is a navigation fact, not the authority (D3).
    async fn advance_branch_beyond_the_approval(&self) -> String {
        tree_change_and_commit(
            self,
            &[git::FileOp::Write {
                path: format!("openspec/changes/{}/tasks.md", self.slug),
                mode: git::FileMode::Regular,
                content: b"## 1. Plan\n\n- [ ] 9.9 A line nobody approved (GPT-6; REQ-X-999)\n".to_vec(),
            }],
            "an unapproved edit after approval",
        ).await
    }

    async fn preview(&self) -> (StatusCode, serde_json::Value) {
        let human = authenticated_as(&self.pool, "human-reviewer").await;
        let app = build_app(self.state.clone());
        get_json_as(&app, Some(&human), &format!("/systems/{}/spec/changes/{}/repositories/{}/adoption-preview", self.system_id, self.slug, self.repo)).await
    }

    async fn adopt(&self, body: serde_json::Value) -> (StatusCode, serde_json::Value) {
        let human = authenticated_as(&self.pool, "human-reviewer").await;
        let app = build_app(self.state.clone());
        post_json_as(&app, Some(&human), &format!("/systems/{}/spec/changes/{}/repositories/{}/adopt", self.system_id, self.slug, self.repo), body).await
    }
}

async fn tree_change_and_commit(change: &FencedChange, ops: &[git::FileOp], message: &str) -> String {
    let tip = crate::merge_requests::resolve_branch_tip(change.state.git_backend.as_ref(), change.repo, &change.branch).await.unwrap();
    let tree = change.state.git_backend.write_tree_with_files(change.repo, tip.clone(), ops).await.unwrap();
    let commit = change.state.git_backend.create_commit(
        change.repo, tree, std::slice::from_ref(&tip),
        git::Signature { name: "human-reviewer".to_string(), email: "reviewer@example.invalid".to_string() },
        message,
    ).await.unwrap();
    change.state.git_backend.update_ref(change.repo, &format!("refs/heads/{}", change.branch), tip.clone(), commit.clone()).await.unwrap();
    commit.to_string()
}

/// The latest accepted amendment MR, not the initial conversational proposal commit, pins the task snapshot.
#[tokio::test]
async fn a_merged_amendment_pins_its_actual_merge_commit_for_tasks() {
    let change = fenced_change(&[("1.1", "Write the gateway")]).await;
    let amended_tasks = checklist(&[
        ("1.1", "Write the gateway"),
        ("1.2", "Write the worker"),
    ]);
    let amended_commit = tree_change_and_commit(
        &change,
        &[git::FileOp::Write {
            path: format!("openspec/changes/{}/tasks.md", change.slug),
            mode: git::FileMode::Regular,
            content: amended_tasks.as_bytes().to_vec(),
        }],
        "amend the accepted task checklist",
    )
    .await;
    let amendment_branch = format!("proposal-amendment/{}", Uuid::new_v4().simple());
    change.state.git_backend.update_ref(
        change.repo,
        &format!("refs/heads/{amendment_branch}"),
        common::Oid::new("0".repeat(40)).unwrap(),
        common::Oid::new(amended_commit.clone()).unwrap(),
    ).await.unwrap();
    let amendment_mr = Uuid::new_v4();
    change.state.merge_requests.create(
        amendment_mr, change.repo, "main", change.repo, &amendment_branch,
        "Accepted task checklist amendment", "", "human-reviewer", false, None,
    ).await.unwrap();
    let human = authenticated_as(&change.pool, "human-reviewer").await;
    let app = build_app(change.state.clone());
    let (merge_status, merge_body) = post_json_as(
        &app, Some(&human),
        &format!("/repos/{}/merge-requests/{amendment_mr}/merge", change.repo),
        serde_json::json!({}),
    ).await;
    assert_eq!(merge_status, StatusCode::OK, "the normal merge route accepts the amendment MR: {merge_body}");
    let amendment_merge_commit: String = sqlx::query_scalar(
        "SELECT merge_commit_oid FROM merge_request WHERE id = $1",
    )
    .bind(amendment_mr)
    .fetch_one(&change.pool)
    .await
    .unwrap();
    let session_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM conversation_session WHERE repo_id = $1 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(change.repo.as_uuid())
    .fetch_one(&change.pool)
    .await
    .unwrap();
    change.state.conversations.append_event(metadata::NewConversationEvent {
        session_id,
        client_event_id: format!("proposal-updated-{amendment_mr}"),
        kind: "provenance".to_string(),
        actor_subject: "human-reviewer".to_string(),
        payload: serde_json::json!({
            "action": "proposal_updated", "session_id": session_id, "branch": amendment_branch,
            "commit": amended_commit, "merge_request_id": amendment_mr, "change_slug": change.slug,
            "intent_sha": "intent-version-1", "spec_sha": "spec-version-1",
            "artifact_paths": [format!("openspec/changes/{}/tasks.md", change.slug)]
        }),
    }).await.unwrap();

    change.state.spec.replace_changes(change.repo, change.system_id.as_uuid(), &[spec::ParsedChangeInput {
        slug: change.slug.clone(),
        title: Some("A change adopted over preview".to_string()),
        proposal: Some("Adopted from the accepted amendment snapshot".to_string()),
        created_from_sha: amendment_merge_commit.clone(),
        archived_at: None, change_class: None,
        repository_ids: vec![change.repo.as_uuid()],
        deltas: vec![],
        tasks: spec::parse_tasks(&amended_tasks).unwrap(),
    }]).await.unwrap();

    let (status, preview) = change.preview().await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["identity"]["source_commit"], amendment_merge_commit, "{preview}");
    assert_eq!(preview["identity"]["source_merge_request_id"], amendment_mr.to_string(), "{preview}");
    assert_eq!(preview["identity"]["proposal_merge_request_id"], amendment_mr.to_string(), "{preview}");
    assert_eq!(preview["identity"]["approved_commit"], change.approved_commit, "the original conversation approval remains visible");
    assert!(preview["blockers"].as_array().unwrap().is_empty(), "the accepted amendment snapshot matches the stored tasks: {preview}");
    let added: Vec<&str> = preview["plan"]["added"].as_array().unwrap()
        .iter().filter_map(|task| task["number"].as_str()).collect();
    assert_eq!(added, vec!["1.1", "1.2"], "{preview}");
    let (apply_status, apply_body) = change.adopt(serde_json::json!({"pinned_commit": amendment_merge_commit})).await;
    assert_eq!(apply_status, StatusCode::OK, "the exact accepted amendment snapshot applies: {apply_body}");
    assert_eq!(change.numbers_adopted().await, vec!["1.1", "1.2"]);
}

/// A later ordinary reviewed MR that extends tasks.md is the accepted snapshot
/// even though it is not a conversation `proposal_updated` amendment.
#[tokio::test]
async fn a_later_merged_change_mr_pins_the_stored_tasks_without_a_proposal_update() {
    let change = fenced_change(&[("1.1", "Write the gateway")]).await;
    let amended_tasks = checklist(&[
        ("1.1", "Write the gateway"),
        ("1.2", "Write the worker"),
    ]);
    let main_tip = crate::merge_requests::resolve_branch_tip(change.state.git_backend.as_ref(), change.repo, "main").await.unwrap();
    let tree = change.state.git_backend.write_tree_with_files(change.repo, main_tip.clone(), &[git::FileOp::Write {
        path: format!("openspec/changes/{}/tasks.md", change.slug),
        mode: git::FileMode::Regular,
        content: amended_tasks.as_bytes().to_vec(),
    }]).await.unwrap();
    let commit = change.state.git_backend.create_commit(
        change.repo, tree, std::slice::from_ref(&main_tip),
        git::Signature { name: "human-reviewer".to_string(), email: "reviewer@example.invalid".to_string() },
        "extend the checklist in a reviewed change MR",
    ).await.unwrap();
    let branch = format!("docs/change-{}", Uuid::new_v4().simple());
    change.state.git_backend.update_ref(change.repo, &format!("refs/heads/{branch}"), common::Oid::new("0".repeat(40)).unwrap(), commit).await.unwrap();
    let mr_id = Uuid::new_v4();
    change.state.merge_requests.create(mr_id, change.repo, "main", change.repo, &branch, "Extend the task checklist", "", "human-reviewer", false, None).await.unwrap();
    let human = authenticated_as(&change.pool, "human-reviewer").await;
    let app = build_app(change.state.clone());
    let (merge_status, merge_body) = post_json_as(
        &app, Some(&human),
        &format!("/repos/{}/merge-requests/{mr_id}/merge", change.repo),
        serde_json::json!({}),
    ).await;
    assert_eq!(merge_status, StatusCode::OK, "the normal merge route accepts the later change MR: {merge_body}");
    let merge_commit: String = sqlx::query_scalar("SELECT merge_commit_oid FROM merge_request WHERE id = $1")
        .bind(mr_id)
        .fetch_one(&change.pool)
        .await
        .unwrap();

    change.state.spec.replace_changes(change.repo, change.system_id.as_uuid(), &[spec::ParsedChangeInput {
        slug: change.slug.clone(),
        title: Some("A change adopted over preview".to_string()),
        proposal: Some("Adopted from the later accepted change MR".to_string()),
        created_from_sha: merge_commit.clone(),
        archived_at: None, change_class: None,
        repository_ids: vec![change.repo.as_uuid()],
        deltas: vec![],
        tasks: spec::parse_tasks(&amended_tasks).unwrap(),
    }]).await.unwrap();

    let (status, preview) = change.preview().await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["identity"]["source_commit"], merge_commit, "the later accepted MR is the pin: {preview}");
    assert_eq!(preview["identity"]["source_merge_request_id"], mr_id.to_string(), "{preview}");
    assert_eq!(preview["identity"]["approved_commit"], change.approved_commit, "the original conversation approval remains visible");
    assert!(preview["blockers"].as_array().unwrap().is_empty(), "the later accepted snapshot matches the stored tasks: {preview}");
    let added: Vec<&str> = preview["plan"]["added"].as_array().unwrap()
        .iter().filter_map(|task| task["number"].as_str()).collect();
    assert_eq!(added, vec!["1.1", "1.2"], "{preview}");
    let (apply_status, apply_body) = change.adopt(serde_json::json!({"pinned_commit": merge_commit})).await;
    assert_eq!(apply_status, StatusCode::OK, "the later accepted snapshot applies: {apply_body}");
    assert_eq!(change.numbers_adopted().await, vec!["1.1", "1.2"]);
}

/// The preview must not get slower with every merged MR in the repository.
/// The accepted snapshot comes from one walk of the change's own branch line,
/// so a ten-thousand-merge history costs nothing. The pre-fix code listed every
/// merged MR and opened the repository twice per row; this fails on the scan
/// coming back, not on machine noise.
#[tokio::test]
async fn the_preview_does_not_scale_with_the_number_of_merged_merge_requests() {
    let change = fenced_change(&[("1.1", "Write the gateway")]).await;
    let base_sha: String = sqlx::query_scalar("SELECT created_from_sha FROM spec_change WHERE id = $1")
        .bind(change.spec_change_id)
        .fetch_one(&change.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO merge_request (id, target_repo_id, target_branch, source_repo_id, source_branch, title, description, \
                                    author_subject, status, merge_commit_oid, merged_at) \
         SELECT gen_random_uuid(), $1, 'main', $1, 'unrelated/' || g, 'unrelated merge', '', 'human-reviewer', 'merged', $2, \
                (SELECT max(merged_at) FROM merge_request WHERE target_repo_id = $1) + (g || ' seconds')::interval \
         FROM generate_series(1, 10000) g",
    )
    .bind(change.repo.as_uuid())
    .bind(&base_sha)
    .execute(&change.pool)
    .await
    .unwrap();

    // The importer moves the change tip onto the proposal merge after the merge.
    change.state.spec.replace_changes(change.repo, change.system_id.as_uuid(), &[spec::ParsedChangeInput {
        slug: change.slug.clone(),
        title: Some("A change adopted over preview".to_string()),
        proposal: Some("Adopted from the pinned commit".to_string()),
        created_from_sha: change.merge_commit.clone(),
        archived_at: None, change_class: None,
        repository_ids: vec![change.repo.as_uuid()],
        deltas: vec![],
        tasks: spec::parse_tasks(&checklist(&[("1.1", "Write the gateway")])).unwrap(),
    }]).await.unwrap();

    let started = std::time::Instant::now();
    let (status, preview) = change.preview().await;
    let elapsed = started.elapsed();
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["identity"]["source_commit"], change.merge_commit, "the accepted proposal merge is still the pin: {preview}");
    assert!(preview["blockers"].as_array().unwrap().is_empty(), "{preview}");
    let added: Vec<&str> = preview["plan"]["added"].as_array().unwrap()
        .iter().filter_map(|task| task["number"].as_str()).collect();
    assert_eq!(added, vec!["1.1"], "{preview}");
    assert!(
        elapsed < std::time::Duration::from_secs(5),
        "preview took {elapsed:?} with 10000 unrelated merged MRs -- the source must stay one first-parent walk, not a per-MR scan",
    );
}

/// A line renumbered after adoption (`1a.2` -> `1.6`) leaves the old row behind.
/// It is the same checklist line, not source drift, and must not block adoption.
#[tokio::test]
async fn a_renumbered_checklist_line_does_not_block_adoption() {
    let change = fenced_change(&[("1.1", "Write the gateway")]).await;
    let stale_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO spec_change_task (id, spec_change_id, section, number, text, done, position) \
         VALUES ($1, $2, '1. Plan', NULL, '1a.1 Write the gateway (GPT-6; REQ-X-001)', false, 1)",
    )
    .bind(stale_id)
    .bind(change.spec_change_id)
    .execute(&change.pool)
    .await
    .unwrap();
    let repository_change_id: Uuid = sqlx::query_scalar("SELECT id FROM repository_change WHERE spec_change_id = $1 LIMIT 1")
        .bind(change.spec_change_id)
        .fetch_one(&change.pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO agent_task (id, repo_id, title, status, priority, author_subject, spec_change_task_id, repository_change_id) \
         VALUES ($1, $2, 'stale renumbered line', 'open', 'normal', 'mirror-test', $3, $4)",
    )
    .bind(Uuid::new_v4())
    .bind(change.repo.as_uuid())
    .bind(stale_id)
    .bind(repository_change_id)
    .execute(&change.pool)
    .await
    .unwrap();

    let (status, preview) = change.preview().await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert!(preview["blockers"].as_array().unwrap().is_empty(), "a renumbered line is not drift: {preview}");
}

/// An external proposal uses the real accepted MR merge commit and never needs conversation approval.
#[tokio::test]
async fn a_merged_external_proposal_uses_its_merge_commit_without_approval() {
    let change = fenced_change(&[("1.1", "Write the gateway")]).await;
    let initial_mr: Uuid = sqlx::query_scalar(
        "SELECT (payload->>'merge_request_id')::uuid FROM conversation_event WHERE kind = 'provenance' AND payload->>'branch' = $1",
    )
    .bind(&change.branch)
    .fetch_one(&change.pool)
    .await
    .unwrap();
    let merge_commit: String = sqlx::query_scalar(
        "SELECT merge_commit_oid FROM merge_request WHERE id = $1",
    )
    .bind(initial_mr)
    .fetch_one(&change.pool)
    .await
    .unwrap();

    let session_id: Uuid = sqlx::query_scalar(
        "SELECT session_id FROM conversation_event WHERE kind = 'provenance' AND payload->>'branch' = $1",
    )
    .bind(&change.branch)
    .fetch_one(&change.pool)
    .await
    .unwrap();
    sqlx::query("DELETE FROM conversation_event WHERE session_id = $1")
        .bind(session_id)
        .execute(&change.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM conversation_version_approval WHERE session_id = $1")
        .bind(session_id)
        .execute(&change.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM conversation_session WHERE id = $1")
        .bind(session_id)
        .execute(&change.pool)
        .await
        .unwrap();

    let tasks_md = checklist(&[("1.1", "Write the gateway")]);
    // The importer keeps created_from_sha for an unchanged projection, so make this the change's
    // first import: the accepted merge commit really is the source snapshot it came from.
    sqlx::query("DELETE FROM spec_change WHERE id = $1").bind(change.spec_change_id).execute(&change.pool).await.unwrap();
    change.state.spec.replace_changes(change.repo, change.system_id.as_uuid(), &[spec::ParsedChangeInput {
        slug: change.slug.clone(),
        title: Some("An externally reviewed change".to_string()),
        proposal: Some("Adopted from its accepted merge request".to_string()),
        created_from_sha: merge_commit.clone(),
        archived_at: None, change_class: None,
        repository_ids: vec![change.repo.as_uuid()],
        deltas: vec![],
        tasks: spec::parse_tasks(&tasks_md).unwrap(),
    }]).await.unwrap();

    let (status, preview) = change.preview().await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["identity"]["source_commit"], merge_commit, "{preview}");
    assert_eq!(preview["identity"]["source_merge_request_id"], initial_mr.to_string(), "{preview}");
    assert_eq!(preview["identity"]["approved_commit"], serde_json::Value::Null, "{preview}");
    assert!(preview["blockers"].as_array().unwrap().is_empty(), "the merged external proposal is its own approval: {preview}");
    let approval_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM conversation_version_approval WHERE session_id = $1",
    )
    .bind(session_id)
    .fetch_one(&change.pool)
    .await
    .unwrap();
    assert_eq!(approval_count, 0, "adoption must not create a synthetic conversation approval");
    let session_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM conversation_session WHERE id = $1",
    )
    .bind(session_id)
    .fetch_one(&change.pool)
    .await
    .unwrap();
    assert_eq!(session_count, 0, "external adoption must not require or create a conversation session");

    let drifted = checklist(&[("1.1", "Write an unreviewed replacement")]);
    change.state.spec.replace_changes(change.repo, change.system_id.as_uuid(), &[spec::ParsedChangeInput {
        slug: change.slug.clone(),
        title: Some("An externally reviewed change".to_string()),
        proposal: Some("Adopted from its accepted merge request".to_string()),
        created_from_sha: merge_commit.clone(),
        archived_at: None, change_class: None,
        repository_ids: vec![change.repo.as_uuid()],
        deltas: vec![],
        tasks: spec::parse_tasks(&drifted).unwrap(),
    }]).await.unwrap();
    let (_, drift_preview) = change.preview().await;
    let blockers: Vec<&str> = drift_preview["blockers"].as_array().unwrap()
        .iter().filter_map(|blocker| blocker["code"].as_str()).collect();
    assert!(blockers.contains(&"source_out_of_sync"), "unreviewed checklist drift stays blocked: {drift_preview}");
    let (apply_status, apply_body) = change.adopt(serde_json::json!({})).await;
    assert_eq!(apply_status, StatusCode::CONFLICT, "unreviewed tasks must not materialize: {apply_body}");
    assert_eq!(change.adopted_task_count().await, 0);

    change.state.spec.replace_changes(change.repo, change.system_id.as_uuid(), &[spec::ParsedChangeInput {
        slug: change.slug.clone(),
        title: Some("An externally reviewed change".to_string()),
        proposal: Some("Adopted from its accepted merge request".to_string()),
        created_from_sha: merge_commit.clone(),
        archived_at: None, change_class: None,
        repository_ids: vec![change.repo.as_uuid()],
        deltas: vec![],
        tasks: spec::parse_tasks(&tasks_md).unwrap(),
    }]).await.unwrap();
    let (apply_status, apply_body) = change.adopt(serde_json::json!({"pinned_commit": merge_commit})).await;
    assert_eq!(apply_status, StatusCode::OK, "the accepted task snapshot must materialize: {apply_body}");
    assert_eq!(change.numbers_adopted().await, vec!["1.1"]);
}

/// A legacy push-import without a matching merge request remains adoptable from its imported commit.
#[tokio::test]
async fn a_legacy_import_without_merge_request_keeps_its_created_from_pin() {
    let change = fenced_change(&[("1.1", "Write the gateway")]).await;
    let session_id: Uuid = sqlx::query_scalar(
        "SELECT session_id FROM conversation_event WHERE kind = 'provenance' AND payload->>'branch' = $1",
    ).bind(&change.branch).fetch_one(&change.pool).await.unwrap();
    sqlx::query("DELETE FROM conversation_event WHERE session_id = $1").bind(session_id).execute(&change.pool).await.unwrap();
    sqlx::query("DELETE FROM conversation_version_approval WHERE session_id = $1").bind(session_id).execute(&change.pool).await.unwrap();
    sqlx::query("DELETE FROM conversation_session WHERE id = $1").bind(session_id).execute(&change.pool).await.unwrap();
    sqlx::query("DELETE FROM merge_request WHERE source_branch = $1").bind(&change.branch).execute(&change.pool).await.unwrap();

    let tasks_md = checklist(&[("1.1", "Write the gateway")]);
    // First import of this change: the direct push commit is the only provenance it has.
    sqlx::query("DELETE FROM spec_change WHERE id = $1").bind(change.spec_change_id).execute(&change.pool).await.unwrap();
    change.state.spec.replace_changes(change.repo, change.system_id.as_uuid(), &[spec::ParsedChangeInput {
        slug: change.slug.clone(),
        title: Some("Legacy imported change".to_string()),
        proposal: Some("Imported from a direct push".to_string()),
        created_from_sha: change.approved_commit.clone(),
        archived_at: None, change_class: None,
        repository_ids: vec![change.repo.as_uuid()],
        deltas: vec![],
        tasks: spec::parse_tasks(&tasks_md).unwrap(),
    }]).await.unwrap();

    let (status, preview) = change.preview().await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["identity"]["navigation"], "created_from_sha", "{preview}");
    assert!(preview["identity"]["source_merge_request_id"].is_null(), "{preview}");
    assert!(preview["blockers"].as_array().unwrap().is_empty(), "{preview}");
    let (apply_status, apply_body) = change.adopt(serde_json::json!({"pinned_commit": change.approved_commit})).await;
    assert_eq!(apply_status, StatusCode::OK, "legacy source pin must still apply: {apply_body}");
    assert_eq!(change.numbers_adopted().await, vec!["1.1"]);
}

/// A later unrelated merge must not become the source snapshot; the earlier
/// merged MR that actually changed tasks.md remains the accepted source.
#[tokio::test]
async fn a_later_unrelated_merge_does_not_become_the_source_snapshot() {
    let change = fenced_change(&[("1.1", "Write the gateway")]).await;
    let session_id: Uuid = sqlx::query_scalar(
        "SELECT session_id FROM conversation_event WHERE kind = 'provenance' AND payload->>'branch' = $1",
    ).bind(&change.branch).fetch_one(&change.pool).await.unwrap();
    sqlx::query("DELETE FROM conversation_event WHERE session_id = $1").bind(session_id).execute(&change.pool).await.unwrap();
    sqlx::query("DELETE FROM conversation_version_approval WHERE session_id = $1").bind(session_id).execute(&change.pool).await.unwrap();
    sqlx::query("DELETE FROM conversation_session WHERE id = $1").bind(session_id).execute(&change.pool).await.unwrap();

    let main_tip = crate::merge_requests::resolve_branch_tip(change.state.git_backend.as_ref(), change.repo, "main").await.unwrap();
    let tree = change.state.git_backend.write_tree_with_files(change.repo, main_tip.clone(), &[git::FileOp::Write {
        path: "unrelated.txt".to_string(),
        mode: git::FileMode::Regular,
        content: b"unrelated change".to_vec(),
    }]).await.unwrap();
    let commit = change.state.git_backend.create_commit(
        change.repo, tree, std::slice::from_ref(&main_tip),
        git::Signature { name: "human-reviewer".to_string(), email: "reviewer@example.invalid".to_string() },
        "change unrelated file",
    ).await.unwrap();
    let branch = format!("unrelated/{}", Uuid::new_v4().simple());
    change.state.git_backend.update_ref(
        change.repo, &format!("refs/heads/{branch}"), common::Oid::new("0".repeat(40)).unwrap(), commit,
    ).await.unwrap();
    let mr_id = Uuid::new_v4();
    change.state.merge_requests.create(mr_id, change.repo, "main", change.repo, &branch, "Unrelated change", "", "human-reviewer", false, None).await.unwrap();
    let human = authenticated_as(&change.pool, "human-reviewer").await;
    let app = build_app(change.state.clone());
    let (merge_status, merge_body) = post_json_as(
        &app, Some(&human), &format!("/repos/{}/merge-requests/{mr_id}/merge", change.repo), serde_json::json!({}),
    ).await;
    assert_eq!(merge_status, StatusCode::OK, "the unrelated MR must merge through the normal route: {merge_body}");
    let merge_commit: String = sqlx::query_scalar("SELECT merge_commit_oid FROM merge_request WHERE id = $1")
        .bind(mr_id).fetch_one(&change.pool).await.unwrap();
    // The importer keeps created_from_sha when the projection is unchanged, so make this the
    // change's first import: the unrelated merge commit really is the source it came from.
    sqlx::query("DELETE FROM spec_change WHERE id = $1").bind(change.spec_change_id).execute(&change.pool).await.unwrap();

    let tasks_md = checklist(&[("1.1", "Write the gateway")]);
    change.state.spec.replace_changes(change.repo, change.system_id.as_uuid(), &[spec::ParsedChangeInput {
        slug: change.slug.clone(),
        title: Some("Externally imported change".to_string()),
        proposal: Some("Tasks existed before the unrelated merge".to_string()),
        created_from_sha: merge_commit,
        archived_at: None, change_class: None,
        repository_ids: vec![change.repo.as_uuid()],
        deltas: vec![],
        tasks: spec::parse_tasks(&tasks_md).unwrap(),
    }]).await.unwrap();

    let initial_mr_id: Uuid = sqlx::query_scalar("SELECT id FROM merge_request WHERE source_branch = $1")
        .bind(&change.branch).fetch_one(&change.pool).await.unwrap();
    let initial_merge_commit: String = sqlx::query_scalar("SELECT merge_commit_oid FROM merge_request WHERE id = $1")
        .bind(initial_mr_id).fetch_one(&change.pool).await.unwrap();

    let (status, preview) = change.preview().await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["identity"]["source_commit"], initial_merge_commit, "the earlier accepted MR is the pin: {preview}");
    assert_eq!(preview["identity"]["source_merge_request_id"], initial_mr_id.to_string(), "{preview}");
    assert!(preview["blockers"].as_array().unwrap().is_empty(), "the unrelated merge is ignored, not treated as a blocker: {preview}");
    let (apply_status, apply_body) = change.adopt(serde_json::json!({"pinned_commit": initial_merge_commit})).await;
    assert_eq!(apply_status, StatusCode::OK, "the earlier accepted snapshot applies: {apply_body}");
    assert_eq!(change.numbers_adopted().await, vec!["1.1"]);
}

/// The classic path keeps working: a merged proposal whose branch is untouched adopts through REST.
#[tokio::test]
async fn a_merged_proposal_adopts_through_rest_with_the_branch_in_place() {
    let change = fenced_change(&[("1.1", "Write the gateway"), ("1.2", "Write the worker")]).await;
    let (status, body) = change.adopt(serde_json::json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(change.numbers_adopted().await, vec!["1.1", "1.2"]);
}

/// REQ-MAR-003: the merged proposal's branch is routinely deleted after merge; the queue must
/// still adopt, with the approval fence verified over the merged commit identity, not the branch.
#[tokio::test]
async fn a_deleted_proposal_branch_does_not_block_adoption() {
    let change = fenced_change(&[("1.1", "Write the gateway"), ("1.2", "Write the worker")]).await;
    // The merge route already adopted; the deleted branch must not break the retry, and the
    // fence must not silently weaken either (the approved commit stays contained in the merge).
    change.state.git_backend.update_ref(
        change.repo,
        &format!("refs/heads/{}", change.branch),
        common::Oid::new(change.approved_commit.clone()).unwrap(),
        common::Oid::new("0".repeat(40)).unwrap(),
    ).await.unwrap();
    let (status, body) = change.adopt(serde_json::json!({})).await;
    assert_eq!(status, StatusCode::OK, "adoption after branch deletion must not fail: {body}");
    assert_eq!(change.adopted_task_count().await, 2, "the retry must not duplicate or drop the queue");
}

/// The moved branch is not the backend decision D3: what is verified is the pinned commit's
/// content, so an unapproved edit parked on the branch must NOT block adopting the approved
/// version's queue.
#[tokio::test]
async fn a_branch_moved_after_merge_adopts_the_approved_contents_not_the_new_edit() {
    let change = fenced_change(&[("1.1", "Write the gateway"), ("1.2", "Write the worker")]).await;
    let new_tip = change.advance_branch_beyond_the_approval().await;
    assert_ne!(new_tip, change.approved_commit, "the fixture moved the branch");
    let (status, body) = change.adopt(serde_json::json!({})).await;
    assert_eq!(status, StatusCode::OK, "the branch is navigation; the pinned commit decides: {body}");
    let numbers = change.numbers_adopted().await;
    assert_eq!(numbers, vec!["1.1", "1.2"], "the adopted queue is the approved checklist, never the unapproved edit");
    let unapproved_adopted: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM agent_task WHERE title LIKE '%9.9%'",
    ).fetch_one(&change.pool).await.unwrap();
    assert_eq!(unapproved_adopted, 0, "an unapproved edit must never materialise as a task");
}

/// The preview answers what apply will do before apply does it: the pinned identity, the DAG
/// diff, and the blockers.
#[tokio::test]
async fn the_preview_lists_identity_dag_diff_and_blockers() {
    let change = fenced_change(&[("1.1", "Write the gateway"), ("1.2", "Write the worker")]).await;
    // A task already adopted earlier must show up as existing, not as an addition.
    let (adopt_status, adopt_body) = change.adopt(serde_json::json!({})).await;
    assert_eq!(adopt_status, StatusCode::OK, "{adopt_body}");
    let (status, preview) = change.preview().await;
    assert_eq!(status, StatusCode::OK, "the preview route must answer: {preview}");
    assert_eq!(preview["identity"]["approved_commit"], change.approved_commit.as_str(), "{preview}");
    assert_eq!(preview["identity"]["branch"], change.branch.as_str(), "{preview}");
    assert_eq!(preview["identity"]["navigation"], "branch_at_tip", "{preview}");
    let added: Vec<&str> = preview["plan"]["added"].as_array().unwrap().iter().filter_map(|t| t["number"].as_str()).collect();
    assert!(added.is_empty(), "nothing is left to add after the adoption: {added:?}");
    let existing: Vec<&str> = preview["plan"]["existing"].as_array().unwrap().iter().filter_map(|t| t["number"].as_str()).collect();
    assert_eq!(existing, vec!["1.1", "1.2"], "{preview}");
    assert!(preview["blockers"].as_array().unwrap().is_empty(), "{preview}");
    assert!(preview["plan"]["edges"].as_array().unwrap().is_empty(), "{preview}");
}

/// An explicit System writer's adoption is the approval action; no conversation is required.
#[tokio::test]
async fn adoption_by_system_writer_does_not_require_conversation_approval() {
    let change = fenced_change(&[("1.1", "Write the gateway")]).await;
    let session_id: Uuid = sqlx::query_scalar(
        "SELECT session_id FROM conversation_event WHERE kind = 'provenance' AND payload->>'branch' = $1",
    )
    .bind(&change.branch)
    .fetch_one(&change.pool)
    .await
    .unwrap();
    sqlx::query("DELETE FROM conversation_version_approval WHERE session_id = $1")
        .bind(session_id)
        .execute(&change.pool)
        .await
        .unwrap();

    let (preview_status, preview) = change.preview().await;
    assert_eq!(preview_status, StatusCode::OK, "{preview}");
    let blockers: Vec<&str> = preview["blockers"].as_array().unwrap().iter()
        .filter_map(|blocker| blocker["code"].as_str())
        .collect();
    assert!(!blockers.contains(&"approval_missing"), "explicit System Write adoption needs no conversation approval: {preview}");

    let (apply_status, body) = change.adopt(serde_json::json!({ "pinned_commit": change.merge_commit } )).await;
    assert_eq!(apply_status, StatusCode::OK, "the exact merged source commit remains adoptable: {body}");
    assert_eq!(change.numbers_adopted().await, vec!["1.1"]);
}

/// Content drift only becomes visible when it is checked against the pinned commit: checklist
/// rows in the store that no longer match `tasks.md` at the pinned commit refuse both surfaces.
#[tokio::test]
async fn the_preview_and_the_apply_refuse_a_source_that_disagrees_with_the_pinned_commit() {
    let change = fenced_change(&[("1.1", "Write the gateway"), ("1.2", "Write the worker")]).await;
    // Reload the change from a checklist that disagrees with the approved file while keeping the
    // same pin: the store rows and the approved blob must be provably the same source.
    state_spec_replace_with_drift(&change).await;
    let (status, preview) = change.preview().await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    let blockers: Vec<&str> = preview["blockers"].as_array().unwrap().iter().filter_map(|b| b["code"].as_str()).collect();
    assert!(blockers.contains(&"source_out_of_sync"), "the drift must be named before any apply: {preview}");
    let (apply_status, body) = change.adopt(serde_json::json!({})).await;
    assert_eq!(apply_status, StatusCode::CONFLICT, "a drifted source must not adopt: {body}");
    assert_eq!(change.adopted_task_count().await, 0, "nothing was adopted from the drifted source");
}

/// The preview reports the checkbox adoption will materialize: the imported snapshot's
/// stored `done`, not the live agent-task progress (empty before adoption, so the detail
/// projection reads `false` for every line of a never-adopted change). A stored checkbox
/// that disagrees with the pinned file is drift on both surfaces; a штатный re-import
/// clears it.
#[tokio::test]
async fn the_preview_reports_the_source_checkbox_and_refuses_a_done_drift() {
    let tasks_md = "## 1. Plan\n\n- [x] 1.1 Write the gateway (GPT-6; REQ-X-001)\n- [ ] 1.2 Write the worker (GPT-6; REQ-X-001)\n";
    let change = fenced_change_from(tasks_md.to_owned(), vec![]).await;

    // The store is exactly the pinned source (the importer synced it): no drift, and the
    // preview must say 1.1 materializes done even though nothing is adopted yet.
    let (status, preview) = change.preview().await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    let blockers: Vec<&str> = preview["blockers"].as_array().unwrap().iter().filter_map(|b| b["code"].as_str()).collect();
    assert!(blockers.is_empty(), "a synced store is not drift: {preview}");
    let planned_done = |number: &str| preview["plan"]["added"].as_array().unwrap().iter()
        .find(|line| line["number"].as_str() == Some(number))
        .map(|line| line["done"].as_bool().unwrap())
        .unwrap_or_else(|| panic!("line {number} missing from the plan: {preview}"));
    assert!(planned_done("1.1"), "the pinned [x] line materializes done, whatever the live progress says: {preview}");
    assert!(!planned_done("1.2"), "the pinned [ ] line materializes open: {preview}");

    // A store whose checkbox disagrees with the pinned file is drift: preview names it,
    // the apply refuses without materializing anything.
    let drifted = tasks_md.replace("- [x] 1.1", "- [ ] 1.1");
    change.state.spec.replace_changes(change.repo, change.system_id.as_uuid(), &[spec::ParsedChangeInput {
        slug: change.slug.clone(),
        title: Some("A change adopted over preview".to_string()),
        proposal: Some("Adopted from the pinned commit".to_string()),
        created_from_sha: change.approved_commit.clone(),
        archived_at: None, change_class: None,
        repository_ids: vec![change.repo.as_uuid()],
        deltas: vec![],
        tasks: spec::parse_tasks(&drifted).unwrap(),
    }]).await.unwrap();
    let (_, preview) = change.preview().await;
    let blockers: Vec<&str> = preview["blockers"].as_array().unwrap().iter().filter_map(|b| b["code"].as_str()).collect();
    assert!(blockers.contains(&"source_out_of_sync"), "a done drift must be named before any apply: {preview}");
    let (apply_status, body) = change.adopt(serde_json::json!({ "pinned_commit": change.merge_commit })).await;
    assert_eq!(apply_status, StatusCode::CONFLICT, "a drifted checkbox must not adopt: {body}");
    assert_eq!(change.adopted_task_count().await, 0, "nothing was adopted from the drifted source");

    // The штатный re-import of the accepted snapshot clears the drift: the preview is
    // adoptable again and reports the true checkbox.
    change.state.spec.replace_changes(change.repo, change.system_id.as_uuid(), &[spec::ParsedChangeInput {
        slug: change.slug.clone(),
        title: Some("A change adopted over preview".to_string()),
        proposal: Some("Adopted from the pinned commit".to_string()),
        created_from_sha: change.approved_commit.clone(),
        archived_at: None, change_class: None,
        repository_ids: vec![change.repo.as_uuid()],
        deltas: vec![],
        tasks: spec::parse_tasks(tasks_md).unwrap(),
    }]).await.unwrap();
    let (_, preview) = change.preview().await;
    let blockers: Vec<&str> = preview["blockers"].as_array().unwrap().iter().filter_map(|b| b["code"].as_str()).collect();
    assert!(blockers.is_empty(), "the re-import reconciled the store: {preview}");
    assert!(planned_done("1.1"), "{preview}");
    let (apply_status, body) = change.adopt(serde_json::json!({ "pinned_commit": change.merge_commit })).await;
    assert_eq!(apply_status, StatusCode::OK, "the reconciled source adopts: {body}");
    let statuses: Vec<(Option<String>, String)> = sqlx::query_as(
        "SELECT sct.number, t.status FROM agent_task t JOIN spec_change_task sct ON sct.id = t.spec_change_task_id \
         WHERE sct.spec_change_id = $1 AND sct.number IS NOT NULL ORDER BY sct.number",
    )
    .bind(change.spec_change_id)
    .fetch_all(&change.pool)
    .await
    .unwrap();
    assert_eq!(statuses, vec![(Some("1.1".into()), "done".into()), (Some("1.2".into()), "open".into())], "adoption materialized the checked line as done: {statuses:?}");
}

async fn state_spec_replace_with_drift(change: &FencedChange) {
    change.state.spec.replace_changes(change.repo, change.system_id.as_uuid(), &[spec::ParsedChangeInput {
        slug: change.slug.clone(),
        title: Some("A change adopted over preview".to_string()),
        proposal: Some("Adopted from the pinned commit".to_string()),
        created_from_sha: change.approved_commit.clone(),
        archived_at: None, change_class: None,
        repository_ids: vec![change.repo.as_uuid()],
        deltas: vec![],
        tasks: spec::parse_tasks(&checklist(&[("1.1", "Write the gateway"), ("1.2", "Write the worker CHANGED AFTER APPROVAL")])).unwrap(),
    }]).await.unwrap();
}

/// Apply carries the identity it saw. Renewal here means: a second surface saw a different
/// pin, so the apply must refuse instead of adopting whatever arrived last.
#[tokio::test]
async fn the_apply_refuses_a_pin_that_is_not_the_current_approved_commit() {
    let change = fenced_change(&[("1.1", "Write the gateway"), ("1.2", "Write the worker")]).await;
    let new_tip = change.advance_branch_beyond_the_approval().await;
    let (status, body) = change.adopt(serde_json::json!({ "pinned_commit": new_tip })).await;
    assert_eq!(status, StatusCode::CONFLICT, "a stale or foreign pin must be refused: {body}");
    assert!(serde_json::to_string(&body).unwrap_or_default().contains("pinned") || body.as_str().map(|s| s.contains("pinned")).unwrap_or(false), "the refusal names the pin (CAS), not the branch: {body}");
    assert_eq!(change.adopted_task_count().await, 0);
    let (status_ok, body_ok) = change.adopt(serde_json::json!({ "pinned_commit": change.merge_commit })).await;
    assert_eq!(status_ok, StatusCode::OK, "the actual source commit applies: {body_ok}");
    assert_eq!(change.numbers_adopted().await, vec!["1.1", "1.2"]);
}

/// A retired line absent from the pinned checklist stays in history and is not requeued.
#[tokio::test]
async fn a_retired_line_missing_from_the_pinned_checklist_is_not_requeued() {
    let change = fenced_change(&[("1.1", "Write the gateway")]).await;
    let stale_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO spec_change_task (id, spec_change_id, section, number, text, done, position) \
         VALUES ($1, $2, '1. Plan', '4.7', 'Removed checklist line', false, 2)",
    )
    .bind(stale_id)
    .bind(change.spec_change_id)
    .execute(&change.pool)
    .await
    .unwrap();
    let repository_change_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM repository_change WHERE spec_change_id = $1 LIMIT 1",
    )
    .bind(change.spec_change_id)
    .fetch_one(&change.pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO agent_task (id, repo_id, title, status, priority, author_subject, spec_change_task_id, repository_change_id) \
         VALUES ($1, $2, 'removed checklist line', 'cancelled', 'normal', 'mirror-test', $3, $4)",
    )
    .bind(Uuid::new_v4())
    .bind(change.repo.as_uuid())
    .bind(stale_id)
    .bind(repository_change_id)
    .execute(&change.pool)
    .await
    .unwrap();

    let (preview_status, preview) = change.preview().await;
    assert_eq!(preview_status, StatusCode::OK, "{preview}");
    assert!(preview["blockers"].as_array().unwrap().is_empty(), "{preview}");
    let added: Vec<&str> = preview["plan"]["added"].as_array().unwrap()
        .iter().filter_map(|task| task["number"].as_str()).collect();
    assert_eq!(added, vec!["1.1"], "only the pinned checklist line is planned: {preview}");

    let (apply_status, apply_body) = change.adopt(serde_json::json!({})).await;
    assert_eq!(apply_status, StatusCode::OK, "the pinned checklist applies: {apply_body}");
    let live_stale_tasks: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM agent_task WHERE spec_change_task_id = $1 AND status <> 'cancelled'",
    )
    .bind(stale_id)
    .fetch_one(&change.pool)
    .await
    .unwrap();
    assert_eq!(live_stale_tasks, 0, "the removed 4.7 line must not return to the queue");
}

/// A retry through either surface after the first adoption must not duplicate the queue.
#[tokio::test]
async fn adopting_twice_does_not_duplicate_the_queue() {
    let change = fenced_change(&[("1.1", "Write the gateway"), ("1.2", "Write the worker")]).await;
    let (first_status, first_body) = change.adopt(serde_json::json!({})).await;
    assert_eq!(first_status, StatusCode::OK, "{first_body}");
    let adopted = change.numbers_adopted().await;
    assert_eq!(adopted, vec!["1.1", "1.2"]);
    let (second_status, second_body) = change.adopt(serde_json::json!({})).await;
    assert_eq!(second_status, StatusCode::OK, "{second_body}");
    assert_eq!(change.numbers_adopted().await, adopted, "the retry returns the same queue");
    assert_eq!(change.adopted_task_count().await, 2, "no duplicate rows");
}

/// scenario-evidence-contract REQ-SEC-001: adoption reads the delta specs, the accepted specs and `.platform/tasks.yaml` at the
/// pinned commit; a task whose scenario resolves keeps its place and carries the binding, a task naming a scenario that exists
/// nowhere is `blocked (evidence_unresolved)`, and neither fails the adoption. The files are the spec crate's own fixtures.
#[tokio::test]
/// One adopted task's binding row, read straight from the queue.
async fn binding_rows(change: &FencedChange) -> Vec<(String, String, Option<String>, Option<serde_json::Value>)> {
    sqlx::query_as(
        "SELECT sct.number, t.status, t.blocked_reason, t.evidence_binding \
           FROM agent_task t JOIN spec_change_task sct ON sct.id = t.spec_change_task_id \
          WHERE sct.spec_change_id = $1 ORDER BY sct.number",
    )
    .bind(change.spec_change_id)
    .fetch_all(&change.pool)
    .await
    .unwrap()
}

fn row_of<'a>(rows: &'a [(String, String, Option<String>, Option<serde_json::Value>)], number: &str)
    -> &'a (String, String, Option<String>, Option<serde_json::Value>) {
    rows.iter().find(|row| row.0 == number).unwrap_or_else(|| panic!("task {number}: {rows:?}"))
}

/// Owner decision 2026-12-13: the main end-to-end regression, reproducing the SDEL sequence. The
/// approved revision knows one scenario; the task naming a second one is `evidence_unresolved`. A
/// later accepted amendment adds that scenario's `verify:` binding without touching `tasks.md`;
/// the reconciliation resolves the binding from the amendment while the approved task plan stays
/// the fence. Repeated reconciliation is idempotent.
#[tokio::test]
async fn an_accepted_amendment_resolves_evidence_bindings_without_touching_tasks_md() {
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/spec/tests/fixtures/evidence-binding");
    let read = |name: &str| std::fs::read(fixtures.join(name)).unwrap();
    let tasks_md = "## 1. Plan\n\n- [ ] 1.1 Bound now (Sonnet; сценарий: REQ-D-001 «Есть проверка»)\n- [ ] 1.2 Bound by the amendment (Sonnet; сценарий: REQ-D-001 «Новая проверка»)\n".to_owned();
    let change = fenced_change_from(
        tasks_md,
        vec![
            ("openspec/specs/demo/spec.md".to_owned(), read("accepted-spec.md")),
            ("openspec/changes/{slug}/specs/demo/spec.md".to_owned(), read("delta-spec-amendment-before.md")),
            (".platform/tasks.yaml".to_owned(), read("tasks.yaml")),
        ],
    )
    .await;

    let (status, body) = change.adopt(serde_json::json!({})).await;
    assert_eq!(status, StatusCode::OK, "the first adoption applies: {body}");
    let rows = binding_rows(&change).await;
    assert_eq!((row_of(&rows, "1.1").1.as_str(), row_of(&rows, "1.1").2.as_deref()), ("open", None), "{rows:?}");
    assert_eq!(
        (row_of(&rows, "1.2").1.as_str(), row_of(&rows, "1.2").2.as_deref()),
        ("blocked", Some("evidence_unresolved")),
        "the scenario the approved revision never named cannot bind: {rows:?}"
    );
    // The approved task plan is the tasks snapshot the fence pinned, not the proposal commit: it is
    // recorded so the reconciliation can be held to it.
    let presented_task_plan = row_of(&rows, "1.1").3.as_ref().unwrap()["sources"]["task_plan_sha"].as_str().unwrap().to_owned();
    assert_eq!(presented_task_plan.len(), 40, "the plan revision is a full commit id: {presented_task_plan}");

    // The amendment lands on the change's line as a merged MR and changes only the delta spec.
    let amendment = change.amend_delta(read("delta-spec-amendment-after.md"), true).await;

    let (status, body) = change.adopt(serde_json::json!({})).await;
    assert_eq!(status, StatusCode::OK, "the reconciliation applies: {body}");
    let rows = binding_rows(&change).await;
    assert_eq!(
        (row_of(&rows, "1.2").1.as_str(), row_of(&rows, "1.2").2.as_deref()),
        ("open", None),
        "the accepted amendment resolves the binding: {rows:?}"
    );
    let sources = row_of(&rows, "1.2").3.as_ref().unwrap()["sources"].clone();
    assert_eq!(sources["task_plan_sha"], serde_json::json!(presented_task_plan), "the approved task plan SHA is preserved: {sources}");
    assert_eq!(sources["evidence_source_sha"], serde_json::json!(amendment), "bindings come from the accepted amendment: {sources}");
    assert_ne!(sources["task_plan_sha"], sources["evidence_source_sha"], "{sources}");
    assert!(sources["advanced"].as_str().unwrap_or_default().contains("accepted amendment"), "{sources}");

    // Idempotent: a repeated reconciliation rewrites nothing and reopens nothing.
    let count_before = change.adopted_task_count().await;
    let (status, body) = change.adopt(serde_json::json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rows_again = binding_rows(&change).await;
    assert_eq!(change.adopted_task_count().await, count_before, "no duplicate queue rows");
    assert_eq!(row_of(&rows_again, "1.2").1.as_str(), "open", "still resolved");
    assert_eq!(row_of(&rows_again, "1.1").1.as_str(), "open", "a resolved task keeps its state");
}

/// Owner decision 2026-12-13: a revision the platform cannot prove -- here an MR that names the
/// commit without merging it -- never becomes the evidence source, and the plan's historical
/// bindings are not presented as current either: the task stays blocked.
#[tokio::test]
async fn an_unprovable_amendment_leaves_the_task_blocked_even_when_the_plan_bound_it() {
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/spec/tests/fixtures/evidence-binding");
    let read = |name: &str| std::fs::read(fixtures.join(name)).unwrap();
    let tasks_md = "## 1. Plan\n\n- [ ] 1.1 Bound now (Sonnet; сценарий: REQ-D-001 «Есть проверка»)\n- [ ] 1.2 Bound by the amendment (Sonnet; сценарий: REQ-D-001 «Новая проверка»)\n".to_owned();
    let change = fenced_change_from(
        tasks_md,
        vec![
            ("openspec/specs/demo/spec.md".to_owned(), read("accepted-spec.md")),
            ("openspec/changes/{slug}/specs/demo/spec.md".to_owned(), read("delta-spec-amendment-before.md")),
            (".platform/tasks.yaml".to_owned(), read("tasks.yaml")),
        ],
    )
    .await;
    let (status, body) = change.adopt(serde_json::json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rows = binding_rows(&change).await;
    assert_eq!(row_of(&rows, "1.1").1.as_str(), "open", "the plan resolved this one: {rows:?}");

    // The commit is real and on the line, but no merge took it: the platform must not trust it.
    change.amend_delta(read("delta-spec-amendment-after.md"), false).await;

    let (status, body) = change.adopt(serde_json::json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rows = binding_rows(&change).await;
    assert_eq!(
        (row_of(&rows, "1.1").1.as_str(), row_of(&rows, "1.1").2.as_deref()),
        ("blocked", Some("evidence_unresolved")),
        "stale plan bindings must not look current: {rows:?}"
    );
    let reasons = row_of(&rows, "1.1").3.as_ref().unwrap()["unresolved"].as_array().unwrap().clone();
    assert!(
        reasons.iter().any(|entry| entry["reason"].as_str().unwrap_or_default().contains("not current")),
        "the block must name the unprovable revision: {reasons:?}"
    );
    assert_eq!(
        (row_of(&rows, "1.2").1.as_str(), row_of(&rows, "1.2").2.as_deref()),
        ("blocked", Some("evidence_unresolved")),
        "the unaccepted amendment resolves nothing: {rows:?}"
    );
}

#[tokio::test]
async fn adoption_binds_scenarios_and_blocks_only_the_task_whose_scenario_is_unresolved() {
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/spec/tests/fixtures/evidence-binding");
    let read = |name: &str| std::fs::read(fixtures.join(name)).unwrap();
    let tasks_md = "## 1. Plan\n\n- [ ] 1.1 Bound scenario (Sonnet; сценарий: REQ-D-001 «Есть проверка»)\n- [ ] 1.2 Missing scenario (Sonnet; сценарий: REQ-D-001 «Нет такого»)\n- [ ] 1.3 Accepted scenario (Sonnet; сценарий: REQ-A-001 «Уже принятый»)\n".to_owned();
    let change = fenced_change_from(
        tasks_md,
        vec![
            ("openspec/specs/demo/spec.md".to_owned(), read("accepted-spec.md")),
            ("openspec/changes/{slug}/specs/demo/spec.md".to_owned(), read("delta-spec.md")),
            (".platform/tasks.yaml".to_owned(), read("tasks.yaml")),
        ],
    )
    .await;
    let (status, body) = change.adopt(serde_json::json!({})).await;
    assert_eq!(status, StatusCode::OK, "an unresolved scenario never fails the adoption: {body}");
    let rows: Vec<(String, String, Option<String>, Option<serde_json::Value>)> = sqlx::query_as(
        "SELECT sct.number, t.status, t.blocked_reason, t.evidence_binding FROM agent_task t JOIN spec_change_task sct ON sct.id = t.spec_change_task_id \
         WHERE sct.spec_change_id = $1 ORDER BY sct.number",
    )
    .bind(change.spec_change_id)
    .fetch_all(&change.pool)
    .await
    .unwrap();
    let row = |number: &str| rows.iter().find(|row| row.0 == number).unwrap_or_else(|| panic!("task {number}: {rows:?}"));
    assert_eq!((row("1.1").1.as_str(), row("1.1").2.as_deref()), ("open", None), "{rows:?}");
    assert_eq!(row("1.1").3.as_ref().unwrap()["scenarios"][0]["repository_task_id"], "unit");
    assert_eq!((row("1.2").1.as_str(), row("1.2").2.as_deref()), ("blocked", Some("evidence_unresolved")), "{rows:?}");
    assert!(row("1.2").3.as_ref().unwrap()["unresolved"][0]["blocking"].as_bool().unwrap());
    assert_eq!((row("1.3").1.as_str(), row("1.3").2.as_deref()), ("open", None), "an accepted scenario is not blocked: {rows:?}");

    // The REST task list carries the binding of the task it belongs to (the MCP tools map the same row).
    let human = authenticated_as(&change.pool, "human-reviewer").await;
    let (list_status, list) = get_json_as(&build_app(change.state.clone()), Some(&human), &format!("/repos/{}/tasks", change.repo)).await;
    assert_eq!(list_status, StatusCode::OK, "{list}");
    let listed = list.as_array().or_else(|| list["tasks"].as_array()).unwrap_or_else(|| panic!("{list}"));
    let blocked: Vec<_> = listed.iter().filter(|task| task["blocked_reason"] == "evidence_unresolved").collect();
    assert_eq!(blocked.len(), 1, "{list}");
    assert_eq!(blocked[0]["evidence_binding"]["unresolved"][0]["blocking"], true);

    let (again, again_body) = change.adopt(serde_json::json!({})).await;
    assert_eq!(again, StatusCode::OK, "{again_body}");
    assert_eq!(change.adopted_task_count().await, 3, "a repeated adoption adds nothing");
}

/// Client defect: a repository added to `scope.yaml` in Git after the proposal
/// was approved appeared in the imported change and was adoptable, although no
/// approved artifact named it. The fence now compares the pinned file with the
/// imported scope and names the difference before anything is created.
#[tokio::test]
async fn the_preview_and_the_apply_refuse_a_scope_that_gained_a_repository_after_approval() {
    let change = fenced_change_from(
        checklist(&[("1.1", "Write the gateway")]),
        vec![("openspec/changes/{slug}/scope.yaml".to_string(), b"repositories:\n  - repo_id: {repo}\n".to_vec())],
    )
    .await;
    let extra_path = format!("impl-{}", Uuid::new_v4().simple());
    let extra = create_repo_in_org(&change.state, change.system_id, &extra_path).await;
    change.state.spec.replace_changes(change.repo, change.system_id.as_uuid(), &[spec::ParsedChangeInput {
        slug: change.slug.clone(),
        title: Some("A change adopted over preview".to_string()),
        proposal: Some("Adopted from the pinned commit".to_string()),
        created_from_sha: change.approved_commit.clone(),
        archived_at: None, change_class: None,
        repository_ids: vec![change.repo.as_uuid(), extra.as_uuid()],
        deltas: vec![],
        tasks: spec::parse_tasks(&checklist(&[("1.1", "Write the gateway")])).unwrap(),
    }]).await.unwrap();

    let (status, preview) = change.preview().await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    let blockers = preview["blockers"].as_array().unwrap();
    let scope = blockers.iter().find(|blocker| blocker["code"] == "scope_out_of_sync").unwrap_or_else(|| panic!("the scope drift must be named: {preview}"));
    let detail = scope["detail"].as_str().unwrap();
    assert!(detail.contains(&extra_path), "the blocker names the repository that appeared after approval: {detail}");
    assert!(detail.contains("added after approval"), "{detail}");

    let (apply_status, body) = change.adopt(serde_json::json!({})).await;
    assert_eq!(apply_status, StatusCode::CONFLICT, "a drifted scope must not adopt: {body}");
    assert!(body.to_string().contains("scope_out_of_sync"), "{body}");
    assert_eq!(change.adopted_task_count().await, 0, "nothing was adopted under a scope no approval covered");
}

/// The stronger half of the same rule: even when the imported scope is the
/// only source that names the adopting repository, the pinned `scope.yaml`
/// must name it too. An empty approved scope covers no repository at all.
#[tokio::test]
async fn the_preview_and_the_apply_refuse_a_repository_outside_the_approved_scope() {
    let change = fenced_change_from(
        checklist(&[("1.1", "Write the gateway")]),
        vec![("openspec/changes/{slug}/scope.yaml".to_string(), b"repositories: []\n".to_vec())],
    )
    .await;
    change.state.spec.replace_changes(change.repo, change.system_id.as_uuid(), &[spec::ParsedChangeInput {
        slug: change.slug.clone(),
        title: Some("A change adopted over preview".to_string()),
        proposal: Some("Adopted from the pinned commit".to_string()),
        created_from_sha: change.approved_commit.clone(),
        archived_at: None, change_class: None,
        repository_ids: vec![change.repo.as_uuid()],
        deltas: vec![],
        tasks: spec::parse_tasks(&checklist(&[("1.1", "Write the gateway")])).unwrap(),
    }]).await.unwrap();

    let (status, preview) = change.preview().await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    let codes: Vec<&str> = preview["blockers"].as_array().unwrap().iter().filter_map(|blocker| blocker["code"].as_str()).collect();
    assert!(codes.contains(&"scope_out_of_sync"), "{preview}");
    assert!(codes.contains(&"repository_outside_approved_scope"), "{preview}");

    let (apply_status, body) = change.adopt(serde_json::json!({})).await;
    assert_eq!(apply_status, StatusCode::CONFLICT, "{body}");
    assert!(body.to_string().contains("repository_outside_approved_scope"), "{body}");
    assert_eq!(change.adopted_task_count().await, 0);
}
