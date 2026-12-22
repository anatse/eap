//! CAG Stage A, task 2.1 (REQ-CAG-001, design D1): the Merge Gate's required-scenario
//! blockers read the candidate delta from the git tree at the MR's pinned source head
//! SHA, not from the `spec_change_delta` projection. This is the test that proves the
//! original SDEL bootstrap-deadlock is gone: a change whose DB projection does not
//! exist yet is still gated on what its candidate tree actually carries.

use super::*;
use sha2::{Digest, Sha256};

/// Real git + real database, driven through the real gate function — not a copy of
/// either (§4b). The DB projection is deliberately empty for the candidate's own
/// scenario, and deliberately carries a "Ghost" scenario the candidate tree does not.
#[tokio::test]
async fn required_scenario_blockers_read_the_candidate_tree_at_the_pinned_head() {
    let repo_root = tempfile::tempdir().unwrap();
    let state = test_state_real_db(repo_root.path()).await;
    let pool = state.db_pool.clone();
    let org_id = common::OrgId::generate();
    state
        .organizations
        .create_organization(
            org_id,
            None,
            "CAG Gate",
            common::OrgSlug::new(format!("cag_gate_{}", Uuid::new_v4().simple())).unwrap(),
        )
        .await
        .unwrap();
    let repo_id = create_repo_in_org(
        &state,
        org_id,
        &format!("cag-gate-{}", Uuid::new_v4().simple()),
    )
    .await;
    seed_bare_repo(&state.storage.repo_dir(repo_id)).await;
    let main =
        crate::merge_requests::resolve_branch_tip(state.git_backend.as_ref(), repo_id, "main")
            .await
            .unwrap();

    let slug = format!("cand-gate-{}", Uuid::new_v4().simple());
    let delta = "## ADDED Requirements\n\n### Requirement: Candidate gate\n<!-- id: REQ-CAG-GATE-001 -->\nThe platform MUST evaluate required scenarios from the candidate tree.\n\n#### Scenario: Candidate only\n<!-- acceptance: required -->\n- **WHEN** the candidate tree carries a required scenario\n- **THEN** the gate demands its evidence\n".to_string();
    let tree = state
        .git_backend
        .write_tree_with_files(
            repo_id,
            main.clone(),
            &[git::FileOp::Write {
                path: format!("openspec/changes/{slug}/specs/trace-cap/spec.md"),
                mode: git::FileMode::Regular,
                content: delta.as_bytes().to_vec(),
            }],
        )
        .await
        .unwrap();
    let head = state
        .git_backend
        .create_commit(
            repo_id,
            tree,
            std::slice::from_ref(&main),
            git::Signature {
                name: "C".to_owned(),
                email: "c@example.invalid".to_owned(),
            },
            "candidate",
        )
        .await
        .unwrap();
    let head = common::Oid::new(head.to_string()).unwrap();
    state
        .git_backend
        .update_ref(
            repo_id,
            "refs/heads/agent/cand",
            common::Oid::new("0".repeat(40)).unwrap(),
            head.clone(),
        )
        .await
        .unwrap();
    let mr_id = Uuid::new_v4();
    state
        .merge_requests
        .create(
            mr_id,
            repo_id,
            "main",
            repo_id,
            "agent/cand",
            "CAG candidate",
            "",
            "cag-agent",
            false,
            None,
        )
        .await
        .unwrap();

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
            )
            .await
            .unwrap()
        }
    };
    let pinned = blockers(head.clone(), "main").await;
    let candidate_only = pinned
        .iter()
        .find(|b| b.contains("Candidate only"))
        .expect("the candidate tree's required scenario must gate even without a DB projection");
    assert!(
        candidate_only.contains("REQ-CAG-GATE-001"),
        "{candidate_only}"
    );
    assert!(
        !pinned.iter().any(|b| b.contains("Ghost")),
        "a DB-only delta the candidate tree does not carry must not gate: {pinned:?}"
    );

    // Pinning (D1): the evaluation reads exact SHAs. Moving the branch does not
    // retroactively change the pinned result; a new head is a new evaluation.
    let tree = state
        .git_backend
        .write_tree_with_files(
            repo_id,
            head.clone(),
            &[git::FileOp::Delete {
                path: format!("openspec/changes/{slug}/specs/trace-cap/spec.md"),
            }],
        )
        .await
        .unwrap();
    let next = state
        .git_backend
        .create_commit(
            repo_id,
            tree,
            std::slice::from_ref(&head),
            git::Signature {
                name: "C".to_owned(),
                email: "c@example.invalid".to_owned(),
            },
            "candidate scenario removed",
        )
        .await
        .unwrap();
    let next = common::Oid::new(next.to_string()).unwrap();
    state
        .git_backend
        .update_ref(repo_id, "refs/heads/agent/cand", head.clone(), next.clone())
        .await
        .unwrap();

    let after_move = blockers(head.clone(), "main").await;
    assert_eq!(
        pinned, after_move,
        "the pinned result must not change because the branch moved"
    );
    let reevaluated = blockers(next.clone(), "main").await;
    assert!(
        !reevaluated.iter().any(|b| b.contains("Candidate only")),
        "a new head is a new evaluation: the scenario is gone from the new candidate tree: {reevaluated:?}"
    );

    // Fail-closed: a target branch that cannot be pinned is an explicit blocker,
    // never a silent pass.
    let unpinnable = blockers(head.clone(), "no-such-branch").await;
    assert!(!unpinnable.is_empty(), "{unpinnable:?}");
    assert!(
        unpinnable
            .iter()
            .any(|b| b.contains("fail-closed") || b.contains("baseline")),
        "{unpinnable:?}"
    );
}

/// CAG task 2.2, amendment half (REQ-CAG-002): an amendment of an accepted change is
/// compared against its own accepted snapshot, so dropping an accepted required scenario
/// from the candidate blocks even before authorization exists.
#[tokio::test]
async fn an_amendment_is_compared_against_its_accepted_snapshot() {
    let repo_root = tempfile::tempdir().unwrap();
    let state = test_state_real_db(repo_root.path()).await;
    let pool = state.db_pool.clone();
    let org_id = common::OrgId::generate();
    state
        .organizations
        .create_organization(
            org_id,
            None,
            "CAG Amendment",
            common::OrgSlug::new(format!("cag_amend_{}", Uuid::new_v4().simple())).unwrap(),
        )
        .await
        .unwrap();
    let repo_id = create_repo_in_org(
        &state,
        org_id,
        &format!("cag-amend-{}", Uuid::new_v4().simple()),
    )
    .await;
    seed_bare_repo(&state.storage.repo_dir(repo_id)).await;
    let main =
        crate::merge_requests::resolve_branch_tip(state.git_backend.as_ref(), repo_id, "main")
            .await
            .unwrap();

    let slug = format!("amend-gate-{}", Uuid::new_v4().simple());
    // Commit A: the accepted snapshot carried two required scenarios.
    let accepted = "## ADDED Requirements\n\n### Requirement: Amendment gate\n<!-- id: REQ-CAG-AMEND-001 -->\nThe platform MUST hold accepted obligations across amendments.\n\n#### Scenario: Accepted obligation\n<!-- acceptance: required -->\n- **WHEN** an accepted required scenario is dropped\n- **THEN** the gate holds it\n\n#### Scenario: Still carried\n<!-- acceptance: required -->\n- **WHEN** the amendment keeps a scenario\n- **THEN** only its evidence is demanded\n".to_string();
    let tree = state
        .git_backend
        .write_tree_with_files(
            repo_id,
            main.clone(),
            &[git::FileOp::Write {
                path: format!("openspec/changes/{slug}/specs/trace-cap/spec.md"),
                mode: git::FileMode::Regular,
                content: accepted.as_bytes().to_vec(),
            }],
        )
        .await
        .unwrap();
    let accepted_sha = state
        .git_backend
        .create_commit(
            repo_id,
            tree,
            std::slice::from_ref(&main),
            git::Signature {
                name: "C".to_owned(),
                email: "c@example.invalid".to_owned(),
            },
            "accepted snapshot",
        )
        .await
        .unwrap();
    let accepted_sha = common::Oid::new(accepted_sha.to_string()).unwrap();

    // Commit B: the candidate amendment drops "Accepted obligation" but keeps "Still carried".
    let amended = "## ADDED Requirements\n\n### Requirement: Amendment gate\n<!-- id: REQ-CAG-AMEND-001 -->\nThe platform MUST hold accepted obligations across amendments.\n\n#### Scenario: Still carried\n<!-- acceptance: required -->\n- **WHEN** the amendment keeps a scenario\n- **THEN** only its evidence is demanded\n".to_string();
    let tree = state
        .git_backend
        .write_tree_with_files(
            repo_id,
            accepted_sha.clone(),
            &[git::FileOp::Write {
                path: format!("openspec/changes/{slug}/specs/trace-cap/spec.md"),
                mode: git::FileMode::Regular,
                content: amended.as_bytes().to_vec(),
            }],
        )
        .await
        .unwrap();
    let head = state
        .git_backend
        .create_commit(
            repo_id,
            tree,
            std::slice::from_ref(&accepted_sha),
            git::Signature {
                name: "C".to_owned(),
                email: "c@example.invalid".to_owned(),
            },
            "amendment drops an accepted obligation",
        )
        .await
        .unwrap();
    let head = common::Oid::new(head.to_string()).unwrap();
    state
        .git_backend
        .update_ref(
            repo_id,
            "refs/heads/agent/amend",
            common::Oid::new("0".repeat(40)).unwrap(),
            head.clone(),
        )
        .await
        .unwrap();
    let mr_id = Uuid::new_v4();
    state
        .merge_requests
        .create(
            mr_id,
            repo_id,
            "main",
            repo_id,
            "agent/amend",
            "CAG amendment",
            "",
            "cag-agent",
            false,
            None,
        )
        .await
        .unwrap();

    let system_id = common::OrgId::new(Uuid::new_v4());
    sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')")
        .bind(system_id.as_uuid())
        .bind(format!("cag-system-{}", system_id.as_uuid()))
        .bind(format!("cag_sys_{}", &system_id.as_uuid().simple().to_string()[..16]))
        .execute(&pool).await.unwrap();
    let spec_change_id = Uuid::new_v4();
    let repository_change_id = Uuid::new_v4();
    sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)")
        .bind(repo_id.as_uuid()).bind(system_id.as_uuid()).bind(accepted_sha.to_string())
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, $4, $5)")
        .bind(spec_change_id).bind(system_id.as_uuid()).bind(repo_id.as_uuid()).bind(&slug).bind(accepted_sha.to_string())
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'COMPLETED')")
        .bind(repository_change_id).bind(spec_change_id).bind(repo_id.as_uuid())
        .execute(&pool).await.unwrap();
    // The acceptance record: one accepted snapshot of this change in this repository.
    sqlx::query("INSERT INTO spec_change_snapshot (spec_change_id, repo_id, base_sha, taken_at) VALUES ($1, $2, $3, now())")
        .bind(spec_change_id).bind(repo_id.as_uuid()).bind(main.to_string())
        .execute(&pool).await.unwrap();
    let agent_task_id = Uuid::new_v4();
    sqlx::query("INSERT INTO agent_task (id, repo_id, title, author_subject, status, repository_change_id) VALUES ($1, $2, 'CAG gate fixture', 'cag-agent', 'in_progress', $3)")
        .bind(agent_task_id).bind(repo_id.as_uuid()).bind(repository_change_id)
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, repository_change_id, agent_task_id, merge_request_id) VALUES ($1, 'cag-agent', 'agent', 'open_merge_request', $2, $3, $4, $5)")
        .bind(repo_id.as_uuid()).bind(mr_id.to_string()).bind(repository_change_id).bind(agent_task_id).bind(mr_id)
        .execute(&pool).await.unwrap();

    let blockers = |sha: common::Oid| {
        let state = state.clone();
        async move {
            crate::spec_traceability::required_scenario_blockers(
                &state.db_pool,
                state.git_backend.as_ref(),
                state.check_runs.as_ref(),
                mr_id,
                repo_id,
                &sha,
                "main",
            )
            .await
            .unwrap()
        }
    };
    let pinned_blockers = blockers(head.clone()).await;
    let dropped = pinned_blockers.iter().find(|b| b.contains("Accepted obligation")).expect("the amendment dropping an accepted required scenario must be held against its snapshot");
    assert!(dropped.contains("REQ-CAG-AMEND-001"), "{dropped}");
    assert!(
        dropped.contains("removed") || dropped.contains("authorization"),
        "{dropped}"
    );
    // The kept scenario is still gated only for its evidence, not as an obligation violation.
    assert!(
        !pinned_blockers.iter().any(|b| b.contains("Still carried")
            && (b.contains("removed") || b.contains("authorization"))),
        "{pinned_blockers:?}"
    );

    // Fail-closed: an amendment whose accepted snapshot cannot be resolved is an explicit
    // blocker, never an empty baseline.
    sqlx::query("UPDATE spec_change SET created_from_sha = '0123456789abcdef0123456789abcdef01234567' WHERE id = $1")
        .bind(spec_change_id).execute(&pool).await.unwrap();
    let unresolvable = blockers(head).await;
    assert!(
        unresolvable.iter().any(|b| b.contains("fail-closed")),
        "{unresolvable:?}"
    );
}

