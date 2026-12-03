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

/// spec-consolidation REQ-SCN-002: a human generates a draft change in the SPEC
/// repository; collisions block it and a second call never allocates again.
#[tokio::test]
async fn a_human_generates_a_consolidation_draft_and_collisions_stop_it() {
    let repo_root = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
    let pool = state.db_pool.clone();

    let org_id = common::OrgId::generate();
    state.organizations.create_organization(org_id, None, "Consolidation Write Org", common::OrgSlug::new(format!("consolidation_write_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
    let system_id = common::OrgId::new(Uuid::new_v4());
    sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')")
        .bind(system_id.as_uuid()).bind(format!("consolidation-write-system-{}", system_id.as_uuid()))
        .bind(format!("consolidation_write_sys_{}", &system_id.as_uuid().simple().to_string()[..16]))
        .execute(&pool).await.unwrap();

    let spec_repo = consolidation_repo(&state, org_id).await;
    let implementation_repo = consolidation_repo(&state, org_id).await;
    state.system_repositories.add(system_id, spec_repo, metadata::SystemRepositoryRole::Spec).await.unwrap();
    state.system_repositories.add(system_id, implementation_repo, metadata::SystemRepositoryRole::Implementation).await.unwrap();
    state.spec.replace_specs(spec_repo, Some(system_id.as_uuid()), spec::SpecScope::System, "system-sha", &[consolidation_capability("billing", "Billing", &[("REQ-BIL-001", "A retried charge MUST NOT double-bill.")])]).await.unwrap();
    state.spec.replace_specs(implementation_repo, None, spec::SpecScope::Repository, "local-sha", &[
        consolidation_capability("billing", "Billing", &[("REQ-BIL-001", "A retried charge MUST NOT double-bill."), ("REQ-BIL-002", "A new billing rule.")]),
        consolidation_capability("local-only", "Local only", &[("REQ-LOC-001", "Only this repository has it.")]),
    ]).await.unwrap();

    let human_subject = format!("consolidation-writer-{}", Uuid::new_v4().simple());
    let agent_subject = format!("consolidation-writer-agent-{}", Uuid::new_v4().simple());
    for subject in [&human_subject, &agent_subject] {
        bind_and_invalidate(&state, org_id, subject, metadata::Role::Owner, metadata::Effect::Allow).await;
    }
    let human = format!("Bearer {}", auth::pat::create(&pool, &human_subject, "consolidation writer", None).await.unwrap().token);
    let human_basic = authenticated_as(&pool, &human_subject).await;
    let agent = format!("Bearer {}", auth::pat::create_agent(&pool, &agent_subject, "consolidation writer agent", None).await.unwrap().token);
    seed_bare_repo(&state.storage.repo_dir(spec_repo)).await;
    let git_backend = state.git_backend.clone();
    let app = build_app(state.clone());
    let session = mcp_initialize(&app).await;

    let reply = mcp_call_tool(&app, &session, Some(&human), "start_spec_consolidation", serde_json::json!({ "repo_id": implementation_repo.as_uuid() })).await;
    let draft = &reply["result"]["structuredContent"];
    assert_eq!(draft["added_capabilities"], serde_json::json!(["local-only"]), "{reply}");
    assert_eq!(draft["added_requirements"], 2, "{reply}");
    assert_eq!(draft["allocations"].as_array().unwrap().len(), 2, "{reply}");
    let slug = draft["change_slug"].as_str().unwrap();
    assert!(slug.starts_with("consolidate-"), "{reply}");
    let commit = common::Oid::new(draft["commit"].as_str().unwrap().to_owned()).unwrap();
    let local_delta = git_backend.read_blob_at_path(spec_repo, commit.clone(), &format!("openspec/changes/{slug}/specs/local-only/spec.md")).await.unwrap().expect("the new capability is in the change");
    let local_delta = String::from_utf8_lossy(&local_delta);
    assert!(local_delta.contains("REQ-LOCALONLY-"), "the new requirement carries an id from this System: {local_delta}");
    let billing_delta = git_backend.read_blob_at_path(spec_repo, commit, &format!("openspec/changes/{slug}/specs/billing/spec.md")).await.unwrap().expect("the existing capability gets its new requirement");
    let billing_delta = String::from_utf8_lossy(&billing_delta);
    assert!(billing_delta.contains("REQ-BILLING-"), "{billing_delta}");
    assert!(!billing_delta.contains("REQ-BIL-001"), "the requirement the System already has is not duplicated: {billing_delta}");

    let mr_id = draft["merge_request_id"].as_str().unwrap();
    let (status, mr) = get_json_as(&app, Some(&human_basic), &format!("/repos/{}/merge-requests/{mr_id}", spec_repo)).await;
    assert_eq!(status, StatusCode::OK, "{mr}");
    assert_eq!(mr["is_draft"], true, "the generated change waits for review: {mr}");

    // Same source commit: refuse without allocating another id or opening a second MR.
    let again = mcp_call_tool(&app, &session, Some(&human), "start_spec_consolidation", serde_json::json!({ "repo_id": implementation_repo.as_uuid() })).await;
    assert!(again.to_string().contains("already exists"), "{again}");

    // A collision in the System blocks generation (a person decides the wording).
    state.spec.replace_specs(spec_repo, Some(system_id.as_uuid()), spec::SpecScope::System, "system-sha-2", &[consolidation_capability("billing", "Billing", &[("REQ-BIL-001", "A different System wording.")])]).await.unwrap();
    let blocked = mcp_call_tool(&app, &session, Some(&human), "start_spec_consolidation", serde_json::json!({ "repo_id": implementation_repo.as_uuid() })).await;
    assert!(blocked.to_string().contains("resolve these collisions"), "{blocked}");

    let refused = mcp_call_tool(&app, &session, Some(&agent), "start_spec_consolidation", serde_json::json!({ "repo_id": implementation_repo.as_uuid() })).await;
    assert!(refused.to_string().contains("human action"), "{refused}");
}
