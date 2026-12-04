//! `managed-mr-ai-review` task 2.2: the repo-level AI review rule over REST. Read is enough to see
//! the setting; only an admin changes it; the disabled default is an answer, not a missing row.

use super::*;

async fn reviewer_profile(
    pool: &sqlx::PgPool,
    org_id: common::OrgId,
    slug: &str,
    role: &str,
) -> Uuid {
    let profile = sqlx::query_scalar::<_, Uuid>("INSERT INTO catalog_entity (org_id, kind, slug, current_version, created_by) VALUES ($1, 'profile', $2, 1, 'test') RETURNING id")
        .bind(org_id.as_uuid()).bind(slug).fetch_one(pool).await.expect("profile catalog entity is created");
    sqlx::query("INSERT INTO catalog_entity_version (entity_id, version, body, changed_by) VALUES ($1, 1, '{\"ready\":true}'::jsonb, 'test')")
        .bind(profile).execute(pool).await.expect("profile catalog version is created");
    let runtime_slug = format!("reviewer-runtime-{}", Uuid::new_v4().simple());
    let runtime = sqlx::query_scalar::<_, Uuid>("INSERT INTO catalog_entity (org_id, kind, slug, current_version, created_by) VALUES ($1, 'runtime', $2, 1, 'test') RETURNING id")
        .bind(org_id.as_uuid()).bind(runtime_slug).fetch_one(pool).await.expect("reviewer runtime catalog entity is created");
    sqlx::query("INSERT INTO catalog_entity_version (entity_id, version, body, changed_by) VALUES ($1, 1, $2, 'test')")
        .bind(runtime).bind(serde_json::json!({"profile_id": slug, "profile_version": 1, "role": role, "enabled": true}))
        .execute(pool).await.expect("reviewer runtime catalog version is created");
    profile
}

