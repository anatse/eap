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

/// S1: the selected line is resolved from a real Git branch on the HTTP path,
/// even when a tag with the same name points elsewhere.
#[tokio::test]
async fn selected_spec_line_reads_the_exact_branch_tip_and_reports_its_sha() {
    let repo_root = tempfile::tempdir().unwrap();
    let state = authz_test_state(repo_root.path(), "http://localhost".to_owned()).await;
    let pool = state.db_pool.clone();
    let org_id = common::OrgId::generate();
    state
        .organizations
        .create_organization(
            org_id,
            None,
            "Line Org",
            common::OrgSlug::new(format!("line_{}", Uuid::new_v4().simple())).unwrap(),
        )
        .await
        .unwrap();
    let repo_id = resolution_repo(&state, org_id).await;
    let dependency_id = resolution_repo(&state, org_id).await;
    let dependency_name = state
        .metadata
        .get_repository(dependency_id)
        .await
        .unwrap()
        .path
        .to_string();
    let dependency_tree = state
        .git_backend
        .write_tree_with_files(
            dependency_id,
            common::Oid::new(git::EMPTY_TREE_OID).unwrap(),
            &[git::FileOp::Write {
                path: "deploy/prod.yaml".into(),
                mode: git::FileMode::Regular,
                content: b"version: master\n".to_vec(),
            }],
        )
        .await
        .unwrap();
    let dependency_master = state
        .git_backend
        .create_commit(
            dependency_id,
            dependency_tree,
            &[],
            git::Signature {
                name: "test".into(),
                email: "test@example.invalid".into(),
            },
            "dependency master",
        )
        .await
        .unwrap();
    let dependency_tree = state
        .git_backend
        .write_tree_with_files(
            dependency_id,
            common::Oid::new(git::EMPTY_TREE_OID).unwrap(),
            &[git::FileOp::Write {
                path: "deploy/prod.yaml".into(),
                mode: git::FileMode::Regular,
                content: b"version: release\n".to_vec(),
            }],
        )
        .await
        .unwrap();
    let dependency_release = state
        .git_backend
        .create_commit(
            dependency_id,
            dependency_tree,
            &[],
            git::Signature {
                name: "test".into(),
                email: "test@example.invalid".into(),
            },
            "dependency release",
        )
        .await
        .unwrap();
    let zero = common::Oid::new("0000000000000000000000000000000000000000").unwrap();
    for (name, oid) in [
        ("refs/heads/master", dependency_master.clone()),
        ("refs/heads/release/2.4", dependency_release.clone()),
    ] {
        state
            .git_backend
            .update_ref(dependency_id, name, zero.clone(), oid)
            .await
            .unwrap();
    }
    let mut line_commits = Vec::new();
    for (requirement, element) in [
        ("Master version.", "Master architecture"),
        ("Release version.", "Release architecture"),
    ] {
        let content = format!(
            "# checkout\n\n## Requirements\n\n### Requirement: Same name\n<!-- id: REQ-LINE-001 -->\n{requirement}\n\n#### Scenario: one\n- **WHEN** read\n- **THEN** exact\n"
        );
        let tree = state.git_backend.write_tree_with_files(repo_id, common::Oid::new(git::EMPTY_TREE_OID).unwrap(), &[git::FileOp::Write {
            path: "openspec/specs/checkout/spec.md".into(), mode: git::FileMode::Regular, content: content.into_bytes(),
        }, git::FileOp::Write {
            path: "architecture.yaml".into(), mode: git::FileMode::Regular, content: format!("elements:\n  - name: {element}\n    kind: component\nenvironments:\n  - name: prod\n    sources:\n      - path: local.yaml\n        dialect: yaml\n      - repo: {dependency_name}\n        path: deploy/prod.yaml\n        dialect: yaml\n      - repo: {dependency_name}\n        ref: refs/heads/master\n        path: deploy/prod.yaml\n        dialect: yaml\n").into_bytes(),
        }, git::FileOp::Write {
            path: "local.yaml".into(), mode: git::FileMode::Regular, content: b"local: true\n".to_vec(),
        }]).await.unwrap();
        line_commits.push(
            state
                .git_backend
                .create_commit(
                    repo_id,
                    tree,
                    &[],
                    git::Signature {
                        name: "test".into(),
                        email: "test@example.invalid".into(),
                    },
                    "line spec",
                )
                .await
                .unwrap(),
        );
    }
    let master = line_commits[0].clone();
    let release = line_commits[1].clone();
    for (name, oid) in [
        ("refs/heads/master", master.clone()),
        ("refs/heads/release/2.4", release.clone()),
        ("refs/tags/release/2.4", master.clone()),
        ("refs/tags/release/2.5", master.clone()),
    ] {
        state
            .git_backend
            .update_ref(repo_id, name, zero.clone(), oid)
            .await
            .unwrap();
    }
    let auth_subject = format!("line-reader-{}", Uuid::new_v4().simple());
    bind_and_invalidate(
        &state,
        org_id,
        &auth_subject,
        metadata::Role::Maintainer,
        metadata::Effect::Allow,
    )
    .await;
    let auth = authenticated_as(&pool, &auth_subject).await;
    let app = build_app(state.clone());
    let (status, body) = get_json_as(
        &app,
        Some(&auth),
        &format!(
            "/repos/{}/spec?ref=refs/heads/release/2.4",
            repo_id.as_uuid()
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["source_sha"], release.to_string());
    assert_eq!(body["capabilities"][0]["key"], "checkout");
    let (status, architecture) = get_json_as(
        &app,
        Some(&auth),
        &format!(
            "/repos/{}/architecture?ref=refs/heads/release/2.4",
            repo_id.as_uuid()
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{architecture}");
    assert_eq!(architecture["source_sha"], release.to_string());
    assert_eq!(architecture["line_ref"], "refs/heads/release/2.4");
    assert_eq!(architecture["elements"][0]["name"], "Release architecture");
    let sources = architecture["environments"][0]["sources"]
        .as_array()
        .unwrap();
    assert_eq!(
        sources[0]["source_sha"],
        release.to_string(),
        "local source without ref uses the declaring branch SHA"
    );
    assert_eq!(
        sources[1]["source_sha"],
        dependency_release.to_string(),
        "external source without ref follows the mapped branch"
    );
    assert_eq!(
        sources[2]["source_sha"],
        dependency_master.to_string(),
        "explicit source ref resolves independently"
    );
    let (status, edit) = post_json_as(
        &app,
        Some(&auth),
        &format!("/repos/{}/architecture/edits", repo_id.as_uuid()),
        serde_json::json!({
            "source_sha": release.to_string(),
            "target_ref": "refs/heads/release/2.4",
            "content": "elements:\n  - name: Edited release architecture\n    kind: component\n",
            "branch": "line-edit/release",
            "title": "Edit release architecture"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{edit}");
    let mr_id = Uuid::parse_str(edit["mr_id"].as_str().unwrap()).unwrap();
    let (target_branch,): (String,) = sqlx::query_as("SELECT target_branch FROM merge_request WHERE id = $1")
        .bind(mr_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(target_branch, "release/2.4", "manual architecture edits must open their MR against the viewed line");
    let edit_ref = state.git_backend.list_refs(repo_id).await.unwrap().into_iter().find(|r| r.name == "refs/heads/line-edit/release").unwrap();
    let commit = state.git_backend.commit_log_page(repo_id, edit_ref.target, 1).await.unwrap().remove(0);
    assert_eq!(commit.parents, vec![release.clone()], "the edit commit must be based on the release source SHA");
    let (status, body) = get_json_as(
        &app,
        Some(&auth),
        &format!(
            "/repos/{}/spec/requirements/REQ-LINE-001?ref=refs/heads/release/2.4",
            repo_id.as_uuid()
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["text"], "Release version.");
    assert_eq!(body["source_sha"], release.to_string());

    let (status, body) = get_json_as(
        &app,
        Some(&auth),
        &format!(
            "/repos/{}/spec?ref=refs/heads/release/2.5",
            repo_id.as_uuid()
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "same-named tag must not become the selected branch: {body}"
    );
    let unauthorized =
        authenticated_as(&pool, &format!("line-denied-{}", Uuid::new_v4().simple())).await;
    let (status, _) = get_json_as(
        &app,
        Some(&unauthorized),
        &format!(
            "/repos/{}/spec?ref=refs/heads/release/2.4",
            repo_id.as_uuid()
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "line reads preserve repository visibility"
    );

    let agent_auth = format!(
        "Bearer {}",
        auth::pat::create_agent(&pool, &auth_subject, "line reader", None)
            .await
            .unwrap()
            .token
    );
    let session = mcp_initialize(&app).await;
    let list = mcp_call_tool(
        &app,
        &session,
        Some(&agent_auth),
        "list_capabilities",
        serde_json::json!({"repo_id": repo_id.as_uuid(), "ref": "refs/heads/release/2.4"}),
    )
    .await;
    let output = &list["result"]["structuredContent"];
    assert_eq!(output["source_sha"], release.to_string(), "{list}");
    assert_eq!(output["line_ref"], "refs/heads/release/2.4", "{list}");
    let requirement = mcp_call_tool(&app, &session, Some(&agent_auth), "get_requirement", serde_json::json!({"repo_id": repo_id.as_uuid(), "requirement_key": "REQ-LINE-001", "ref": "refs/heads/release/2.4"})).await;
    assert_eq!(
        requirement["result"]["structuredContent"]["requirement"]["text"], "Release version.",
        "{requirement}"
    );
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
