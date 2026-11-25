use super::*;

/// spec-consolidation REQ-SCN-001: the preview is the same answer over REST and
/// MCP, and it writes nothing. A pure read model, proven over a real database.
#[tokio::test]
async fn the_consolidation_preview_classifies_what_a_transfer_would_have_to_resolve() {
    let repo_root = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
    let pool = state.db_pool.clone();

    let org_id = common::OrgId::generate();
    state.organizations.create_organization(org_id, None, "Consolidation Org", common::OrgSlug::new(format!("consolidation_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
    let system_id = common::OrgId::new(Uuid::new_v4());
    sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')")
        .bind(system_id.as_uuid())
        .bind(format!("consolidation-system-{}", system_id.as_uuid()))
        .bind(format!("consolidation_sys_{}", &system_id.as_uuid().simple().to_string()[..16]))
        .execute(&pool)
        .await
        .unwrap();

    let spec_repo = consolidation_repo(&state, org_id).await;
    let implementation_repo = consolidation_repo(&state, org_id).await;
    let empty_participant = consolidation_repo(&state, org_id).await;
    let outsider = consolidation_repo(&state, org_id).await;
    state.system_repositories.add(system_id, spec_repo, metadata::SystemRepositoryRole::Spec).await.unwrap();
    state.system_repositories.add(system_id, implementation_repo, metadata::SystemRepositoryRole::Implementation).await.unwrap();
    state.system_repositories.add(system_id, empty_participant, metadata::SystemRepositoryRole::Implementation).await.unwrap();

    state.spec.replace_specs(spec_repo, Some(system_id.as_uuid()), spec::SpecScope::System, "system-sha", &[consolidation_capability("billing", "Billing", &[("REQ-BIL-001", "A retried charge MUST NOT double-bill."), ("REQ-BIL-002", "The System wording.")])]).await.unwrap();
    state.spec.replace_specs(implementation_repo, None, spec::SpecScope::Repository, "local-sha", &[
        consolidation_capability("billing", "Billing", &[
            ("REQ-BIL-001", "A retried charge MUST NOT double-bill."),
            ("REQ-BIL-002", "The repository wording."),
            ("REQ-BIL-003", "A new local rule."),
        ]),
        consolidation_capability("local-only", "Local only", &[("REQ-LOC-001", "Only this repository has it.")]),
    ]).await.unwrap();

    let reader = format!("consolidation-reader-{}", Uuid::new_v4().simple());
    let agent_subject = format!("consolidation-agent-{}", Uuid::new_v4().simple());
    for subject in [&reader, &agent_subject] {
        bind_and_invalidate(&state, org_id, subject, metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, system_id, subject, metadata::Role::Maintainer, metadata::Effect::Allow).await;
    }
    let reader_auth = authenticated_as(&pool, &reader).await;
    let agent_auth = format!("Bearer {}", auth::pat::create_agent(&pool, &agent_subject, "consolidation agent", None).await.unwrap().token);
    let app = build_app(state);

    let (status, preview) = get_json_as(&app, Some(&reader_auth), &format!("/repos/{}/spec/consolidation-preview", implementation_repo.as_uuid())).await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview["spec_repo_id"], serde_json::json!(spec_repo.as_uuid()));
    assert_eq!(preview["local_source_sha"], "local-sha");
    assert_eq!(preview["system_source_sha"], "system-sha");
    assert_eq!(preview["identical_requirements"], 1);
    let new_capabilities: Vec<&str> = preview["new_capabilities"].as_array().unwrap().iter().map(|capability| capability["key"].as_str().unwrap()).collect();
    assert_eq!(new_capabilities, vec!["local-only"]);
    let new_requirements: Vec<&str> = preview["new_requirements"].as_array().unwrap().iter().map(|requirement| requirement["requirement_key"].as_str().unwrap()).collect();
    assert_eq!(new_requirements, vec!["REQ-BIL-003", "REQ-LOC-001"]);
    assert!(preview["new_requirements"].as_array().unwrap().iter().all(|requirement| requirement["id_issued"] == false));
    let collision = &preview["collisions"][0];
    assert_eq!(collision["kind"], "requirement_text_differs");
    assert_eq!(collision["requirement_key"], "REQ-BIL-002");

    let session = mcp_initialize(&app).await;
    let reply = mcp_call_tool(&app, &session, Some(&agent_auth), "preview_spec_consolidation", serde_json::json!({ "repo_id": implementation_repo.as_uuid() })).await;
    let output = &reply["result"]["structuredContent"];
    assert_eq!(output["identical_requirements"], 1, "{reply}");
    assert_eq!(output["collisions"][0]["kind"], "requirement_text_differs", "{reply}");
    assert_eq!(output["new_capabilities"][0]["key"], "local-only", "{reply}");

    // The SPEC repository has nothing to migrate into its own System.
    let (spec_status, spec_body) = get_json_as(&app, Some(&reader_auth), &format!("/repos/{}/spec/consolidation-preview", spec_repo.as_uuid())).await;
    assert_eq!(spec_status, StatusCode::BAD_REQUEST, "{spec_body}");

    // A participant without its own tree, and a repository outside the System.
    for repo in [empty_participant, outsider] {
        let (status, body) = get_json_as(&app, Some(&reader_auth), &format!("/repos/{}/spec/consolidation-preview", repo.as_uuid())).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    }
}

fn consolidation_capability(key: &str, title: &str, requirements: &[(&str, &str)]) -> spec::Capability {
    spec::Capability {
        id: key.to_string(),
        title: Some(title.to_string()),
        purpose: None,
        requirements: requirements
            .iter()
            .map(|(id, text)| spec::Requirement { id: spec::RequirementId::Stable((*id).to_string()), name: format!("{id} name"), text: (*text).to_string(), scenarios: Vec::new() })
            .collect(),
        findings: Vec::new(),
    }
}

async fn consolidation_repo(state: &AppState, org_id: common::OrgId) -> RepoId {
    let repo_id = RepoId::generate();
    state.git_backend.create_repo(repo_id).await.unwrap();
    let disk_path = state.storage.repo_dir(repo_id);
    state
        .metadata
        .create_repository(repo_id, common::RepoPath::new(format!("consolidation-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), &disk_path.to_string_lossy())
        .await
        .unwrap();
    repo_id
}
