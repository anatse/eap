//! CAG Stage A, task 2.1 (REQ-CAG-001, design D1): the Merge Gate's required-scenario
//! blockers read the candidate delta from the git tree at the MR's pinned source head
//! SHA, not from the `spec_change_delta` projection. This is the test that proves the
//! original SDEL bootstrap-deadlock is gone: a change whose DB projection does not
//! exist yet is still gated on what its candidate tree actually carries.

use super::*;

/// Real git + real database, driven through the real gate function — not a copy of
/// either (§4b). The DB projection is deliberately empty for the candidate's own
/// scenario, and deliberately carries a "Ghost" scenario the candidate tree does not.
#[tokio::test]
async fn required_scenario_blockers_read_the_candidate_tree_at_the_pinned_head() {
    let repo_root = tempfile::tempdir().unwrap();
    let state = test_state_real_db(repo_root.path()).await;
    let pool = state.db_pool.clone();
    let org_id = common::OrgId::generate();
    state.organizations.create_organization(
        org_id,
        None,
        "CAG Gate",
        common::OrgSlug::new(format!("cag_gate_{}", Uuid::new_v4().simple())).unwrap(),
    ).await.unwrap();
    let repo_id = create_repo_in_org(&state, org_id, &format!("cag-gate-{}", Uuid::new_v4().simple())).await;
    seed_bare_repo(&state.storage.repo_dir(repo_id)).await;
    let main = crate::merge_requests::resolve_branch_tip(state.git_backend.as_ref(), repo_id, "main").await.unwrap();

    let slug = format!("cand-gate-{}", Uuid::new_v4().simple());
    let delta = format!(
        "## ADDED Requirements\n\n### Requirement: Candidate gate\n<!-- id: REQ-CAG-GATE-001 -->\nThe platform MUST evaluate required scenarios from the candidate tree.\n\n#### Scenario: Candidate only\n<!-- acceptance: required -->\n- **WHEN** the candidate tree carries a required scenario\n- **THEN** the gate demands its evidence\n"
    );
    let tree = state.git_backend.write_tree_with_files(
        repo_id,
        main.clone(),
        &[git::FileOp::Write {
            path: format!("openspec/changes/{slug}/specs/trace-cap/spec.md"),
            mode: git::FileMode::Regular,
            content: delta.into_bytes(),
        }],
    ).await.unwrap();
    let head = state.git_backend.create_commit(
        repo_id,
        tree,
        std::slice::from_ref(&main),
        git::Signature { name: "C".to_owned(), email: "c@example.invalid".to_owned() },
        "candidate",
    ).await.unwrap();
    let head = common::Oid::new(head.to_string()).unwrap();
    state.git_backend.update_ref(repo_id, "refs/heads/agent/cand", common::Oid::new("0".repeat(40)).unwrap(), head.clone()).await.unwrap();
    let mr_id = Uuid::new_v4();
    state.merge_requests.create(mr_id, repo_id, "main", repo_id, "agent/cand", "CAG candidate", "", "cag-agent", false, None).await.unwrap();

    // The SDEL bootstrap case: provenance ties the MR to an adopted repository change
    // whose delta projection is empty — the change was never imported to the default
    // branch, so `spec_change_delta` has no row for the candidate's scenario.
    let system_id = common::OrgId::new(Uuid::new_v4());
    sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')")
        .bind(system_id.as_uuid())
        .bind(format!("cag-system-{}", system_id.as_uuid()))
        .bind(format!("cag_sys_{}", &system_id.as_uuid().simple().to_string()[..16]))
        .execute(&pool).await.unwrap();
    let spec_change_id = Uuid::new_v4();
    let repository_change_id = Uuid::new_v4();
    sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)")
        .bind(repo_id.as_uuid()).bind(system_id.as_uuid()).bind(head.to_string())
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, $4, $5)")
        .bind(spec_change_id).bind(system_id.as_uuid()).bind(repo_id.as_uuid()).bind(&slug).bind(head.to_string())
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'IN_PROGRESS')")
        .bind(repository_change_id).bind(spec_change_id).bind(repo_id.as_uuid())
        .execute(&pool).await.unwrap();
    let agent_task_id = Uuid::new_v4();
    sqlx::query("INSERT INTO agent_task (id, repo_id, title, author_subject, status, repository_change_id) VALUES ($1, $2, 'CAG gate fixture', 'cag-agent', 'in_progress', $3)")
        .bind(agent_task_id).bind(repo_id.as_uuid()).bind(repository_change_id)        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, repository_change_id, agent_task_id, merge_request_id) VALUES ($1, 'cag-agent', 'agent', 'open_merge_request', $2, $3, $4, $5)")
        .bind(repo_id.as_uuid()).bind(mr_id.to_string()).bind(repository_change_id).bind(agent_task_id).bind(mr_id)
        .execute(&pool).await.unwrap();

    // The trap the gate must not fall into: a stale DB-only delta claiming a required
    // "Ghost" scenario the candidate tree does not carry.
    sqlx::query("INSERT INTO spec_change_delta (id, spec_change_id, capability_key, requirement_key, operation, name, text, position) VALUES ($1, $2, 'trace-cap', 'REQ-CAG-GATE-001', 'ADDED', 'Candidate gate', $3, 0)")
        .bind(Uuid::new_v4()).bind(spec_change_id)
        .bind("#### Scenario: Ghost\n<!-- acceptance: required -->\n- **WHEN** g\n- **THEN** h")
        .execute(&pool).await.unwrap();

    let blockers = |sha: common::Oid, target_branch: &'static str| {
        let state = state.clone();
        async move {
            crate::spec_traceability::required_scenario_blockers(
                &state.db_pool,
                state.git_backend.as_ref(),
                state.check_runs.as_ref(),
                mr_id,
                repo_id,
                &sha,
                target_branch,
            ).await.unwrap()
        }
    };
    let pinned = blockers(head.clone(), "main").await;
    let candidate_only = pinned.iter().find(|b| b.contains("Candidate only")).expect("the candidate tree's required scenario must gate even without a DB projection");
    assert!(candidate_only.contains("REQ-CAG-GATE-001"), "{candidate_only}");
    assert!(!pinned.iter().any(|b| b.contains("Ghost")), "a DB-only delta the candidate tree does not carry must not gate: {pinned:?}");

    // Pinning (D1): the evaluation reads exact SHAs. Moving the branch does not
    // retroactively change the pinned result; a new head is a new evaluation.
    let tree = state.git_backend.write_tree_with_files(
        repo_id,
        head.clone(),
        &[git::FileOp::Delete { path: format!("openspec/changes/{slug}/specs/trace-cap/spec.md") }],
    ).await.unwrap();
    let next = state.git_backend.create_commit(
        repo_id,
        tree,
        std::slice::from_ref(&head),
        git::Signature { name: "C".to_owned(), email: "c@example.invalid".to_owned() },
        "candidate scenario removed",
    ).await.unwrap();
    let next = common::Oid::new(next.to_string()).unwrap();
    state.git_backend.update_ref(repo_id, "refs/heads/agent/cand", head.clone(), next.clone()).await.unwrap();

    let after_move = blockers(head.clone(), "main").await;
    assert_eq!(pinned, after_move, "the pinned result must not change because the branch moved");
    let reevaluated = blockers(next.clone(), "main").await;
    assert!(!reevaluated.iter().any(|b| b.contains("Candidate only")), "a new head is a new evaluation: the scenario is gone from the new candidate tree: {reevaluated:?}");

    // Fail-closed: a target branch that cannot be pinned is an explicit blocker,
    // never a silent pass.
    let unpinnable = blockers(head.clone(), "no-such-branch").await;
    assert!(!unpinnable.is_empty(), "{unpinnable:?}");
    assert!(unpinnable.iter().any(|b| b.contains("fail-closed") || b.contains("baseline")), "{unpinnable:?}");
}
