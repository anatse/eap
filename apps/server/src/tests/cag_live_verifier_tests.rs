//! CAG Stage B (REQ-CAG-010): the registered live fixture verifier. Each test drives
//! the real verifier against real git and a real database — the fixture's historical
//! artifacts are built here exactly once, then one fact is broken per negative case.

use super::*;
use sha2::{Digest, Sha256};

const FIXTURE_SLUG: &str = "cag-stage-b-live-fixture";
const LIVE_CONTEXT: &str = "cag-stage-b-live";
const SCENARIO_REMOVED: &str = "Обязательство фикстуры держится без авторизации";
const SCENARIO_KEPT: &str = "Обязательство фикстуры остаётся обязательным на amendment";

const FIXTURE_ACCEPTED: &str = "## ADDED Requirements\n\n### Requirement: Live fixture gate\n<!-- id: REQ-CAG-012 -->\nThe platform MUST hold the fixture obligations until a human authorization retires one of them.\n\n#### Scenario: Обязательство фикстуры держится без авторизации\n<!-- acceptance: required -->\n<!-- verify: context=ci/cag-gate-suite; command=cargo test --locked -p server cag_gate_tests:: -->\n- **WHEN** the fixture candidate keeps the scenario required without evidence\n- **THEN** the merge is blocked until the verification runs\n\n#### Scenario: Обязательство фикстуры остаётся обязательным на amendment\n<!-- acceptance: required -->\n<!-- verify: context=ci/cag-gate-suite; command=cargo test --locked -p server cag_gate_tests:: -->\n- **WHEN** the amendment keeps this scenario required\n- **THEN** the merge demands trusted acceptance evidence at the exact head SHA\n";
// The amendment rewrites the requirement prose (as the real Stage B fixture did) while
// leaving scenario B unchanged. Its content-derived evidence key therefore differs from
// the accepted baseline's, while the canonical identity and fingerprint stay stable.
const FIXTURE_AMENDED: &str = "## ADDED Requirements\n\n### Requirement: Live fixture gate\n<!-- id: REQ-CAG-012 -->\nThe amendment MUST keep the surviving fixture obligation and demand its acceptance evidence at the exact head SHA.\n\n#### Scenario: Обязательство фикстуры остаётся обязательным на amendment\n<!-- acceptance: required -->\n<!-- verify: context=ci/cag-gate-suite; command=cargo test --locked -p server cag_gate_tests:: -->\n- **WHEN** the amendment keeps this scenario required\n- **THEN** the merge demands trusted acceptance evidence at the exact head SHA\n";
const ACCEPTANCE: &str = "## ADDED Requirements\n\n### Requirement: Stage B live acceptance\n<!-- id: REQ-CAG-LIVE-001 -->\nThe platform MUST verify the live fixture on the acceptance candidate SHA.\n\n#### Scenario: Живой fixture-MR проходит обычный Merge Gate до acceptance\n<!-- acceptance: required -->\n<!-- verify: context=cag-stage-b-live; command=cargo test --locked -p server cag_stage_b::live_fixture_verifier -->\n- **WHEN** the live fixture verifier reads the merged fixture's real artifacts\n- **THEN** it records acceptance evidence at the acceptance head SHA\n";

struct LiveFixture {
    state: crate::state::AppState,
    pool: sqlx::PgPool,
    repo_id: common::RepoId,
    fixture_mr_id: Uuid,
    acceptance_mr_id: Uuid,
    seed_sha: common::Oid,
    candidate_sha: common::Oid,
    merge_sha: common::Oid,
    acceptance_sha: common::Oid,
    system_id: common::OrgId,
    fixture_spec_change_id: Uuid,
    fixture_repository_change_id: Uuid,
}

fn owner_signature() -> git::Signature {
    git::Signature {
        name: "Owner".to_owned(),
        email: "human-owner@platform.local".to_owned(),
    }
}

async fn commit_fixture_file(
    f: &LiveFixture,
    base: &common::Oid,
    content: &str,
    message: &str,
    signature: git::Signature,
) -> common::Oid {
    let tree = f
        .state
        .git_backend
        .write_tree_with_files(
            f.repo_id,
            base.clone(),
            &[git::FileOp::Write {
                path: format!("openspec/changes/{FIXTURE_SLUG}/specs/trace-cap/spec.md"),
                mode: git::FileMode::Regular,
                content: content.as_bytes().to_vec(),
            }],
        )
        .await
        .unwrap();
    let oid = f
        .state
        .git_backend
        .create_commit(
            f.repo_id,
            tree,
            std::slice::from_ref(base),
            signature,
            message,
        )
        .await
        .unwrap();
    common::Oid::new(oid.to_string()).unwrap()
}

fn parsed_scenario(content: &str, scenario_name: &str) -> (spec::Requirement, spec::Scenario) {
    let (deltas, _) = spec::parse_delta_file("trace-cap", content).unwrap();
    let delta = deltas.first().unwrap();
    let document = format!(
        "## Requirements\n### Requirement: {}\n<!-- id: {} -->\n{}\n",
        delta.name, delta.requirement_key, delta.text
    );
    let parsed = spec::parse("trace-cap", &document).unwrap();
    let requirement = parsed.requirements[0].clone();
    let scenario = requirement
        .scenarios
        .iter()
        .find(|scenario| scenario.name == scenario_name)
        .unwrap()
        .clone();
    (requirement, scenario)
}

