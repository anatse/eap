//! EE-1 task 1.3 merge blocker (2026-12-16, MR af94a7e9): the ref mirror left
//! the generation a snapshot is pinned to stale and BROKEN while the branch
//! itself only ever fast-forwarded. The merge-time continuity check must judge
//! the pinned generation's own lineage, not the current-generation pointer.

use super::*;

#[tokio::test]
async fn a_fast_forwarded_target_with_a_stale_pinned_generation_is_not_a_continuity_break() {
    let repo_root = tempfile::tempdir().unwrap();
    let state = authz_test_state(repo_root.path(), "http://127.0.0.1:1".into()).await;
    let pool = state.db_pool.clone();
    let system_id = common::OrgId::generate();
    state.organizations.create_organization(
        system_id,
        None,
        "Continuity fix test system",
        common::OrgSlug::new(format!("cont_fix_{}", Uuid::new_v4().simple())).unwrap(),
    ).await.unwrap();
    state.organizations.update_project_fields(system_id, metadata::OrgKind::System, None).await.unwrap();
    let repo_id = create_repo_in_org(&state, system_id, &format!("cont-{}", Uuid::new_v4().simple())).await;

    let signature = git::Signature { name: "test-owner".into(), email: "owner@example.invalid".into() };
    let base = state.git_backend.create_commit(
        repo_id, common::Oid::new(git::EMPTY_TREE_OID).unwrap(), &[], signature.clone(), "accepted baseline",
    ).await.unwrap();
    let observed = state.git_backend.create_commit(
        repo_id, common::Oid::new(git::EMPTY_TREE_OID).unwrap(), std::slice::from_ref(&base), signature.clone(), "generation observed master here",
    ).await.unwrap();
    let tip = state.git_backend.create_commit(
        repo_id, common::Oid::new(git::EMPTY_TREE_OID).unwrap(), std::slice::from_ref(&observed), signature.clone(), "ordinary merge advanced master",
    ).await.unwrap();
    state.git_backend.update_ref(repo_id, "refs/heads/master", common::Oid::new("0".repeat(40)).unwrap(), tip.clone()).await.unwrap();
    state.git_backend.set_head(repo_id, "master").await.unwrap();

    sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)")
        .bind(repo_id.as_uuid()).bind(system_id.as_uuid()).bind(base.to_string()).execute(&pool).await.unwrap();
    state.spec.replace_changes(repo_id, system_id.as_uuid(), &[
        spec::ParsedChangeInput {
            slug: "continuity-fix".into(), title: Some("EE-1".into()), proposal: Some("P".into()),
            created_from_sha: base.to_string(), archived_at: None, change_class: None,
            repository_ids: vec![repo_id.as_uuid()], deltas: vec![], tasks: vec![],
        },
    ]).await.unwrap();
    let change_id: Uuid = sqlx::query_scalar("SELECT id FROM spec_change WHERE system_id = $1 AND slug = 'continuity-fix'")
        .bind(system_id.as_uuid()).fetch_one(&pool).await.unwrap();
    sqlx::query("INSERT INTO system_line (system_id, line_key) VALUES ($1, 'legacy'), ($1, 'main') ON CONFLICT DO NOTHING")
        .bind(system_id.as_uuid()).execute(&pool).await.unwrap();
    let legacy_line: Uuid = sqlx::query_scalar("SELECT id FROM system_line WHERE system_id = $1 AND line_key = 'legacy'")
        .bind(system_id.as_uuid()).fetch_one(&pool).await.unwrap();
    let main_line: Uuid = sqlx::query_scalar("SELECT id FROM system_line WHERE system_id = $1 AND line_key = 'main'")
        .bind(system_id.as_uuid()).fetch_one(&pool).await.unwrap();
    sqlx::query("UPDATE spec_change SET line_id = $2, historical_target_state = 'CONFIRMED', active_target_line_id = $3 WHERE id = $1")
        .bind(change_id).bind(legacy_line).bind(main_line).execute(&pool).await.unwrap();
    let repository_change_id: Uuid = sqlx::query_scalar("SELECT id FROM repository_change WHERE spec_change_id = $1 AND repo_id = $2")
        .bind(change_id).bind(repo_id.as_uuid()).fetch_one(&pool).await.unwrap();

    // The mirror-defect shape: the snapshot is pinned to a generation the
    // mirror left stale (observed an older master) and marked BROKEN, while a
    // newer current generation exists — and the branch only ever
    // fast-forwarded (verified by the merge_base assertions below).
    let pinned_generation = Uuid::new_v4();
    sqlx::query("INSERT INTO system_line_binding_generation (id, line_id, repo_id, ref_name, observed_sha, is_current, continuity) VALUES ($1, $2, $3, 'refs/heads/master', $4, false, 'BROKEN')")
        .bind(pinned_generation).bind(main_line).bind(repo_id.as_uuid()).bind(observed.to_string()).execute(&pool).await.unwrap();
    let current_generation = Uuid::new_v4();
    sqlx::query("INSERT INTO system_line_binding_generation (id, line_id, repo_id, ref_name, observed_sha, is_current, continuity) VALUES ($1, $2, $3, 'refs/heads/master', $4, true, 'CONTINUOUS')")
        .bind(current_generation).bind(main_line).bind(repo_id.as_uuid()).bind(tip.to_string()).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO spec_change_snapshot (spec_change_id, repo_id, base_sha, taken_at, target_ref, binding_generation_id) VALUES ($1, $2, $3, now(), 'refs/heads/master', $4)")
        .bind(change_id).bind(repo_id.as_uuid()).bind(base.to_string()).bind(pinned_generation).execute(&pool).await.unwrap();

    let mr_id = Uuid::new_v4();
    let agent_task_id = Uuid::new_v4();
    sqlx::query("INSERT INTO agent_task (id, repo_id, title, author_subject, status, repository_change_id) VALUES ($1, $2, 'continuity fixture', 'cont-agent', 'in_progress', $3)")
        .bind(agent_task_id).bind(repo_id.as_uuid()).bind(repository_change_id).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO merge_request (id, target_repo_id, target_branch, source_repo_id, source_branch, title, description, author_subject, status, is_draft, created_at, updated_at) VALUES ($1, $2, 'master', $2, 'ee1-slice', 'Task 1.3', '', 'cont-agent', 'open', false, now(), now())")
        .bind(mr_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();

    sqlx::query("INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, repository_change_id, agent_task_id, merge_request_id) VALUES ($1, 'cont-agent', 'agent', 'open_merge_request', $2, $3, $4, $5)")
        .bind(repo_id.as_uuid()).bind(mr_id.to_string()).bind(repository_change_id).bind(agent_task_id).bind(mr_id)
        .execute(&pool).await.unwrap();

    let mr = metadata::MergeRequest {
        id: mr_id,
        target_repo_id: repo_id,
        target_branch: "master".into(),
        source_repo_id: repo_id,
        source_branch: "ee1-slice".into(),
        title: "Task 1.3".into(),
        description: String::new(),
        tags: Vec::new(),
        change_intent: None,
        author_subject: "cont-agent".into(),
        status: metadata::MergeRequestStatus::Open,
        is_draft: false,
        merge_commit_oid: None,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        merged_at: None,
        closed_at: None,
        stacked_on_mr_id: None,
    };

    // The ancestry the mirror failed to track: both the pinned generation's
    // observed SHA and the immutable base are merge-bases with the tip.
    assert_eq!(
        state.git_backend.merge_base(repo_id, observed.clone(), tip.clone(), None).await.unwrap(),
        observed,
        "the pinned generation's observed master must be a direct ancestor of the tip",
    );
    assert_eq!(
        state.git_backend.merge_base(repo_id, base.clone(), tip.clone(), None).await.unwrap(),
        base,
        "the immutable snapshot base must be a direct ancestor of the tip",
    );

    crate::merge_requests::ensure_spec_change_merge_target(&state, repo_id, &mr).await.expect(
        "a target that only ever fast-forwarded past a stale pinned generation must not be a continuity break",
    );

    let explicit_line: Uuid = sqlx::query_scalar("INSERT INTO system_line (system_id, line_key) VALUES ($1, 'refs/heads/master') RETURNING id")
        .bind(system_id.as_uuid()).fetch_one(&pool).await.unwrap();
    let explicit_generation = Uuid::new_v4();
    sqlx::query("INSERT INTO system_line_binding_generation (id, line_id, repo_id, ref_name, observed_sha, is_current, continuity) VALUES ($1, $2, $3, 'refs/heads/master', $4, true, 'CONTINUOUS')")
        .bind(explicit_generation).bind(explicit_line).bind(repo_id.as_uuid()).bind(tip.to_string()).execute(&pool).await.unwrap();
    sqlx::query("UPDATE spec_change_snapshot SET binding_generation_id = $2 WHERE spec_change_id = $1")
        .bind(change_id).bind(explicit_generation).execute(&pool).await.unwrap();

    let error = crate::merge_requests::ensure_spec_change_merge_target(&state, repo_id, &mr).await.unwrap_err();
    assert!(error.to_string().contains("release merge requires line-aware execution"), "{error}");

    state.spec.confirm_future_target(system_id.as_uuid(), "continuity-fix", "main", "test-owner", "Continue on the primary line", &[
        spec::FutureTargetDecisionInput { repo_id, target_ref: "refs/heads/master".into(), observed_sha: tip.to_string() },
    ]).await.unwrap();
    crate::merge_requests::ensure_spec_change_merge_target(&state, repo_id, &mr).await.expect(
        "an explicit owner decision for the same default ref must permit the historical MR",
    );
}

