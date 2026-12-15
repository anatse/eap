use super::*;

#[tokio::test]
async fn rest_and_mcp_confirm_target_without_rewriting_historical_snapshot() {
    let repo_root = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
    let pool = state.db_pool.clone();
    let system_id = common::OrgId::generate();
    state.organizations.create_organization(
        system_id,
        None,
        "Target confirmation test system",
        common::OrgSlug::new(format!("target_confirm_{}", Uuid::new_v4().simple())).unwrap(),
    ).await.unwrap();
    state.organizations.update_project_fields(system_id, metadata::OrgKind::System, None).await.unwrap();

    let repo_id = create_repo_in_org(&state, system_id, &format!("target-{}", Uuid::new_v4().simple())).await;
    state.system_repositories.add(system_id, repo_id, metadata::SystemRepositoryRole::Spec).await.unwrap();
    let base = state.git_backend.create_commit(
        repo_id,
        common::Oid::new(git::EMPTY_TREE_OID).unwrap(),
        &[],
        git::Signature { name: "test-owner".into(), email: "owner@example.invalid".into() },
        "historical baseline",
    ).await.unwrap();
    for branch in ["master", "release/2.4"] {
        state.git_backend.update_ref(
            repo_id,
            &format!("refs/heads/{branch}"),
            common::Oid::new("0".repeat(40)).unwrap(),
            base.clone(),
        ).await.unwrap();
    }
    state.git_backend.set_head(repo_id, "master").await.unwrap();

    sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)")
        .bind(repo_id.as_uuid()).bind(system_id.as_uuid()).bind(base.to_string()).execute(&pool).await.unwrap();
    state.spec.replace_changes(repo_id, system_id.as_uuid(), &[
        spec::ParsedChangeInput {
            slug: "legacy-release".into(), title: Some("Release change".into()), proposal: Some("Historical proposal".into()),
            created_from_sha: base.to_string(), archived_at: None, change_class: None, repository_ids: vec![repo_id.as_uuid()], deltas: vec![], tasks: vec![],
        },
        spec::ParsedChangeInput {
            slug: "snapshot-mcp".into(), title: Some("MCP snapshot change".into()), proposal: Some("Unpinned change".into()),
            created_from_sha: base.to_string(), archived_at: None, change_class: None, repository_ids: vec![repo_id.as_uuid()], deltas: vec![], tasks: vec![],
        },
    ]).await.unwrap();
    let change_id: Uuid = sqlx::query_scalar("SELECT id FROM spec_change WHERE system_id = $1 AND slug = 'legacy-release'")
        .bind(system_id.as_uuid()).fetch_one(&pool).await.unwrap();
    sqlx::query("UPDATE spec_change SET historical_target_state = 'UNCERTAIN' WHERE id = $1")
        .bind(change_id).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO spec_change_snapshot (spec_change_id, repo_id, base_sha, taken_at) VALUES ($1, $2, $3, now())")
        .bind(change_id).bind(repo_id.as_uuid()).bind(base.to_string()).execute(&pool).await.unwrap();

    let owner = format!("target-owner-{}", Uuid::new_v4().simple());
    bind_and_invalidate(&state, system_id, &owner, metadata::Role::Owner, metadata::Effect::Allow).await;
    let auth = authenticated_as(&pool, &owner).await;
    let mcp_auth = format!("Bearer {}", auth::pat::create(&pool, &owner, "mcp target test", None).await.unwrap().token);
    assert_eq!(state.git_backend.resolve_head(repo_id).await.unwrap().as_deref(), Some("master"));
    assert_eq!(state.spec.list_snapshot_targets(system_id.as_uuid(), "legacy", "snapshot-mcp").await.unwrap(), vec![repo_id]);
    let app = build_app(state.clone());
    let reason = "release branch remains a fast-forward of the saved baseline";
    let (status, response) = post_json_as(
        &app,
        Some(&auth),
        &format!("/systems/{system_id}/spec/changes/legacy-release/target"),
        serde_json::json!({"line_key": "refs/heads/release/2.4", "reason": reason}),
    ).await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["targets"][0]["ref"], "refs/heads/release/2.4");
    assert_eq!(response["targets"][0]["sha"], base.to_string());

    let (preview_status, preview) = get_json_as(&app, Some(&auth), &format!("/systems/{system_id}/spec/changes/snapshot-mcp/snapshot?line_key=legacy")).await;
    assert_eq!(preview_status, StatusCode::OK, "{preview}");
    assert_eq!(preview["targets"][0]["ref"], "refs/heads/master");
    assert_eq!(preview["targets"][0]["sha"], base.to_string());

    let session = mcp_initialize(&app).await;
    let mcp_preview = mcp_call_tool(
        &app, &session, Some(&mcp_auth), "preview_spec_change_snapshot",
        serde_json::json!({"system_id": system_id.as_uuid(), "slug": "snapshot-mcp", "line_key": "legacy"}),
    ).await;
    assert_eq!(mcp_preview["result"]["structuredContent"]["targets"][0]["sha"], base.to_string(), "{mcp_preview}");
    let snapshot_written_by_preview: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM spec_change_snapshot s JOIN spec_change c ON c.id = s.spec_change_id WHERE c.system_id = $1 AND c.slug = 'snapshot-mcp')",
    ).bind(system_id.as_uuid()).fetch_one(&pool).await.unwrap();
    assert!(!snapshot_written_by_preview, "preview must not persist a snapshot");
    let mcp_snapshot = mcp_call_tool(
        &app, &session, Some(&mcp_auth), "create_spec_change_snapshot",
        serde_json::json!({"system_id": system_id.as_uuid(), "slug": "snapshot-mcp", "line_key": "legacy"}),
    ).await;
    assert_eq!(mcp_snapshot["result"]["structuredContent"]["snapshots"][0]["base_sha"], base.to_string(), "{mcp_snapshot}");
    let saved_snapshot: String = sqlx::query_scalar(
        "SELECT s.base_sha FROM spec_change_snapshot s JOIN spec_change c ON c.id = s.spec_change_id WHERE c.system_id = $1 AND c.slug = 'snapshot-mcp' AND s.repo_id = $2",
    ).bind(system_id.as_uuid()).bind(repo_id.as_uuid()).fetch_one(&pool).await.unwrap();
    assert_eq!(saved_snapshot, base.to_string());
    let (rest_snapshot_status, rest_snapshot) = post_json_as(
        &app, Some(&auth),
        &format!("/systems/{system_id}/spec/changes/snapshot-mcp/snapshot?line_key=legacy"),
        serde_json::json!({}),
    ).await;
    assert_eq!(rest_snapshot_status, StatusCode::OK, "{rest_snapshot}");
    assert_eq!(rest_snapshot[0]["base_sha"], base.to_string(), "{rest_snapshot}");

    let mcp = mcp_call_tool(
        &app,
        &session,
        Some(&mcp_auth),
        "confirm_spec_change_target",
        serde_json::json!({"system_id": system_id.as_uuid(), "slug": "legacy-release", "line_key": "refs/heads/release/2.4", "reason": reason}),
    ).await;
    assert_eq!(mcp["result"]["structuredContent"]["targets"][0]["sha"], base.to_string(), "{mcp}");

    let snapshot_sha: String = sqlx::query_scalar("SELECT base_sha FROM spec_change_snapshot WHERE spec_change_id = $1 AND repo_id = $2")
        .bind(change_id).bind(repo_id.as_uuid()).fetch_one(&pool).await.unwrap();
    assert_eq!(snapshot_sha, base.to_string(), "future target confirmation cannot rewrite historical SHA");
    let (decisions, generations): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM spec_change_target_decision WHERE spec_change_id = $1), (SELECT count(*) FROM system_line_binding_generation WHERE repo_id = $2 AND ref_name = 'refs/heads/release/2.4')",
    ).bind(change_id).bind(repo_id.as_uuid()).fetch_one(&pool).await.unwrap();
    assert_eq!((decisions, generations), (1, 1), "REST and MCP retries record one decision and generation");
}