fn scenario_key_of(content: &str, scenario_name: &str) -> String {
    let (requirement, scenario) = parsed_scenario(content, scenario_name);
    spec::scenario_key(
        requirement.id.as_str(),
        &requirement.text,
        &scenario.name,
        &scenario.text,
    )
}

fn canonical_id_of(content: &str, scenario_name: &str) -> String {
    let (requirement, scenario) = parsed_scenario(content, scenario_name);
    spec::scenario_identity::canonical_scenario_id(
        requirement.id.as_str(),
        &scenario.name,
        &scenario.text,
        &spec::scenario_identity::ScenarioAllocation::default(),
    )
}

fn fingerprint_of(content: &str, scenario_name: &str) -> String {
    let (requirement, scenario) = parsed_scenario(content, scenario_name);
    let verifications = spec::scenario_verifications(&scenario.text);
    let canonical = canonical_id_of(content, scenario_name);
    spec::scenario_identity::scenario_fingerprint(
        requirement.id.as_str(),
        &canonical,
        &scenario.name,
        &scenario.text,
        spec::scenario_requires_verification(&scenario.text),
        &verifications
            .iter()
            .map(|verification| spec::scenario_identity::FingerprintVerification {
                context: verification.context.clone(),
                command: verification.command.clone(),
            })
            .collect::<Vec<_>>(),
    )
}