/// The real break stays a break: a non-fast-forward target rewrite is refused
/// even with the same stale-pinned-generation shape.
#[tokio::test]
async fn a_non_fast_forward_target_with_a_stale_pinned_generation_is_still_refused() {
    let repo_root = tempfile::tempdir().unwrap();
    let state = authz_test_state(repo_root.path(), "http://127.0.0.1:1".into()).await;
    let pool = state.db_pool.clone();
    let system_id = common::OrgId::generate();
    state.organizations.create_organization(
        system_id,
        None,
        "Continuity fix test system",
        common::OrgSlug::new(format!("cont_fix_{}", Uuid::new_v4().simple())).unwrap(),
    ).await.unwrap();
    state.organizations.update_project_fields(system_id, metadata::OrgKind::System, None).await.unwrap();
    let repo_id = create_repo_in_org(&state, system_id, &format!("cont-{}", Uuid::new_v4().simple())).await;

    let signature = git::Signature { name: "test-owner".into(), email: "owner@example.invalid".into() };
    let base = state.git_backend.create_commit(
        repo_id, common::Oid::new(git::EMPTY_TREE_OID).unwrap(), &[], signature.clone(), "accepted baseline",
    ).await.unwrap();
    let observed = state.git_backend.create_commit(
        repo_id, common::Oid::new(git::EMPTY_TREE_OID).unwrap(), std::slice::from_ref(&base), signature.clone(), "generation observed master here",
    ).await.unwrap();
    // A diverged rewrite of master: not a descendant of `observed`.
    let rewritten = state.git_backend.create_commit(
        repo_id, common::Oid::new(git::EMPTY_TREE_OID).unwrap(), std::slice::from_ref(&base), signature.clone(), "force-pushed rewrite",
    ).await.unwrap();
    state.git_backend.update_ref(repo_id, "refs/heads/master", common::Oid::new("0".repeat(40)).unwrap(), rewritten.clone()).await.unwrap();
    state.git_backend.set_head(repo_id, "master").await.unwrap();

    sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)")
        .bind(repo_id.as_uuid()).bind(system_id.as_uuid()).bind(base.to_string()).execute(&pool).await.unwrap();
    state.spec.replace_changes(repo_id, system_id.as_uuid(), &[
        spec::ParsedChangeInput {
            slug: "continuity-fix".into(), title: Some("EE-1".into()), proposal: Some("P".into()),
            created_from_sha: base.to_string(), archived_at: None, change_class: None,
            repository_ids: vec![repo_id.as_uuid()], deltas: vec![], tasks: vec![],
        },
    ]).await.unwrap();
    let change_id: Uuid = sqlx::query_scalar("SELECT id FROM spec_change WHERE system_id = $1 AND slug = 'continuity-fix'")
        .bind(system_id.as_uuid()).fetch_one(&pool).await.unwrap();
    sqlx::query("INSERT INTO system_line (system_id, line_key) VALUES ($1, 'legacy'), ($1, 'main') ON CONFLICT DO NOTHING")
        .bind(system_id.as_uuid()).execute(&pool).await.unwrap();
    let legacy_line: Uuid = sqlx::query_scalar("SELECT id FROM system_line WHERE system_id = $1 AND line_key = 'legacy'")
        .bind(system_id.as_uuid()).fetch_one(&pool).await.unwrap();
    let main_line: Uuid = sqlx::query_scalar("SELECT id FROM system_line WHERE system_id = $1 AND line_key = 'main'")
        .bind(system_id.as_uuid()).fetch_one(&pool).await.unwrap();
    sqlx::query("UPDATE spec_change SET line_id = $2, historical_target_state = 'CONFIRMED', active_target_line_id = $3 WHERE id = $1")
        .bind(change_id).bind(legacy_line).bind(main_line).execute(&pool).await.unwrap();
    let repository_change_id: Uuid = sqlx::query_scalar("SELECT id FROM repository_change WHERE spec_change_id = $1 AND repo_id = $2")
        .bind(change_id).bind(repo_id.as_uuid()).fetch_one(&pool).await.unwrap();
    let pinned_generation = Uuid::new_v4();
    sqlx::query("INSERT INTO system_line_binding_generation (id, line_id, repo_id, ref_name, observed_sha, is_current, continuity) VALUES ($1, $2, $3, 'refs/heads/master', $4, false, 'BROKEN')")
        .bind(pinned_generation).bind(main_line).bind(repo_id.as_uuid()).bind(observed.to_string()).execute(&pool).await.unwrap();
    let current_generation = Uuid::new_v4();
    sqlx::query("INSERT INTO system_line_binding_generation (id, line_id, repo_id, ref_name, observed_sha, is_current, continuity) VALUES ($1, $2, $3, 'refs/heads/master', $4, true, 'CONTINUOUS')")
        .bind(current_generation).bind(main_line).bind(repo_id.as_uuid()).bind(rewritten.to_string()).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO spec_change_snapshot (spec_change_id, repo_id, base_sha, taken_at, target_ref, binding_generation_id) VALUES ($1, $2, $3, now(), 'refs/heads/master', $4)")
        .bind(change_id).bind(repo_id.as_uuid()).bind(base.to_string()).bind(pinned_generation).execute(&pool).await.unwrap();

    let mr_id = Uuid::new_v4();
    let agent_task_id = Uuid::new_v4();
    sqlx::query("INSERT INTO agent_task (id, repo_id, title, author_subject, status, repository_change_id) VALUES ($1, $2, 'continuity fixture', 'cont-agent', 'in_progress', $3)")
        .bind(agent_task_id).bind(repo_id.as_uuid()).bind(repository_change_id).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO merge_request (id, target_repo_id, target_branch, source_repo_id, source_branch, title, description, author_subject, status, is_draft, created_at, updated_at) VALUES ($1, $2, 'master', $2, 'ee1-slice', 'Task 1.3', '', 'cont-agent', 'open', false, now(), now())")
        .bind(mr_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();

    sqlx::query("INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, repository_change_id, agent_task_id, merge_request_id) VALUES ($1, 'cont-agent', 'agent', 'open_merge_request', $2, $3, $4, $5)")
        .bind(repo_id.as_uuid()).bind(mr_id.to_string()).bind(repository_change_id).bind(agent_task_id).bind(mr_id)
        .execute(&pool).await.unwrap();

    let mr = metadata::MergeRequest {
        id: mr_id,
        target_repo_id: repo_id,
        target_branch: "master".into(),
        source_repo_id: repo_id,
        source_branch: "ee1-slice".into(),
        title: "Task 1.3".into(),
        description: String::new(),
        tags: Vec::new(),
        change_intent: None,
        author_subject: "cont-agent".into(),
        status: metadata::MergeRequestStatus::Open,
        is_draft: false,
        merge_commit_oid: None,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        merged_at: None,
        closed_at: None,
        stacked_on_mr_id: None,
    };

    let error = crate::merge_requests::ensure_spec_change_merge_target(&state, repo_id, &mr).await.unwrap_err();
    assert!(error.to_string().contains("broken or changed binding continuity"), "{error}");
}
