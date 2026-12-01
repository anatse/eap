//! `managed-mr-ai-review` task 2.2: the repo-level AI review rule over REST. Read is enough to see
//! the setting; only an admin changes it; the disabled default is an answer, not a missing row.

use super::*;

#[tokio::test]
async fn the_rule_is_readable_saved_by_an_admin_and_refused_to_a_developer() {
    let repo_root = tempfile::tempdir().unwrap();
    let state = test_state_real_db(repo_root.path()).await;
    let pool = state.db_pool.clone();
    let org_id = common::OrgId::generate();
    state.organizations.create_organization(org_id, None, "Rule Org", common::OrgSlug::new(format!("rule_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
    let repo_id = create_repo_in_org(&state, org_id, &format!("rule-{}", Uuid::new_v4().simple())).await;
    bind_and_invalidate(&state, org_id, "developer", metadata::Role::Developer, metadata::Effect::Allow).await;
    bind_and_invalidate(&state, org_id, "owner", metadata::Role::Owner, metadata::Effect::Allow).await;
    let developer = authenticated_as(&pool, "developer").await;
    let owner = authenticated_as(&pool, "owner").await;
    let app = build_app(state.clone());

    let (status, rule) = get_json_as(&app, Some(&developer), &format!("/repos/{}/ai-review-rule", repo_id.as_uuid())).await;
    assert_eq!(status, StatusCode::OK, "{rule}");
    assert_eq!(rule["enabled"], false, "a repository without a rule is disabled by default: {rule}");
    assert_eq!(rule["follow_up_tasks"], false);

    let body = serde_json::json!({
        "enabled": true,
        "sequence_mode": "parallel",
        "synthesizer_model": "synth",
        "token_budget": 10000,
        "follow_up_tasks": true,
        "reviewers": [{ "model": "opus", "focus": "correctness", "skills": ["review"] }],
    });
    let (status, refused) = put_json_as(&app, Some(&developer), &format!("/repos/{}/ai-review-rule", repo_id.as_uuid()), body.clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "a developer cannot change the rule: {refused}");

    let (status, saved) = put_json_as(&app, Some(&owner), &format!("/repos/{}/ai-review-rule", repo_id.as_uuid()), body).await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["enabled"], true);
    assert_eq!(saved["sequence_mode"], "parallel");
    assert_eq!(saved["reviewers"][0]["model"], "opus");

    let (status, reread) = get_json_as(&app, Some(&developer), &format!("/repos/{}/ai-review-rule", repo_id.as_uuid())).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(reread["token_budget"], 10000);
    assert_eq!(reread["follow_up_tasks"], true, "the follow-up opt-in round-trips");

    let too_many = serde_json::json!({
        "enabled": true, "sequence_mode": "sequential", "synthesizer_model": "s", "token_budget": 1,
        "reviewers": (0..6).map(|i| serde_json::json!({ "model": format!("m{i}"), "focus": "", "skills": [] })).collect::<Vec<_>>(),
    });
    let (status, body) = put_json_as(&app, Some(&owner), &format!("/repos/{}/ai-review-rule", repo_id.as_uuid()), too_many).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "more than five reviewers is refused: {body}");
    assert!(body.to_string().contains("at most 5"), "{body}");
}