/// CAG task 3.2 (REQ-CAG-006, design D7): only the substantive human authorization — bound
/// to the pinned head, the canonical scenario id and the operation — lifts a removed
/// obligation. A plain MR approval lifts nothing; an authorization for another head lifts
/// nothing; the lifting authorization is itself traceable.
/// Stage B task 1.2 (REQ-CAG-010, B3): the person-only MCP tool itself — `authorize_required_scenario` —
/// is the only door to a substantive authorization. Proven through the real MCP surface (§4b): an agent
/// credential is refused, the human grant comes back pinned to every coordinate (candidate head, target
/// base, target branch, accepted baseline), the obligation actually lifts for that head, and a new
/// source head invalidates the grant — the gate holds the obligation again.
#[tokio::test]
async fn the_mcp_authorize_tool_is_human_only_and_pins_every_coordinate() {
    let repo_root = tempfile::tempdir().unwrap();
    let state = test_state_real_db(repo_root.path()).await;
    let pool = state.db_pool.clone();
    let org_id = common::OrgId::generate();
    state.organizations.create_organization(
        org_id,
        None,
        "CAG Auth MCP",
        common::OrgSlug::new(format!("cag_auth_mcp_{}", Uuid::new_v4().simple())).unwrap(),
    ).await.unwrap();
    let repo_id = create_repo_in_org(&state, org_id, &format!("cag-auth-mcp-{}", Uuid::new_v4().simple())).await;
    seed_bare_repo(&state.storage.repo_dir(repo_id)).await;
    let main = crate::merge_requests::resolve_branch_tip(state.git_backend.as_ref(), repo_id, "main").await.unwrap();

    let slug = format!("auth-mcp-{}", Uuid::new_v4().simple());
    let accepted = "## ADDED Requirements\n\n### Requirement: Authorization gate\n<!-- id: REQ-CAG-AUTH-002 -->\nThe platform MUST hold accepted obligations until substantively authorized.\n\n#### Scenario: Authorized away\n<!-- acceptance: required -->\n- **WHEN** an authorized removal is recorded\n- **THEN** only then the obligation lifts\n".to_string();
    let tree = state.git_backend.write_tree_with_files(
        repo_id,
        main.clone(),
        &[git::FileOp::Write {
            path: format!("openspec/changes/{slug}/specs/trace-cap/spec.md"),
            mode: git::FileMode::Regular,
            content: accepted.as_bytes().to_vec(),
        }],
    ).await.unwrap();
    let accepted_sha = state.git_backend.create_commit(
        repo_id,
        tree,
        std::slice::from_ref(&main),
        git::Signature { name: "C".to_owned(), email: "c@example.invalid".to_owned() },
        "accepted snapshot",
    ).await.unwrap();
    let accepted_sha = common::Oid::new(accepted_sha.to_string()).unwrap();

    let amended = "## ADDED Requirements\n\n### Requirement: Authorization gate\n<!-- id: REQ-CAG-AUTH-002 -->\nThe platform MUST hold accepted obligations until substantively authorized.\n".to_string();
    let tree = state.git_backend.write_tree_with_files(
        repo_id,
        accepted_sha.clone(),
        &[git::FileOp::Write {
            path: format!("openspec/changes/{slug}/specs/trace-cap/spec.md"),
            mode: git::FileMode::Regular,
            content: amended.as_bytes().to_vec(),
        }],
    ).await.unwrap();
    let head = state.git_backend.create_commit(
        repo_id,
        tree,
        std::slice::from_ref(&accepted_sha),
        git::Signature { name: "C".to_owned(), email: "c@example.invalid".to_owned() },
        "removes an accepted required scenario",
    ).await.unwrap();
    let head = common::Oid::new(head.to_string()).unwrap();
    state.git_backend.update_ref(repo_id, "refs/heads/agent/auth", common::Oid::new("0".repeat(40)).unwrap(), head.clone()).await.unwrap();
    let mr_id = Uuid::new_v4();
    state.merge_requests.create(mr_id, repo_id, "main", repo_id, "agent/auth", "CAG authorization MCP", "", "cag-agent", false, None).await.unwrap();

    let system_id = common::OrgId::new(Uuid::new_v4());
    sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')")
        .bind(system_id.as_uuid())
        .bind(format!("cag-system-{}", system_id.as_uuid()))
        .bind(format!("cag_sys_{}", &system_id.as_uuid().simple().to_string()[..16]))
        .execute(&pool).await.unwrap();
    let spec_change_id = Uuid::new_v4();
    let repository_change_id = Uuid::new_v4();
    sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)")
        .bind(repo_id.as_uuid()).bind(system_id.as_uuid()).bind(accepted_sha.to_string())
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, $4, $5)")
        .bind(spec_change_id).bind(system_id.as_uuid()).bind(repo_id.as_uuid()).bind(&slug).bind(accepted_sha.to_string())
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'COMPLETED')")
        .bind(repository_change_id).bind(spec_change_id).bind(repo_id.as_uuid())
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO spec_change_snapshot (spec_change_id, repo_id, base_sha, taken_at) VALUES ($1, $2, $3, now())")
        .bind(spec_change_id).bind(repo_id.as_uuid()).bind(main.to_string())
        .execute(&pool).await.unwrap();
    let agent_task_id = Uuid::new_v4();
    sqlx::query("INSERT INTO agent_task (id, repo_id, title, author_subject, status, repository_change_id) VALUES ($1, $2, 'CAG gate MCP fixture', 'cag-agent', 'in_progress', $3)")
        .bind(agent_task_id).bind(repo_id.as_uuid()).bind(repository_change_id)
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, repository_change_id, agent_task_id, merge_request_id) VALUES ($1, 'cag-agent', 'agent', 'open_merge_request', $2, $3, $4, $5)")
        .bind(repo_id.as_uuid()).bind(mr_id.to_string()).bind(repository_change_id).bind(agent_task_id).bind(mr_id)
        .execute(&pool).await.unwrap();

    bind_and_invalidate(&state, org_id, "human-owner", metadata::Role::Owner, metadata::Effect::Allow).await;
    let human = format!("Bearer {}", auth::pat::create(&pool, "human-owner", "the person authorizing the removal", None).await.unwrap().token);
    let agent = format!("Bearer {}", auth::pat::create_agent(&pool, "cag-agent", "the agent asking for the lift", None).await.unwrap().token);
    let app = build_app(state.clone());
    let session = mcp_initialize(&app).await;
    let call = |auth: String, tool_args: serde_json::Value| {
        let app = app.clone();
        let session = session.clone();
        async move {
            mcp_call_tool(&app, &session, Some(auth.as_str()), "authorize_required_scenario", tool_args).await
        }
    };
    let tool_args = serde_json::json!({
        "repo_id": repo_id.as_uuid(),
        "mr_id": mr_id,
        "canonical_scenario_id": "PROV-SCEN-REQ-CAG-AUTH-002-authorized-away",
        "operation": "removed",
        "rationale": "obligation deliberately retired for the Stage B live fixture",
    });

    let blockers = |sha: common::Oid| {
        let state = state.clone();
        async move {
            crate::spec_traceability::required_scenario_blockers(
                &state.db_pool,
                state.git_backend.as_ref(),
                state.check_runs.as_ref(),
                mr_id,
                repo_id,
                &sha,
                "main",
            ).await.unwrap()
        }
    };
    let held = |found: &Vec<String>| {
        found.iter().any(|b| b.contains("Authorized away") && b.contains("removed") && b.contains("REQ-CAG-006"))
    };

    // Half one: an agent credential is refused at the door — no grant row appears.
    let refused = call(agent.clone(), tool_args.clone()).await;
    assert!(refused.to_string().contains("only a human credential"), "{refused}");
    let rows: (i64,) = sqlx::query_as("SELECT count(*) FROM required_scenario_authorization WHERE merge_request_id = $1")
        .bind(mr_id).fetch_one(&pool).await.unwrap();
    assert_eq!(rows.0, 0, "a refused call must not leave an authorization row");

    // Half two: the human call succeeds and returns every pinned coordinate.
    let granted = call(human.clone(), tool_args).await;
    let out = &granted["result"]["structuredContent"];
    assert_eq!(out["candidate_sha"].as_str(), Some(head.as_str()), "{granted}");
    assert_eq!(out["target_base_sha"].as_str(), Some(main.as_str()), "{granted}");
    assert_eq!(out["target_branch"].as_str(), Some("main"), "{granted}");
    assert_eq!(out["baseline_sha"].as_str(), Some(accepted_sha.as_str()), "{granted}");
    assert_eq!(out["authorized_by"].as_str(), Some("human-owner"), "{granted}");
    assert!(out["rationale"].as_str().unwrap().contains("Stage B live fixture"), "{granted}");

    // The grant actually lifts the obligation for the pinned head.
    let lifted = blockers(head.clone()).await;
    assert!(!lifted.iter().any(|b| b.contains("Authorized away") && b.contains("removed")), "{lifted:?}");

    // Half three: a new source head invalidates the grant — the gate holds again.
    let tree = state.git_backend.write_tree_with_files(
        repo_id,
        head.clone(),
        &[git::FileOp::Write {
            path: format!("openspec/changes/{slug}/specs/trace-cap/extra.md"),
            mode: git::FileMode::Regular,
            content: b"unrelated edit that moves the head\n".to_vec(),
        }],
    ).await.unwrap();
    let new_head = state.git_backend.create_commit(
        repo_id,
        tree,
        std::slice::from_ref(&head),
        git::Signature { name: "C".to_owned(), email: "c@example.invalid".to_owned() },
        "moves the source head after the authorization",
    ).await.unwrap();
    let new_head = common::Oid::new(new_head.to_string()).unwrap();
    state.git_backend.update_ref(repo_id, "refs/heads/agent/auth", head.clone(), new_head.clone()).await.unwrap();
    let stale = blockers(new_head.clone()).await;
    assert!(held(&stale), "a grant pinned to the old head must not lift the obligation for the new head: {stale:?}");

    // And the tool re-pins honestly: a new human call binds the new head, not the old one.
    let regranted = call(human.clone(), serde_json::json!({
        "repo_id": repo_id.as_uuid(),
        "mr_id": mr_id,
        "canonical_scenario_id": "PROV-SCEN-REQ-CAG-AUTH-002-authorized-away",
        "operation": "removed",
        "rationale": "re-authorized for the moved head",
    })).await;
    assert_eq!(regranted["result"]["structuredContent"]["candidate_sha"].as_str(), Some(new_head.as_str()), "{regranted}");

    // The fixture ids above are part of the provenance rows the gate reads; keep them named.
    let _ = (spec_change_id, repository_change_id);
}

#[tokio::test]
async fn only_the_substantive_authorization_lifts_a_removed_obligation() {
    let repo_root = tempfile::tempdir().unwrap();
    let state = test_state_real_db(repo_root.path()).await;
    let pool = state.db_pool.clone();
    let org_id = common::OrgId::generate();
    state.organizations.create_organization(
        org_id,
        None,
        "CAG Auth",
        common::OrgSlug::new(format!("cag_auth_{}", Uuid::new_v4().simple())).unwrap(),
    ).await.unwrap();
    let repo_id = create_repo_in_org(&state, org_id, &format!("cag-auth-{}", Uuid::new_v4().simple())).await;
    seed_bare_repo(&state.storage.repo_dir(repo_id)).await;
    let main = crate::merge_requests::resolve_branch_tip(state.git_backend.as_ref(), repo_id, "main").await.unwrap();

    let slug = format!("auth-gate-{}", Uuid::new_v4().simple());
    let accepted = "## ADDED Requirements\n\n### Requirement: Authorization gate\n<!-- id: REQ-CAG-AUTH-001 -->\nThe platform MUST hold accepted obligations until substantively authorized.\n\n#### Scenario: Authorized away\n<!-- acceptance: required -->\n- **WHEN** an authorized removal is recorded\n- **THEN** only then the obligation lifts\n".to_string();
    let tree = state.git_backend.write_tree_with_files(
        repo_id,
        main.clone(),
        &[git::FileOp::Write {
            path: format!("openspec/changes/{slug}/specs/trace-cap/spec.md"),
            mode: git::FileMode::Regular,
            content: accepted.as_bytes().to_vec(),
        }],
    ).await.unwrap();
    let accepted_sha = state.git_backend.create_commit(
        repo_id,
        tree,
        std::slice::from_ref(&main),
        git::Signature { name: "C".to_owned(), email: "c@example.invalid".to_owned() },
        "accepted snapshot",
    ).await.unwrap();
    let accepted_sha = common::Oid::new(accepted_sha.to_string()).unwrap();

    // The candidate removes the accepted scenario outright.
    let amended = "## ADDED Requirements\n\n### Requirement: Authorization gate\n<!-- id: REQ-CAG-AUTH-001 -->\nThe platform MUST hold accepted obligations until substantively authorized.\n".to_string();
    let tree = state.git_backend.write_tree_with_files(
        repo_id,
        accepted_sha.clone(),
        &[git::FileOp::Write {
            path: format!("openspec/changes/{slug}/specs/trace-cap/spec.md"),
            mode: git::FileMode::Regular,
            content: amended.as_bytes().to_vec(),
        }],
    ).await.unwrap();
    let head = state.git_backend.create_commit(
        repo_id,
        tree,
        std::slice::from_ref(&accepted_sha),
        git::Signature { name: "C".to_owned(), email: "c@example.invalid".to_owned() },
        "removes an accepted required scenario",
    ).await.unwrap();
    let head = common::Oid::new(head.to_string()).unwrap();
    state.git_backend.update_ref(repo_id, "refs/heads/agent/auth", common::Oid::new("0".repeat(40)).unwrap(), head.clone()).await.unwrap();
    let mr_id = Uuid::new_v4();
    state.merge_requests.create(mr_id, repo_id, "main", repo_id, "agent/auth", "CAG authorization", "", "cag-agent", false, None).await.unwrap();

    let system_id = common::OrgId::new(Uuid::new_v4());
    sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')")
        .bind(system_id.as_uuid())
        .bind(format!("cag-system-{}", system_id.as_uuid()))
        .bind(format!("cag_sys_{}", &system_id.as_uuid().simple().to_string()[..16]))
        .execute(&pool).await.unwrap();
    let spec_change_id = Uuid::new_v4();
    let repository_change_id = Uuid::new_v4();
    sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)")
        .bind(repo_id.as_uuid()).bind(system_id.as_uuid()).bind(accepted_sha.to_string())
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, $4, $5)")
        .bind(spec_change_id).bind(system_id.as_uuid()).bind(repo_id.as_uuid()).bind(&slug).bind(accepted_sha.to_string())
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'COMPLETED')")
        .bind(repository_change_id).bind(spec_change_id).bind(repo_id.as_uuid())
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO spec_change_snapshot (spec_change_id, repo_id, base_sha, taken_at) VALUES ($1, $2, $3, now())")
        .bind(spec_change_id).bind(repo_id.as_uuid()).bind(main.to_string())
        .execute(&pool).await.unwrap();
    let agent_task_id = Uuid::new_v4();
    sqlx::query("INSERT INTO agent_task (id, repo_id, title, author_subject, status, repository_change_id) VALUES ($1, $2, 'CAG gate fixture', 'cag-agent', 'in_progress', $3)")
        .bind(agent_task_id).bind(repo_id.as_uuid()).bind(repository_change_id)
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, repository_change_id, agent_task_id, merge_request_id) VALUES ($1, 'cag-agent', 'agent', 'open_merge_request', $2, $3, $4, $5)")
        .bind(repo_id.as_uuid()).bind(mr_id.to_string()).bind(repository_change_id).bind(agent_task_id).bind(mr_id)
        .execute(&pool).await.unwrap();

    let blockers = |sha: common::Oid| {
        let state = state.clone();
        async move {
            crate::spec_traceability::required_scenario_blockers(
                &state.db_pool,
                state.git_backend.as_ref(),
                state.check_runs.as_ref(),
                mr_id,
                repo_id,
                &sha,
                "main",
            ).await.unwrap()
        }
    };
    let held = |found: &Vec<String>| {
        found.iter().any(|b| {
            b.contains("Authorized away") && b.contains("removed") && b.contains("REQ-CAG-006")
        })
    };

    // A plain human MR approval is not the substantive authorization: the obligation holds.
    state.mr_reviews.submit_review(
        Uuid::new_v4(),
        mr_id,
        "the-owner",
        metadata::ReviewState::Approved,
        metadata::ReviewAuthorKind::Human,
        Some(head.as_str()),
    ).await.unwrap();
    let without = blockers(head.clone()).await;
    assert!(held(&without), "a plain MR approval must not lift the obligation: {without:?}");

    // An authorization bound to a DIFFERENT head lifts nothing (the pinned coordinates moved).
    sqlx::query("INSERT INTO required_scenario_authorization (repo_id, merge_request_id, candidate_sha, target_base_sha, target_branch, baseline_sha, canonical_scenario_id, operation, rationale, authorized_by) VALUES ($1, $2, $3, $4, 'main', $5, $6, 'removed', $7, 'the-owner')")
        .bind(repo_id.as_uuid()).bind(mr_id).bind(main.to_string())
        .bind(main.to_string()).bind(accepted_sha.to_string())
        .bind("PROV-SCEN-REQ-CAG-AUTH-001-authorized-away")
        .bind("obligation deliberately retired for the release cut")
        .execute(&pool).await.unwrap();
    let stale_grant = blockers(head.clone()).await;
    assert!(held(&stale_grant), "an authorization for another head must not lift the obligation: {stale_grant:?}");

    // The substantive authorization, bound to the pinned head, lifts exactly this scenario.
    sqlx::query("INSERT INTO required_scenario_authorization (repo_id, merge_request_id, candidate_sha, target_base_sha, target_branch, baseline_sha, canonical_scenario_id, operation, rationale, authorized_by) VALUES ($1, $2, $3, $4, 'main', $5, $6, 'removed', $7, 'the-owner')")
        .bind(repo_id.as_uuid()).bind(mr_id).bind(head.to_string())
        .bind(main.to_string()).bind(accepted_sha.to_string())
        .bind("PROV-SCEN-REQ-CAG-AUTH-001-authorized-away")
        .bind("obligation deliberately retired for the release cut")
        .execute(&pool).await.unwrap();
    let lifted = blockers(head.clone()).await;
    assert!(!lifted.iter().any(|b| b.contains("Authorized away") && b.contains("removed")), "the substantive authorization lifts the obligation: {lifted:?}");
    // The trace: the authorization row carries who, why, which scenario, which head.
    let trace: (String, String, String, String) = sqlx::query_as(
        "SELECT authorized_by, rationale, canonical_scenario_id, candidate_sha FROM required_scenario_authorization WHERE merge_request_id = $1 AND candidate_sha = $2",
    )
    .bind(mr_id).bind(head.to_string())
    .fetch_one(&pool).await.unwrap();
    assert_eq!(trace.0, "the-owner");
    assert_eq!(trace.2, "PROV-SCEN-REQ-CAG-AUTH-001-authorized-away");
    assert_eq!(trace.3, head.to_string());
}