#[tokio::test]
async fn mcp_workspace_pins_an_owner_confirmed_primary_target_and_retries_idempotently() {
    let repo_root = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
    let pool = state.db_pool.clone();
    let system_id = common::OrgId::generate();
    state.organizations.create_organization(
        system_id,
        None,
        "Workspace target test system",
        common::OrgSlug::new(format!("workspace_target_{}", Uuid::new_v4().simple())).unwrap(),
    ).await.unwrap();
    state.organizations.update_project_fields(system_id, metadata::OrgKind::System, None).await.unwrap();

    let repo_id = create_repo_in_org(&state, system_id, &format!("workspace-{}", Uuid::new_v4().simple())).await;
    state.system_repositories.add(system_id, repo_id, metadata::SystemRepositoryRole::Spec).await.unwrap();
    let base = state.git_backend.create_commit(
        repo_id,
        common::Oid::new(git::EMPTY_TREE_OID).unwrap(),
        &[],
        git::Signature { name: "test-owner".into(), email: "owner@example.invalid".into() },
        "workspace baseline",
    ).await.unwrap();
    state.git_backend.update_ref(
        repo_id,
        "refs/heads/master",
        common::Oid::new("0".repeat(40)).unwrap(),
        base.clone(),
    ).await.unwrap();
    state.git_backend.set_head(repo_id, "master").await.unwrap();
    sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)")
        .bind(repo_id.as_uuid()).bind(system_id.as_uuid()).bind(base.to_string()).execute(&pool).await.unwrap();
    state.spec.replace_changes(repo_id, system_id.as_uuid(), &[spec::ParsedChangeInput {
        slug: "workspace-primary".into(), title: Some("Primary workspace change".into()), proposal: Some("Historical proposal".into()),
        created_from_sha: base.to_string(), archived_at: None, change_class: None, repository_ids: vec![repo_id.as_uuid()], deltas: vec![], tasks: vec![],
    }]).await.unwrap();
    let change_id: Uuid = sqlx::query_scalar("SELECT id FROM spec_change WHERE system_id = $1 AND slug = 'workspace-primary'")
        .bind(system_id.as_uuid()).fetch_one(&pool).await.unwrap();
    sqlx::query("UPDATE spec_change SET historical_target_state = 'UNCERTAIN' WHERE id = $1")
        .bind(change_id).execute(&pool).await.unwrap();

    let owner = format!("workspace-owner-{}", Uuid::new_v4().simple());
    bind_and_invalidate(&state, system_id, &owner, metadata::Role::Owner, metadata::Effect::Allow).await;
    let auth = authenticated_as(&pool, &owner).await;
    let mcp_auth = format!("Bearer {}", auth::pat::create(&pool, &owner, "mcp workspace target", None).await.unwrap().token);
    let app = build_app(state.clone());
    let (status, confirmation) = post_json_as(
        &app,
        Some(&auth),
        &format!("/systems/{system_id}/spec/changes/workspace-primary/target"),
        serde_json::json!({"line_key": "main", "reason": "continue on dogfood master"}),
    ).await;
    assert_eq!(status, StatusCode::OK, "{confirmation}");

    let session = mcp_initialize(&app).await;
    let arguments = serde_json::json!({
        "system_id": system_id.as_uuid(), "slug": "workspace-primary", "workspace_key": "same-key", "line_key": "main",
    });
    let first = mcp_call_tool(&app, &session, Some(&mcp_auth), "create_workspace", arguments.clone()).await;
    assert_eq!(first["result"]["structuredContent"]["status"], "READY", "{first}");
    let workspace_id = first["result"]["structuredContent"]["workspace_id"].as_str().unwrap();
    assert_eq!(first["result"]["structuredContent"]["repositories"][0]["baseline_sha"], base.to_string());
    let snapshot: (String, String) = sqlx::query_as(
        "SELECT base_sha, target_ref FROM spec_change_snapshot WHERE spec_change_id = $1 AND repo_id = $2",
    ).bind(change_id).bind(repo_id.as_uuid()).fetch_one(&pool).await.unwrap();
    assert_eq!(snapshot, (base.to_string(), "refs/heads/master".to_string()));
    let branch = first["result"]["structuredContent"]["repositories"][0]["branch_name"].as_str().unwrap();
    let refs = state.git_backend.list_refs(repo_id).await.unwrap();
    assert!(refs.iter().any(|reference| reference.name == format!("refs/heads/{branch}") && reference.target == base));
    let retry = mcp_call_tool(&app, &session, Some(&mcp_auth), "create_workspace", arguments).await;
    assert_eq!(retry["result"]["structuredContent"]["workspace_id"], workspace_id, "retry must resume the same workspace: {retry}");
    let workspace_count: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_workspace WHERE spec_change_id = $1 AND workspace_key = 'same-key'")
        .bind(change_id).fetch_one(&pool).await.unwrap();
    assert_eq!(workspace_count, 1);
    let compatibility_call = mcp_call_tool(&app, &session, Some(&mcp_auth), "create_workspace", serde_json::json!({
        "system_id": system_id.as_uuid(), "slug": "workspace-primary", "workspace_key": "compatibility-call",
    })).await;
    assert_eq!(compatibility_call["result"]["structuredContent"]["status"], "READY", "omitted line selection follows the confirmed target: {compatibility_call}");

    let release_base = state.git_backend.create_commit(
        repo_id,
        common::Oid::new(git::EMPTY_TREE_OID).unwrap(),
        std::slice::from_ref(&base),
        git::Signature { name: "test-owner".into(), email: "owner@example.invalid".into() },
        "release baseline",
    ).await.unwrap();
    state.git_backend.update_ref(repo_id, "refs/heads/release/2.4", common::Oid::new("0".repeat(40)).unwrap(), release_base.clone()).await.unwrap();
    let release_line_id: Uuid = sqlx::query_scalar(
        "INSERT INTO system_line (system_id, line_key) VALUES ($1, 'refs/heads/release/2.4') RETURNING id",
    ).bind(system_id.as_uuid()).fetch_one(&pool).await.unwrap();
    let release_change_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO spec_change (id, system_id, repo_id, slug, title, proposal, created_from_sha, line_id) \
         VALUES ($1, $2, $3, 'workspace-primary', 'Release workspace change', 'Release proposal', $4, $5)",
    ).bind(release_change_id).bind(system_id.as_uuid()).bind(repo_id.as_uuid()).bind(release_base.to_string()).bind(release_line_id).execute(&pool).await.unwrap();
    let release_repository_change_id = Uuid::new_v4();
    sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id) VALUES ($1, $2, $3)")
        .bind(release_repository_change_id).bind(release_change_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
    let release_workspace = mcp_call_tool(&app, &session, Some(&mcp_auth), "create_workspace", serde_json::json!({
        "system_id": system_id.as_uuid(), "slug": "workspace-primary", "workspace_key": "same-key", "line_key": "refs/heads/release/2.4",
    })).await;
    assert_eq!(release_workspace["result"]["structuredContent"]["status"], "READY", "{release_workspace}");
    assert_ne!(release_workspace["result"]["structuredContent"]["workspace_id"], workspace_id);
    let release_branch = release_workspace["result"]["structuredContent"]["repositories"][0]["branch_name"].as_str().unwrap();
    assert_ne!(release_branch, branch, "the same workspace key on two lines must not reuse a branch");
    assert!(state.git_backend.list_refs(repo_id).await.unwrap().iter().any(|reference| {
        reference.name == format!("refs/heads/{release_branch}") && reference.target == release_base
    }));

    let spec_task_id = Uuid::new_v4();
    let agent_task_id = Uuid::new_v4();
    sqlx::query("INSERT INTO spec_change_task (id, spec_change_id, text, done, position) VALUES ($1, $2, 'Edit release architecture', false, 0)")
        .bind(spec_task_id).bind(release_change_id).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO agent_task (id, repo_id, title, author_subject, spec_change_task_id, repository_change_id) VALUES ($1, $2, 'Edit release architecture', $3, $4, $5)")
        .bind(agent_task_id).bind(repo_id.as_uuid()).bind(&owner).bind(spec_task_id).bind(release_repository_change_id).execute(&pool).await.unwrap();
    let stack_parent_sha = state.git_backend.create_commit(
        repo_id, common::Oid::new(git::EMPTY_TREE_OID).unwrap(), std::slice::from_ref(&release_base),
        git::Signature { name: "test-owner".into(), email: "owner@example.invalid".into() }, "stack parent",
    ).await.unwrap();
    let stack_child_sha = state.git_backend.create_commit(
        repo_id, common::Oid::new(git::EMPTY_TREE_OID).unwrap(), std::slice::from_ref(&stack_parent_sha),
        git::Signature { name: "test-owner".into(), email: "owner@example.invalid".into() }, "stack child",
    ).await.unwrap();
    for (branch_name, sha) in [("stack/parent-wrong", stack_parent_sha.clone()), ("stack/parent-right", stack_parent_sha), ("stack/child", stack_child_sha)] {
        state.git_backend.update_ref(repo_id, &format!("refs/heads/{branch_name}"), common::Oid::new("0".repeat(40)).unwrap(), sha).await.unwrap();
    }
    let (wrong_parent_status, wrong_parent) = post_json_as(&app, Some(&auth), &format!("/repos/{repo_id}/merge-requests"), serde_json::json!({
        "source_repo_id": repo_id.as_uuid(), "source_branch": "stack/parent-wrong", "target_branch": "master", "title": "Wrong-line parent", "draft": true
    })).await;
    assert_eq!(wrong_parent_status, StatusCode::CREATED, "{wrong_parent}");
    let wrong_parent_id = wrong_parent["id"].as_str().unwrap();
    let wrong_chain = mcp_call_tool(&app, &session, Some(&mcp_auth), "open_merge_request", serde_json::json!({
        "repo_id": repo_id.as_uuid(), "source_branch": "stack/child", "title": "Release child", "is_draft": true,
        "stacked_on_mr_id": wrong_parent_id, "repository_change_id": release_repository_change_id, "agent_task_id": agent_task_id
    })).await;
    assert!(wrong_chain.get("error").is_some(), "a stack ending at master must not satisfy a release change: {wrong_chain}");
    let (right_parent_status, right_parent) = post_json_as(&app, Some(&auth), &format!("/repos/{repo_id}/merge-requests"), serde_json::json!({
        "source_repo_id": repo_id.as_uuid(), "source_branch": "stack/parent-right", "target_branch": "release/2.4", "title": "Release parent", "draft": true
    })).await;
    assert_eq!(right_parent_status, StatusCode::CREATED, "{right_parent}");
    let right_chain = mcp_call_tool(&app, &session, Some(&mcp_auth), "open_merge_request", serde_json::json!({
        "repo_id": repo_id.as_uuid(), "source_branch": "stack/child", "title": "Release child", "is_draft": true,
        "stacked_on_mr_id": right_parent["id"], "repository_change_id": release_repository_change_id, "agent_task_id": agent_task_id
    })).await;
    assert_eq!(right_chain["result"]["structuredContent"]["is_draft"], true, "matching stacked lineage should remain available: {right_chain}");
    let right_child_id = Uuid::parse_str(right_chain["result"]["structuredContent"]["id"].as_str().unwrap()).unwrap();
    sqlx::query("UPDATE merge_request SET target_branch = 'master' WHERE id = $1").bind(right_child_id).execute(&pool).await.unwrap();
    let (merge_status, merge_error) = post_json_as(&app, Some(&auth), &format!("/repos/{repo_id}/merge-requests/{right_child_id}/merge"), serde_json::json!({})).await;
    assert_eq!(merge_status, StatusCode::CONFLICT, "a spec-linked MR cannot be retargeted to another line before merge: {merge_error}");
    assert!(merge_error.as_str().unwrap_or_default().contains("pinned"), "the rejection should identify the immutable line target: {merge_error}");
    sqlx::query("UPDATE merge_request SET target_branch = 'release/2.4' WHERE id = $1").bind(right_child_id).execute(&pool).await.unwrap();
    let (release_merge_status, release_merge_error) = post_json_as(&app, Some(&auth), &format!("/repos/{repo_id}/merge-requests/{right_child_id}/merge"), serde_json::json!({})).await;
    assert_eq!(release_merge_status, StatusCode::CONFLICT, "release merge must be fenced until line-aware execution is ready: {release_merge_error}");
    assert!(release_merge_error.as_str().unwrap_or_default().contains("release merge"), "the rejection must identify the release execution fence: {release_merge_error}");
    sqlx::query("UPDATE merge_request SET status = 'closed' WHERE id = ANY($1)")
        .bind(vec![Uuid::parse_str(wrong_parent_id).unwrap(), Uuid::parse_str(right_parent["id"].as_str().unwrap()).unwrap(), right_child_id])
        .execute(&pool).await.unwrap();

    let advanced_release = state.git_backend.create_commit(
        repo_id,
        common::Oid::new(git::EMPTY_TREE_OID).unwrap(),
        std::slice::from_ref(&release_base),
        git::Signature { name: "test-owner".into(), email: "owner@example.invalid".into() },
        "release fast-forward",
    ).await.unwrap();
    state.git_backend.update_ref(repo_id, "refs/heads/release/2.4", release_base.clone(), advanced_release.clone()).await.unwrap();
    refs::mirror_transaction_with_fast_forwards(&pool, repo_id.as_uuid(), &[(release_base.to_string(), advanced_release.to_string(), "refs/heads/release/2.4".into())], &["refs/heads/release/2.4".into()]).await.unwrap();
    let fast_forward = mcp_call_tool(&app, &session, Some(&mcp_auth), "create_workspace", serde_json::json!({
        "system_id": system_id.as_uuid(), "slug": "workspace-primary", "workspace_key": "after-fast-forward", "line_key": "refs/heads/release/2.4",
    })).await;
    assert_eq!(fast_forward["result"]["structuredContent"]["status"], "READY", "a proven fast-forward keeps the pinned generation usable: {fast_forward}");

    state.git_backend.update_ref(repo_id, "refs/tags/release/2.4", common::Oid::new("0".repeat(40)).unwrap(), advanced_release.clone()).await.unwrap();
    let diverged_release = state.git_backend.create_commit(
        repo_id, common::Oid::new(git::EMPTY_TREE_OID).unwrap(), std::slice::from_ref(&release_base),
        git::Signature { name: "test-owner".into(), email: "owner@example.invalid".into() }, "non-fast-forward release rewrite",
    ).await.unwrap();
    state.git_backend.update_ref(repo_id, "refs/heads/release/2.4", advanced_release.clone(), diverged_release.clone()).await.unwrap();
    refs::mirror_transaction(&pool, repo_id.as_uuid(), &[(advanced_release.to_string(), diverged_release.to_string(), "refs/heads/release/2.4".into())]).await.unwrap();
    let non_fast_forward: String = sqlx::query_scalar("SELECT continuity FROM system_line_binding_generation WHERE line_id = $1 AND repo_id = $2 AND is_current")
        .bind(release_line_id).bind(repo_id.as_uuid()).fetch_one(&pool).await.unwrap();
    assert_eq!(non_fast_forward, "BROKEN", "an expected old SHA is not enough to bless a non-fast-forward rewrite");
    let after_rewrite = mcp_call_tool(&app, &session, Some(&mcp_auth), "create_workspace", serde_json::json!({
        "system_id": system_id.as_uuid(), "slug": "workspace-primary", "workspace_key": "after-non-fast-forward", "line_key": "refs/heads/release/2.4",
    })).await;
    assert!(after_rewrite.get("error").is_some(), "a non-fast-forward ref movement must block workspace creation: {after_rewrite}");
    let held_ref_lock = metadata::ref_lock::acquire(&pool, repo_id.as_uuid()).await.unwrap();
    let delete_app = app.clone();
    let delete_auth = auth.clone();
    let delete_uri = format!("/repos/{repo_id}/branches/release%2F2.4");
    let delete_task = tokio::spawn(async move { delete_as(&delete_app, Some(&delete_auth), &delete_uri).await });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(!delete_task.is_finished(), "branch deletion must wait behind the workspace/ref check lock");
    drop(held_ref_lock);
    let (delete_status, delete_body) = delete_task.await.unwrap();
    assert_eq!(delete_status, StatusCode::NO_CONTENT, "{delete_body}");
    let missing_target = mcp_call_tool(&app, &session, Some(&mcp_auth), "create_workspace", serde_json::json!({
        "system_id": system_id.as_uuid(), "slug": "workspace-primary", "workspace_key": "missing-target", "line_key": "refs/heads/release/2.4",
    })).await;
    assert!(missing_target.get("error").is_some(), "deleted target must block workspace creation: {missing_target}");
    let failed_workspace_count: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_workspace WHERE spec_change_id = $1 AND workspace_key = 'missing-target'")
        .bind(release_change_id).fetch_one(&pool).await.unwrap();
    assert_eq!(failed_workspace_count, 0, "the target check must happen before creating workspace state");

    let (recreate_status, recreated_branch) = post_json_as(
        &app,
        Some(&auth),
        &format!("/repos/{repo_id}/branches"),
        serde_json::json!({"name": "release/2.4", "from": advanced_release.to_string()}),
    ).await;
    assert_eq!(recreate_status, StatusCode::CREATED, "{recreated_branch}");
    let recreated_target = mcp_call_tool(&app, &session, Some(&mcp_auth), "create_workspace", serde_json::json!({
        "system_id": system_id.as_uuid(), "slug": "workspace-primary", "workspace_key": "recreated-target", "line_key": "refs/heads/release/2.4",
    })).await;
    assert!(recreated_target.get("error").is_some(), "deleting and recreating the branch at the same SHA must not restore continuity: {recreated_target}");
    let recreated_workspace_count: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_workspace WHERE spec_change_id = $1 AND workspace_key = 'recreated-target'")
        .bind(release_change_id).fetch_one(&pool).await.unwrap();
    assert_eq!(recreated_workspace_count, 0);

    let advanced_main = state.git_backend.create_commit(
        repo_id,
        common::Oid::new(git::EMPTY_TREE_OID).unwrap(),
        std::slice::from_ref(&base),
        git::Signature { name: "test-owner".into(), email: "owner@example.invalid".into() },
        "main ref after an event gap",
    ).await.unwrap();
    state.git_backend.update_ref(repo_id, "refs/heads/master", base.clone(), advanced_main.clone()).await.unwrap();
    refs::mirror_transaction(&pool, repo_id.as_uuid(), &[("0".repeat(40), advanced_main.to_string(), "refs/heads/master".into())]).await.unwrap();
    let main_continuity: String = sqlx::query_scalar(
        "SELECT binding.continuity FROM system_line_binding_generation binding JOIN system_line line ON line.id = binding.line_id WHERE line.system_id = $1 AND line.line_key = 'main' AND binding.repo_id = $2 AND binding.is_current",
    ).bind(system_id.as_uuid()).bind(repo_id.as_uuid()).fetch_one(&pool).await.unwrap();
    assert_eq!(main_continuity, "BROKEN", "a real ref move with a missing old-SHA event must break binding continuity");
    let after_gap = mcp_call_tool(&app, &session, Some(&mcp_auth), "create_workspace", serde_json::json!({
        "system_id": system_id.as_uuid(), "slug": "workspace-primary", "workspace_key": "after-event-gap", "line_key": "main",
    })).await;
    assert!(after_gap.get("error").is_some(), "workspace writes must stop when a ref event gap is detected: {after_gap}");
}