async fn live_fixture() -> LiveFixture {
    let state = test_state_real_db(tempfile::tempdir().unwrap().path()).await;
    let pool = state.db_pool.clone();
    let org_id = common::OrgId::generate();
    state
        .organizations
        .create_organization(
            org_id,
            None,
            "CAG Live Fixture",
            common::OrgSlug::new(format!("cag_live_{}", Uuid::new_v4().simple())).unwrap(),
        )
        .await
        .unwrap();
    let repo_id = create_repo_in_org(
        &state,
        org_id,
        &format!("cag-live-{}", Uuid::new_v4().simple()),
    )
    .await;
    seed_bare_repo(&state.storage.repo_dir(repo_id)).await;
    let main =
        crate::merge_requests::resolve_branch_tip(state.git_backend.as_ref(), repo_id, "main")
            .await
            .unwrap();

    // The accepted baseline: both required fixture scenarios on the target branch.
    let seed_sha = commit_fixture_file(
        &LiveFixture {
            state: state.clone(),
            pool: pool.clone(),
            repo_id,
            fixture_mr_id: Uuid::nil(),
            acceptance_mr_id: Uuid::nil(),
            seed_sha: main.clone(),
            candidate_sha: main.clone(),
            merge_sha: main.clone(),
            acceptance_sha: main.clone(),
            system_id: org_id,
            fixture_spec_change_id: Uuid::nil(),
            fixture_repository_change_id: Uuid::nil(),
        },
        &main,
        FIXTURE_ACCEPTED,
        "seed merge: accepted fixture",
        git::Signature {
            name: "C".to_owned(),
            email: "c@example.invalid".to_owned(),
        },
    )
    .await;
    state
        .git_backend
        .update_ref(repo_id, "refs/heads/main", main.clone(), seed_sha.clone())
        .await
        .unwrap();

    // The fixture candidate retires scenario A and keeps B, exactly the amendment the
    // human authorization below names.
    let candidate_sha = commit_fixture_file(
        &LiveFixture {
            state: state.clone(),
            pool: pool.clone(),
            repo_id,
            fixture_mr_id: Uuid::nil(),
            acceptance_mr_id: Uuid::nil(),
            seed_sha: seed_sha.clone(),
            candidate_sha: seed_sha.clone(),
            merge_sha: seed_sha.clone(),
            acceptance_sha: seed_sha.clone(),
            system_id: org_id,
            fixture_spec_change_id: Uuid::nil(),
            fixture_repository_change_id: Uuid::nil(),
        },
        &seed_sha,
        FIXTURE_AMENDED,
        "amendment retires scenario A",
        git::Signature {
            name: "C".to_owned(),
            email: "c@example.invalid".to_owned(),
        },
    )
    .await;
    state
        .git_backend
        .update_ref(
            repo_id,
            "refs/heads/agent/fixture-candidate",
            common::Oid::new("0".repeat(40)).unwrap(),
            candidate_sha.clone(),
        )
        .await
        .unwrap();

    let fixture_mr_id = Uuid::new_v4();
    state
        .merge_requests
        .create(
            fixture_mr_id,
            repo_id,
            "main",
            repo_id,
            "agent/fixture-candidate",
            "CAG live fixture",
            "",
            "cag-agent",
            false,
            None,
        )
        .await
        .unwrap();

    // Registry: one System, the accepted fixture change and its repository lifecycle.
    let system_id = common::OrgId::new(Uuid::new_v4());
    sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')")
        .bind(system_id.as_uuid())
        .bind(format!("cag-live-system-{}", system_id.as_uuid()))
        .bind(format!("cag_live_sys_{}", &system_id.as_uuid().simple().to_string()[..16]))
        .execute(&pool)
        .await
        .unwrap();
    let fixture_spec_change_id = Uuid::new_v4();
    let fixture_repository_change_id = Uuid::new_v4();
    sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)")
        .bind(repo_id.as_uuid())
        .bind(system_id.as_uuid())
        .bind(seed_sha.to_string())
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, $4, $5)")
        .bind(fixture_spec_change_id)
        .bind(system_id.as_uuid())
        .bind(repo_id.as_uuid())
        .bind(FIXTURE_SLUG)
        .bind(seed_sha.to_string())
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'VERIFIED')")
        .bind(fixture_repository_change_id)
        .bind(fixture_spec_change_id)
        .bind(repo_id.as_uuid())
        .execute(&pool)
        .await
        .unwrap();
    let fixture_task_id = Uuid::new_v4();
    sqlx::query("INSERT INTO agent_task (id, repo_id, title, author_subject, status, repository_change_id) VALUES ($1, $2, 'CAG live fixture', 'cag-agent', 'in_progress', $3)")
        .bind(fixture_task_id)
        .bind(repo_id.as_uuid())
        .bind(fixture_repository_change_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, repository_change_id, agent_task_id, merge_request_id) VALUES ($1, 'cag-agent', 'agent', 'open_merge_request', $2, $3, $4, $5)")
        .bind(repo_id.as_uuid())
        .bind(fixture_mr_id.to_string())
        .bind(fixture_repository_change_id)
        .bind(fixture_task_id)
        .bind(fixture_mr_id)
        .execute(&pool)
        .await
        .unwrap();

    // Trusted exact-SHA acceptance for the kept scenario ON THE FIXTURE CANDIDATE.
    let kept_key = scenario_key_of(FIXTURE_AMENDED, SCENARIO_KEPT);
    let kept_context = format!("acceptance/{kept_key}/ci/cag-gate-suite");
    let execution_id = Uuid::new_v4();
    let manifest = serde_json::json!({ "check_context": kept_context });
    sqlx::query(
        "INSERT INTO validation_execution (id, repo_id, subject, implementation_sha, manifest, manifest_sha256, idempotency_key, status, stage) \
         VALUES ($1, $2, 'validation-runner', $3, $4, $5, $6, 'succeeded', 'terminal')",
    )
    .bind(execution_id)
    .bind(repo_id.as_uuid())
    .bind(candidate_sha.to_string())
    .bind(&manifest)
    .bind(Sha256::digest(manifest.to_string()).iter().map(|byte| format!("{byte:02x}")).collect::<String>())
    .bind(format!("validation-{}", Uuid::new_v4().simple()))
    .execute(&pool)
    .await
    .unwrap();
    state
        .check_runs
        .upsert_check_run(
            repo_id,
            &candidate_sha,
            &kept_context,
            metadata::CheckStatus::Completed,
            Some(metadata::CheckConclusion::Success),
            serde_json::json!({ "outcome": "success" }),
            None,
            &[],
        )
        .await
        .unwrap();

    // The substantive human authorization pinned to every coordinate, created before the
    // merge below.
    let removed_key = canonical_id_of(FIXTURE_ACCEPTED, SCENARIO_REMOVED);
    sqlx::query("INSERT INTO required_scenario_authorization (repo_id, merge_request_id, candidate_sha, target_base_sha, target_branch, baseline_sha, canonical_scenario_id, operation, rationale, authorized_by) VALUES ($1, $2, $3, $4, 'main', $5, $6, 'removed', $7, 'human-owner')")
        .bind(repo_id.as_uuid())
        .bind(fixture_mr_id)
        .bind(candidate_sha.to_string())
        .bind(seed_sha.to_string())
        .bind(seed_sha.to_string())
        .bind(&removed_key)
        .bind("obligation deliberately retired by the Stage B live fixture")
        .execute(&pool)
        .await
        .unwrap();

    // The ordinary merge: a real two-parent merge commit whose second parent is the
    // fixture candidate and whose tree is the candidate's own tree.
    let candidate_tree = state
        .git_backend
        .write_tree_with_files(repo_id, candidate_sha.clone(), &[])
        .await
        .unwrap();
    let merge = state
        .git_backend
        .create_commit(
            repo_id,
            candidate_tree,
            &[seed_sha.clone(), candidate_sha.clone()],
            owner_signature(),
            "merge the live fixture through the ordinary gate",
        )
        .await
        .unwrap();
    let merge_sha = common::Oid::new(merge.to_string()).unwrap();
    state
        .git_backend
        .update_ref(
            repo_id,
            "refs/heads/main",
            seed_sha.clone(),
            merge_sha.clone(),
        )
        .await
        .unwrap();
    state
        .merge_requests
        .merge_into(fixture_mr_id, merge_sha.clone())
        .await
        .unwrap();
    // The projection updates at merge: the change is MERGED and pinned to the merge commit.
    sqlx::query("UPDATE repository_change SET status = 'MERGED' WHERE id = $1")
        .bind(fixture_repository_change_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE spec_change SET created_from_sha = $2 WHERE id = $1")
        .bind(fixture_spec_change_id)
        .bind(merge_sha.to_string())
        .execute(&pool)
        .await
        .unwrap();

    // The acceptance MR: a new change carrying the live scenario, submitted AFTER the
    // fixture merge, on its own source branch.
    let tree = state
        .git_backend
        .write_tree_with_files(
            repo_id,
            merge_sha.clone(),
            &[git::FileOp::Write {
                path: "openspec/changes/cag-stage-b-acceptance-live/specs/trace-cap/spec.md"
                    .to_owned(),
                mode: git::FileMode::Regular,
                content: ACCEPTANCE.as_bytes().to_vec(),
            }],
        )
        .await
        .unwrap();
    let acceptance_sha = state
        .git_backend
        .create_commit(
            repo_id,
            tree,
            std::slice::from_ref(&merge_sha),
            git::Signature {
                name: "C".to_owned(),
                email: "c@example.invalid".to_owned(),
            },
            "Stage B acceptance candidate",
        )
        .await
        .unwrap();
    let acceptance_sha = common::Oid::new(acceptance_sha.to_string()).unwrap();
    state
        .git_backend
        .update_ref(
            repo_id,
            "refs/heads/agent/acceptance",
            common::Oid::new("0".repeat(40)).unwrap(),
            acceptance_sha.clone(),
        )
        .await
        .unwrap();
    let acceptance_mr_id = Uuid::new_v4();
    state
        .merge_requests
        .create(
            acceptance_mr_id,
            repo_id,
            "main",
            repo_id,
            "agent/acceptance",
            "Stage B acceptance",
            "",
            "cag-agent",
            false,
            None,
        )
        .await
        .unwrap();
    let acceptance_spec_change_id = Uuid::new_v4();
    let acceptance_repository_change_id = Uuid::new_v4();
    sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'cag-stage-b-acceptance-live', $4)")
        .bind(acceptance_spec_change_id)
        .bind(system_id.as_uuid())
        .bind(repo_id.as_uuid())
        .bind(acceptance_sha.to_string())
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'IN_PROGRESS')")
        .bind(acceptance_repository_change_id)
        .bind(acceptance_spec_change_id)
        .bind(repo_id.as_uuid())
        .execute(&pool)
        .await
        .unwrap();
    let acceptance_task_id = Uuid::new_v4();
    sqlx::query("INSERT INTO agent_task (id, repo_id, title, author_subject, status, repository_change_id) VALUES ($1, $2, 'Stage B acceptance', 'cag-agent', 'in_progress', $3)")
        .bind(acceptance_task_id)
        .bind(repo_id.as_uuid())
        .bind(acceptance_repository_change_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, repository_change_id, agent_task_id, merge_request_id) VALUES ($1, 'cag-agent', 'agent', 'open_merge_request', $2, $3, $4, $5)")
        .bind(repo_id.as_uuid())
        .bind(acceptance_mr_id.to_string())
        .bind(acceptance_repository_change_id)
        .bind(acceptance_task_id)
        .bind(acceptance_mr_id)
        .execute(&pool)
        .await
        .unwrap();

    LiveFixture {
        state,
        pool,
        repo_id,
        fixture_mr_id,
        acceptance_mr_id,
        seed_sha,
        candidate_sha,
        merge_sha,
        acceptance_sha,
        system_id,
        fixture_spec_change_id,
        fixture_repository_change_id,
    }
}