/// Owner review §1: the original SDEL bootstrap-deadlock scenario, end to end through the
/// real Merge Gate. The accepted snapshot's requirement carries required scenarios with no
/// verify contract; the amendment keeps one obligation (and earns exact-SHA acceptance for
/// it) and downgrades the other; the unauthorized downgrade blocks, the authorized one plus
/// the evidence lets the ordinary gate pass; the accepted projection is untouched by any of
/// it; and a failing other gate still blocks the same decision.
#[tokio::test]
async fn the_sdel_deadlock_scenario_resolves_through_the_ordinary_merge_gate() {
    let repo_root = tempfile::tempdir().unwrap();
    let state = test_state_real_db(repo_root.path()).await;
    let pool = state.db_pool.clone();
    let org_id = common::OrgId::generate();
    state.organizations.create_organization(
        org_id,
        None,
        "CAG SDEL",
        common::OrgSlug::new(format!("cag_sdel_{}", Uuid::new_v4().simple())).unwrap(),
    ).await.unwrap();
    let repo_id = create_repo_in_org(&state, org_id, &format!("cag-sdel-{}", Uuid::new_v4().simple())).await;
    seed_bare_repo(&state.storage.repo_dir(repo_id)).await;
    let main = crate::merge_requests::resolve_branch_tip(state.git_backend.as_ref(), repo_id, "main").await.unwrap();

    let slug = format!("sdel-gate-{}", Uuid::new_v4().simple());
    // The accepted snapshot — the ORIGINAL deadlock shape: two required scenarios with NO
    // verify contract, so the legacy delta-reading gate demanded evidence in a context that
    // could never exist.
    let accepted = "## ADDED Requirements\n\n### Requirement: SDEL gate\n<!-- id: REQ-CAG-SDEL-001 -->\nThe platform MUST resolve accepted obligations without a bootstrap deadlock.\n\n#### Scenario: Obligation kept\n<!-- acceptance: required -->\n- **WHEN** the amendment keeps the scenario\n- **THEN** exact-SHA evidence is demanded\n\n#### Scenario: Obligation relaxed\n<!-- acceptance: required -->\n- **WHEN** the amendment downgrades the scenario\n- **THEN** authorization is demanded\n".to_string();
    let tree = state.git_backend.write_tree_with_files(
        repo_id,
        main.clone(),
        &[git::FileOp::Write {
            path: format!("openspec/changes/{slug}/specs/trace-cap/spec.md"),
            mode: git::FileMode::Regular,
            content: accepted.as_bytes().to_vec(),
        }],
    ).await.unwrap();
    let accepted_sha = state.git_backend.create_commit(
        repo_id,
        tree,
        std::slice::from_ref(&main),
        git::Signature { name: "C".to_owned(), email: "c@example.invalid".to_owned() },
        "accepted snapshot",
    ).await.unwrap();
    let accepted_sha = common::Oid::new(accepted_sha.to_string()).unwrap();

    // The first amendment commit — the kept scenario is STILL without verify: the original
    // deadlock reproduction. The relaxed scenario is downgraded outright.
    let amended = "## ADDED Requirements\n\n### Requirement: SDEL gate\n<!-- id: REQ-CAG-SDEL-001 -->\nThe platform MUST resolve accepted obligations without a bootstrap deadlock.\n\n#### Scenario: Obligation kept\n<!-- acceptance: required -->\n- **WHEN** the amendment keeps the scenario\n- **THEN** exact-SHA evidence is demanded\n\n#### Scenario: Obligation relaxed\n<!-- verify: context=ci/build; command=make pr -->\n- **WHEN** the amendment downgrades the scenario\n- **THEN** authorization is demanded\n".to_string();
    let tree = state.git_backend.write_tree_with_files(
        repo_id,
        accepted_sha.clone(),
        &[git::FileOp::Write {
            path: format!("openspec/changes/{slug}/specs/trace-cap/spec.md"),
            mode: git::FileMode::Regular,
            content: amended.as_bytes().to_vec(),
        }],
    ).await.unwrap();
    let head1 = state.git_backend.create_commit(
        repo_id,
        tree,
        std::slice::from_ref(&accepted_sha),
        git::Signature { name: "C".to_owned(), email: "c@example.invalid".to_owned() },
        "amendment, kept scenario still without verify",
    ).await.unwrap();
    let head1 = common::Oid::new(head1.to_string()).unwrap();
    state.git_backend.update_ref(repo_id, "refs/heads/agent/sdel", common::Oid::new("0".repeat(40)).unwrap(), head1.clone()).await.unwrap();

    // The candidate fixes the kept obligation by ADDING the verify contract (head2): the
    // scenario becomes modified, and its evidence becomes satisfiable on this head. Created
    // only after the deadlock has been observed on head1.
    let amended_verified = "## ADDED Requirements\n\n### Requirement: SDEL gate\n<!-- id: REQ-CAG-SDEL-001 -->\nThe platform MUST resolve accepted obligations without a bootstrap deadlock.\n\n#### Scenario: Obligation kept\n<!-- acceptance: required -->\n<!-- verify: context=ci/build; command=make pr -->\n- **WHEN** the amendment keeps the scenario\n- **THEN** exact-SHA evidence is demanded\n\n#### Scenario: Obligation relaxed\n<!-- verify: context=ci/build; command=make pr -->\n- **WHEN** the amendment downgrades the scenario\n- **THEN** authorization is demanded\n".to_string();
    let tree = state.git_backend.write_tree_with_files(
        repo_id,
        head1.clone(),
        &[git::FileOp::Write {
            path: format!("openspec/changes/{slug}/specs/trace-cap/spec.md"),
            mode: git::FileMode::Regular,
            content: amended_verified.as_bytes().to_vec(),
        }],
    ).await.unwrap();
    let head = state.git_backend.create_commit(
        repo_id,
        tree,
        std::slice::from_ref(&head1),
        git::Signature { name: "C".to_owned(), email: "c@example.invalid".to_owned() },
        "amendment adds the verify contract",
    ).await.unwrap();
    let head = common::Oid::new(head.to_string()).unwrap();
    state.git_backend.update_ref(repo_id, "refs/heads/agent/sdel", head1.clone(), head.clone()).await.unwrap();
    let mr_id = Uuid::new_v4();
    state.merge_requests.create(mr_id, repo_id, "main", repo_id, "agent/sdel", "CAG SDEL", "", "cag-agent", false, None).await.unwrap();

    let system_id = common::OrgId::new(Uuid::new_v4());
    sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')")
        .bind(system_id.as_uuid())
        .bind(format!("cag-system-{}", system_id.as_uuid()))
        .bind(format!("cag_sys_{}", &system_id.as_uuid().simple().to_string()[..16]))
        .execute(&pool).await.unwrap();
    let spec_change_id = Uuid::new_v4();
    let repository_change_id = Uuid::new_v4();
    sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)")
        .bind(repo_id.as_uuid()).bind(system_id.as_uuid()).bind(accepted_sha.to_string())
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, $4, $5)")
        .bind(spec_change_id).bind(system_id.as_uuid()).bind(repo_id.as_uuid()).bind(&slug).bind(accepted_sha.to_string())
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'COMPLETED')")
        .bind(repository_change_id).bind(spec_change_id).bind(repo_id.as_uuid())
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO spec_change_snapshot (spec_change_id, repo_id, base_sha, taken_at) VALUES ($1, $2, $3, now())")
        .bind(spec_change_id).bind(repo_id.as_uuid()).bind(main.to_string())
        .execute(&pool).await.unwrap();
    // One adopted task, deliberately NOT tied to the merge request: the linked-task gate
    // must not fire in the passing case.
    let agent_task_id = Uuid::new_v4();
    sqlx::query("INSERT INTO agent_task (id, repo_id, title, author_subject, status, repository_change_id) VALUES ($1, $2, 'CAG SDEL fixture', 'cag-agent', 'in_progress', $3)")
        .bind(agent_task_id).bind(repo_id.as_uuid()).bind(repository_change_id)
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, repository_change_id, agent_task_id, merge_request_id) VALUES ($1, 'cag-agent', 'agent', 'open_merge_request', $2, $3, $4, $5)")
        .bind(repo_id.as_uuid()).bind(mr_id.to_string()).bind(repository_change_id).bind(agent_task_id).bind(mr_id)
        .execute(&pool).await.unwrap();

    // The candidate's own identity for the kept scenario, computed the way the gate does.
    let parsed = spec::parse("trace-cap", "## Requirements\n\n### Requirement: SDEL gate\n<!-- id: REQ-CAG-SDEL-001 -->\nThe platform MUST resolve accepted obligations without a bootstrap deadlock.\n\n#### Scenario: Obligation kept\n<!-- acceptance: required -->\n<!-- verify: context=ci/build; command=make pr -->\n- **WHEN** the amendment keeps the scenario\n- **THEN** exact-SHA evidence is demanded\n").unwrap();
    let kept = &parsed.requirements[0].scenarios[0];
    let kept_key = spec::scenario_key("REQ-CAG-SDEL-001", &parsed.requirements[0].text, &kept.name, &kept.text);
    let kept_context = format!("acceptance/{kept_key}/ci/build");

    let decision = |state: &AppState| {
        let state = state.clone();
        async move {
            let mr = state.merge_requests.get(mr_id).await.unwrap();
            crate::merge_requests::evaluate_merge_gate_for(&state, &mr).await.unwrap()
        }
    };

    // The deadlock, observed on head1 (branch rolled back): the kept required scenario
    // without a verify contract makes the gate demand evidence in a context that cannot
    // exist, and the unauthorized downgrade blocks beside it. This is the original SDEL
    // bootstrap-deadlock, reproduced against the accepted snapshot.
    state.git_backend.update_ref(repo_id, "refs/heads/agent/sdel", head.clone(), head1.clone()).await.unwrap();
    let deadlocked = decision(&state).await;
    assert!(!deadlocked.allowed, "{:?}", deadlocked.reasons);
    assert!(
        deadlocked.reasons.iter().any(|reason| reason.contains("Obligation kept") && reason.contains("has missing verification")),
        "{:?}",
        deadlocked.reasons
    );
    assert!(
        deadlocked.reasons.iter().any(|reason| reason.contains("Obligation relaxed") && reason.contains("downgraded")),
        "{:?}",
        deadlocked.reasons
    );
    state.git_backend.update_ref(repo_id, "refs/heads/agent/sdel", head1.clone(), head.clone()).await.unwrap();

    // Unauthorized downgrade: the amendment blocks on the relaxed obligation.
    let unauthorized = decision(&state).await;
    assert!(!unauthorized.allowed, "{:?}", unauthorized.reasons);
    assert!(
        unauthorized.reasons.iter().any(|reason| reason.contains("Obligation relaxed") && reason.contains("downgraded")),
        "{:?}",
        unauthorized.reasons
    );

    // The substantive authorization for exactly the downgraded scenario, bound to ALL the
    // pinned coordinates (owner review §2).
    sqlx::query("INSERT INTO required_scenario_authorization (repo_id, merge_request_id, candidate_sha, target_base_sha, target_branch, baseline_sha, canonical_scenario_id, operation, rationale, authorized_by) VALUES ($1, $2, $3, $4, 'main', $5, $6, 'downgraded', $7, 'the-owner')")
        .bind(repo_id.as_uuid()).bind(mr_id).bind(head.to_string())
        .bind(main.to_string()).bind(accepted_sha.to_string())
        .bind("PROV-SCEN-REQ-CAG-SDEL-001-obligation-relaxed")
        .bind("obligation relaxed for the release cut, review 222e6a69")
        .execute(&pool).await.unwrap();

    // Before the kept scenario's evidence exists, the gate still blocks — on the evidence.
    let no_evidence = decision(&state).await;
    assert!(
        no_evidence.reasons.iter().any(|reason| reason.contains("Obligation kept")),
        "{:?}",
        no_evidence.reasons
    );

    // Exact-SHA acceptance for the kept scenario: a real succeeded validation execution on
    // the head, and a check run whose details name it.
    let execution_id = Uuid::new_v4();
    let manifest = serde_json::json!({ "check_context": kept_context });
    sqlx::query(
        "INSERT INTO validation_execution (id, repo_id, subject, implementation_sha, manifest, manifest_sha256, idempotency_key, status, stage) \
         VALUES ($1, $2, 'validation-runner', $3, $4, $5, $6, 'succeeded', 'terminal')",
    )
    .bind(execution_id).bind(repo_id.as_uuid()).bind(head.to_string())
    .bind(&manifest)
    .bind(Sha256::digest(manifest.to_string()).iter().map(|byte| format!("{byte:02x}")).collect::<String>())
    .bind(format!("validation-{}", Uuid::new_v4().simple()))
    .execute(&pool).await.unwrap();
    let canonical_kept = spec::scenario_identity::scenario_id("REQ-CAG-SDEL-001", &kept.name, &kept.text);
    let verifications = spec::scenario_verifications(&kept.text);
    let fingerprint = spec::scenario_identity::scenario_fingerprint(
        "REQ-CAG-SDEL-001",
        &canonical_kept,
        &kept.name,
        &kept.text,
        true,
        &verifications
            .iter()
            .map(|verification| spec::scenario_identity::FingerprintVerification {
                context: verification.context.clone(),
                command: verification.command.clone(),
            })
            .collect::<Vec<_>>(),
    );
    state.check_runs.upsert_check_run(
        repo_id,
        &head,
        &kept_context,
        metadata::CheckStatus::Completed,
        Some(metadata::CheckConclusion::Success),
        serde_json::json!({
            "outcome": "success",
            "implementation_sha": head.to_string(),
            "requirement_id": "REQ-CAG-SDEL-001",
            "scenario_key": kept_key,
            "canonical_scenario_id": canonical_kept,
            "scenario_fingerprint": fingerprint,
            "verification_context": "ci/build",
            "command": "make pr",
            "task_id": agent_task_id.to_string(),
            "execution_id": execution_id,
        }),
        None,
        &[],
    ).await.unwrap();

    // The ordinary gate now passes the merge request with no exceptions.
    let resolved = decision(&state).await;
    assert!(resolved.allowed, "the authorized downgrade plus exact-SHA evidence must pass the ordinary gate: {:?}", resolved.reasons);

    // The accepted projection was untouched: the gate is read-only, and spec_source still
    // points at the accepted snapshot's SHA it had before any evaluation.
    let source_sha_after: String = sqlx::query_scalar("SELECT source_sha FROM spec_source WHERE repo_id = $1")
        .bind(repo_id.as_uuid()).fetch_one(&pool).await.unwrap();
    assert_eq!(source_sha_after, accepted_sha.to_string(), "the accepted projection must not move before merge");

    // And a failing other gate still blocks the same decision.
    state.check_runs.upsert_check_run(
        repo_id,
        &head,
        "agent/validate",
        metadata::CheckStatus::Completed,
        Some(metadata::CheckConclusion::Failure),
        serde_json::json!({}),
        None,
        &[],
    ).await.unwrap();
    let with_failing_validate = decision(&state).await;
    assert!(!with_failing_validate.allowed, "a failing agent/validate must still block: {:?}", with_failing_validate.reasons);

    // Owner review §2: coordinate invalidation, proven against the same grant. A changed
    // target base, a changed target branch or a changed accepted baseline each re-blocks
    // the previously authorized downgrade, with the head untouched.
    let blockers_at = |sha: common::Oid, target_branch: &'static str| {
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
    // (a) A changed target base: `main` fast-forwards into the branch's own history, so the
    // merge base with the head moves from the old main to the accepted snapshot — a
    // coordinate the grant was not pinned to.
    state.git_backend.update_ref(repo_id, "refs/heads/main", main.clone(), accepted_sha.clone()).await.unwrap();
    let rebased = blockers_at(head.clone(), "main").await;
    assert!(
        rebased.iter().any(|b| b.contains("Obligation relaxed") && b.contains("downgraded")),
        "an authorization for the old target base must not lift the obligation on a new one: {rebased:?}"
    );
    state.git_backend.update_ref(repo_id, "refs/heads/main", accepted_sha.clone(), main.clone()).await.unwrap();

    // (b) A changed target branch: same head, same base lineage, a different branch name.
    state.git_backend.update_ref(repo_id, "refs/heads/release/1", common::Oid::new("0".repeat(40)).unwrap(), main.clone()).await.unwrap();
    let other_branch = blockers_at(head.clone(), "release/1").await;
    assert!(
        other_branch.iter().any(|blocker| {
            (blocker.contains("Obligation relaxed") && blocker.contains("downgraded"))
                || blocker.contains("no provenance resolves it to this merge request")
        }),
        "an authorization pinned to 'main' must not lift on another target branch: {other_branch:?}"
    );

    // (c) A changed accepted baseline: the amendment re-accepted onto a newer snapshot.
    sqlx::query("UPDATE spec_change SET created_from_sha = $1 WHERE id = $2")
        .bind(head1.to_string()).bind(spec_change_id)
        .execute(&pool).await.unwrap();
    let rebaselined = blockers_at(head.clone(), "main").await;
    let stale = rebaselined.iter().find(|b| b.contains("pinned to a different accepted baseline")).expect("an authorization pinned to the old accepted baseline must fail closed on a new one");
    assert!(stale.contains("Obligation relaxed"), "{stale}");
}

