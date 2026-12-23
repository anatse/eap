//! `managed-mr-ai-review` task 2.2: the repo-level AI review rule over REST. Read is enough to see
//! the setting; only an admin changes it; the disabled default is an answer, not a missing row.

use super::*;
use metadata::AiReviewRuleRepository;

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
async fn legacy_repo_review_api_is_read_only_and_cannot_create_a_run() {
    let repo_root = tempfile::tempdir().unwrap();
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
        "rule-reader",
        metadata::Role::Developer,
        metadata::Effect::Allow,
    )
    .await;
    bind_and_invalidate(
        &state,
        org_id,
        "rule-owner",
        metadata::Role::Owner,
        metadata::Effect::Allow,
    )
    .await;
    let reader = authenticated_as(&pool, "rule-reader").await;
    let owner = authenticated_as(&pool, "rule-owner").await;
    let app = build_app(state.clone());
    let uri = format!("/repos/{}/ai-review-rule", repo_id.as_uuid());
    let (status, snapshot) = get_json_as(&app, Some(&reader), &uri).await;
    assert_eq!(status, StatusCode::OK, "{snapshot}");
    assert_eq!(snapshot["enabled"], false);
    let (status, response) = put_json_as(
        &app,
        Some(&owner),
        &uri,
        serde_json::json!({"enabled":true}),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::METHOD_NOT_ALLOWED,
        "legacy writes are removed: {response}"
    );
    let rules = metadata::PostgresAiReviewRuleRepository::new(pool.clone());
    assert!(rules.get_rule(repo_id).await.unwrap().is_none());
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ai_review_run WHERE repo_id = $1")
        .bind(repo_id.as_uuid())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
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
    assert_eq!(
        status,
        StatusCode::OK,
        "a repository can preserve inherited profiles when creating an override: {copied}"
    );
    assert_eq!(
        copied
            .pointer("/stages/0/profiles/0")
            .and_then(serde_json::Value::as_str),
        Some(root_profile_id.as_str())
    );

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
async fn predefined_profile_bootstrap_route_is_removed_without_catalog_writes() {
    let repo_root = tempfile::tempdir().unwrap();
    let state = test_state_real_db(repo_root.path()).await;
    let pool = state.db_pool.clone();
    let org = common::OrgId::generate();
    state
        .organizations
        .create_organization(
            org,
            None,
            "No presets",
            common::OrgSlug::new(format!("no_presets_{}", Uuid::new_v4().simple())).unwrap(),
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
    let uri = format!(
        "/orgs/{}/ai-review-processes/predefined-profiles",
        org.as_uuid()
    );
    let (status, body) = post_json_as(&app, Some(&owner), &uri, serde_json::json!({})).await;
        assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "preset bootstrap is no longer an API: {body}"
        );
    let profiles = state
        .model_catalog
        .list(Some(org.as_uuid()), Some(metadata::CatalogKind::Profile))
        .await
        .unwrap();
    assert!(
        profiles.is_empty(),
        "removed endpoint must not seed catalog profiles"
    );
}