impl LiveFixture {
    async fn verify(&self) -> crate::cag_live_verifier::Verdict {
        crate::cag_live_verifier::verify_and_record(
            &self.state,
            self.repo_id,
            self.acceptance_mr_id,
        )
        .await
        .unwrap()
    }

    async fn blockers_at(&self, sha: &common::Oid) -> Vec<String> {
        crate::spec_traceability::required_scenario_blockers(
            &self.pool,
            self.state.git_backend.as_ref(),
            self.state.check_runs.as_ref(),
            self.acceptance_mr_id,
            self.repo_id,
            sha,
            "main",
        )
        .await
        .unwrap()
    }
}

/// Positive: the complete, consistent historical set yields a passing verdict AND the
/// ordinary gate accepts the evidence on the acceptance head SHA. Before the verifier's
/// execution row the gate blocks; after it the gate passes.
#[tokio::test]
async fn live_fixture_verifier_records_gate_trusted_acceptance() {
    let f = live_fixture().await;

    // Regression (owner finding 2026-12-12): the amendment rewrites the requirement prose,
    // so the baseline and candidate evidence keys differ although the scenario itself is
    // the same obligation. The verifier must key on the historical candidate, never the
    // baseline — otherwise it looks for evidence that can never exist.
    let baseline_key = scenario_key_of(FIXTURE_ACCEPTED, SCENARIO_KEPT);
    let candidate_key = scenario_key_of(FIXTURE_AMENDED, SCENARIO_KEPT);
    assert_ne!(
        baseline_key, candidate_key,
        "the fixture must exercise two different evidence keys"
    );
    assert_eq!(
        canonical_id_of(FIXTURE_ACCEPTED, SCENARIO_KEPT),
        canonical_id_of(FIXTURE_AMENDED, SCENARIO_KEPT),
        "the scenario keeps one canonical identity across the amendment"
    );
    assert_eq!(
        fingerprint_of(FIXTURE_ACCEPTED, SCENARIO_KEPT),
        fingerprint_of(FIXTURE_AMENDED, SCENARIO_KEPT),
        "the scenario keeps one normative fingerprint across the amendment"
    );
    let baseline_context = format!("acceptance/{baseline_key}/ci/cag-gate-suite");
    let candidate_context = format!("acceptance/{candidate_key}/ci/cag-gate-suite");
    let baseline_checks: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM mr_status_check WHERE repo_id = $1 AND sha = $2 AND context = $3",
    )
    .bind(f.repo_id.as_uuid())
    .bind(f.candidate_sha.to_string())
    .bind(&baseline_context)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    let candidate_checks: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM mr_status_check WHERE repo_id = $1 AND sha = $2 AND context = $3",
    )
    .bind(f.repo_id.as_uuid())
    .bind(f.candidate_sha.to_string())
    .bind(&candidate_context)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(baseline_checks, 0, "no trusted evidence exists under the baseline key");
    assert_eq!(candidate_checks, 1, "the trusted evidence exists only under the candidate key");

    let before = f.blockers_at(&f.acceptance_sha).await;
    assert!(
        before
            .iter()
            .any(|b| b.contains("Живой fixture-MR проходит обычный Merge Gate до acceptance")),
        "without the verifier's execution row the gate must block: {before:?}"
    );

    let verdict = f.verify().await;
    assert!(
        verdict.passed,
        "every historical fact is consistent: {:?}",
        verdict.gaps
    );
    assert_eq!(verdict.acceptance_sha, f.acceptance_sha.to_string());
    assert!(verdict.check_context.contains(LIVE_CONTEXT));

    // The evidence is pinned to the acceptance head SHA, and the gate now passes the
    // live scenario with no exceptions.
    let (sha, status): (String, String) = sqlx::query_as(
        "SELECT implementation_sha, status FROM validation_execution \
         WHERE repo_id = $1 AND manifest->>'check_context' = $2",
    )
    .bind(f.repo_id.as_uuid())
    .bind(&verdict.check_context)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(sha, f.acceptance_sha.to_string());
    assert_eq!(status, "succeeded");

    let after = f.blockers_at(&f.acceptance_sha).await;
    assert!(
        after.is_empty(),
        "the verifier evidence must satisfy the ordinary gate: {after:?}"
    );
}