/// CAG task 4.1 (REQ-CAG-008, design D9): the candidate-aware source changes ONLY where the
/// required scenarios come from — every other gate input keeps its own reason in the same
/// decision. A failing `agent/validate`, an open linked task and the candidate's missing
/// evidence all block the one real decision together.
#[tokio::test]
async fn the_candidate_gate_leaves_every_other_merge_gate_reason_in_place() {
    let repo_root = tempfile::tempdir().unwrap();
    let state = test_state_real_db(repo_root.path()).await;
    let pool = state.db_pool.clone();
    let org_id = common::OrgId::generate();
    state.organizations.create_organization(
        org_id,
        None,
        "CAG Regression",
        common::OrgSlug::new(format!("cag_regr_{}", Uuid::new_v4().simple())).unwrap(),
    ).await.unwrap();
    let repo_id = create_repo_in_org(&state, org_id, &format!("cag-regr-{}", Uuid::new_v4().simple())).await;
    seed_bare_repo(&state.storage.repo_dir(repo_id)).await;
    let main = crate::merge_requests::resolve_branch_tip(state.git_backend.as_ref(), repo_id, "main").await.unwrap();

    let slug = format!("regr-gate-{}", Uuid::new_v4().simple());
    let delta = "## ADDED Requirements\n\n### Requirement: Regression gate\n<!-- id: REQ-CAG-REGR-001 -->\nThe platform MUST keep every other gate beside the candidate source.\n\n#### Scenario: Candidate evidence missing\n<!-- acceptance: required -->\n- **WHEN** the candidate carries a required scenario\n- **THEN** its evidence is demanded\n".to_string();
    let tree = state.git_backend.write_tree_with_files(
        repo_id,
        main.clone(),
        &[git::FileOp::Write {
            path: format!("openspec/changes/{slug}/specs/trace-cap/spec.md"),
            mode: git::FileMode::Regular,
            content: delta.as_bytes().to_vec(),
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
    state.git_backend.update_ref(repo_id, "refs/heads/agent/regr", common::Oid::new("0".repeat(40)).unwrap(), head.clone()).await.unwrap();
    let mr_id = Uuid::new_v4();
    state.merge_requests.create(mr_id, repo_id, "main", repo_id, "agent/regr", "CAG regression", "", "cag-agent", false, None).await.unwrap();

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
    // The linked task is open AND tied to this merge request: its own gate reason.
    let agent_task_id = Uuid::new_v4();
    sqlx::query("INSERT INTO agent_task (id, repo_id, title, author_subject, status, repository_change_id, merge_request_id) VALUES ($1, $2, 'CAG regression fixture', 'cag-agent', 'in_progress', $3, $4)")
        .bind(agent_task_id).bind(repo_id.as_uuid()).bind(repository_change_id).bind(mr_id)
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, repository_change_id, agent_task_id, merge_request_id) VALUES ($1, 'cag-agent', 'agent', 'open_merge_request', $2, $3, $4, $5)")
        .bind(repo_id.as_uuid()).bind(mr_id.to_string()).bind(repository_change_id).bind(agent_task_id).bind(mr_id)
        .execute(&pool).await.unwrap();

    // A failed required `agent/validate` on the exact head: the other check gate's reason.
    state.check_runs.upsert_check_run(
        repo_id,
        &head,
        "agent/validate",
        metadata::CheckStatus::Completed,
        Some(metadata::CheckConclusion::Failure),
        serde_json::json!({}),
        None,
        &[],
    ).await.unwrap();

    let mr = state.merge_requests.get(mr_id).await.unwrap();
    let decision = crate::merge_requests::evaluate_merge_gate_for(&state, &mr).await.unwrap();
    assert!(!decision.allowed, "{:?}", decision.reasons);
    // The candidate-aware source: the candidate tree's scenario blocks (without a verify
    // contract it names the missing verification; with one, the missing evidence).
    assert!(
        decision.reasons.iter().any(|reason| reason.contains("Candidate evidence missing") && (reason.contains("acceptance evidence") || reason.contains("missing verification"))),
        "{:?}",
        decision.reasons
    );
    // Every other gate keeps its own reason in the same decision — none was replaced. The
    // failed `agent/validate` check surfaces as the aggregate's failing-check reason.
    assert!(
        decision.reasons.iter().any(|reason| reason.contains("required check") && reason.contains("failing")),
        "{:?}",
        decision.reasons
    );
    assert!(
        decision
            .reasons
            .iter()
            .any(|reason| reason.contains("linked task not yet closed") && reason.contains("CAG regression fixture")),
        "{:?}",
        decision.reasons
    );
}

/// CAG task 3.3 (REQ-CAG-007, design D8): an unparseable candidate tree is an explicit
/// fail-closed blocker — never a silent fallback to the accepted projection.
#[tokio::test]
async fn an_unparseable_candidate_tree_fails_closed() {
    let repo_root = tempfile::tempdir().unwrap();
    let state = test_state_real_db(repo_root.path()).await;
    let pool = state.db_pool.clone();
    let org_id = common::OrgId::generate();
    state.organizations.create_organization(
        org_id,
        None,
        "CAG Broken Tree",
        common::OrgSlug::new(format!("cag_broken_{}", Uuid::new_v4().simple())).unwrap(),
    ).await.unwrap();
    let repo_id = create_repo_in_org(&state, org_id, &format!("cag-broken-{}", Uuid::new_v4().simple())).await;
    seed_bare_repo(&state.storage.repo_dir(repo_id)).await;
    let main = crate::merge_requests::resolve_branch_tip(state.git_backend.as_ref(), repo_id, "main").await.unwrap();

    let slug = format!("broken-gate-{}", Uuid::new_v4().simple());
    let garbage = "this is not a delta file at all, just prose\n";
    let tree = state.git_backend.write_tree_with_files(
        repo_id,
        main.clone(),
        &[git::FileOp::Write {
            path: format!("openspec/changes/{slug}/specs/trace-cap/spec.md"),
            mode: git::FileMode::Regular,
            content: garbage.as_bytes().to_vec(),
        }],
    ).await.unwrap();
    let head = state.git_backend.create_commit(
        repo_id,
        tree,
        std::slice::from_ref(&main),
        git::Signature { name: "C".to_owned(), email: "c@example.invalid".to_owned() },
        "broken candidate delta",
    ).await.unwrap();
    let head = common::Oid::new(head.to_string()).unwrap();
    state.git_backend.update_ref(repo_id, "refs/heads/agent/broken", common::Oid::new("0".repeat(40)).unwrap(), head.clone()).await.unwrap();
    let mr_id = Uuid::new_v4();
    state.merge_requests.create(mr_id, repo_id, "main", repo_id, "agent/broken", "CAG broken tree", "", "cag-agent", false, None).await.unwrap();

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
        .bind(agent_task_id).bind(repo_id.as_uuid()).bind(repository_change_id)
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, repository_change_id, agent_task_id, merge_request_id) VALUES ($1, 'cag-agent', 'agent', 'open_merge_request', $2, $3, $4, $5)")
        .bind(repo_id.as_uuid()).bind(mr_id.to_string()).bind(repository_change_id).bind(agent_task_id).bind(mr_id)
        .execute(&pool).await.unwrap();

    let blockers = crate::spec_traceability::required_scenario_blockers(
        &state.db_pool,
        state.git_backend.as_ref(),
        state.check_runs.as_ref(),
        mr_id,
        repo_id,
        &head,
        "main",
    ).await.unwrap();
    let broken = blockers.iter().find(|b| b.contains("unparseable") || b.contains("no recognizable delta")).expect("an unparseable candidate delta must be an explicit blocker");
    assert!(broken.contains("fail-closed"), "{broken}");
}

/// CAG task 2.2, new-change half (REQ-CAG-002): a brand-new slug cannot walk around the
/// accepted projection — removing a requirement that carries required scenarios in
/// `openspec/specs` at the pinned target base is held.
#[tokio::test]
async fn a_new_change_cannot_remove_accepted_projection_obligations() {
    let repo_root = tempfile::tempdir().unwrap();
    let state = test_state_real_db(repo_root.path()).await;
    let pool = state.db_pool.clone();
    let org_id = common::OrgId::generate();
    state
        .organizations
        .create_organization(
            org_id,
            None,
            "CAG New Slug",
            common::OrgSlug::new(format!("cag_newslug_{}", Uuid::new_v4().simple())).unwrap(),
        )
        .await
        .unwrap();
    let repo_id = create_repo_in_org(
        &state,
        org_id,
        &format!("cag-newslug-{}", Uuid::new_v4().simple()),
    )
    .await;
    seed_bare_repo(&state.storage.repo_dir(repo_id)).await;
    let main =
        crate::merge_requests::resolve_branch_tip(state.git_backend.as_ref(), repo_id, "main")
            .await
            .unwrap();

    // The accepted projection on the target base carries a required scenario: committed on
    // `main` itself, so the pinned target base (the merge base with the branch) owns it.
    let projection = "## Requirements\n\n### Requirement: Projection gate\n<!-- id: REQ-CAG-PROJ-001 -->\nThe platform MUST hold projection obligations.\n\n#### Scenario: Accepted projection\n<!-- acceptance: required -->\n- **WHEN** a new slug drops the requirement\n- **THEN** the gate holds the accepted scenario\n";
    let tree = state
        .git_backend
        .write_tree_with_files(
            repo_id,
            main.clone(),
            &[git::FileOp::Write {
                path: "openspec/specs/trace-cap/spec.md".to_owned(),
                mode: git::FileMode::Regular,
                content: projection.as_bytes().to_vec(),
            }],
        )
        .await
        .unwrap();
    let old_main = main.clone();
    let main = state
        .git_backend
        .create_commit(
            repo_id,
            tree,
            std::slice::from_ref(&main),
            git::Signature {
                name: "C".to_owned(),
                email: "c@example.invalid".to_owned(),
            },
            "accepted projection",
        )
        .await
        .unwrap();
    let main = common::Oid::new(main.to_string()).unwrap();
    state
        .git_backend
        .update_ref(repo_id, "refs/heads/main", old_main, main.clone())
        .await
        .unwrap();

    let slug = format!("newslug-gate-{}", Uuid::new_v4().simple());
    // The candidate is a brand-new change that REMOVES that very requirement.
    let delta = "## REMOVED Requirements\n\n### Requirement: Projection gate\n<!-- id: REQ-CAG-PROJ-001 -->\nThe platform MUST hold projection obligations.\n";
    let tree = state
        .git_backend
        .write_tree_with_files(
            repo_id,
            main.clone(),
            &[git::FileOp::Write {
                path: format!("openspec/changes/{slug}/specs/trace-cap/spec.md").to_owned(),
                mode: git::FileMode::Regular,
                content: delta.as_bytes().to_vec(),
            }],
        )
        .await
        .unwrap();
    let head = state
        .git_backend
        .create_commit(
            repo_id,
            tree,
            std::slice::from_ref(&main),
            git::Signature {
                name: "C".to_owned(),
                email: "c@example.invalid".to_owned(),
            },
            "new slug removes an accepted requirement",
        )
        .await
        .unwrap();
    let head = common::Oid::new(head.to_string()).unwrap();
    state
        .git_backend
        .update_ref(
            repo_id,
            "refs/heads/agent/newslug",
            common::Oid::new("0".repeat(40)).unwrap(),
            head.clone(),
        )
        .await
        .unwrap();
    let mr_id = Uuid::new_v4();
    state
        .merge_requests
        .create(
            mr_id,
            repo_id,
            "main",
            repo_id,
            "agent/newslug",
            "CAG new slug",
            "",
            "cag-agent",
            false,
            None,
        )
        .await
        .unwrap();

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
    // No spec_change_snapshot: a brand-new change. The baseline is the projection at the
    // pinned target base.
    let agent_task_id = Uuid::new_v4();
    sqlx::query("INSERT INTO agent_task (id, repo_id, title, author_subject, status, repository_change_id) VALUES ($1, $2, 'CAG gate fixture', 'cag-agent', 'in_progress', $3)")
        .bind(agent_task_id).bind(repo_id.as_uuid()).bind(repository_change_id)
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, repository_change_id, agent_task_id, merge_request_id) VALUES ($1, 'cag-agent', 'agent', 'open_merge_request', $2, $3, $4, $5)")
        .bind(repo_id.as_uuid()).bind(mr_id.to_string()).bind(repository_change_id).bind(agent_task_id).bind(mr_id)
        .execute(&pool).await.unwrap();

    let blockers = crate::spec_traceability::required_scenario_blockers(
        &state.db_pool,
        state.git_backend.as_ref(),
        state.check_runs.as_ref(),
        mr_id,
        repo_id,
        &head,
        "main",
    )
    .await
    .unwrap();
    let held = blockers
        .iter()
        .find(|b| b.contains("Accepted projection"))
        .expect("a new slug must not walk around the accepted projection's required scenario");
    assert!(held.contains("REQ-CAG-PROJ-001"), "{held}");
    assert!(
        held.contains("removed") || held.contains("authorization"),
        "{held}"
    );
}

