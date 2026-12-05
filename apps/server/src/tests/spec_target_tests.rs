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
            created_from_sha: base.to_string(), archived_at: None, repository_ids: vec![repo_id.as_uuid()], deltas: vec![], tasks: vec![],
        },
        spec::ParsedChangeInput {
            slug: "snapshot-mcp".into(), title: Some("MCP snapshot change".into()), proposal: Some("Unpinned change".into()),
            created_from_sha: base.to_string(), archived_at: None, repository_ids: vec![repo_id.as_uuid()], deltas: vec![], tasks: vec![],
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
        created_from_sha: base.to_string(), archived_at: None, repository_ids: vec![repo_id.as_uuid()], deltas: vec![], tasks: vec![],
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

    let (state_row, snapshots, decisions): (String, i64, i64) = sqlx::query_as(
        "SELECT c.historical_target_state, \
                (SELECT count(*) FROM spec_change_snapshot WHERE spec_change_id = c.id), \
                (SELECT count(*) FROM spec_change_target_decision WHERE spec_change_id = c.id) \
         FROM spec_change c JOIN system_line l ON l.id = c.active_target_line_id \
         WHERE c.id = $1 AND l.line_key = 'main'",
    ).bind(change_id).fetch_one(&pool).await.unwrap();
    assert_eq!((state_row.as_str(), snapshots, decisions), ("UNCERTAIN", 0, 1), "history stays uncertain; the decision is recorded separately");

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