/// (a) No authorization row: the lift has no human grant, so the verifier fails.
#[tokio::test]
async fn live_fixture_verifier_requires_an_authorization_row() {
    let f = live_fixture().await;
    sqlx::query("DELETE FROM required_scenario_authorization WHERE merge_request_id = $1")
        .bind(f.fixture_mr_id)
        .execute(&f.pool)
        .await
        .unwrap();
    let verdict = f.verify().await;
    assert!(!verdict.passed);
    assert!(
        verdict
            .gaps
            .iter()
            .any(|gap| gap.contains("authorizations")),
        "{:?}",
        verdict.gaps
    );
}

/// (b) The authorization was issued by someone other than the human who merged.
#[tokio::test]
async fn live_fixture_verifier_requires_the_merging_human_as_actor() {
    let f = live_fixture().await;
    sqlx::query("UPDATE required_scenario_authorization SET authorized_by = 'someone-else' WHERE merge_request_id = $1")
        .bind(f.fixture_mr_id)
        .execute(&f.pool)
        .await
        .unwrap();
    let verdict = f.verify().await;
    assert!(!verdict.passed);
    assert!(
        verdict.gaps.iter().any(|gap| gap.contains("issued by")),
        "{:?}",
        verdict.gaps
    );
}

/// (c) A downgrade authorization does not lift a removal.
#[tokio::test]
async fn live_fixture_verifier_requires_the_removed_operation() {
    let f = live_fixture().await;
    sqlx::query("UPDATE required_scenario_authorization SET operation = 'downgraded' WHERE merge_request_id = $1")
        .bind(f.fixture_mr_id)
        .execute(&f.pool)
        .await
        .unwrap();
    let verdict = f.verify().await;
    assert!(!verdict.passed);
    assert!(
        verdict.gaps.iter().any(|gap| gap.contains("operation")),
        "{:?}",
        verdict.gaps
    );
}