// ---------------------------------------------------------------------------
// CAG fail-closed correction (owner decision 2026-12-11, REQ-CAG-002/006/007):
// regression cases 1-9. Case 10 (other Merge Gate checks keep working) stays
// covered by `the_candidate_gate_leaves_every_other_merge_gate_reason_in_place`.
// ---------------------------------------------------------------------------

const FIX_REQ: &str = "REQ-CAG-FIX-001";
const FIX_ACCEPTED: &str = "## ADDED Requirements\n\n### Requirement: Correction gate\n<!-- id: REQ-CAG-FIX-001 -->\nThe platform MUST hold accepted obligations until substantively authorized.\n\n#### Scenario: Dropped obligation\n<!-- acceptance: required -->\n<!-- verify: context=ci/gate; command=make gate -->\n- **WHEN** an accepted scenario is dropped\n- **THEN** the gate holds it until authorized\n\n#### Scenario: Kept obligation\n<!-- acceptance: required -->\n<!-- verify: context=ci/gate; command=make gate -->\n- **WHEN** the amendment keeps the scenario\n- **THEN** exact-SHA evidence is demanded\n";
const FIX_AMENDED: &str = "## ADDED Requirements\n\n### Requirement: Correction gate\n<!-- id: REQ-CAG-FIX-001 -->\nThe platform MUST hold accepted obligations until substantively authorized.\n\n#### Scenario: Kept obligation\n<!-- acceptance: required -->\n<!-- verify: context=ci/gate; command=make gate -->\n- **WHEN** the amendment keeps the scenario\n- **THEN** exact-SHA evidence is demanded\n";

/// How the amendment MR's change identity is (or is not) resolvable through
/// provenance — the axis of correction Fix A.
#[derive(Clone, Copy, PartialEq)]
enum FixProv {
    /// No provenance at all (case 6: traceability must fail closed).
    None,
    /// The current MR carries its own open_merge_request provenance (the healthy path).
    CurrentMr,
    /// The branch's commits were proposed under a PREVIOUS merge request; this MR is a
    /// replacement with no provenance of its own. The head commit's own provenance is
    /// the only trace (cases 4, 7, 8 — the live fixture shape).
    ReplacementHead,
    /// Like `ReplacementHead`, plus one more technical head commit with its own
    /// provenance row (case 5: a new head must not silently pass).
    ReplacementExtraHead,
}

struct FixFixture {
    state: crate::state::AppState,
    pool: sqlx::PgPool,
    repo_id: common::RepoId,
    mr_id: Uuid,
    seed_sha: common::Oid,
    head: common::Oid,
    main: common::Oid,
    slug: String,
    agent_task_id: Uuid,
    spec_change_id: Uuid,
}

async fn correction_fixture(prov: FixProv, snapshot: bool) -> FixFixture {
    let state = test_state_real_db(tempfile::tempdir().unwrap().path()).await;
    let pool = state.db_pool.clone();
    let org_id = common::OrgId::generate();
    state.organizations.create_organization(
        org_id, None, "CAG Correction",
        common::OrgSlug::new(format!("cag_fix_{}", Uuid::new_v4().simple())).unwrap(),
    ).await.unwrap();
    let repo_id = create_repo_in_org(&state, org_id, &format!("cag-fix-{}", Uuid::new_v4().simple())).await;
    seed_bare_repo(&state.storage.repo_dir(repo_id)).await;
    let main = crate::merge_requests::resolve_branch_tip(state.git_backend.as_ref(), repo_id, "main").await.unwrap();
    let slug = format!("fix-gate-{}", Uuid::new_v4().simple());

    // Seed merge: the accepted change dir lands on main with BOTH required scenarios.
    let tree = state.git_backend.write_tree_with_files(
        repo_id, main.clone(),
        &[git::FileOp::Write {
            path: format!("openspec/changes/{slug}/specs/trace-cap/spec.md"),
            mode: git::FileMode::Regular, content: FIX_ACCEPTED.as_bytes().to_vec(),
        }],
    ).await.unwrap();
    let seed_sha = state.git_backend.create_commit(
        repo_id, tree, std::slice::from_ref(&main),
        git::Signature { name: "C".to_owned(), email: "c@example.invalid".to_owned() },
        "seed merge: accepted fixture",
    ).await.unwrap();
    let seed_sha = common::Oid::new(seed_sha.to_string()).unwrap();
    state.git_backend.update_ref(repo_id, "refs/heads/main", main.clone(), seed_sha.clone()).await.unwrap();

    // Amendment on a side branch: drops the "Dropped obligation" scenario, keeps "Kept".
    let tree = state.git_backend.write_tree_with_files(
        repo_id, seed_sha.clone(),
        &[git::FileOp::Write {
            path: format!("openspec/changes/{slug}/specs/trace-cap/spec.md"),
            mode: git::FileMode::Regular, content: FIX_AMENDED.as_bytes().to_vec(),
        }],
    ).await.unwrap();
    let head = state.git_backend.create_commit(
        repo_id, tree, std::slice::from_ref(&seed_sha),
        git::Signature { name: "C".to_owned(), email: "c@example.invalid".to_owned() },
        "amendment drops an accepted required scenario",
    ).await.unwrap();
    let mut head = common::Oid::new(head.to_string()).unwrap();
    state.git_backend.update_ref(repo_id, "refs/heads/agent/amend", common::Oid::new("0".repeat(40)).unwrap(), head.clone()).await.unwrap();

    let mr_id = Uuid::new_v4();
    state.merge_requests.create(mr_id, repo_id, "main", repo_id, "agent/amend", "CAG correction", "", "cag-agent", false, None).await.unwrap();

    // Registry: the System, the change, its repository lifecycle and one adopted task.
    let system_id = common::OrgId::new(Uuid::new_v4());
    sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')")
        .bind(system_id.as_uuid()).bind(format!("cag-system-{}", system_id.as_uuid()))
        .bind(format!("cag_sys_{}", &system_id.as_uuid().simple().to_string()[..16]))
        .execute(&pool).await.unwrap();
    let spec_change_id = Uuid::new_v4();
    let repository_change_id = Uuid::new_v4();
    sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)")
        .bind(repo_id.as_uuid()).bind(system_id.as_uuid()).bind(seed_sha.to_string())
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, $4, $5)")
        .bind(spec_change_id).bind(system_id.as_uuid()).bind(repo_id.as_uuid()).bind(&slug).bind(seed_sha.to_string())
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'VERIFIED')")
        .bind(repository_change_id).bind(spec_change_id).bind(repo_id.as_uuid())
        .execute(&pool).await.unwrap();
    let agent_task_id = Uuid::new_v4();
    sqlx::query("INSERT INTO agent_task (id, repo_id, title, author_subject, status, repository_change_id) VALUES ($1, $2, 'CAG correction fixture', 'cag-agent', 'in_progress', $3)")
        .bind(agent_task_id).bind(repo_id.as_uuid()).bind(repository_change_id)
        .execute(&pool).await.unwrap();

    // Provenance: whose rows exist decides which identity join resolves the change.
    match prov {
        FixProv::None => {}
        FixProv::CurrentMr => {
            sqlx::query("INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, repository_change_id, agent_task_id, merge_request_id) VALUES ($1, 'cag-agent', 'agent', 'open_merge_request', $2, $3, $4, $5)")
                .bind(repo_id.as_uuid()).bind(mr_id.to_string()).bind(repository_change_id).bind(agent_task_id).bind(mr_id)
                .execute(&pool).await.unwrap();
        }
        FixProv::ReplacementHead | FixProv::ReplacementExtraHead => {
            // Everything was proposed under the PREVIOUS merge request; this MR is a
            // replacement with no provenance of its own (the live e246508b shape).
            let old_mr = Uuid::new_v4();
            state.merge_requests.create(old_mr, repo_id, "main", repo_id, "agent/amend-old", "CAG correction (previous MR)", "", "cag-agent", false, None).await.unwrap();
            sqlx::query("INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, repository_change_id, agent_task_id, commit_sha, merge_request_id) VALUES ($1, 'cag-agent', 'agent', 'open_merge_request', $2, $3, $4, NULL, $5)")
                .bind(repo_id.as_uuid()).bind(old_mr.to_string()).bind(repository_change_id).bind(agent_task_id).bind(old_mr)
                .execute(&pool).await.unwrap();
            sqlx::query("INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, repository_change_id, agent_task_id, commit_sha, merge_request_id) VALUES ($1, 'cag-agent', 'agent', 'propose_file_change', 'agent/amend', $2, $3, $4, $5)")
                .bind(repo_id.as_uuid()).bind(repository_change_id).bind(agent_task_id).bind(head.to_string()).bind(old_mr)
                .execute(&pool).await.unwrap();
            if prov == FixProv::ReplacementExtraHead {
                // One more technical head commit on top, with its own provenance row.
                let tree = state.git_backend.write_tree_with_files(
                    repo_id, head.clone(),
                    &[git::FileOp::Write {
                        path: format!("openspec/changes/{slug}/proposal.md"),
                        mode: git::FileMode::Regular, content: b"note\n".to_vec(),
                    }],
                ).await.unwrap();
                let extra = state.git_backend.create_commit(
                    repo_id, tree, std::slice::from_ref(&head),
                    git::Signature { name: "C".to_owned(), email: "c@example.invalid".to_owned() },
                    "technical head: touch the change dir",
                ).await.unwrap();
                let extra = common::Oid::new(extra.to_string()).unwrap();
                state.git_backend.update_ref(repo_id, "refs/heads/agent/amend", head.clone(), extra.clone()).await.unwrap();
                head = extra;
                sqlx::query("INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, repository_change_id, agent_task_id, commit_sha, merge_request_id) VALUES ($1, 'cag-agent', 'agent', 'propose_file_change', 'agent/amend', $2, $3, $4, $5)")
                    .bind(repo_id.as_uuid()).bind(repository_change_id).bind(agent_task_id).bind(head.to_string()).bind(old_mr)
                    .execute(&pool).await.unwrap();
            }
        }
    }

    // The accepted snapshot record, when the case carries one.
    if snapshot {
        sqlx::query("INSERT INTO spec_change_snapshot (spec_change_id, repo_id, base_sha, taken_at) VALUES ($1, $2, $3, now())")
            .bind(spec_change_id).bind(repo_id.as_uuid()).bind(seed_sha.to_string())
            .execute(&pool).await.unwrap();
    }

    FixFixture { state, pool, repo_id, mr_id, seed_sha, head, main, slug, agent_task_id, spec_change_id }
}