#[tokio::test]
async fn the_rule_is_readable_saved_by_an_admin_and_refused_to_a_developer() {
    let repo_root = tempfile::tempdir().expect("temporary repository storage is created");
    let state = test_state_real_db(repo_root.path()).await;
    let pool = state.db_pool.clone();
    let org_id = common::OrgId::generate();
    state
        .organizations
        .create_organization(
            org_id,
            None,
            "Rule Org",
            common::OrgSlug::new(format!("rule_{}", Uuid::new_v4().simple())).unwrap(),
        )
        .await
        .unwrap();
    let repo_id =
        create_repo_in_org(&state, org_id, &format!("rule-{}", Uuid::new_v4().simple())).await;
    bind_and_invalidate(
        &state,
        org_id,
        "developer",
        metadata::Role::Developer,
        metadata::Effect::Allow,
    )
    .await;
    bind_and_invalidate(
        &state,
        org_id,
        "owner",
        metadata::Role::Owner,
        metadata::Effect::Allow,
    )
    .await;
    let developer = authenticated_as(&pool, "developer").await;
    let owner = authenticated_as(&pool, "owner").await;
    let app = build_app(state.clone());

    let suffix = Uuid::new_v4().simple().to_string();
    let provider_slug = format!("review-provider-{suffix}");
    let provider = state.model_catalog.create(
        org_id.as_uuid(),
        metadata::CatalogKind::Provider,
        &provider_slug,
        &serde_json::json!({"display_name":"Review provider","kind":"openai-compatible","base_url":"http://127.0.0.1:11434/v1","secret_ref":{"store":"platform","name":"review-key"},"external":false,"enabled":true,"data_residency":"us-east"}),
        "owner",
    ).await.unwrap();
    for (slug, model_id) in [("opus", "model-opus"), ("synth", "model-synth")] {
        state.model_catalog.create(
            org_id.as_uuid(),
            metadata::CatalogKind::Deployment,
            slug,
            &serde_json::json!({"provider":provider_slug,"model_id":model_id,"compatibility_profile":"openai-chat-completions-v1","max_concurrency":1,"enabled":true}),
            "owner",
        ).await.unwrap();
    }

    let (status, rule) = get_json_as(
        &app,
        Some(&developer),
        &format!("/repos/{}/ai-review-rule", repo_id.as_uuid()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{rule}");
    assert_eq!(
        rule["enabled"], false,
        "a repository without a rule is disabled by default: {rule}"
    );
    assert_eq!(rule["follow_up_tasks"], false);

    let body = serde_json::json!({
        "enabled": true,
        "sequence_mode": "parallel",
        "synthesizer_model": "synth",
        "token_budget": 10000,
        "follow_up_tasks": true,
        "reviewers": [{ "model": "opus", "focus": "correctness", "skills": ["review"] }],
    });
    let (status, blocked) = put_json_as(
        &app,
        Some(&owner),
        &format!("/repos/{}/ai-review-rule", repo_id.as_uuid()),
        body.clone(),
    ).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "review cannot be enabled before its organization policy: {blocked}");
    assert!(blocked.to_string().contains("no AI review data policy"), "{blocked}");

    let (status, empty_policy) = get_json_as(
        &app,
        Some(&owner),
        &format!("/orgs/{}/ai-review-data-policy", org_id.as_uuid()),
    ).await;
    assert_eq!(status, StatusCode::OK, "{empty_policy}");
    assert_eq!(empty_policy["configured"], false);
    let (status, saved_policy) = put_json_as(
        &app,
        Some(&owner),
        &format!("/orgs/{}/ai-review-data-policy", org_id.as_uuid()),
        serde_json::json!({"provider_ids":[provider.id],"allowed_regions":["us-east"]}),
    ).await;
    assert_eq!(status, StatusCode::OK, "{saved_policy}");
    assert_eq!(saved_policy["configured"], true);

    let policies = metadata::ai_review_policy::PostgresAiReviewDataPolicyRepository::new(pool.clone());

    policies.save(org_id.as_uuid(), metadata::ai_review_policy::AiReviewDataPolicyConfig {
        provider_ids: vec![provider.id],
        allowed_regions: vec!["eu-west".to_owned()],
        updated_by: "owner".to_owned(),
    }).await.unwrap();
    let (status, blocked) = put_json_as(
        &app,
        Some(&owner),
        &format!("/repos/{}/ai-review-rule", repo_id.as_uuid()),
        body.clone(),
    ).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "a provider in a disallowed region cannot enable review: {blocked}");
    assert!(blocked.to_string().contains("residency is not allowed"), "{blocked}");
    policies.save(org_id.as_uuid(), metadata::ai_review_policy::AiReviewDataPolicyConfig {
        provider_ids: vec![provider.id],
        allowed_regions: vec!["us-east".to_owned()],
        updated_by: "owner".to_owned(),
    }).await.unwrap();

    let (status, refused) = put_json_as(
        &app,
        Some(&developer),
        &format!("/repos/{}/ai-review-rule", repo_id.as_uuid()),
        body.clone(),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "a developer cannot change the rule: {refused}"
    );

    let (status, saved) = put_json_as(
        &app,
        Some(&owner),
        &format!("/repos/{}/ai-review-rule", repo_id.as_uuid()),
        body,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["enabled"], true);
    assert_eq!(saved["sequence_mode"], "parallel");
    assert_eq!(saved["reviewers"][0]["model"], "opus");

    let (status, reread) = get_json_as(
        &app,
        Some(&developer),
        &format!("/repos/{}/ai-review-rule", repo_id.as_uuid()),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(reread["token_budget"], 10000);
    assert_eq!(
        reread["follow_up_tasks"], true,
        "the follow-up opt-in round-trips"
    );

    let too_many = serde_json::json!({
        "enabled": true, "sequence_mode": "sequential", "synthesizer_model": "s", "token_budget": 1,
        "reviewers": (0..6).map(|i| serde_json::json!({ "model": format!("m{i}"), "focus": "", "skills": [] })).collect::<Vec<_>>(),
    });
    let (status, body) = put_json_as(
        &app,
        Some(&owner),
        &format!("/repos/{}/ai-review-rule", repo_id.as_uuid()),
        too_many,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "more than five reviewers is refused: {body}"
    );
    assert!(body.to_string().contains("at most 5"), "{body}");
}

#[tokio::test]
async fn review_process_is_inherited_from_org_tree_and_can_be_overridden_by_repo() {
    let repo_root = tempfile::tempdir().unwrap();
    let state = test_state_real_db(repo_root.path()).await;
    let pool = state.db_pool.clone();
    let root = common::OrgId::generate();
    let child = common::OrgId::generate();
    state
        .organizations
        .create_organization(
            root,
            None,
            "Review Root",
            common::OrgSlug::new(format!("review_root_{}", Uuid::new_v4().simple()))
                .expect("valid root slug"),
        )
        .await
        .expect("root organization is created");
    state
        .organizations
        .create_organization(
            child,
            Some(root),
            "Review Project",
            common::OrgSlug::new(format!("review_project_{}", Uuid::new_v4().simple()))
                .expect("valid project slug"),
        )
        .await
        .expect("project organization is created");
    let repo_id = create_repo_in_org(
        &state,
        child,
        &format!("review-process-{}", Uuid::new_v4().simple()),
    )
    .await;
    bind_and_invalidate(
        &state,
        root,
        "review-owner",
        metadata::Role::Owner,
        metadata::Effect::Allow,
    )
    .await;
    let owner = authenticated_as(&pool, "review-owner").await;
    let app = build_app(state.clone());
    let root_profile = reviewer_profile(
        &pool,
        root,
        &format!("root-reviewer-{}", Uuid::new_v4().simple()),
        "reviewer",
    )
    .await;
    let root_supervisor = reviewer_profile(
        &pool,
        root,
        &format!("root-supervisor-{}", Uuid::new_v4().simple()),
        "supervisor",
    )
    .await;
    let child_profile = reviewer_profile(
        &pool,
        child,
        &format!("child-reviewer-{}", Uuid::new_v4().simple()),
        "reviewer",
    )
    .await;
    let child_supervisor = reviewer_profile(
        &pool,
        child,
        &format!("child-supervisor-{}", Uuid::new_v4().simple()),
        "supervisor",
    )
    .await;
    let root_profile_id = root_profile.to_string();
    let child_profile_id = child_profile.to_string();
    let root_id = root.as_uuid().to_string();
    let repo_uuid = repo_id.as_uuid().to_string();
    let body = serde_json::json!({"tag":"AI Review","stages":[{"profiles":[root_profile],"mode":"parallel"}],"supervisor_profile_id":root_supervisor});

    let (status, saved) = put_json_as(
        &app,
        Some(&owner),
        &format!("/orgs/{}/ai-review-processes", root.as_uuid()),
        body,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(
        saved
            .pointer("/stages/0/profiles/0")
            .and_then(serde_json::Value::as_str),
        Some(root_profile_id.as_str())
    );

    let (status, inherited) = get_json_as(
        &app,
        Some(&owner),
        &format!("/repos/{}/ai-review-processes", repo_id.as_uuid()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{inherited}");
    let inherited = inherited
        .as_array()
        .expect("repo process response is an array");
    assert_eq!(inherited.len(), 1, "{inherited:?}");
    assert_eq!(
        inherited
            .first()
            .and_then(|p| p.get("inherited"))
            .and_then(serde_json::Value::as_bool),
        Some(true),
        "{inherited:?}"
    );
    assert_eq!(
        inherited
            .first()
            .and_then(|p| p.get("org_id"))
            .and_then(serde_json::Value::as_str),
        Some(root_id.as_str())
    );

    let inherited_process = inherited.first().expect("the inherited process is present");
    let unchanged_inherited_body = serde_json::json!({
        "tag": inherited_process["tag"],
        "stages": inherited_process["stages"],
        "supervisor_profile_id": inherited_process["supervisor_profile_id"]
    });
    let (status, copied) = put_json_as(
        &app,
        Some(&owner),
        &format!("/repos/{}/ai-review-processes", repo_id.as_uuid()),
        unchanged_inherited_body,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "a repository can preserve inherited profiles when creating an override: {copied}");
    assert_eq!(copied.pointer("/stages/0/profiles/0").and_then(serde_json::Value::as_str), Some(root_profile_id.as_str()));

    let override_body = serde_json::json!({"tag":"AI Review","stages":[{"profiles":[child_profile],"mode":"sequential"}],"supervisor_profile_id":child_supervisor});
    let (status, saved_override) = put_json_as(
        &app,
        Some(&owner),
        &format!("/repos/{}/ai-review-processes", repo_id.as_uuid()),
        override_body,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved_override}");
    let (status, effective) = get_json_as(
        &app,
        Some(&owner),
        &format!("/repos/{}/ai-review-processes", repo_id.as_uuid()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{effective}");
    let effective = effective
        .as_array()
        .expect("repo process response is an array");
    assert_eq!(effective.len(), 1, "{effective:?}");
    assert_eq!(
        effective
            .first()
            .and_then(|p| p.get("inherited"))
            .and_then(serde_json::Value::as_bool),
        Some(false),
        "{effective:?}"
    );
    assert_eq!(
        effective
            .first()
            .and_then(|p| p.get("repo_id"))
            .and_then(serde_json::Value::as_str),
        Some(repo_uuid.as_str())
    );
    assert_eq!(
        effective
            .first()
            .and_then(|p| p.pointer("/stages/0/profiles/0"))
            .and_then(serde_json::Value::as_str),
        Some(child_profile_id.as_str())
    );
}

#[tokio::test]
async fn predefined_review_profiles_are_created_once_from_an_organization_worker_image() {
    let repo_root = tempfile::tempdir().expect("temporary repository storage is created");
    let state = test_state_real_db(repo_root.path()).await;
    let pool = state.db_pool.clone();
    let org = common::OrgId::generate();
    let suffix = Uuid::new_v4().simple().to_string();
    state
        .organizations
        .create_organization(
            org,
            None,
            "Review Presets",
            common::OrgSlug::new(format!("review_presets_{suffix}")).unwrap(),
        )
        .await
        .unwrap();
    bind_and_invalidate(
        &state,
        org,
        "preset-owner",
        metadata::Role::Owner,
        metadata::Effect::Allow,
    )
    .await;
    let owner = authenticated_as(&pool, "preset-owner").await;
    let app = build_app(state.clone());

    let registry = format!("review-registry-{suffix}");
    state.model_catalog.create(org.as_uuid(), metadata::CatalogKind::Registry, &registry, &serde_json::json!({"display_name":"Review registry","url":"http://127.0.0.1:9","discovery":{},"enabled":true}), "test").await.unwrap();
    let image = format!("review-image-{suffix}");
    state.model_catalog.create(org.as_uuid(), metadata::CatalogKind::Image, &image, &serde_json::json!({"display_name":"Review worker","registry":registry,"reference":format!("127.0.0.1:9/agents/review@sha256:{}", "ab".repeat(32)),"roles":["explore","propose","coding","reviewer","supervisor"],"stack_tags":[],"tags":[]}), "test").await.unwrap();
    state.model_catalog.create(org.as_uuid(), metadata::CatalogKind::Profile, &format!("worker-{suffix}"), &serde_json::json!({"display_name":"Worker","purpose":"Base worker","ready":true,"capabilities":["coding"],"allowed_tools":[],"isolation":"standard","image":image,"service_account":"worker","cpu_limit":"1","memory_limit":"1Gi","deadline_seconds":600,"max_model_rounds":16,"max_tool_calls":64}), "test").await.unwrap();

    let uri = format!(
        "/orgs/{}/ai-review-processes/predefined-profiles",
        org.as_uuid()
    );
    let (status, first) = post_json_as(&app, Some(&owner), &uri, serde_json::json!({})).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    let first = first
        .as_array()
        .expect("preset endpoint returns profile list");
    assert_eq!(
        first.len(),
        6,
        "all reviewer and supervisor presets are installed"
    );
    let ids: std::collections::BTreeSet<_> = first
        .iter()
        .filter_map(|profile| profile["id"].as_str())
        .collect();
    assert_eq!(ids.len(), 6, "preset profiles have distinct stable ids");
    assert!(
        first
            .iter()
            .any(|profile| profile["slug"] == "ai-review-review-supervisor")
    );
    for id in &ids {
        let profile = state
            .model_catalog
            .get(Uuid::parse_str(id).expect("returned profile id is a UUID"))
            .await
            .unwrap();
        assert_eq!(
            profile.body["ready"], true,
            "installed profile is ready in the catalog"
        );
        assert_eq!(
            profile.body["allowed_tools"],
            serde_json::json!(agent_controller_core::REVIEW_CONTEXT_TOOLS),
            "review presets offer only the declared read tools"
        );
    }

    let editable = state
        .model_catalog
        .get(
            Uuid::parse_str(
                first
                    .iter()
                    .find(|profile| profile["slug"] == "ai-review-dba")
                    .expect("DBA preset is installed")["id"]
                    .as_str()
                    .expect("profile id is text"),
            )
            .expect("profile id is a UUID"),
        )
        .await
        .unwrap();
    let mut renamed_body = editable.body.clone();
    renamed_body["display_name"] = serde_json::json!("Database reviewer");
    state
        .model_catalog
        .new_version(editable.id, editable.version, &renamed_body, "preset-owner")
        .await
        .unwrap();

    let (status, second) = post_json_as(&app, Some(&owner), &uri, serde_json::json!({})).await;
    assert_eq!(status, StatusCode::OK, "{second}");
    let second = second
        .as_array()
        .expect("repeated installation returns profile list");
    let second_ids: std::collections::BTreeSet<_> = second
        .iter()
        .filter_map(|profile| profile["id"].as_str())
        .collect();
    assert_eq!(
        second_ids, ids,
        "re-enabling review presets reuses the existing catalog entries"
    );
    assert!(
        second
            .iter()
            .any(|profile| profile["slug"] == "ai-review-dba"
                && profile["display_name"] == "Database reviewer"),
        "preset identity survives a display-name edit"
    );
}