/// (d) Every pinned coordinate is checked: candidate, target base, target branch and
/// accepted baseline.
#[tokio::test]
async fn live_fixture_verifier_requires_matching_pinned_coordinates() {
    let f = live_fixture().await;

    sqlx::query(
        "UPDATE required_scenario_authorization SET candidate_sha = $2 WHERE merge_request_id = $1",
    )
    .bind(f.fixture_mr_id)
    .bind(f.seed_sha.to_string())
    .execute(&f.pool)
    .await
    .unwrap();
    assert!(
        !f.verify().await.passed,
        "a different candidate SHA must fail"
    );
    sqlx::query(
        "UPDATE required_scenario_authorization SET candidate_sha = $2 WHERE merge_request_id = $1",
    )
    .bind(f.fixture_mr_id)
    .bind(f.candidate_sha.to_string())
    .execute(&f.pool)
    .await
    .unwrap();

    sqlx::query("UPDATE required_scenario_authorization SET target_base_sha = $2 WHERE merge_request_id = $1")
        .bind(f.fixture_mr_id)
        .bind(f.merge_sha.to_string())
        .execute(&f.pool)
        .await
        .unwrap();
    assert!(
        !f.verify().await.passed,
        "a different target base must fail"
    );
    sqlx::query("UPDATE required_scenario_authorization SET target_base_sha = $2 WHERE merge_request_id = $1")
        .bind(f.fixture_mr_id)
        .bind(f.seed_sha.to_string())
        .execute(&f.pool)
        .await
        .unwrap();

    sqlx::query("UPDATE required_scenario_authorization SET target_branch = 'release/1' WHERE merge_request_id = $1")
        .bind(f.fixture_mr_id)
        .execute(&f.pool)
        .await
        .unwrap();
    assert!(
        !f.verify().await.passed,
        "a different target branch must fail"
    );
    sqlx::query("UPDATE required_scenario_authorization SET target_branch = 'main' WHERE merge_request_id = $1")
        .bind(f.fixture_mr_id)
        .execute(&f.pool)
        .await
        .unwrap();

    sqlx::query(
        "UPDATE required_scenario_authorization SET baseline_sha = $2 WHERE merge_request_id = $1",
    )
    .bind(f.fixture_mr_id)
    .bind(f.merge_sha.to_string())
    .execute(&f.pool)
    .await
    .unwrap();
    assert!(
        !f.verify().await.passed,
        "a different accepted baseline must fail"
    );
}

