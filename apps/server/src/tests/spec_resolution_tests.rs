use super::*;

/// Client incident: a System contained one `SPEC` repository and five
/// implementation repositories, each still carrying its own
/// `openspec/specs/`. Every implementation page showed its own tree and the
/// change history said "this repository is not attached to a System".
///
/// `REQ-AGENT-SDD-021` already said the opposite: a repository that is not
/// the System's `SPEC` member reads the System's specification. This test
/// pins that on both surfaces a person/agent actually reads -- REST
/// `GET /repos/{id}/spec` and MCP `list_capabilities` -- including the
/// source repository, so the UI/agent can name whose spec is on screen.
#[tokio::test]
async fn an_implementation_reads_the_systems_specification_over_rest_and_mcp() {
    let repo_root = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
    let pool = state.db_pool.clone();

    let org_id = common::OrgId::generate();
    state.organizations.create_organization(org_id, None, "Resolution Org", common::OrgSlug::new(format!("resolution_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
    let system_id = common::OrgId::new(Uuid::new_v4());
    sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')")
        .bind(system_id.as_uuid())
        .bind(format!("resolution-system-{}", system_id.as_uuid()))
        .bind(format!("resolution_sys_{}", &system_id.as_uuid().simple().to_string()[..16]))
        .execute(&pool)
        .await
        .unwrap();

    let spec_repo = resolution_repo(&state, org_id).await;
    let implementation_repo = resolution_repo(&state, org_id).await;
    state.system_repositories.add(system_id, spec_repo, metadata::SystemRepositoryRole::Spec).await.unwrap();
    state.system_repositories.add(system_id, implementation_repo, metadata::SystemRepositoryRole::Implementation).await.unwrap();

    let system_capability = spec::parse(
        "system-cap",
        "# System cap\n\n## Purpose\nWhat the System is.\n\n## Requirements\n\n### Requirement: System rule\n<!-- id: REQ-SYS-001 -->\nThe platform MUST follow the System.\n\n#### Scenario: s\n- **WHEN** a\n- **THEN** b\n",
    )
    .unwrap();
    let local_capability = spec::parse(
        "local-cap",
        "# Local cap\n\n## Purpose\nWhat this repository used to say.\n\n## Requirements\n\n### Requirement: Local rule\n<!-- id: REQ-LOC-001 -->\nThe platform MUST follow the local tree.\n\n#### Scenario: s\n- **WHEN** a\n- **THEN** b\n",
    )
    .unwrap();
    state.spec.replace_specs(spec_repo, Some(system_id.as_uuid()), spec::SpecScope::System, "system-sha", &[system_capability]).await.unwrap();
    state.spec.replace_specs(implementation_repo, None, spec::SpecScope::Repository, "local-sha", &[local_capability]).await.unwrap();

    let reader = format!("resolution-reader-{}", Uuid::new_v4().simple());
    let agent_subject = format!("resolution-agent-{}", Uuid::new_v4().simple());
    for subject in [&reader, &agent_subject] {
        bind_and_invalidate(&state, org_id, subject, metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, system_id, subject, metadata::Role::Maintainer, metadata::Effect::Allow).await;
    }
    let reader_auth = authenticated_as(&pool, &reader).await;
    let agent_auth = format!("Bearer {}", auth::pat::create_agent(&pool, &agent_subject, "resolution agent", None).await.unwrap().token);
    let app = build_app(state);

    let (status, spec) = get_json_as(&app, Some(&reader_auth), &format!("/repos/{}/spec", implementation_repo.as_uuid())).await;
    assert_eq!(status, StatusCode::OK, "{spec}");
    assert_eq!(spec["resolution"], "system", "the System's projection is the answer, not the implementation's own tree: {spec}");
    assert_eq!(spec["source_repo_id"], serde_json::json!(spec_repo.as_uuid()), "the response must name the repository the projection came from: {spec}");
    assert_eq!(spec["resolution_system_id"], serde_json::json!(system_id.as_uuid()));
    assert_eq!(spec["requested_repo_has_own_projection"], true, "the implementation still has its own tree, which the page must name: {spec}");
    assert_eq!(spec["system_id"], serde_json::json!(system_id.as_uuid()));
    assert_eq!(spec["source_sha"], "system-sha");
    let keys: Vec<&str> = spec["capabilities"].as_array().unwrap().iter().map(|c| c["key"].as_str().unwrap()).collect();
    assert_eq!(keys, vec!["system-cap"], "the implementation's local-cap must not surface as the System's specification: {spec}");

    let session = mcp_initialize(&app).await;
    let reply = mcp_call_tool(&app, &session, Some(&agent_auth), "list_capabilities", serde_json::json!({"repo_id": implementation_repo.as_uuid()})).await;
    let output = &reply["result"]["structuredContent"];
    assert_eq!(output["resolution"], "system", "MCP must answer the same question the same way: {reply}");
    assert_eq!(output["source_repo_id"], serde_json::json!(spec_repo.as_uuid()), "{reply}");
    assert_eq!(output["requested_repo_has_own_projection"], true, "{reply}");
    let keys: Vec<&str> = output["capabilities"].as_array().unwrap().iter().map(|c| c["key"].as_str().unwrap()).collect();
    assert_eq!(keys, vec!["system-cap"], "{reply}");
}

/// The other half of the same rule: a repository outside every System keeps
/// answering from its own tree, and the response says so instead of
/// pretending a System chose it.
#[tokio::test]
async fn a_repository_outside_a_system_reads_its_own_projection() {
    let repo_root = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
    let pool = state.db_pool.clone();

    let org_id = common::OrgId::generate();
    state.organizations.create_organization(org_id, None, "Standalone Org", common::OrgSlug::new(format!("standalone_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
    let repo_id = resolution_repo(&state, org_id).await;
    let capability = spec::parse(
        "own-cap",
        "# Own cap\n\n## Purpose\nA standalone repository.\n\n## Requirements\n\n### Requirement: Own rule\n<!-- id: REQ-OWN-001 -->\nThe platform MUST read this.\n\n#### Scenario: s\n- **WHEN** a\n- **THEN** b\n",
    )
    .unwrap();
    state.spec.replace_specs(repo_id, None, spec::SpecScope::Repository, "own-sha", &[capability]).await.unwrap();

    let reader = format!("standalone-reader-{}", Uuid::new_v4().simple());
    bind_and_invalidate(&state, org_id, &reader, metadata::Role::Maintainer, metadata::Effect::Allow).await;
    let reader_auth = authenticated_as(&pool, &reader).await;
    let app = build_app(state);

    let (status, spec) = get_json_as(&app, Some(&reader_auth), &format!("/repos/{}/spec", repo_id.as_uuid())).await;
    assert_eq!(status, StatusCode::OK, "{spec}");
    assert_eq!(spec["resolution"], "own");
    assert_eq!(spec["source_repo_id"], serde_json::json!(repo_id.as_uuid()));
    assert_eq!(spec["requested_repo_has_own_projection"], false);
    assert!(spec["resolution_system_id"].is_null());
    assert_eq!(spec["source_sha"], "own-sha");
    assert_eq!(spec["capabilities"][0]["key"], "own-cap");
}

async fn resolution_repo(state: &AppState, org_id: common::OrgId) -> RepoId {
    let repo_id = RepoId::generate();
    state.git_backend.create_repo(repo_id).await.unwrap();
    let disk_path = state.storage.repo_dir(repo_id);
    state
        .metadata
        .create_repository(repo_id, common::RepoPath::new(format!("resolution-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), &disk_path.to_string_lossy())
        .await
        .unwrap();
    repo_id
}