impl FixFixture {
    async fn blockers(&self) -> Vec<String> {
        crate::spec_traceability::required_scenario_blockers(
            &self.pool, self.state.git_backend.as_ref(), self.state.check_runs.as_ref(),
            self.mr_id, self.repo_id, &self.head, "main",
        ).await.unwrap()
    }
    fn removed_blocker<'a>(&self, blockers: &'a [String]) -> Option<&'a String> {
        blockers.iter().find(|b| b.contains("Dropped obligation") && b.contains("removed") && b.contains("REQ-CAG-006"))
    }
}

/// Case 1: a genuinely new change — no snapshot, no registry, slug unknown to the
/// System — keeps the existing path: no acceptance blockers may appear.
#[tokio::test]
async fn a_genuinely_new_change_without_snapshot_or_registry_yields_no_acceptance_blockers() {
    let state = test_state_real_db(tempfile::tempdir().unwrap().path()).await;
    let org_id = common::OrgId::generate();
    state.organizations.create_organization(
        org_id, None, "CAG New",
        common::OrgSlug::new(format!("cag_new_{}", Uuid::new_v4().simple())).unwrap(),
    ).await.unwrap();
    let repo_id = create_repo_in_org(&state, org_id, &format!("cag-new-{}", Uuid::new_v4().simple())).await;
    seed_bare_repo(&state.storage.repo_dir(repo_id)).await;
    let main = crate::merge_requests::resolve_branch_tip(state.git_backend.as_ref(), repo_id, "main").await.unwrap();
    let slug = format!("brand-new-{}", Uuid::new_v4().simple());
    let tree = state.git_backend.write_tree_with_files(
        repo_id, main.clone(),
        &[git::FileOp::Write {
            path: format!("openspec/changes/{slug}/specs/trace-cap/spec.md"),
            mode: git::FileMode::Regular, content: FIX_AMENDED.as_bytes().to_vec(),
        }],
    ).await.unwrap();
    let head = state.git_backend.create_commit(
        repo_id, tree, std::slice::from_ref(&main),
        git::Signature { name: "C".to_owned(), email: "c@example.invalid".to_owned() },
        "genuinely new change",
    ).await.unwrap();
    let head = common::Oid::new(head.to_string()).unwrap();
    state.git_backend.update_ref(repo_id, "refs/heads/agent/new", common::Oid::new("0".repeat(40)).unwrap(), head.clone()).await.unwrap();
    let mr_id = Uuid::new_v4();
    state.merge_requests.create(mr_id, repo_id, "main", repo_id, "agent/new", "genuinely new", "", "cag-agent", false, None).await.unwrap();
    let blockers = crate::spec_traceability::required_scenario_blockers(
        &state.db_pool, state.git_backend.as_ref(), state.check_runs.as_ref(),
        mr_id, repo_id, &head, "main",
    ).await.unwrap();
    assert!(blockers.is_empty(), "a genuinely new change must keep the existing path: {blockers:?}");
}

/// Case 2: an accepted change WITH a correct snapshot and healthy provenance holds an
/// unauthorized removal — the baseline comparison works end to end.
#[tokio::test]
async fn an_accepted_change_with_a_snapshot_holds_unauthorized_removal() {
    let f = correction_fixture(FixProv::CurrentMr, true).await;
    let blockers = f.blockers().await;
    assert!(f.removed_blocker(&blockers).is_some(), "{blockers:?}");
    assert!(
        !blockers.iter().any(|b| b.contains("Kept obligation") && b.contains("removed")),
        "the kept scenario must not read as removed: {blockers:?}"
    );
}

/// Case 3 (Fix B red→green): an accepted change whose seed merge is already on the
/// pinned target base but whose snapshot record is missing must be BLOCKED with the
/// named change, the reason and the штатное recovery action — never classified as new.
#[tokio::test]
async fn an_accepted_change_without_a_snapshot_is_blocked_with_a_recovery_action() {
    let f = correction_fixture(FixProv::CurrentMr, false).await;
    let blockers = f.blockers().await;
    let blocked = blockers.iter().find(|b| b.contains("already accepted") && b.contains(&f.slug));
    assert!(blocked.is_some(), "a snapshotless accepted change must be blocked: {blockers:?}");
    let blocked = blocked.unwrap();
    assert!(blocked.contains("create_spec_change_snapshot"), "the blocker must name the recovery action: {blocked}");
    assert!(blocked.contains("fail-closed"), "{blocked}");
}

/// Case 4 (Fix A red→green): a replacement MR — branch commits provenanced under the
/// previous MR — must still resolve the change identity through the head commit's own
/// provenance and hold the accepted obligation. Before the correction this resolved to
/// zero changes and silently passed.
#[tokio::test]
async fn a_replacement_mr_resolves_identity_through_its_head_commit_provenance() {
    let f = correction_fixture(FixProv::ReplacementHead, true).await;
    let blockers = f.blockers().await;
    assert!(f.removed_blocker(&blockers).is_some(), "a replacement MR must not lose the accepted obligation: {blockers:?}");
}

/// Case 5: like case 4, plus an additional technical head commit — the new head's own
/// provenance resolves the identity; a moved head is never a silent pass.
#[tokio::test]
async fn a_replacement_mr_with_an_extra_technical_head_commit_still_resolves() {
    let f = correction_fixture(FixProv::ReplacementExtraHead, true).await;
    let blockers = f.blockers().await;
    assert!(f.removed_blocker(&blockers).is_some(), "an extra technical head must not silently pass: {blockers:?}");
}

/// Case 6: changing an accepted delta with no resolvable traceability at all is a
/// fail-closed blocker; the same slug registered under two Systems is ambiguous and
/// fail-closed too — never an arbitrary pick, never an empty blocker list.
#[tokio::test]
async fn an_untraceable_accepted_delta_change_fails_closed() {
    let f = correction_fixture(FixProv::None, true).await;
    let blockers = f.blockers().await;
    assert!(
        blockers.iter().any(|b| b.contains(&f.slug) && b.contains("no traceability")),
        "an untraceable accepted-delta change must be named in a blocker: {blockers:?}"
    );
    // The schema makes two Systems for one repository unreachable (spec_source is keyed
    // by repo_id, (system, slug) is unique), so the resolver's ambiguous branch is a
    // defense-in-depth guard (the existing design D8 comment), not a reachable state.
}

#[tokio::test]
async fn inherited_deltas_need_no_provenance_but_moving_them_out_of_specs_does() {
    let mut f = correction_fixture(FixProv::None, true).await;
    let git = f.state.git_backend.as_ref();
    let signature = git::Signature { name: "Test".to_owned(), email: "test@example.invalid".to_owned() };
    let tree = git.write_tree_with_files(f.repo_id, f.seed_sha.clone(), &[git::FileOp::Write {
        path: "web/ui.txt".to_owned(), mode: git::FileMode::Regular, content: b"UI only\n".to_vec(),
    }]).await.unwrap();
    f.head = git.create_commit(f.repo_id, tree, std::slice::from_ref(&f.seed_sha), signature.clone(), "UI only")
        .await.unwrap();
    let blockers = f.blockers().await;
    assert!(blockers.is_empty(), "inherited deltas do not belong to the UI change: {blockers:?}");

    let path = format!("openspec/changes/{}/specs/trace-cap/spec.md", f.slug);
    let tree = git.write_tree_with_files(f.repo_id, f.head.clone(), &[
        git::FileOp::Delete { path },
        git::FileOp::Write {
            path: "notes.md".to_owned(), mode: git::FileMode::Regular, content: FIX_ACCEPTED.as_bytes().to_vec(),
        },
    ]).await.unwrap();
    f.head = git.create_commit(f.repo_id, tree, std::slice::from_ref(&f.head), signature, "move the accepted delta")
        .await.unwrap();
    let blockers = f.blockers().await;
    assert!(
        blockers.iter().any(|blocker| blocker.contains(&f.slug) && blocker.contains("no traceability")),
        "moving the accepted delta outside specs still changes its original slug: {blockers:?}",
    );
}

/// Cases 7 + 8 — the live fixture sequence, end to end: seed merge → missing snapshot →
/// adoption → replacement amendment → trusted exact-SHA acceptance for the kept scenario →
/// attempt to drop the unauthorized scenario. Before the correction this silently passed;
/// after it the gate blocks on the missing accepted baseline, and once the snapshot is
/// restored (the штатное recovery) the unauthorized removal is held by name.
#[tokio::test]
async fn the_live_fixture_sequence_blocks_until_the_snapshot_is_restored() {
    let f = correction_fixture(FixProv::ReplacementHead, false).await;

    // Case 7: no snapshot anywhere — the gate must not invent a baseline; it blocks and
    // names the recovery action.
    let missing = f.blockers().await;
    assert!(
        missing.iter().any(|b| b.contains("already accepted") && b.contains("create_spec_change_snapshot")),
        "the live sequence without a snapshot must be blocked: {missing:?}"
    );

    // The штатное recovery: the accepted snapshot is restored (as done for c678da40).
    sqlx::query("INSERT INTO spec_change_snapshot (spec_change_id, repo_id, base_sha, taken_at) VALUES ($1, $2, $3, now())")
        .bind(f.spec_change_id).bind(f.repo_id.as_uuid()).bind(f.main.to_string())
        .execute(&f.pool).await.unwrap();

    // Case 8: with the baseline restored, the unauthorized removal of the accepted
    // scenario is held by name — while the kept scenario is only demanded its evidence.
    let held = f.blockers().await;
    assert!(f.removed_blocker(&held).is_some(), "the restored snapshot must hold the unauthorized removal: {held:?}");
}

