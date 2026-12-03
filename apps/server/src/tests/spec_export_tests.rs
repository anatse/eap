use super::*;

/// spec-export REQ-EXP-001: a human writes the System's current canonical text
/// into a participant repository as one reviewable snapshot.
#[tokio::test]
async fn a_human_exports_the_systems_specification_as_a_snapshot() {
    let repo_root = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
    let pool = state.db_pool.clone();

    let org_id = common::OrgId::generate();
    state.organizations.create_organization(org_id, None, "Spec Export Org", common::OrgSlug::new(format!("spec_export_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
    let system_id = common::OrgId::new(Uuid::new_v4());
    sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')")
        .bind(system_id.as_uuid()).bind(format!("spec-export-system-{}", system_id.as_uuid()))
        .bind(format!("spec_export_sys_{}", &system_id.as_uuid().simple().to_string()[..16]))
        .execute(&pool).await.unwrap();

    let spec_repo = export_repo(&state, org_id).await;
    let implementation_repo = export_repo(&state, org_id).await;
    let outsider = export_repo(&state, org_id).await;
    state.system_repositories.add(system_id, spec_repo, metadata::SystemRepositoryRole::Spec).await.unwrap();
    state.system_repositories.add(system_id, implementation_repo, metadata::SystemRepositoryRole::Implementation).await.unwrap();
    state.spec.replace_specs(spec_repo, Some(system_id.as_uuid()), spec::SpecScope::System, "system-export-sha", &[
        export_capability("billing", "Billing", &[("REQ-BIL-001", "A retried charge MUST NOT double-bill.")]),
        export_capability("release", "Release", &[("REQ-REL-001", "Every release MUST carry an immutable tag.")]),
    ]).await.unwrap();
    seed_bare_repo(&state.storage.repo_dir(implementation_repo)).await;

    let human_subject = format!("spec-export-writer-{}", Uuid::new_v4().simple());
    let agent_subject = format!("spec-export-agent-{}", Uuid::new_v4().simple());
    for subject in [&human_subject, &agent_subject] {
        bind_and_invalidate(&state, org_id, subject, metadata::Role::Owner, metadata::Effect::Allow).await;
    }
    let human = format!("Bearer {}", auth::pat::create(&pool, &human_subject, "spec export writer", None).await.unwrap().token);
    let human_basic = authenticated_as(&pool, &human_subject).await;
    let agent = format!("Bearer {}", auth::pat::create_agent(&pool, &agent_subject, "spec export agent", None).await.unwrap().token);
    let git_backend = state.git_backend.clone();
    let app = build_app(state.clone());
    let session = mcp_initialize(&app).await;

    let reply = mcp_call_tool(&app, &session, Some(&human), "export_system_spec", serde_json::json!({ "repo_id": implementation_repo.as_uuid() })).await;
    let snapshot = &reply["result"]["structuredContent"];
    assert_eq!(snapshot["source_sha"], "system-export-sha", "{reply}");
    assert_eq!(snapshot["capabilities"], serde_json::json!(["billing", "release"]), "{reply}");
    let commit = common::Oid::new(snapshot["commit"].as_str().unwrap().to_owned()).unwrap();
    let billing = git_backend.read_blob_at_path(implementation_repo, commit, "openspec/specs/billing/spec.md").await.unwrap().expect("the canonical capability file is exported");
    let billing = String::from_utf8_lossy(&billing);
    assert!(billing.contains("## Requirements") && billing.contains("REQ-BIL-001"), "{billing}");
    let mr_id = snapshot["merge_request_id"].as_str().unwrap();
    let (status, mr) = get_json_as(&app, Some(&human_basic), &format!("/repos/{}/merge-requests/{mr_id}", implementation_repo)).await;
    assert_eq!(status, StatusCode::OK, "{mr}");
    assert_eq!(mr["is_draft"], true, "the snapshot waits for a person: {mr}");

    // Same System revision: refuse without opening a second branch.
    let again = mcp_call_tool(&app, &session, Some(&human), "export_system_spec", serde_json::json!({ "repo_id": implementation_repo.as_uuid() })).await;
    assert!(again.to_string().contains("already exists"), "{again}");

    let agent_reply = mcp_call_tool(&app, &session, Some(&agent), "export_system_spec", serde_json::json!({ "repo_id": implementation_repo.as_uuid() })).await;
    assert!(agent_reply.to_string().contains("human action"), "{agent_reply}");

    for repo in [outsider, spec_repo] {
        let refused = mcp_call_tool(&app, &session, Some(&human), "export_system_spec", serde_json::json!({ "repo_id": repo.as_uuid() })).await;
        assert!(refused.to_string().contains("participant of any System") || refused.to_string().contains("SPEC repository"), "{refused}");
    }
}

fn export_capability(key: &str, title: &str, requirements: &[(&str, &str)]) -> spec::Capability {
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

async fn export_repo(state: &AppState, org_id: common::OrgId) -> RepoId {
    let repo_id = RepoId::generate();
    state.git_backend.create_repo(repo_id).await.unwrap();
    let disk_path = state.storage.repo_dir(repo_id);
    state
        .metadata
        .create_repository(repo_id, common::RepoPath::new(format!("spec-export-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), &disk_path.to_string_lossy())
        .await
        .unwrap();
    repo_id
}