/// (e) No acceptance evidence for kept scenario B at all.
#[tokio::test]
async fn live_fixture_verifier_requires_trusted_acceptance_for_kept_scenario() {
    let f = live_fixture().await;
    sqlx::query("DELETE FROM validation_execution WHERE repo_id = $1 AND implementation_sha = $2")
        .bind(f.repo_id.as_uuid())
        .bind(f.candidate_sha.to_string())
        .execute(&f.pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM mr_status_check WHERE repo_id = $1 AND sha = $2")
        .bind(f.repo_id.as_uuid())
        .bind(f.candidate_sha.to_string())
        .execute(&f.pool)
        .await
        .unwrap();
    let verdict = f.verify().await;
    assert!(!verdict.passed);
    assert!(
        verdict
            .gaps
            .iter()
            .any(|gap| gap.contains("no successful acceptance check")),
        "{:?}",
        verdict.gaps
    );
}

/// (f) Acceptance B exists, but for a different SHA: it does not prove the candidate.
#[tokio::test]
async fn live_fixture_verifier_rejects_acceptance_for_a_different_sha() {
    let f = live_fixture().await;
    sqlx::query("UPDATE validation_execution SET implementation_sha = $3 WHERE repo_id = $1 AND implementation_sha = $2")
        .bind(f.repo_id.as_uuid())
        .bind(f.candidate_sha.to_string())
        .bind(f.seed_sha.to_string())
        .execute(&f.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE mr_status_check SET sha = $3 WHERE repo_id = $1 AND sha = $2")
        .bind(f.repo_id.as_uuid())
        .bind(f.candidate_sha.to_string())
        .bind(f.seed_sha.to_string())
        .execute(&f.pool)
        .await
        .unwrap();
    let verdict = f.verify().await;
    assert!(!verdict.passed);
    assert!(
        verdict
            .gaps
            .iter()
            .any(|gap| gap.contains("no successful acceptance check")),
        "{:?}",
        verdict.gaps
    );
}

/// (g) An unmerged fixture MR, or a merge_commit_oid that is not a two-parent merge.
#[tokio::test]
async fn live_fixture_verifier_requires_a_merged_fixture_with_a_real_merge_commit() {
    let f = live_fixture().await;
    sqlx::query("UPDATE merge_request SET status = 'open', merged_at = NULL, merge_commit_oid = NULL WHERE id = $1")
        .bind(f.fixture_mr_id)
        .execute(&f.pool)
        .await
        .unwrap();
    let not_merged = f.verify().await;
    assert!(!not_merged.passed);
    assert!(
        not_merged.gaps.iter().any(|gap| gap.contains("not merged")),
        "{:?}",
        not_merged.gaps
    );

    // A normal commit (one parent) is not the fixture's merge commit.
    sqlx::query("UPDATE merge_request SET status = 'merged', merged_at = now(), merge_commit_oid = $2 WHERE id = $1")
        .bind(f.fixture_mr_id)
        .bind(f.seed_sha.to_string())
        .execute(&f.pool)
        .await
        .unwrap();
    let not_a_merge = f.verify().await;
    assert!(!not_a_merge.passed);
    assert!(
        not_a_merge.gaps.iter().any(|gap| gap.contains("parents")),
        "{:?}",
        not_a_merge.gaps
    );
}

/// (h) The merge tree must keep scenario B unchanged: removed, downgraded and
/// fingerprint-changed variants each fail.
#[tokio::test]
async fn live_fixture_verifier_requires_the_merge_tree_to_keep_scenario_b() {
    let f = live_fixture().await;
    let base = FIXTURE_ACCEPTED;

    let removed = "## ADDED Requirements\n\n### Requirement: Live fixture gate\n<!-- id: REQ-CAG-012 -->\nThe platform MUST hold the fixture obligations until a human authorization retires one of them.\n";
    assert!(
        !f.verify_with_merge_tree(removed).await.passed,
        "a merge tree without scenario B must fail"
    );

    let downgraded = FIXTURE_AMENDED.replace(
        "<!-- acceptance: required -->",
        "<!-- acceptance: optional -->",
    );
    assert!(
        !f.verify_with_merge_tree(&downgraded).await.passed,
        "a merge tree that downgrades scenario B must fail"
    );

    let changed = base.replace(
        "THEN** the merge demands trusted acceptance evidence",
        "THEN** the merge demands a human note",
    );
    assert!(
        !f.verify_with_merge_tree(&changed).await.passed,
        "a merge tree that changes scenario B's content must fail"
    );
}

impl LiveFixture {
    async fn verify_with_merge_tree(&self, content: &str) -> crate::cag_live_verifier::Verdict {
        let tree = self
            .state
            .git_backend
            .write_tree_with_files(
                self.repo_id,
                self.candidate_sha.clone(),
                &[git::FileOp::Write {
                    path: format!("openspec/changes/{FIXTURE_SLUG}/specs/trace-cap/spec.md"),
                    mode: git::FileMode::Regular,
                    content: content.as_bytes().to_vec(),
                }],
            )
            .await
            .unwrap();
        let merge = self
            .state
            .git_backend
            .create_commit(
                self.repo_id,
                tree,
                &[self.seed_sha.clone(), self.candidate_sha.clone()],
                owner_signature(),
                "merge tree variant",
            )
            .await
            .unwrap();
        let merge = common::Oid::new(merge.to_string()).unwrap();
        sqlx::query("UPDATE merge_request SET merge_commit_oid = $2 WHERE id = $1")
            .bind(self.fixture_mr_id)
            .bind(merge.to_string())
            .execute(&self.pool)
            .await
            .unwrap();
        // Keep the projection consistent with the variant so the merge-tree fact is the
        // one under test.
        sqlx::query("UPDATE spec_change SET created_from_sha = $2 WHERE id = $1")
            .bind(self.fixture_spec_change_id)
            .bind(merge.to_string())
            .execute(&self.pool)
            .await
            .unwrap();
        self.verify().await
    }
}

/// (i) A check run claiming success without a trusted validation execution is forged.
#[tokio::test]
async fn live_fixture_verifier_rejects_a_forged_check_run() {
    let f = live_fixture().await;
    sqlx::query("DELETE FROM validation_execution WHERE repo_id = $1 AND implementation_sha = $2")
        .bind(f.repo_id.as_uuid())
        .bind(f.candidate_sha.to_string())
        .execute(&f.pool)
        .await
        .unwrap();
    let verdict = f.verify().await;
    assert!(!verdict.passed);
    assert!(
        verdict
            .gaps
            .iter()
            .any(|gap| gap.contains("forged evidence")),
        "{:?}",
        verdict.gaps
    );
}

/// (j) The API takes no SHA: evidence is pinned to the acceptance head it resolved, and
/// moving that head leaves the old evidence stale.
#[tokio::test]
async fn live_fixture_verifier_cannot_be_pinned_to_another_candidate() {
    let f = live_fixture().await;
    let verdict = f.verify().await;
    assert!(verdict.passed);
    assert_eq!(verdict.acceptance_sha, f.acceptance_sha.to_string());

    let tree = f
        .state
        .git_backend
        .write_tree_with_files(
            f.repo_id,
            f.acceptance_sha.clone(),
            &[git::FileOp::Write {
                path: "openspec/changes/cag-stage-b-acceptance-live/notes.md".to_owned(),
                mode: git::FileMode::Regular,
                content: b"a new head\n".to_vec(),
            }],
        )
        .await
        .unwrap();
    let new_head = f
        .state
        .git_backend
        .create_commit(
            f.repo_id,
            tree,
            std::slice::from_ref(&f.acceptance_sha),
            git::Signature {
                name: "C".to_owned(),
                email: "c@example.invalid".to_owned(),
            },
            "move the acceptance head after the evidence",
        )
        .await
        .unwrap();
    let new_head = common::Oid::new(new_head.to_string()).unwrap();
    f.state
        .git_backend
        .update_ref(
            f.repo_id,
            "refs/heads/agent/acceptance",
            f.acceptance_sha.clone(),
            new_head.clone(),
        )
        .await
        .unwrap();
    let stale = f.blockers_at(&new_head).await;
    assert!(
        stale
            .iter()
            .any(|b| b.contains("Живой fixture-MR проходит обычный Merge Gate до acceptance")),
        "evidence for another SHA must not satisfy the gate: {stale:?}"
    );
}

/// (k) Idempotent per (repo, sha, context): re-running updates the one row, recomputes
/// from artifacts (a fixed fact changes the verdict) and still fails while a fact is wrong.
#[tokio::test]
async fn live_fixture_verifier_is_idempotent_and_recomputes() {
    let f = live_fixture().await;
    sqlx::query("UPDATE required_scenario_authorization SET authorized_by = 'someone-else' WHERE merge_request_id = $1")
        .bind(f.fixture_mr_id)
        .execute(&f.pool)
        .await
        .unwrap();

    let first = f.verify().await;
    let second = f.verify().await;
    assert!(!first.passed && !second.passed);

    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM validation_execution WHERE repo_id = $1 AND implementation_sha = $2 AND manifest->>'check_context' = $3",
    )
    .bind(f.repo_id.as_uuid())
    .bind(f.acceptance_sha.to_string())
    .bind(&first.check_context)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(
        count, 1,
        "a re-run must not append a duplicate execution row"
    );

    // Fixing the artifact changes the recomputed verdict; the same row is updated.
    sqlx::query("UPDATE required_scenario_authorization SET authorized_by = 'human-owner' WHERE merge_request_id = $1")
        .bind(f.fixture_mr_id)
        .execute(&f.pool)
        .await
        .unwrap();
    let fixed = f.verify().await;
    assert!(fixed.passed, "{:?}", fixed.gaps);
    let (count_after, status): (i64, String) = sqlx::query_as(
        "SELECT count(*), max(status) FROM validation_execution WHERE repo_id = $1 AND implementation_sha = $2 AND manifest->>'check_context' = $3",
    )
    .bind(f.repo_id.as_uuid())
    .bind(f.acceptance_sha.to_string())
    .bind(&fixed.check_context)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert_eq!(count_after, 1);
    assert_eq!(status, "succeeded");

    let _ = (f.system_id, f.fixture_repository_change_id);
}

/// (l) The reserved live context cannot be self-attested: replacing the verifier's own
/// execution with a repository-validation row of the SAME id and context — leaving the
/// verifier's fully-formed check run untouched — must still leave the obligation held,
/// because only the producer marker can speak for the reserved context.
#[tokio::test]
async fn live_fixture_verifier_context_cannot_be_self_attested_by_a_repository_validation() {
    let f = live_fixture().await;
    let verdict = f.verify().await;
    assert!(verdict.passed, "{:?}", verdict.gaps);

    sqlx::query("DELETE FROM validation_execution WHERE id = $1")
        .bind(verdict.execution_id)
        .execute(&f.pool)
        .await
        .unwrap();

    let manifest = serde_json::json!({ "check_context": verdict.check_context });
    sqlx::query(
        "INSERT INTO validation_execution (id, repo_id, subject, implementation_sha, manifest, manifest_sha256, idempotency_key, status, stage) \
         VALUES ($1, $2, 'validation-runner', $3, $4, $5, $6, 'succeeded', 'terminal')",
    )
    .bind(verdict.execution_id)
    .bind(f.repo_id.as_uuid())
    .bind(f.acceptance_sha.to_string())
    .bind(&manifest)
    .bind(Sha256::digest(manifest.to_string()).iter().map(|byte| format!("{byte:02x}")).collect::<String>())
    .bind(format!("validation-{}", Uuid::new_v4().simple()))
    .execute(&f.pool)
    .await
    .unwrap();

    let blocked = f.blockers_at(&f.acceptance_sha).await;
    assert!(
        blocked.iter().any(|b| b.contains("Живой fixture-MR проходит обычный Merge Gate до acceptance")),
        "a repository validation must not speak for the reserved live context: {blocked:?}"
    );
}

/// The acceptance MR itself may be the consolidation/archive MR: its live scenario then
/// lives in the canonical capability spec, not in an active change directory. The verifier
/// must discover it there and record the same 9th acceptance evidence on that exact head.
#[tokio::test]
async fn live_fixture_verifier_discovers_the_consolidated_acceptance_scenario() {
    let f = live_fixture().await;
    let index = ACCEPTANCE
        .find("### Requirement:")
        .expect("acceptance fixture has a requirement");
    let canonical = format!(
        "# trace-cap Specification\n\n## Purpose\nConsolidated live acceptance.\n\n## Requirements\n\n{}",
        &ACCEPTANCE[index..]
    );
    let tree = f
        .state
        .git_backend
        .write_tree_with_files(
            f.repo_id,
            f.acceptance_sha.clone(),
            &[
                git::FileOp::Write {
                    path: "openspec/specs/trace-cap/spec.md".to_owned(),
                    mode: git::FileMode::Regular,
                    content: canonical.as_bytes().to_vec(),
                },
                git::FileOp::Delete {
                    path: "openspec/changes/cag-stage-b-acceptance-live/specs/trace-cap/spec.md"
                        .to_owned(),
                },
            ],
        )
        .await
        .unwrap();
    let consolidated = f
        .state
        .git_backend
        .create_commit(
            f.repo_id,
            tree,
            std::slice::from_ref(&f.acceptance_sha),
            git::Signature {
                name: "C".to_owned(),
                email: "c@example.invalid".to_owned(),
            },
            "consolidate the live acceptance scenario",
        )
        .await
        .unwrap();
    let consolidated = common::Oid::new(consolidated.to_string()).unwrap();
    f.state
        .git_backend
        .update_ref(
            f.repo_id,
            "refs/heads/agent/acceptance",
            f.acceptance_sha.clone(),
            consolidated.clone(),
        )
        .await
        .unwrap();

    let verdict = f.verify().await;
    assert!(verdict.passed, "{:?}", verdict.gaps);
    assert_eq!(verdict.acceptance_sha, consolidated.to_string());
    assert!(verdict.check_context.contains(LIVE_CONTEXT));
}
