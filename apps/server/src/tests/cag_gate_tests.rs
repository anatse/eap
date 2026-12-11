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
        other_branch.iter().any(|b| b.contains("Obligation relaxed") && b.contains("downgraded")),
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
undefined