/// Case 9: the substantive authorization for the dropped scenario plus trusted exact-SHA
/// acceptance evidence for the kept one lets the ordinary Merge Gate pass — no exceptions,
/// no bypass.
#[tokio::test]
async fn authorization_plus_exact_sha_acceptance_passes_the_ordinary_gate() {
    let f = correction_fixture(FixProv::CurrentMr, true).await;

    // Parse both documents exactly as the gate does: parse_delta_file for the raw delta
    // file, then the gate's own document construction for spec::parse.
    let (candidate_deltas, _) = spec::parse_delta_file("trace-cap", FIX_AMENDED).unwrap();
    let candidate_delta = candidate_deltas.first().unwrap();
    let document = format!(
        "## Requirements\n### Requirement: {}\n<!-- id: {} -->\n{}\n",
        candidate_delta.name, candidate_delta.requirement_key, candidate_delta.text
    );
    let parsed = spec::parse("trace-cap", &document).unwrap();
    let req = &parsed.requirements[0];
    let kept = req.scenarios.iter().find(|s| s.name == "Kept obligation").unwrap();
    let scenario_key = spec::scenario_key(FIX_REQ, &req.text, &kept.name, &kept.text);
    let context = format!("acceptance/{scenario_key}/ci/gate");

    // The baseline side: the accepted document as the gate's baseline reader sees it.
    let (accepted_deltas, _) = spec::parse_delta_file("trace-cap", FIX_ACCEPTED).unwrap();
    let accepted_delta = accepted_deltas.first().unwrap();
    let accepted_document = format!(
        "## Requirements\n### Requirement: {}\n<!-- id: {} -->\n{}\n",
        accepted_delta.name, accepted_delta.requirement_key, accepted_delta.text
    );
    let accepted_parsed = spec::parse("trace-cap", &accepted_document).unwrap();
    let accepted_req = &accepted_parsed.requirements[0];
    let dropped = accepted_req.scenarios.iter().find(|s| s.name == "Dropped obligation").unwrap();

    // The substantive human authorization for the dropped scenario, pinned to every
    // coordinate (head, target base, branch, accepted baseline).
    let canonical_dropped = spec::scenario_identity::scenario_id(FIX_REQ, &dropped.name, &dropped.text);
    sqlx::query("INSERT INTO required_scenario_authorization (repo_id, merge_request_id, candidate_sha, target_base_sha, target_branch, baseline_sha, canonical_scenario_id, operation, rationale, authorized_by) VALUES ($1, $2, $3, $4, 'main', $5, $6, 'removed', $7, 'the-owner')")
        .bind(f.repo_id.as_uuid()).bind(f.mr_id).bind(f.head.to_string())
        .bind(f.seed_sha.to_string()).bind(f.seed_sha.to_string())
        .bind(&canonical_dropped)
        .bind("obligation deliberately retired for the live fixture")
        .execute(&f.pool).await.unwrap();

    // Trusted exact-SHA acceptance for the kept scenario: a real succeeded validation
    // execution on the head, and a check run whose details name it.
    let execution_id = Uuid::new_v4();
    let manifest = serde_json::json!({ "check_context": context });
    sqlx::query(
        "INSERT INTO validation_execution (id, repo_id, subject, implementation_sha, manifest, manifest_sha256, idempotency_key, status, stage) \
         VALUES ($1, $2, 'validation-runner', $3, $4, $5, $6, 'succeeded', 'terminal')",
    )
    .bind(execution_id).bind(f.repo_id.as_uuid()).bind(f.head.to_string())
    .bind(&manifest)
    .bind(Sha256::digest(manifest.to_string()).iter().map(|byte| format!("{byte:02x}")).collect::<String>())
    .bind(format!("validation-{}", Uuid::new_v4().simple()))
    .execute(&f.pool).await.unwrap();
    let canonical_kept = spec::scenario_identity::scenario_id(FIX_REQ, &kept.name, &kept.text);
    let verifications = spec::scenario_verifications(&kept.text);
    let fingerprint = spec::scenario_identity::scenario_fingerprint(
        FIX_REQ, &canonical_kept, &kept.name, &kept.text, true,
        &verifications.iter().map(|verification| spec::scenario_identity::FingerprintVerification {
            context: verification.context.clone(), command: verification.command.clone(),
        }).collect::<Vec<_>>(),
    );
    f.state.check_runs.upsert_check_run(
        f.repo_id, &f.head, &context,
        metadata::CheckStatus::Completed, Some(metadata::CheckConclusion::Success),
        serde_json::json!({
            "outcome": "success",
            "implementation_sha": f.head.to_string(),
            "requirement_id": FIX_REQ,
            "scenario_key": scenario_key,
            "canonical_scenario_id": canonical_kept,
            "scenario_fingerprint": fingerprint,
            "verification_context": "ci/gate",
            "command": "make gate",
            "task_id": f.agent_task_id.to_string(),
            "execution_id": execution_id,
        }),
        None, &[],
    ).await.unwrap();

    let blockers = f.blockers().await;
    assert!(blockers.is_empty(), "authorization + exact-SHA evidence must pass the ordinary gate: {blockers:?}");
}

/// Follow-up (owner finding 2026-12-11, REQ-SDEL-002): the two no-delta cases must be
/// distinguished in an ACCEPTED baseline — a file explicitly declaring "Normative
/// delta: none" is a legitimate no-delta correction and must not permanently block
/// every amendment of that change, while an unrecognized zero-row file stays
/// fail-closed. The same stub in a CANDIDATE tree stays fail-closed either way
/// (design D8, REQ-CAG-007).
#[tokio::test]
async fn accepted_no_delta_stubs_are_distinguished_from_unrecognized_baselines() {
    let f = correction_fixture(FixProv::CurrentMr, true).await;

    // Declared-none stub in the accepted baseline: tolerated, obligations still held.
    let tree = f.state.git_backend.write_tree_with_files(
        f.repo_id, f.seed_sha.clone(),
        &[git::FileOp::Write {
            path: format!("openspec/changes/{}/specs/stub-cap/spec.md", f.slug),
            mode: git::FileMode::Regular,
            content: b"# stub-cap Specification\n\n> Normative delta: none.\n".to_vec(),
        }],
    ).await.unwrap();
    let seed_with_stub = f.state.git_backend.create_commit(
        f.repo_id, tree, std::slice::from_ref(&f.seed_sha),
        git::Signature { name: "C".to_owned(), email: "c@example.invalid".to_owned() },
        "accepted declared-none stub",
    ).await.unwrap();
    let seed_with_stub = common::Oid::new(seed_with_stub.to_string()).unwrap();
    sqlx::query("UPDATE spec_change SET created_from_sha = $2 WHERE id = $1")
        .bind(f.spec_change_id).bind(seed_with_stub.to_string())
        .execute(&f.pool).await.unwrap();
    let held = f.blockers().await;
    assert!(
        !held.iter().any(|b| b.contains("carries no recognizable delta") || b.contains("declares no normative-delta exemption")),
        "a declared-none stub must not block amendments: {held:?}"
    );
    assert!(f.removed_blocker(&held).is_some(), "real obligations must still be held: {held:?}");

    // Unrecognized zero-row prose in the accepted baseline: fail-closed.
    let tree = f.state.git_backend.write_tree_with_files(
        f.repo_id, f.seed_sha.clone(),
        &[git::FileOp::Write {
            path: format!("openspec/changes/{}/specs/stub-cap/spec.md", f.slug),
            mode: git::FileMode::Regular,
            content: b"# stub-cap Specification\n\nSome prose without any declaration.\n".to_vec(),
        }],
    ).await.unwrap();
    let seed_unrecognized = f.state.git_backend.create_commit(
        f.repo_id, tree, std::slice::from_ref(&f.seed_sha),
        git::Signature { name: "C".to_owned(), email: "c@example.invalid".to_owned() },
        "accepted unrecognized prose",
    ).await.unwrap();
    let seed_unrecognized = common::Oid::new(seed_unrecognized.to_string()).unwrap();
    sqlx::query("UPDATE spec_change SET created_from_sha = $2 WHERE id = $1")
        .bind(f.spec_change_id).bind(seed_unrecognized.to_string())
        .execute(&f.pool).await.unwrap();
    let blocked = f.blockers().await;
    assert!(
        blocked.iter().any(|b| b.contains("declares no normative-delta exemption")),
        "an unrecognized zero-row accepted file must fail closed: {blocked:?}"
    );
}

/// Consolidation/archive regression suite (CAG defect 1a6c3a1c): moving a required
/// obligation from an accepted change delta into the canonical specification must not be
/// classified as a removal when identity, fingerprint, requiredness and verify binding are
/// preserved. The archive copy is never normative.
mod consolidation_archive_tests {
    use super::*;

    const REQ: &str = "REQ-CAG-CONS-001";
    const CAP: &str = "trace-cap";
    const SLUG: &str = "consolidation-fixture";

    struct Fx {
        state: crate::state::AppState,
        pool: sqlx::PgPool,
        repo_id: common::RepoId,
        mr_id: Uuid,
        main: common::Oid,
        head: common::Oid,
        _repo_root: tempfile::TempDir,
    }

    fn scenario(name: &str, required: bool, body: &str, context: &str, command: &str) -> String {
        let marker = if required { "required" } else { "optional" };
        format!(
            "#### Scenario: {name}\n<!-- acceptance: {marker} -->\n<!-- verify: context={context}; command={command} -->\n{body}"
        )
    }

    fn requirement(scenarios: &[String]) -> String {
        format!(
            "### Requirement: Consolidated obligation\n<!-- id: {REQ} -->\nThe platform MUST preserve consolidated normative obligations.\n\n{}",
            scenarios.join("\n\n")
        )
    }

    fn delta(scenarios: &[String]) -> String {
        format!("## ADDED Requirements\n\n{}", requirement(scenarios))
    }

    fn canonical(scenarios: &[String]) -> String {
        format!(
            "# {CAP} Specification\n\n## Purpose\nConsolidated obligations remain normative.\n\n## Requirements\n\n{}",
            requirement(scenarios)
        )
    }

    fn alpha() -> String {
        scenario(
            "Alpha",
            true,
            "- **WHEN** alpha\n- **THEN** holds",
            "ci/alpha",
            "cargo test alpha",
        )
    }

    fn beta() -> String {
        scenario(
            "Beta",
            true,
            "- **WHEN** beta\n- **THEN** holds",
            "ci/beta",
            "cargo test beta",
        )
    }

