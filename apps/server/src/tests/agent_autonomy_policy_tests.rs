use super::*;

/// REQ-AAU-001: Strict is the default, a repository override is inherited,
/// an organization mandatory Strict is a ceiling, a task tag only tightens,
/// and an agent token cannot change the mode.
#[tokio::test]
async fn autonomy_mode_is_inherited_strict_by_default_and_agent_cannot_change_it() {
    let repo_root = tempfile::tempdir().unwrap();
    let state = test_state_real_db(repo_root.path()).await;
    let pool = state.db_pool.clone();
    let org = common::OrgId::generate();
    state.organizations.create_organization(org, None, "Autonomy Org", common::OrgSlug::new(format!("autonomy_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
    bind_and_invalidate(&state, org, "autonomy-admin", metadata::Role::Owner, metadata::Effect::Allow).await;
    let repo = create_repo_in_org(&state, org, &format!("autonomy-{}", Uuid::new_v4().simple())).await;
    let admin = authenticated_as(&pool, "autonomy-admin").await;
    let app = build_app(state.clone());

    let path = format!("/repos/{}/agent-autonomy-policy", repo.as_uuid());
    let (status, default) = get_json_as(&app, Some(&admin), &path).await;
    assert_eq!(status, StatusCode::OK, "{default}");
    assert_eq!((default["mode"].as_str(), default["source"].as_str()), (Some("strict_control"), Some("deployment")));

    let (status, repo_set) = put_json_as(&app, Some(&admin), &path, serde_json::json!({"mode": "standard_engineering_autonomy"})).await;
    assert_eq!(status, StatusCode::OK, "{repo_set}");
    assert_eq!((repo_set["mode"].as_str(), repo_set["source"].as_str()), (Some("standard_engineering_autonomy"), Some("repository")));

    let task_tagged = metadata::agent_autonomy_policy::resolve_for(&pool, repo, &["autonomy:strict_control".into()], metadata::AutonomyMode::StandardEngineeringAutonomy, false).await.unwrap();
    assert_eq!((task_tagged.mode.as_str(), task_tagged.source.as_str()), ("strict_control", "task"), "a task tag can only tighten");

    let (status, org_set) = put_json_as(&app, Some(&admin), &format!("/orgs/{}/agent-autonomy-policy", org.as_uuid()), serde_json::json!({"mode": "strict_control", "mandatory": true})).await;
    assert_eq!(status, StatusCode::OK, "{org_set}");
    let (status, ceiling) = get_json_as(&app, Some(&admin), &path).await;
    assert_eq!(status, StatusCode::OK, "{ceiling}");
    assert_eq!((ceiling["mode"].as_str(), ceiling["source"].as_str(), ceiling["mandatory"].as_bool()), (Some("strict_control"), Some("organization"), Some(true)), "{ceiling}");
    assert!(ceiling["source_org_path"].is_string(), "{ceiling}");

    let cannot_lift = metadata::agent_autonomy_policy::resolve_for(&pool, repo, &["autonomy:standard_engineering_autonomy".into()], metadata::AutonomyMode::StandardEngineeringAutonomy, false).await.unwrap();
    assert_eq!((cannot_lift.mode.as_str(), cannot_lift.source.as_str()), ("strict_control", "organization"), "a task tag cannot lift a mandatory ceiling");

    let agent_token = auth::pat::create_agent(&pool, "autonomy-admin", "autonomy agent", None).await.unwrap();
    let agent = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", agent_token.token)));
    let (status, refused) = put_json_as(&app, Some(&agent), &path, serde_json::json!({"mode": "standard_engineering_autonomy"})).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "an agent cannot change its own autonomy mode: {refused}");
}