/// D-02: an uncertain change keeps its history, and the owner's decision names
/// the line further work continues on. The primary line is the one execution
/// already uses (default branches), so confirming `main` must be possible
/// without inventing a snapshot and must lift the adoption/run fence.
#[tokio::test]
async fn owner_confirms_an_uncertain_change_on_the_primary_line_without_a_snapshot() {
    let repo_root = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
    let pool = state.db_pool.clone();
    let system_id = common::OrgId::generate();
    state.organizations.create_organization(
        system_id,
        None,
        "Primary target test system",
        common::OrgSlug::new(format!("primary_target_{}", Uuid::new_v4().simple())).unwrap(),
    ).await.unwrap();
    state.organizations.update_project_fields(system_id, metadata::OrgKind::System, None).await.unwrap();

    let repo_id = create_repo_in_org(&state, system_id, &format!("primary-{}", Uuid::new_v4().simple())).await;
    state.system_repositories.add(system_id, repo_id, metadata::SystemRepositoryRole::Spec).await.unwrap();
    let base = state.git_backend.create_commit(
        repo_id,
        common::Oid::new(git::EMPTY_TREE_OID).unwrap(),
        &[],
        git::Signature { name: "test-owner".into(), email: "owner@example.invalid".into() },
        "historical baseline",
    ).await.unwrap();
    for branch in ["master", "release/2.4"] {
        state.git_backend.update_ref(
            repo_id,
            &format!("refs/heads/{branch}"),
            common::Oid::new("0".repeat(40)).unwrap(),
            base.clone(),
        ).await.unwrap();
    }
    state.git_backend.set_head(repo_id, "master").await.unwrap();
    sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)")
        .bind(repo_id.as_uuid()).bind(system_id.as_uuid()).bind(base.to_string()).execute(&pool).await.unwrap();
    state.spec.replace_changes(repo_id, system_id.as_uuid(), &[spec::ParsedChangeInput {
        slug: "legacy-primary".into(), title: Some("Uncertain legacy change".into()), proposal: Some("Historical proposal".into()),
        created_from_sha: base.to_string(), archived_at: None, change_class: None, repository_ids: vec![repo_id.as_uuid()], deltas: vec![], tasks: vec![],
    }]).await.unwrap();
    let change_id: Uuid = sqlx::query_scalar("SELECT id FROM spec_change WHERE system_id = $1 AND slug = 'legacy-primary'")
        .bind(system_id.as_uuid()).fetch_one(&pool).await.unwrap();
    sqlx::query("UPDATE spec_change SET historical_target_state = 'UNCERTAIN' WHERE id = $1")
        .bind(change_id).execute(&pool).await.unwrap();
    let task_id = Uuid::new_v4();
    sqlx::query("INSERT INTO spec_change_task (id, spec_change_id, text, done, position) VALUES ($1, $2, 'Do the work', false, 0)")
        .bind(task_id).bind(change_id).execute(&pool).await.unwrap();

    let owner = format!("primary-owner-{}", Uuid::new_v4().simple());
    bind_and_invalidate(&state, system_id, &owner, metadata::Role::Owner, metadata::Effect::Allow).await;
    let auth = authenticated_as(&pool, &owner).await;
    let app = build_app(state.clone());

    let repository_change_id: Uuid = sqlx::query_scalar("SELECT id FROM repository_change WHERE spec_change_id = $1 AND repo_id = $2")
        .bind(change_id).bind(repo_id.as_uuid()).fetch_one(&pool).await.unwrap();
    let parent_id = Uuid::new_v4();
    let child_id = Uuid::new_v4();
    state.merge_requests.create(parent_id, repo_id, "release/2.4", repo_id, "stack/parent", "Parent", "", &owner, false, None).await.unwrap();
    state.merge_requests.create(child_id, repo_id, "stack/parent", repo_id, "stack/child", "Child", "", &owner, false, Some(parent_id)).await.unwrap();
    let workspace_id = Uuid::new_v4();
    sqlx::query("INSERT INTO agent_workspace (id, system_id, spec_change_id, workspace_key, branch_prefix, status, created_by) VALUES ($1, $2, $3, 'historical-stack', 'agent/workspace', 'READY', $4)")
        .bind(workspace_id).bind(system_id.as_uuid()).bind(change_id).bind(&owner).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO agent_workspace_repository (workspace_id, repository_change_id, repo_id, branch_name, status, merge_request_id, mr_status) VALUES ($1, $2, $3, 'stack/child', 'CREATED', $4, 'OPENED')")
        .bind(workspace_id).bind(repository_change_id).bind(repo_id.as_uuid()).bind(child_id).execute(&pool).await.unwrap();
    let (wrong_line_status, _) = post_json_as(&app, Some(&auth), &format!("/systems/{system_id}/spec/changes/legacy-primary/target"),
        serde_json::json!({"line_key": "main", "reason": "confirm primary line"})).await;
    assert_eq!(wrong_line_status, StatusCode::CONFLICT, "a stack ending on a release line must not be accepted as master");
    sqlx::query("UPDATE merge_request SET target_branch = 'master' WHERE id = $1").bind(parent_id).execute(&pool).await.unwrap();
    sqlx::query("UPDATE merge_request SET target_branch = 'master' WHERE id = $1").bind(child_id).execute(&pool).await.unwrap();
    sqlx::query("UPDATE merge_request SET stacked_on_mr_id = $1 WHERE id = $2").bind(child_id).bind(parent_id).execute(&pool).await.unwrap();
    let (cycle_status, _) = post_json_as(&app, Some(&auth), &format!("/systems/{system_id}/spec/changes/legacy-primary/target"),
        serde_json::json!({"line_key": "main", "reason": "confirm primary line"})).await;
    assert_eq!(cycle_status, StatusCode::CONFLICT, "a cyclic historical stack must fail closed");
    sqlx::query("UPDATE merge_request SET stacked_on_mr_id = NULL WHERE id = $1").bind(parent_id).execute(&pool).await.unwrap();

    let (status, response) = post_json_as(
        &app,
        Some(&auth),
        &format!("/systems/{system_id}/spec/changes/legacy-primary/target"),
        serde_json::json!({"line_key": "main", "reason": "the owner confirms further work continues on the default branch"}),
    ).await;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["targets"][0]["ref"], "refs/heads/master");
    assert_eq!(response["targets"][0]["sha"], base.to_string());

    // The MCP surface has its own decision builder; a repeat on the same
    // change must reach the same observed target and stay idempotent.
    let mcp_auth = format!("Bearer {}", auth::pat::create(&pool, &owner, "mcp primary target", None).await.unwrap().token);
    let session = mcp_initialize(&app).await;
    let mcp = mcp_call_tool(
        &app,
        &session,
        Some(&mcp_auth),
        "confirm_spec_change_target",
        serde_json::json!({"system_id": system_id.as_uuid(), "slug": "legacy-primary", "line_key": "main", "reason": "the owner confirms further work continues on the default branch"}),
    ).await;
    assert_eq!(mcp["result"]["structuredContent"]["targets"][0]["ref"], "refs/heads/master", "{mcp}");
    assert_eq!(mcp["result"]["structuredContent"]["targets"][0]["sha"], base.to_string(), "{mcp}");

    let generation_before_restore: Uuid = sqlx::query_scalar(
        "SELECT binding.id FROM system_line_binding_generation binding JOIN system_line line ON line.id = binding.line_id WHERE line.system_id = $1 AND line.line_key = 'main' AND binding.repo_id = $2 AND binding.is_current",
    ).bind(system_id.as_uuid()).bind(repo_id.as_uuid()).fetch_one(&pool).await.unwrap();
    let advanced = state.git_backend.create_commit(
        repo_id,
        common::Oid::new(git::EMPTY_TREE_OID).unwrap(),
        std::slice::from_ref(&base),
        git::Signature { name: "test-owner".into(), email: "owner@example.invalid".into() },
        "advance confirmed primary line",
    ).await.unwrap();
    state.git_backend.update_ref(repo_id, "refs/heads/master", base.clone(), advanced.clone()).await.unwrap();
    let (restore_status, restore_response) = post_json_as(
        &app,
        Some(&auth),
        &format!("/systems/{system_id}/spec/changes/legacy-primary/target"),
        serde_json::json!({"line_key": "main", "reason": "restore the verified primary generation", "decision": "restore"}),
    ).await;
    assert_eq!(restore_status, StatusCode::OK, "{restore_response}");
    assert_eq!(restore_response["decision"], "restore");
    assert_eq!(restore_response["targets"][0]["sha"], advanced.to_string());
    let (restored_generation, restored_sha): (Uuid, String) = sqlx::query_as(
        "SELECT binding.id, binding.observed_sha FROM system_line_binding_generation binding JOIN system_line line ON line.id = binding.line_id WHERE line.system_id = $1 AND line.line_key = 'main' AND binding.repo_id = $2 AND binding.is_current",
    ).bind(system_id.as_uuid()).bind(repo_id.as_uuid()).fetch_one(&pool).await.unwrap();
    assert_eq!(restored_generation, generation_before_restore, "restore preserves generation identity");
    assert_eq!(restored_sha, advanced.to_string());
    let mcp_restore = mcp_call_tool(
        &app,
        &session,
        Some(&mcp_auth),
        "confirm_spec_change_target",
        serde_json::json!({"system_id": system_id.as_uuid(), "slug": "legacy-primary", "line_key": "main", "reason": "restore the verified primary generation", "decision": "restore"}),
    ).await;
    assert_eq!(mcp_restore["result"]["structuredContent"]["decision"], "restore", "{mcp_restore}");
    assert_eq!(mcp_restore["result"]["structuredContent"]["targets"][0]["sha"], advanced.to_string(), "{mcp_restore}");

    let (state_row, snapshots, decisions): (String, i64, i64) = sqlx::query_as(
        "SELECT c.historical_target_state, \
                (SELECT count(*) FROM spec_change_snapshot WHERE spec_change_id = c.id), \
                (SELECT count(*) FROM spec_change_target_decision WHERE spec_change_id = c.id) \
         FROM spec_change c JOIN system_line l ON l.id = c.active_target_line_id \
         WHERE c.id = $1 AND l.line_key = 'main'",
    ).bind(change_id).fetch_one(&pool).await.unwrap();
    assert_eq!((state_row.as_str(), snapshots, decisions), ("UNCERTAIN", 0, 2), "history stays uncertain; both owner decisions are recorded separately");

    let (preview_status, preview) = get_json_as(
        &app,
        Some(&auth),
        &format!("/systems/{system_id}/spec/changes/legacy-primary/repositories/{}/adoption-preview", repo_id.as_uuid()),
    ).await;
    assert_eq!(preview_status, StatusCode::OK, "{preview}");
    let blockers = preview["blockers"].as_array().unwrap();
    assert!(
        blockers.iter().all(|blocker| blocker["code"] != "uncertain_target"),
        "a primary-line decision lifts the target blocker: {preview}"
    );

    sqlx::query("INSERT INTO agent_task (repo_id, title, author_subject, repository_change_id, spec_change_task_id) \
                 SELECT $1, 'Do the work', 'owner', rc.id, $2 FROM repository_change rc WHERE rc.spec_change_id = $3")
        .bind(repo_id.as_uuid()).bind(task_id).bind(change_id)
        .execute(&pool).await
        .expect("the run/task fence must allow work after the owner confirms the primary line");
}