    async fn fixture(
        baseline_delta: &str,
        candidate_delta: Option<&str>,
        archive_delta: Option<&str>,
        canonical_spec: Option<&str>,
    ) -> Fx {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(
                org_id,
                None,
                "CAG Consolidation",
                common::OrgSlug::new(format!("cag_cons_{}", Uuid::new_v4().simple())).unwrap(),
            )
            .await
            .unwrap();
        let repo_id = create_repo_in_org(
            &state,
            org_id,
            &format!("cag-cons-{}", Uuid::new_v4().simple()),
        )
        .await;
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;
        let main =
            crate::merge_requests::resolve_branch_tip(state.git_backend.as_ref(), repo_id, "main")
                .await
                .unwrap();
        let change_path = format!("openspec/changes/{SLUG}/specs/{CAP}/spec.md");
        let canonical_path = format!("openspec/specs/{CAP}/spec.md");
        let archive_path = format!("openspec/changes/archive/2026-12-12-{SLUG}/specs/{CAP}/spec.md");
        let baseline_tree = state
            .git_backend
            .write_tree_with_files(
                repo_id,
                main.clone(),
                &[git::FileOp::Write {
                    path: change_path.clone(),
                    mode: git::FileMode::Regular,
                    content: baseline_delta.as_bytes().to_vec(),
                }],
            )
            .await
            .unwrap();
        let baseline = state
            .git_backend
            .create_commit(
                repo_id,
                baseline_tree,
                std::slice::from_ref(&main),
                git::Signature { name: "C".to_owned(), email: "c@example.invalid".to_owned() },
                "baseline",
            )
            .await
            .unwrap();
        let baseline = common::Oid::new(baseline.to_string()).unwrap();
        state
            .git_backend
            .update_ref(repo_id, "refs/heads/main", main.clone(), baseline.clone())
            .await
            .unwrap();

        let mut ops = Vec::new();
        match candidate_delta {
            Some(content) => ops.push(git::FileOp::Write {
                path: change_path,
                mode: git::FileMode::Regular,
                content: content.as_bytes().to_vec(),
            }),
            None => ops.push(git::FileOp::Delete { path: change_path }),
        }
        if let Some(content) = archive_delta {
            ops.push(git::FileOp::Write {
                path: archive_path,
                mode: git::FileMode::Regular,
                content: content.as_bytes().to_vec(),
            });
        }
        if let Some(content) = canonical_spec {
            ops.push(git::FileOp::Write {
                path: canonical_path,
                mode: git::FileMode::Regular,
                content: content.as_bytes().to_vec(),
            });
        }
        let head_tree = state
            .git_backend
            .write_tree_with_files(repo_id, baseline.clone(), &ops)
            .await
            .unwrap();
        let head = state
            .git_backend
            .create_commit(
                repo_id,
                head_tree,
                std::slice::from_ref(&baseline),
                git::Signature { name: "C".to_owned(), email: "c@example.invalid".to_owned() },
                "candidate",
            )
            .await
            .unwrap();
        let head = common::Oid::new(head.to_string()).unwrap();
        state
            .git_backend
            .update_ref(
                repo_id,
                "refs/heads/agent/consolidation",
                common::Oid::new("0".repeat(40)).unwrap(),
                head.clone(),
            )
            .await
            .unwrap();
        let mr_id = Uuid::new_v4();
        state
            .merge_requests
            .create(
                mr_id,
                repo_id,
                "main",
                repo_id,
                "agent/consolidation",
                "Consolidation candidate",
                "",
                "cag-agent",
                false,
                None,
            )
            .await
            .unwrap();

        let system_id = common::OrgId::new(Uuid::new_v4());
        sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')")
            .bind(system_id.as_uuid())
            .bind(format!("cons-system-{}", system_id.as_uuid()))
            .bind(format!("cons_sys_{}", &system_id.as_uuid().simple().to_string()[..16]))
            .execute(&pool).await.unwrap();
        let spec_change_id = Uuid::new_v4();
        let repository_change_id = Uuid::new_v4();
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)")
            .bind(repo_id.as_uuid()).bind(system_id.as_uuid()).bind(baseline.to_string())
            .execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, $4, $5)")
            .bind(spec_change_id).bind(system_id.as_uuid()).bind(repo_id.as_uuid()).bind(SLUG).bind(baseline.to_string())
            .execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_change_snapshot (spec_change_id, repo_id, base_sha, taken_at) VALUES ($1, $2, $3, now())")
            .bind(spec_change_id).bind(repo_id.as_uuid()).bind(baseline.to_string())
            .execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'IN_PROGRESS')")
            .bind(repository_change_id).bind(spec_change_id).bind(repo_id.as_uuid())
            .execute(&pool).await.unwrap();
        let agent_task_id = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_task (id, repo_id, title, author_subject, status, repository_change_id) VALUES ($1, $2, 'consolidation fixture', 'cag-agent', 'in_progress', $3)")
            .bind(agent_task_id).bind(repo_id.as_uuid()).bind(repository_change_id)
            .execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, repository_change_id, agent_task_id, merge_request_id) VALUES ($1, 'cag-agent', 'agent', 'open_merge_request', $2, $3, $4, $5)")
            .bind(repo_id.as_uuid()).bind(mr_id.to_string()).bind(repository_change_id).bind(agent_task_id).bind(mr_id)
            .execute(&pool).await.unwrap();

        Fx { state, pool, repo_id, mr_id, main: baseline, head, _repo_root: repo_root }
    }

    async fn blockers(fx: &Fx) -> Vec<String> {
        crate::spec_traceability::required_scenario_blockers(
            &fx.pool,
            fx.state.git_backend.as_ref(),
            fx.state.check_runs.as_ref(),
            fx.mr_id,
            fx.repo_id,
            &fx.head,
            "main",
        )
        .await
        .unwrap()
    }

    async fn retarget_fixture_to_release(fx: &Fx) {
        let release_ref = "refs/heads/release/2.4";
        fx.state.git_backend.update_ref(
            fx.repo_id,
            release_ref,
            common::Oid::new("0".repeat(40)).unwrap(),
            fx.head.clone(),
        ).await.unwrap();
        let (system_id, slug, created_from_sha): (Uuid, String, String) = sqlx::query_as(
            "SELECT sc.system_id, sc.slug, sc.created_from_sha FROM agent_provenance ap JOIN repository_change rc ON rc.id = ap.repository_change_id JOIN spec_change sc ON sc.id = rc.spec_change_id WHERE ap.merge_request_id = $1 ORDER BY ap.created_at DESC LIMIT 1",
        ).bind(fx.mr_id).fetch_one(&fx.pool).await.unwrap();
        let line_id: Uuid = sqlx::query_scalar(
            "INSERT INTO system_line (system_id, line_key) VALUES ($1, $2) RETURNING id",
        ).bind(system_id).bind(release_ref).fetch_one(&fx.pool).await.unwrap();
        let binding_id: Uuid = sqlx::query_scalar(
            "INSERT INTO system_line_binding_generation (line_id, repo_id, ref_name, observed_sha, is_current, continuity) VALUES ($1, $2, $3, $4, true, 'CONTINUOUS') RETURNING id",
        ).bind(line_id).bind(fx.repo_id.as_uuid()).bind(release_ref).bind(fx.head.as_str()).fetch_one(&fx.pool).await.unwrap();
        let spec_change_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha, line_id) VALUES ($1, $2, $3, $4, $5, $6)",
        ).bind(spec_change_id).bind(system_id).bind(fx.repo_id.as_uuid()).bind(slug).bind(created_from_sha).bind(line_id).execute(&fx.pool).await.unwrap();
        sqlx::query(
            "INSERT INTO spec_change_snapshot (spec_change_id, repo_id, base_sha, taken_at, target_ref, binding_generation_id) VALUES ($1, $2, $3, now(), $4, $5)",
        ).bind(spec_change_id).bind(fx.repo_id.as_uuid()).bind(fx.main.as_str()).bind(release_ref).bind(binding_id).execute(&fx.pool).await.unwrap();
        let repository_change_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'IN_PROGRESS')",
        ).bind(repository_change_id).bind(spec_change_id).bind(fx.repo_id.as_uuid()).execute(&fx.pool).await.unwrap();
        sqlx::query("UPDATE agent_provenance SET repository_change_id = $2 WHERE merge_request_id = $1")
            .bind(fx.mr_id).bind(repository_change_id).execute(&fx.pool).await.unwrap();
        sqlx::query("UPDATE merge_request SET target_branch = 'release/2.4' WHERE id = $1")
            .bind(fx.mr_id).execute(&fx.pool).await.unwrap();
    }

    #[tokio::test]
    async fn traceability_push_on_mr_source_projects_its_target_line() {
        let fx = fixture(&delta(&[alpha()]), None, Some(&delta(&[alpha()])), Some(&canonical(&[alpha()]))).await;
        retarget_fixture_to_release(&fx).await;
        let deps = crate::spec_traceability::TraceabilityDeps {
            db_pool: fx.pool.clone(),
            git_backend: fx.state.git_backend.clone(),
            check_runs: fx.state.check_runs.clone(),
            branch_protection: fx.state.branch_protection.clone(),
        };
        crate::spec_traceability::run_and_publish(&deps, fx.repo_id, &fx.head, "agent/consolidation").await.unwrap();
        let checks = fx.state.check_runs.list_check_runs(fx.repo_id, &fx.head).await.unwrap();
        assert!(checks.iter().all(|check| check.context != crate::spec_traceability::TRACEABILITY_CHECK_CONTEXT),
            "release traceability must not overwrite a shared Check Run: {checks:?}");
        let projection: (String, serde_json::Value) = sqlx::query_as(
            "SELECT target_ref, details FROM repository_change_check_projection \
             WHERE repo_id = $1 AND sha = $2 AND context = $3",
        )
        .bind(fx.repo_id.as_uuid())
        .bind(fx.head.as_str())
        .bind(crate::spec_traceability::TRACEABILITY_CHECK_CONTEXT)
        .fetch_one(&fx.pool)
        .await
        .unwrap();
        assert_eq!(projection.0, "refs/heads/release/2.4");
        assert_eq!(projection.1["target_ref"], "refs/heads/release/2.4");
        let gate_projection = crate::line_check_projection::for_merge_request(
            &fx.pool,
            fx.mr_id,
            fx.repo_id,
            &fx.head,
            "refs/heads/release/2.4",
            crate::spec_traceability::TRACEABILITY_CHECK_CONTEXT,
        ).await.unwrap();
        assert!(gate_projection.applicable);
        let gate_check = gate_projection.check.expect("the target change projection is used by Merge Gate");
        assert_eq!(gate_check.details["target_ref"], "refs/heads/release/2.4");
    }

    #[tokio::test]
    async fn unbound_same_sha_evidence_does_not_satisfy_a_release_change() {
        let canonical_spec = canonical(&[alpha()]);
        let fx = fixture(&delta(&[alpha()]), None, Some(&delta(&[alpha()])), Some(&canonical_spec)).await;
        record_evidence(&fx, &canonical_spec, &fx.head).await;
        retarget_fixture_to_release(&fx).await;

        let blockers = crate::spec_traceability::required_scenario_blockers(
            &fx.pool,
            fx.state.git_backend.as_ref(),
            fx.state.check_runs.as_ref(),
            fx.mr_id,
            fx.repo_id,
            &fx.head,
            "release/2.4",
        ).await.unwrap();
        assert!(
            blockers.iter().any(|reason| reason.contains("Alpha") && reason.contains("acceptance evidence")),
            "unbound same-SHA evidence from another line must not authorize release: {blockers:?}",
        );
    }

    async fn record_evidence(fx: &Fx, canonical_spec: &str, sha: &common::Oid) {
        let parsed = spec::parse(CAP, canonical_spec).unwrap();
        let allocation = spec::scenario_identity::ScenarioAllocation::default();
        for req in &parsed.requirements {
            for scenario in &req.scenarios {
                if !spec::scenario_requires_verification(&scenario.text) {
                    continue;
                }
                let verifications = spec::scenario_verifications(&scenario.text);
                let key = spec::scenario_key(req.id.as_str(), &req.text, &scenario.name, &scenario.text);
                let canonical = spec::scenario_identity::canonical_scenario_id(
                    req.id.as_str(), &scenario.name, &scenario.text, &allocation,
                );
                let fingerprint = spec::scenario_identity::scenario_fingerprint(
                    req.id.as_str(),
                    &canonical,
                    &scenario.name,
                    &scenario.text,
                    true,
                    &verifications.iter().map(|v| spec::scenario_identity::FingerprintVerification {
                        context: v.context.clone(), command: v.command.clone(),
                    }).collect::<Vec<_>>(),
                );
                for verification in verifications.iter().filter(|v| v.required) {
                    let context = format!("acceptance/{key}/{}", verification.context);
                    let execution_id = Uuid::new_v4();
                    let manifest = serde_json::json!({ "check_context": context });
                    sqlx::query("INSERT INTO validation_execution (id, repo_id, subject, implementation_sha, manifest, manifest_sha256, idempotency_key, status, stage, finished_at) VALUES ($1, $2, 'test', $3, $4, $5, $6, 'succeeded', 'terminal', now())")
                        .bind(execution_id).bind(fx.repo_id.as_uuid()).bind(sha.as_str()).bind(&manifest)
                        .bind(Sha256::digest(manifest.to_string()).iter().map(|b| format!("{b:02x}")).collect::<String>())
                        .bind(format!("test-{}", Uuid::new_v4().simple()))
                        .execute(&fx.pool).await.unwrap();
                    // EE-1 task 1.3 (REQ-UVE-009): a succeeded execution backs
                    // test-based evidence only with collected structured
                    // results — build a real manifest whose collected results
                    // contain the declared test identity as passed.
                    let filter = verification
                        .command
                        .as_deref()
                        .and_then(|c| c.split_whitespace().next_back())
                        .unwrap_or("consolidation_fixture_test")
                        .to_string();
                    let run_output = format!(
                        "running 1 test\ntest {filter} ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n"
                    );
                    let built = verification_results::build_manifest(
                        &execution_id.to_string(),
                        sha.as_str(),
                        "test",
                        "",
                        &[],
                        &[],
                        "",
                        1,
                        &run_output,
                        &[filter.clone()],
                        vec![verification_results::InvocationExpectation {
                            task_id: "consolidation-fixture".to_string(),
                            seq: 0,
                            command: verification.command.clone().unwrap_or_else(|| format!("cargo test --locked -p acc --lib {filter}")),
                            list_command: format!("cargo test --locked -p acc --lib {filter} -- --list"),
                            expected_identities: vec![filter.clone()],
                            complete: false,
                        }],
                    );
                    let manifest_json = serde_json::to_value(&built).unwrap();
                    let manifest_sha256 = verification_results::manifest_digest(&manifest_json);
                    sqlx::query("INSERT INTO verification_manifest (execution_id, candidate_sha, manifest, manifest_sha256, completeness, authenticity, provenance, independence_residual) VALUES ($1, $2, $3, $4, true, false, true, 'in-process harness (fixture residual)')")
                        .bind(execution_id).bind(sha.as_str()).bind(&manifest_json).bind(&manifest_sha256)
                        .execute(&fx.pool).await.unwrap();
                    fx.state.check_runs.upsert_check_run(
                        fx.repo_id,
                        sha,
                        &context,
                        metadata::CheckStatus::Completed,
                        Some(metadata::CheckConclusion::Success),
                        serde_json::json!({
                            "implementation_sha": sha.as_str(),
                            "requirement_id": req.id.as_str(),
                            "scenario_key": key,
                            "canonical_scenario_id": canonical,
                            "scenario_fingerprint": fingerprint,
                            "verification_context": verification.context,
                            "command": verification.command,
                            "task_id": "consolidation-fixture",
                            "execution_id": execution_id,
                        }),
                        None,
                        &[],
                    ).await.unwrap();
                }
            }
        }
    }

    #[tokio::test]
    async fn correct_consolidation_and_archive_is_not_a_removal() {
        let fx = fixture(&delta(&[alpha(), beta()]), None, Some(&delta(&[alpha(), beta()])), Some(&canonical(&[alpha(), beta()]))).await;
        record_evidence(&fx, &canonical(&[alpha(), beta()]), &fx.head).await;
        assert!(blockers(&fx).await.is_empty(), "{:?}", blockers(&fx).await);
    }

    #[tokio::test]
    async fn archive_without_consolidation_is_still_a_removal() {
        let fx = fixture(&delta(&[alpha()]), None, Some(&delta(&[alpha()])), None).await;
        let reasons = blockers(&fx).await;
        assert!(reasons.iter().any(|r| r.contains("is removed")), "{reasons:?}");
    }

    #[tokio::test]
    async fn losing_one_obligation_during_consolidation_is_a_removal() {
        let fx = fixture(&delta(&[alpha(), beta()]), None, Some(&delta(&[alpha(), beta()])), Some(&canonical(&[alpha()]))).await;
        let reasons = blockers(&fx).await;
        assert!(reasons.iter().any(|r| r.contains("is removed") && r.contains("Beta")), "{reasons:?}");
    }

    #[tokio::test]
    async fn downgrading_required_to_optional_during_consolidation_is_blocked() {
        let optional = scenario("Alpha", false, "- **WHEN** alpha\n- **THEN** holds", "ci/alpha", "cargo test alpha");
        let fx = fixture(&delta(&[alpha()]), None, Some(&delta(&[alpha()])), Some(&canonical(&[optional]))).await;
        let reasons = blockers(&fx).await;
        assert!(reasons.iter().any(|r| r.contains("downgraded")), "{reasons:?}");
    }

    #[tokio::test]
    async fn changed_fingerprint_or_verify_binding_is_modified_not_removed() {
        let changed = scenario("Alpha", true, "- **WHEN** alpha\n- **THEN** changed", "ci/alpha", "cargo test changed");
        let fx = fixture(&delta(&[alpha()]), None, Some(&delta(&[alpha()])), Some(&canonical(&[changed]))).await;
        let reasons = blockers(&fx).await;
        assert!(!reasons.iter().any(|r| r.contains("is removed")), "{reasons:?}");
        assert!(reasons.iter().any(|r| r.contains("acceptance evidence")), "{reasons:?}");
    }

    #[tokio::test]
    async fn ambiguous_canonical_identity_is_fail_closed() {
        let fx = fixture(&delta(&[alpha()]), None, Some(&delta(&[alpha()])), Some(&canonical(&[alpha(), alpha()]))).await;
        let reasons = blockers(&fx).await;
        assert!(
            reasons.iter().any(|r| r.contains("collides") || r.contains("ambiguous")),
            "{reasons:?}"
        );
    }

    #[tokio::test]
    async fn scenario_only_in_archive_is_not_normative() {
        let fx = fixture(&delta(&[alpha()]), None, Some(&delta(&[alpha()])), Some(&canonical(&[]))).await;
        let reasons = blockers(&fx).await;
        assert!(reasons.iter().any(|r| r.contains("is removed")), "{reasons:?}");
    }

    #[tokio::test]
    async fn ordinary_amendment_keeps_the_existing_semantics() {
        let fx = fixture(&delta(&[alpha()]), Some(&delta(&[alpha()])), None, None).await;
        record_evidence(&fx, &canonical(&[alpha()]), &fx.head).await;
        let reasons = blockers(&fx).await;
        assert!(!reasons.iter().any(|r| r.contains("is removed")), "{reasons:?}");
    }

    #[tokio::test]
    async fn acceptance_evidence_is_still_bound_to_the_exact_candidate_sha() {
        let fx = fixture(&delta(&[alpha()]), None, Some(&delta(&[alpha()])), Some(&canonical(&[alpha()]))).await;
        record_evidence(&fx, &canonical(&[alpha()]), &fx.main).await;
        let reasons = blockers(&fx).await;
        assert!(reasons.iter().any(|r| r.contains("acceptance evidence is stale")), "{reasons:?}");
    }
}
