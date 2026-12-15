//! CAG Stage B live fixture verifier (REQ-CAG-010): the one platform-controlled
//! verification execution that may produce acceptance evidence for the live scenario
//! besides an ordinary repository validation execution.
//!
//! This is deliberately a small registered verifier, not a framework: the verifier
//! identity and the fixture it checks are fixed here, the caller passes only the
//! acceptance MR id, and every fact is read from the platform's own historical
//! artifacts. Nothing — no SHA, context or verdict — is accepted from the caller.
//!
//! Evidence is written for the acceptance MR's own head SHA: one
//! `validation_execution` row whose `manifest.check_context` is
//! `acceptance/<scenario_key>/cag-stage-b-live`, plus the matching check run. The
//! Merge Gate reads both through its ordinary trusted-execution path, so this
//! module does not add a second evidence protocol.

use crate::authn;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    Json,
};
use common::{Error, Oid, RepoId};
use git::CommitInfo;
use metadata::{CheckConclusion, CheckStatus, MergeRequest, MergeRequestStatus};
use serde::Serialize;
use sqlx::PgPool;
use uuid::Uuid;

/// The fixed fixture this verifier knows how to check.
const FIXTURE_CHANGE_SLUG: &str = "cag-stage-b-live-fixture";
const FIXTURE_REQUIREMENT: &str = "REQ-CAG-012";
/// Scenario A is the obligation the fixture deliberately retired: it must exist and be
/// required in the accepted baseline, then be absent from the merge tree.
const FIXTURE_SCENARIO_REMOVED: &str = "Обязательство фикстуры держится без авторизации";
/// Scenario B is the obligation that survives the amendment and needs exact-SHA acceptance.
const FIXTURE_SCENARIO_KEPT: &str = "Обязательство фикстуры остаётся обязательным на amendment";
/// The verification context the acceptance-MR's live scenario declares.
const LIVE_CHECK_CONTEXT: &str = "cag-stage-b-live";
/// The registered verifier identity; also the execution subject and check-run task id.
const VERIFIER_NAME: &str = "cag_stage_b.live_fixture";
const CHANGES_DIR: &str = "openspec/changes";
const SPECS_DIR: &str = "openspec/specs";

/// One scenario parsed out of a change tree, with the requirement text needed to compute
/// the same scenario key the Merge Gate uses.
struct TreeScenario {
    requirement: String,
    requirement_text: String,
    scenario: spec::Scenario,
}

/// The acceptance-MR scenario this verifier's evidence belongs to.
struct LiveScenario {
    requirement: String,
    scenario_key: String,
    canonical_scenario_id: String,
    scenario_fingerprint: String,
    context: String,
    command: Option<String>,
}

struct LiveScenarioMatch {
    tree: TreeScenario,
}

struct Eval {
    facts: Vec<FactOutcome>,
    gaps: Vec<String>,
}

impl Eval {
    fn new() -> Self {
        Self {
            facts: Vec::new(),
            gaps: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct FactOutcome {
    pub fact: String,
    pub passed: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Verdict {
    pub passed: bool,
    pub acceptance_sha: String,
    pub check_context: String,
    pub execution_id: Uuid,
    pub facts: Vec<FactOutcome>,
    pub gaps: Vec<String>,
}

fn error_response(e: Error) -> axum::response::Response {
    match e {
        Error::NotFound(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
        Error::InvalidInput(msg) => (StatusCode::BAD_REQUEST, msg).into_response(),
        Error::Conflict(msg) => (StatusCode::CONFLICT, msg).into_response(),
        Error::Forbidden(_) => authn::forbidden(e),
        other => {
            tracing::error!(error = %other, "live fixture verification failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

// Deliberate: see authn.rs's own note on this idiom.
#[allow(clippy::result_large_err)]
async fn authorize(
    state: &AppState,
    headers: &HeaderMap,
    id: RepoId,
    action: Action,
) -> Result<auth::Claims, axum::response::Response> {
    let claims = authn::authenticate(state, headers).await?;
    state
        .authorizer
        .enforce(&claims, Resource::Repository(id), action)
        .await
        .map_err(authn::forbidden)?;
    Ok(claims)
}

/// `POST /repos/{id}/merge-requests/{mr_id}/verify-live-fixture`.
///
/// Takes no body and no SHA: the acceptance MR's own source branch is the only pinned
/// coordinate. Requires ordinary repository write, the same authority a merge needs.
pub async fn verify_live_fixture(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, mr_id)): Path<(Uuid, Uuid)>,
) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    match verify_and_record(&state, repo_id, mr_id).await {
        Ok(verdict) => {
            tracing::info!(
                actor = %claims.subject,
                mr_id = %mr_id,
                sha = %verdict.acceptance_sha,
                passed = verdict.passed,
                "live fixture verification recorded"
            );
            Json(verdict).into_response()
        }
        Err(error) => error_response(error),
    }
}

/// Reads the fixture's historical artifacts and records one verification execution and
/// one check run for the acceptance MR's exact head SHA. `Ok` carries the verdict even
/// when a fact fails — a failed verdict is still recorded evidence.
pub async fn verify_and_record(
    state: &AppState,
    repo_id: RepoId,
    mr_id: Uuid,
) -> Result<Verdict, Error> {
    let acceptance_mr =
        state.merge_requests.get(mr_id).await.map_err(|error| {
            Error::NotFound(format!("merge request {mr_id} not found: {error}"))
        })?;
    if acceptance_mr.target_repo_id != repo_id {
        return Err(Error::NotFound(format!(
            "merge request {mr_id} does not belong to repository {repo_id}"
        )));
    }
    let acceptance_sha = crate::merge_requests::resolve_branch_tip(
        state.git_backend.as_ref(),
        acceptance_mr.source_repo_id,
        &acceptance_mr.source_branch,
    )
    .await
    .map_err(|error| {
        Error::InvalidInput(format!(
            "acceptance MR {mr_id} source branch {:?} cannot be pinned: {error}",
            acceptance_mr.source_branch
        ))
    })?;
    let live = discover_live_scenario(state, repo_id, &acceptance_sha)
        .await
        .map_err(Error::InvalidInput)?;

    let eval = evaluate_fixture(state, repo_id).await;
    let passed = eval.gaps.is_empty();
    let (execution_id, context) = record(
        state,
        repo_id,
        &acceptance_sha,
        &live,
        passed,
        &eval.facts,
        &eval.gaps,
    )
    .await?;

    Ok(Verdict {
        passed,
        acceptance_sha: acceptance_sha.as_str().to_string(),
        check_context: context,
        execution_id,
        facts: eval.facts,
        gaps: eval.gaps,
    })
}

macro_rules! fact {
    ($eval:ident, $name:expr, $expr:expr) => {
        match $expr {
            Ok(value) => {
                $eval.facts.push(FactOutcome {
                    fact: $name.to_string(),
                    passed: true,
                    detail: "ok".to_string(),
                });
                value
            }
            Err(detail) => {
                $eval.gaps.push(detail.clone());
                $eval.facts.push(FactOutcome {
                    fact: $name.to_string(),
                    passed: false,
                    detail,
                });
                return $eval;
            }
        }
    };
}

/// Reads the fixture's *historical* facts. Every read is against a pinned artifact: the
/// grant's baseline SHA, the merge commit, and the fixture candidate (the merge commit's
/// second parent) — never the current branch tip.
async fn evaluate_fixture(state: &AppState, repo_id: RepoId) -> Eval {
    let mut eval = Eval::new();
    let pool = &state.db_pool;
    let git = state.git_backend.as_ref();

    let (repository_change_id, spec_change_id, change_status, created_from_sha) = fact!(
        eval,
        "fixture_change",
        load_fixture_change(pool, repo_id).await
    );
    let fixture_mr_id = fact!(
        eval,
        "fixture_mr_link",
        load_fixture_mr_id(pool, repository_change_id).await
    );
    let fixture_mr = fact!(
        eval,
        "fixture_mr_merged",
        load_fixture_merge_request(state, repo_id, fixture_mr_id).await
    );
    let merge_sha = fixture_mr
        .merge_commit_oid
        .clone()
        .expect("checked by load_fixture_merge_request");
    let merge = fact!(
        eval,
        "merge_commit",
        load_merge_commit(git, repo_id, &merge_sha).await
    );
    let (target_parent, candidate_sha) = fact!(eval, "merge_parents", merge_parents(&merge));
    let grant = fact!(
        eval,
        "authorization_row",
        load_authorization(pool, fixture_mr_id).await
    );

    let baseline_sha = fact!(
        eval,
        "baseline_sha",
        Oid::new(grant.baseline_sha.clone()).map_err(|error| format!(
            "authorization baseline_sha {:?} is invalid: {error}",
            grant.baseline_sha
        ))
    );
    let baseline_scenarios = fact!(
        eval,
        "baseline_tree",
        read_change_scenarios(git, repo_id, &baseline_sha, FIXTURE_CHANGE_SLUG).await
    );
    let baseline_removed = fact!(
        eval,
        "baseline_removed_scenario",
        find_required_scenario(&baseline_scenarios, FIXTURE_SCENARIO_REMOVED)
    );
    let baseline_kept = fact!(
        eval,
        "baseline_kept_scenario",
        find_required_scenario(&baseline_scenarios, FIXTURE_SCENARIO_KEPT)
    );
    let allocation = spec::scenario_identity::ScenarioAllocation::default();
    let (removed_canonical, _) = scenario_identity(baseline_removed, &allocation);
    let (kept_canonical, kept_fingerprint) = scenario_identity(baseline_kept, &allocation);
    fact!(
        eval,
        "authorization_canonical_scenario",
        check_canonical(&grant, &removed_canonical)
    );

    // The acceptance evidence is keyed by the *candidate* scenario's content, not the
    // baseline's: an amendment may reword the requirement around an unchanged scenario.
    // Resolve it by canonical identity, then re-check the obligation itself before
    // trusting any evidence key it produces.
    let candidate_scenarios = fact!(
        eval,
        "candidate_tree",
        read_change_scenarios(git, repo_id, &candidate_sha, FIXTURE_CHANGE_SLUG).await
    );
    let candidate_kept = fact!(
        eval,
        "candidate_kept_scenario",
        find_candidate_kept_scenario(
            &candidate_scenarios,
            baseline_kept,
            &kept_canonical,
            &kept_fingerprint,
        )
    );

    let merge_scenarios = fact!(
        eval,
        "merge_tree",
        read_change_scenarios(git, repo_id, &merge_sha, FIXTURE_CHANGE_SLUG).await
    );
    fact!(
        eval,
        "merge_kept_scenario",
        check_kept_scenario(&merge_scenarios, &kept_canonical, &kept_fingerprint)
    );
    fact!(
        eval,
        "merge_removed_scenario_absent",
        check_scenario_absent(&merge_scenarios, FIXTURE_SCENARIO_REMOVED)
    );
    fact!(
        eval,
        "authorization_coordinates",
        check_coordinates(
            git,
            repo_id,
            &grant,
            &fixture_mr,
            &candidate_sha,
            target_parent,
        )
        .await
    );
    fact!(eval, "authorization_actor", check_actor(&grant, &merge));
    fact!(
        eval,
        "authorization_before_merge",
        check_grant_time(&grant, &fixture_mr)
    );
    fact!(
        eval,
        "trusted_acceptance_kept",
        check_trusted_acceptance(state, repo_id, &candidate_sha, candidate_kept).await
    );
    fact!(
        eval,
        "repository_change_projection",
        check_projection(
            &change_status,
            created_from_sha.as_deref(),
            &merge_sha,
            &spec_change_id,
        )
    );

    fact!(
        eval,
        "fixture_requirement",
        check_fixture_requirement(baseline_removed)
    );
    eval
}

fn check_fixture_requirement(scenario: &TreeScenario) -> Result<(), String> {
    if scenario.requirement != FIXTURE_REQUIREMENT {
        return Err(format!(
            "fixture baseline scenario A is declared under requirement {:?}, expected {FIXTURE_REQUIREMENT}",
            scenario.requirement
        ));
    }
    Ok(())
}

fn scenario_identity(
    scenario: &TreeScenario,
    allocation: &spec::scenario_identity::ScenarioAllocation,
) -> (String, String) {
    let verifications = spec::scenario_verifications(&scenario.scenario.text);
    crate::spec_traceability::scenario_identity(
        &scenario.requirement,
        &scenario.scenario,
        &verifications,
        allocation,
    )
}

fn scenario_key(scenario: &TreeScenario) -> String {
    spec::scenario_key(
        &scenario.requirement,
        &scenario.requirement_text,
        &scenario.scenario.name,
        &scenario.scenario.text,
    )
}

async fn load_fixture_change(
    pool: &PgPool,
    repo_id: RepoId,
) -> Result<(Uuid, Uuid, String, Option<String>), String> {
    let rows: Vec<(Uuid, Uuid, String, Option<String>)> = sqlx::query_as(
        "SELECT rc.id, rc.spec_change_id, rc.status, sc.created_from_sha \
         FROM repository_change rc \
         JOIN spec_change sc ON sc.id = rc.spec_change_id \
         WHERE rc.repo_id = $1 AND sc.slug = $2",
    )
    .bind(repo_id.as_uuid())
    .bind(FIXTURE_CHANGE_SLUG)
    .fetch_all(pool)
    .await
    .map_err(|error| format!("fixture change {FIXTURE_CHANGE_SLUG:?} unreadable: {error}"))?;
    match rows.len() {
        0 => Err(format!(
            "fixture change {FIXTURE_CHANGE_SLUG:?} is not registered in repository {repo_id}"
        )),
        1 => Ok(rows.into_iter().next().expect("one row")),
        count => Err(format!(
            "fixture change {FIXTURE_CHANGE_SLUG:?} resolves to {count} repository changes in repository {repo_id} — ambiguous (fail-closed)"
        )),
    }
}

async fn load_fixture_mr_id(pool: &PgPool, repository_change_id: Uuid) -> Result<Uuid, String> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT merge_request_id FROM agent_provenance \
         WHERE repository_change_id = $1 AND merge_request_id IS NOT NULL",
    )
    .bind(repository_change_id)
    .fetch_all(pool)
    .await
    .map_err(|error| format!("fixture MR provenance unreadable: {error}"))?;
    match ids.as_slice() {
        [] => Err(format!(
            "fixture repository change {repository_change_id} has no merge request in agent_provenance"
        )),
        [id] => Ok(*id),
        ids => Err(format!(
            "fixture repository change {repository_change_id} links {} merge requests through agent_provenance — ambiguous (fail-closed)",
            ids.len()
        )),
    }
}

async fn load_fixture_merge_request(
    state: &AppState,
    repo_id: RepoId,
    mr_id: Uuid,
) -> Result<MergeRequest, String> {
    let mr = state
        .merge_requests
        .get(mr_id)
        .await
        .map_err(|error| format!("fixture merge request {mr_id} unreadable: {error}"))?;
    if mr.target_repo_id != repo_id {
        return Err(format!(
            "fixture merge request {mr_id} targets repository {} not {repo_id}",
            mr.target_repo_id
        ));
    }
    if mr.status != MergeRequestStatus::Merged {
        return Err(format!(
            "fixture merge request {mr_id} is {:?}, not merged",
            mr.status
        ));
    }
    if mr.merged_at.is_none() {
        return Err(format!("fixture merge request {mr_id} has no merged_at"));
    }
    if mr.merge_commit_oid.is_none() {
        return Err(format!(
            "fixture merge request {mr_id} has no merge_commit_oid"
        ));
    }
    if mr.target_branch.trim().is_empty() {
        return Err(format!(
            "fixture merge request {mr_id} has an empty target branch"
        ));
    }
    Ok(mr)
}

async fn load_merge_commit(
    git: &dyn git::GitBackend,
    repo_id: RepoId,
    merge_sha: &Oid,
) -> Result<CommitInfo, String> {
    let mut page = git
        .commit_log_page(repo_id, merge_sha.clone(), 1)
        .await
        .map_err(|error| format!("merge commit {merge_sha} unreadable: {error}"))?;
    let commit = page
        .pop()
        .ok_or_else(|| format!("merge commit {merge_sha} does not exist in git"))?;
    if commit.oid != *merge_sha {
        return Err(format!(
            "merge commit {merge_sha} resolved to {} in git",
            commit.oid
        ));
    }
    Ok(commit)
}

fn merge_parents(merge: &CommitInfo) -> Result<(&Oid, Oid), String> {
    let [target, candidate] = merge.parents.as_slice() else {
        return Err(format!(
            "merge commit {} has {} parents, expected exactly two",
            merge.oid,
            merge.parents.len()
        ));
    };
    Ok((target, candidate.clone()))
}

type AuthorizationRow = (
    Uuid,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    chrono::DateTime<chrono::Utc>,
);

struct Authorization {
    id: Uuid,
    canonical_scenario_id: String,
    operation: String,
    rationale: String,
    authorized_by: String,
    candidate_sha: String,
    target_base_sha: String,
    target_branch: String,
    baseline_sha: String,
    created_at: chrono::DateTime<chrono::Utc>,
}

async fn load_authorization(pool: &PgPool, mr_id: Uuid) -> Result<Authorization, String> {
    let rows: Vec<AuthorizationRow> = sqlx::query_as(
        "SELECT id, canonical_scenario_id, operation, rationale, authorized_by, \
                candidate_sha, target_base_sha, target_branch, baseline_sha, created_at \
         FROM required_scenario_authorization WHERE merge_request_id = $1",
    )
    .bind(mr_id)
    .fetch_all(pool)
    .await
    .map_err(|error| format!("authorization for fixture MR {mr_id} unreadable: {error}"))?;
    if rows.len() != 1 {
        return Err(format!(
            "fixture MR {mr_id} has {} required-scenario authorizations, expected exactly one",
            rows.len()
        ));
    }
    let row = rows.into_iter().next().expect("one row");
    Ok(Authorization {
        id: row.0,
        canonical_scenario_id: row.1,
        operation: row.2,
        rationale: row.3,
        authorized_by: row.4,
        candidate_sha: row.5,
        target_base_sha: row.6,
        target_branch: row.7,
        baseline_sha: row.8,
        created_at: row.9,
    })
}

fn check_canonical(grant: &Authorization, expected: &str) -> Result<(), String> {
    if grant.canonical_scenario_id != expected {
        return Err(format!(
            "authorization {} names canonical scenario {:?}, but the accepted baseline scenario A is {expected:?}",
            grant.id, grant.canonical_scenario_id
        ));
    }
    Ok(())
}

async fn check_coordinates(
    git: &dyn git::GitBackend,
    repo_id: RepoId,
    grant: &Authorization,
    fixture_mr: &MergeRequest,
    candidate_sha: &Oid,
    target_tip_at_merge: &Oid,
) -> Result<(), String> {
    if grant.operation != "removed" {
        return Err(format!(
            "authorization {} operation is {:?}, expected \"removed\"",
            grant.id, grant.operation
        ));
    }
    if grant.rationale.trim().is_empty() {
        return Err(format!("authorization {} has an empty rationale", grant.id));
    }
    if grant.authorized_by.trim().is_empty() {
        return Err(format!(
            "authorization {} has an empty authorized_by",
            grant.id
        ));
    }
    if grant.candidate_sha != candidate_sha.as_str() {
        return Err(format!(
            "authorization {} is pinned to candidate {}, but the merge commit's second parent is {candidate_sha}",
            grant.id, grant.candidate_sha
        ));
    }
    if grant.target_branch != fixture_mr.target_branch {
        return Err(format!(
            "authorization {} is pinned to target branch {:?}, but the fixture MR targets {:?}",
            grant.id, grant.target_branch, fixture_mr.target_branch
        ));
    }
    if grant.target_base_sha.trim().is_empty() {
        return Err(format!(
            "authorization {} has an empty target_base_sha",
            grant.id
        ));
    }
    let base = git
        .merge_base(repo_id, candidate_sha.clone(), target_tip_at_merge.clone(), None)
        .await
        .map_err(|error| {
            format!(
                "merge base of fixture candidate {candidate_sha} and target tip {target_tip_at_merge} is unresolvable: {error}"
            )
        })?;
    if grant.target_base_sha != base.as_str() {
        return Err(format!(
            "authorization {} is pinned to target base {}, but the historical merge base is {base}",
            grant.id, grant.target_base_sha
        ));
    }
    if grant.baseline_sha.trim().is_empty() {
        return Err(format!(
            "authorization {} has an empty baseline_sha",
            grant.id
        ));
    }
    Ok(())
}

fn check_actor(grant: &Authorization, merge: &CommitInfo) -> Result<(), String> {
    let email = merge.author.email.as_str();
    let Some(subject) = email.strip_suffix("@platform.local") else {
        return Err(format!(
            "merge commit {} author {:?} is not a platform human identity",
            merge.oid, email
        ));
    };
    if subject.is_empty() {
        return Err(format!(
            "merge commit {} author email {:?} carries no subject",
            merge.oid, email
        ));
    }
    if grant.authorized_by != subject {
        return Err(format!(
            "authorization {} was issued by {:?}, but the merge commit's author is {:?}",
            grant.id, grant.authorized_by, subject
        ));
    }
    Ok(())
}

fn check_grant_time(grant: &Authorization, fixture_mr: &MergeRequest) -> Result<(), String> {
    let merged_at = fixture_mr
        .merged_at
        .ok_or_else(|| "fixture MR has no merged_at".to_string())?;
    if grant.created_at >= merged_at {
        return Err(format!(
            "authorization {} was created at {}, not before the merge at {}",
            grant.id, grant.created_at, merged_at
        ));
    }
    Ok(())
}

/// Locates the kept obligation in the historical candidate by canonical identity — never
/// by its content-derived key — and refuses anything that is not the same obligation the
/// accepted baseline demanded: still required, same fingerprint, same verify bindings.
/// Only then may the candidate's own scenario key name its acceptance evidence.
fn find_candidate_kept_scenario<'a>(
    scenarios: &'a [TreeScenario],
    baseline_kept: &TreeScenario,
    canonical: &str,
    fingerprint: &str,
) -> Result<&'a TreeScenario, String> {
    let allocation = spec::scenario_identity::ScenarioAllocation::default();
    let mut matches = scenarios.iter().filter(|candidate| {
        scenario_identity(candidate, &allocation).0 == canonical
    });
    let Some(found) = matches.next() else {
        return Err(format!(
            "historical candidate does not carry the accepted scenario {canonical:?} (scenario B {FIXTURE_SCENARIO_KEPT:?})"
        ));
    };
    if matches.next().is_some() {
        return Err(format!(
            "historical candidate carries more than one scenario with canonical id {canonical:?} — ambiguous (fail-closed)"
        ));
    }
    if !spec::scenario_requires_verification(&found.scenario.text) {
        return Err(format!(
            "historical candidate downgraded scenario B {FIXTURE_SCENARIO_KEPT:?} below acceptance: required"
        ));
    }
    let (found_canonical, found_fingerprint) = scenario_identity(found, &allocation);
    if found_canonical != canonical || found_fingerprint != fingerprint {
        return Err(format!(
            "historical candidate scenario B {FIXTURE_SCENARIO_KEPT:?} changed (canonical {found_canonical}, fingerprint {found_fingerprint}) versus the accepted baseline ({canonical}, {fingerprint})"
        ));
    }
    if required_bindings(found) != required_bindings(baseline_kept) {
        return Err(format!(
            "historical candidate scenario B {FIXTURE_SCENARIO_KEPT:?} changed its required verify binding versus the accepted baseline"
        ));
    }
    Ok(found)
}

fn required_bindings(scenario: &TreeScenario) -> Vec<(String, Option<String>)> {
    spec::scenario_verifications(&scenario.scenario.text)
        .into_iter()
        .filter(|verification| verification.required)
        .map(|verification| (verification.context, verification.command))
        .collect()
}

async fn check_trusted_acceptance(
    state: &AppState,
    repo_id: RepoId,
    candidate_sha: &Oid,
    candidate_kept: &TreeScenario,
) -> Result<(), String> {
    let checks = state
        .check_runs
        .list_check_runs(repo_id, candidate_sha)
        .await
        .map_err(|error| {
            format!("checks for fixture candidate {candidate_sha} unreadable: {error}")
        })?;
    let key = scenario_key(candidate_kept);
    let verifications: Vec<spec::ScenarioVerification> =
        spec::scenario_verifications(&candidate_kept.scenario.text)
            .into_iter()
            .filter(|verification| verification.required)
            .collect();
    if verifications.is_empty() {
        return Err(format!(
            "fixture scenario B {:?} declares no required verification",
            candidate_kept.scenario.name
        ));
    }
    for verification in verifications {
        let context = format!("acceptance/{key}/{}", verification.context);
        let check_ok = checks.iter().any(|run| {
            run.context == context
                && run.status == CheckStatus::Completed
                && run.conclusion == Some(CheckConclusion::Success)
        });
        if !check_ok {
            return Err(format!(
                "fixture candidate {candidate_sha} has no successful acceptance check for scenario B context {context:?}"
            ));
        }
        let trusted: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM validation_execution \
             WHERE repo_id = $1 AND implementation_sha = $2 AND status = 'succeeded' \
               AND manifest->>'check_context' = $3",
        )
        .bind(repo_id.as_uuid())
        .bind(candidate_sha.as_str())
        .bind(&context)
        .fetch_one(&state.db_pool)
        .await
        .map_err(|error| format!("trusted executions for {candidate_sha} unreadable: {error}"))?;
        if trusted == 0 {
            return Err(format!(
                "fixture candidate {candidate_sha} has a check run for scenario B context {context:?} but no trusted succeeded validation execution (forged evidence)"
            ));
        }
    }
    Ok(())
}

fn check_projection(
    status: &str,
    created_from_sha: Option<&str>,
    merge_sha: &Oid,
    spec_change_id: &Uuid,
) -> Result<(), String> {
    if status != "MERGED" {
        return Err(format!(
            "fixture repository change is {status:?}, not MERGED"
        ));
    }
    if created_from_sha != Some(merge_sha.as_str()) {
        return Err(format!(
            "fixture change projection {spec_change_id} has created_from_sha {:?}, not the merge commit {merge_sha}",
            created_from_sha
        ));
    }
    Ok(())
}

fn find_required_scenario<'a>(
    scenarios: &'a [TreeScenario],
    name: &str,
) -> Result<&'a TreeScenario, String> {
    let found = scenarios
        .iter()
        .find(|scenario| scenario.scenario.name == name)
        .ok_or_else(|| format!("accepted baseline does not carry scenario {name:?}"))?;
    if !spec::scenario_requires_verification(&found.scenario.text) {
        return Err(format!(
            "accepted baseline scenario {name:?} is not acceptance: required"
        ));
    }
    Ok(found)
}

fn check_kept_scenario(
    scenarios: &[TreeScenario],
    canonical: &str,
    fingerprint: &str,
) -> Result<(), String> {
    let found = scenarios
        .iter()
        .find(|scenario| scenario.scenario.name == FIXTURE_SCENARIO_KEPT)
        .ok_or_else(|| {
            format!(
                "merge tree removed scenario B {FIXTURE_SCENARIO_KEPT:?} (the amendment must keep it)"
            )
        })?;
    if !spec::scenario_requires_verification(&found.scenario.text) {
        return Err(format!(
            "merge tree downgraded scenario B {FIXTURE_SCENARIO_KEPT:?} below acceptance: required"
        ));
    }
    let allocation = spec::scenario_identity::ScenarioAllocation::default();
    let (found_canonical, found_fingerprint) = scenario_identity(found, &allocation);
    if found_canonical != canonical || found_fingerprint != fingerprint {
        return Err(format!(
            "merge tree scenario B {FIXTURE_SCENARIO_KEPT:?} changed (canonical {found_canonical}, fingerprint {found_fingerprint}) versus the accepted baseline ({canonical}, {fingerprint})"
        ));
    }
    Ok(())
}

fn check_scenario_absent(scenarios: &[TreeScenario], name: &str) -> Result<(), String> {
    if scenarios
        .iter()
        .any(|scenario| scenario.scenario.name == name)
    {
        return Err(format!(
            "merge tree still carries scenario A {name:?}; the authorized removal did not take effect"
        ));
    }
    Ok(())
}

/// Reads every scenario of a change at a pinned tree, using the same delta parsing and
/// document construction the Merge Gate uses.
async fn read_change_scenarios(
    git: &dyn git::GitBackend,
    repo_id: RepoId,
    oid: &Oid,
    slug: &str,
) -> Result<Vec<TreeScenario>, String> {
    let specs_dir = format!("{CHANGES_DIR}/{slug}/specs");
    let entries = git
        .list_tree(repo_id, oid.clone(), &specs_dir)
        .await
        .map_err(|error| {
            format!("change {slug:?} specs dir {specs_dir:?} unreadable at {oid} (fail-closed): {error}")
        })?
        .unwrap_or_default();
    let mut scenarios = Vec::new();
    for entry in entries.iter().filter(|entry| entry.is_dir) {
        let path = format!("{specs_dir}/{}/spec.md", entry.name);
        let Some(bytes) = git
            .read_blob_at_path(repo_id, oid.clone(), &path)
            .await
            .map_err(|error| format!("change file {path:?} unreadable at {oid}: {error}"))?
        else {
            continue;
        };
        let content = String::from_utf8(bytes)
            .map_err(|_| format!("change file {path:?} at {oid} is not valid UTF-8"))?;
        let (deltas, _) = spec::parse_delta_file(&entry.name, &content)
            .map_err(|error| format!("change file {path:?} at {oid} unparseable: {error}"))?;
        for delta in deltas
            .iter()
            .filter(|delta| delta.operation != spec::ChangeOperation::Removed)
        {
            let document = format!(
                "## Requirements\n### Requirement: {}\n<!-- id: {} -->\n{}\n",
                delta.name, delta.requirement_key, delta.text
            );
            let parsed = spec::parse(&delta.capability_key, &document)
                .map_err(|error| format!("change {slug:?} at {oid} unparseable: {error}"))?;
            for requirement in parsed.requirements {
                for scenario in requirement.scenarios {
                    scenarios.push(TreeScenario {
                        requirement: requirement.id.as_str().to_string(),
                        requirement_text: requirement.text.clone(),
                        scenario,
                    });
                }
            }
        }
    }
    Ok(scenarios)
}

/// Finds the acceptance MR's own live scenario by its fixed verification context. This is
/// the only scenario this verifier may write evidence for, and it is read from the
/// acceptance candidate tree, not from any caller input.
async fn discover_live_scenario(
    state: &AppState,
    repo_id: RepoId,
    acceptance_sha: &Oid,
) -> Result<LiveScenario, String> {
    let git = state.git_backend.as_ref();
    let entries = git
        .list_tree(repo_id, acceptance_sha.clone(), CHANGES_DIR)
        .await
        .map_err(|error| {
            format!("acceptance tree {CHANGES_DIR:?} unreadable at {acceptance_sha}: {error}")
        })?
        .unwrap_or_default();
    let mut matches = Vec::new();
    for entry in entries.iter().filter(|entry| entry.is_dir) {
        let scenarios = read_change_scenarios(git, repo_id, acceptance_sha, &entry.name).await?;
        for scenario in scenarios {
            let required = spec::scenario_verifications(&scenario.scenario.text)
                .into_iter()
                .filter(|verification| {
                    verification.required && verification.context == LIVE_CHECK_CONTEXT
                })
                .collect::<Vec<_>>();
            if !required.is_empty() {
                matches.push(LiveScenarioMatch { tree: scenario });
            }
        }
    }
    // A consolidated obligation lives in the canonical capability specification, not in
    // the change directory any more. Discover the acceptance MR's live scenario there too;
    // the archive copy under openspec/changes/archive is deliberately not read.
    let spec_entries = git
        .list_tree(repo_id, acceptance_sha.clone(), SPECS_DIR)
        .await
        .map_err(|error| {
            format!("acceptance tree {SPECS_DIR:?} unreadable at {acceptance_sha}: {error}")
        })?
        .unwrap_or_default();
    for entry in spec_entries.iter().filter(|entry| entry.is_dir) {
        let path = format!("{SPECS_DIR}/{}/spec.md", entry.name);
        let Some(bytes) = git
            .read_blob_at_path(repo_id, acceptance_sha.clone(), &path)
            .await
            .map_err(|error| format!("canonical specification {path:?} unreadable at {acceptance_sha}: {error}"))?
        else {
            continue;
        };
        let content = String::from_utf8(bytes)
            .map_err(|_| format!("canonical specification {path:?} is not valid UTF-8 at {acceptance_sha}"))?;
        let parsed = spec::parse(&entry.name, &content)
            .map_err(|error| format!("canonical specification {path:?} unparseable at {acceptance_sha}: {error}"))?;
        for requirement in parsed.requirements {
            for scenario in requirement.scenarios {
                let required = spec::scenario_verifications(&scenario.text)
                    .into_iter()
                    .filter(|verification| {
                        verification.required && verification.context == LIVE_CHECK_CONTEXT
                    })
                    .collect::<Vec<_>>();
                if !required.is_empty() {
                    matches.push(LiveScenarioMatch {
                        tree: TreeScenario {
                            requirement: requirement.id.as_str().to_string(),
                            requirement_text: requirement.text.clone(),
                            scenario,
                        },
                    });
                }
            }
        }
    }
    // A change still active while its scenario is already consolidated appears twice; keep
    // one only while both copies are the same obligation. Conflicting copies stay ambiguous.
    let allocation = spec::scenario_identity::ScenarioAllocation::default();
    let mut unique: Vec<LiveScenarioMatch> = Vec::new();
    for candidate in matches {
        let (candidate_id, candidate_fingerprint) = scenario_identity(&candidate.tree, &allocation);
        if let Some(existing) = unique.iter().find(|existing| {
            scenario_identity(&existing.tree, &allocation).0 == candidate_id
        }) {
            let (_, existing_fingerprint) = scenario_identity(&existing.tree, &allocation);
            if existing_fingerprint != candidate_fingerprint {
                return Err(format!(
                    "acceptance tree {acceptance_sha} carries conflicting copies of scenario {candidate_id:?} — ambiguous (fail-closed)"
                ));
            }
            continue;
        }
        unique.push(candidate);
    }
    let matches = unique;
    match matches.len() {
        0 => Err(format!(
            "acceptance tree {acceptance_sha} declares no required scenario with verification context {LIVE_CHECK_CONTEXT:?}"
        )),
        1 => {
            let tree = matches.into_iter().next().expect("one match").tree;
            let allocation = spec::scenario_identity::ScenarioAllocation::default();
            let (canonical_scenario_id, scenario_fingerprint) =
                scenario_identity(&tree, &allocation);
            let verifications = spec::scenario_verifications(&tree.scenario.text);
            let verification = verifications
                .iter()
                .find(|verification| verification.required && verification.context == LIVE_CHECK_CONTEXT)
                .expect("matched above");
            Ok(LiveScenario {
                requirement: tree.requirement.clone(),
                scenario_key: scenario_key(&tree),
                canonical_scenario_id,
                scenario_fingerprint,
                context: LIVE_CHECK_CONTEXT.to_string(),
                command: verification.command.clone(),
            })
        }
        count => Err(format!(
            "acceptance tree {acceptance_sha} declares {count} required scenarios with verification context {LIVE_CHECK_CONTEXT:?} — ambiguous (fail-closed)"
        )),
    }
}

#[allow(clippy::too_many_arguments)]
async fn record(
    state: &AppState,
    repo_id: RepoId,
    acceptance_sha: &Oid,
    live: &LiveScenario,
    passed: bool,
    facts: &[FactOutcome],
    gaps: &[String],
) -> Result<(Uuid, String), Error> {
    let context = format!("acceptance/{}/{LIVE_CHECK_CONTEXT}", live.scenario_key);
    let status = if passed { "succeeded" } else { "failed" };
    let manifest = serde_json::json!({
        "check_context": context,
        "producer": { "kind": "platform_server_verifier", "name": VERIFIER_NAME },
        "fixture": {
            "change_slug": FIXTURE_CHANGE_SLUG,
            "requirement": FIXTURE_REQUIREMENT,
        },
        "acceptance_sha": acceptance_sha.as_str(),
        "outcome": if passed { "success" } else { "failure" },
        "facts": facts,
        "gaps": gaps,
    });
    let manifest_hash = manifest_sha256(&manifest);
    // Idempotent per (repo, subject, acceptance SHA, context): a re-run recomputes the
    // facts above and updates this same durable row instead of appending a second one.
    // The context is hashed so a long Cyrillic scenario key stays inside the column's
    // 200-byte idempotency bound.
    let idempotency_key = format!(
        "{VERIFIER_NAME}:{acceptance_sha}:{}",
        &manifest_sha256(&serde_json::Value::String(context.clone()))[..16]
    );
    let execution_id: Uuid = sqlx::query_scalar(
        "INSERT INTO validation_execution \
             (id, repo_id, subject, implementation_sha, manifest, manifest_sha256, \
              idempotency_key, status, stage, finished_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'terminal', now()) \
         ON CONFLICT (repo_id, subject, idempotency_key) DO UPDATE SET \
             implementation_sha = EXCLUDED.implementation_sha, \
             manifest = EXCLUDED.manifest, \
             manifest_sha256 = EXCLUDED.manifest_sha256, \
             status = EXCLUDED.status, \
             stage = 'terminal', \
             finished_at = now() \
         RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(repo_id.as_uuid())
    .bind(VERIFIER_NAME)
    .bind(acceptance_sha.as_str())
    .bind(&manifest)
    .bind(manifest_hash)
    .bind(&idempotency_key)
    .bind(status)
    .fetch_one(&state.db_pool)
    .await
    .map_err(|error| {
        Error::Other(format!(
            "failed to record the live fixture execution: {error}"
        ))
    })?;

    let details = serde_json::json!({
        "outcome": if passed { "success" } else { "failure" },
        "implementation_sha": acceptance_sha.as_str(),
        "requirement_id": live.requirement,
        "scenario_key": live.scenario_key,
        "canonical_scenario_id": live.canonical_scenario_id,
        "scenario_fingerprint": live.scenario_fingerprint,
        "verification_context": live.context,
        "command": live.command,
        "task_id": VERIFIER_NAME,
        "execution_id": execution_id,
        "producer": { "kind": "platform_server_verifier", "name": VERIFIER_NAME },
        "facts": facts,
        "gaps": gaps,
    });
    state
        .check_runs
        .upsert_check_run(
            repo_id,
            acceptance_sha,
            &context,
            CheckStatus::Completed,
            Some(if passed {
                CheckConclusion::Success
            } else {
                CheckConclusion::Failure
            }),
            details,
            None,
            &[],
        )
        .await
        .map_err(|error| {
            Error::Other(format!(
                "failed to record the live fixture check run: {error}"
            ))
        })?;
    Ok((execution_id, context))
}

fn manifest_sha256(manifest: &serde_json::Value) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(manifest.to_string())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod candidate_kept_scenario_tests {
    use super::*;

    const REQUIREMENT: &str = "The platform MUST hold the fixture obligations.";
    const BODY: &str = "- **WHEN** the amendment keeps this scenario required\n- **THEN** the merge demands trusted acceptance evidence at the exact head SHA";
    const VERIFY: &str = "<!-- acceptance: required -->\n<!-- verify: context=ci/cag-gate-suite; command=cargo test --locked -p server cag_gate_tests:: -->";

    fn tree(requirement_text: &str, name: &str, body: &str) -> TreeScenario {
        let content = format!(
            "## ADDED Requirements\n\n### Requirement: Live fixture gate\n<!-- id: REQ-CAG-012 -->\n{requirement_text}\n\n#### Scenario: {name}\n{VERIFY}\n{body}\n"
        );
        let (deltas, _) = spec::parse_delta_file("trace-cap", &content).expect("delta parses");
        let delta = deltas.first().expect("fixture delta");
        let document = format!(
            "## Requirements\n### Requirement: {}\n<!-- id: {} -->\n{}\n",
            delta.name, delta.requirement_key, delta.text
        );
        let parsed = spec::parse("trace-cap", &document).expect("document parses");
        let requirement = parsed.requirements.first().expect("fixture requirement");
        TreeScenario {
            requirement: requirement.id.as_str().to_string(),
            requirement_text: requirement.text.clone(),
            scenario: requirement.scenarios.first().expect("fixture scenario").clone(),
        }
    }

    fn identity(scenario: &TreeScenario) -> (String, String) {
        scenario_identity(
            scenario,
            &spec::scenario_identity::ScenarioAllocation::default(),
        )
    }

    #[test]
    fn a_rewritten_requirement_keeps_identity_but_changes_the_evidence_key() {
        let baseline = tree(REQUIREMENT, FIXTURE_SCENARIO_KEPT, BODY);
        let candidate = tree(
            "The amendment MUST keep the surviving fixture obligation.",
            FIXTURE_SCENARIO_KEPT,
            BODY,
        );
        let (canonical, fingerprint) = identity(&baseline);
        assert_eq!(identity(&candidate), (canonical.clone(), fingerprint.clone()));
        assert_ne!(
            scenario_key(&baseline),
            scenario_key(&candidate),
            "the requirement prose is part of the content-derived evidence key"
        );
        let found = find_candidate_kept_scenario(
            std::slice::from_ref(&candidate),
            &baseline,
            &canonical,
            &fingerprint,
        )
        .expect("the unchanged obligation resolves by canonical identity");
        assert_eq!(scenario_key(found), scenario_key(&candidate));
    }

    #[test]
    fn a_changed_candidate_scenario_content_is_rejected() {
        let baseline = tree(REQUIREMENT, FIXTURE_SCENARIO_KEPT, BODY);
        let candidate = tree(
            REQUIREMENT,
            FIXTURE_SCENARIO_KEPT,
            "- **WHEN** the amendment keeps this scenario required\n- **THEN** a human note is enough",
        );
        let (canonical, fingerprint) = identity(&baseline);
        let error = find_candidate_kept_scenario(std::slice::from_ref(&candidate), &baseline, &canonical, &fingerprint)
            .err().expect("a changed fingerprint is not the accepted obligation");
        assert!(error.contains("changed"), "{error}");
    }

    #[test]
    fn a_candidate_without_the_accepted_scenario_is_rejected() {
        let baseline = tree(REQUIREMENT, FIXTURE_SCENARIO_KEPT, BODY);
        let candidate = tree(REQUIREMENT, "Another scenario", BODY);
        let (canonical, fingerprint) = identity(&baseline);
        let error = find_candidate_kept_scenario(std::slice::from_ref(&candidate), &baseline, &canonical, &fingerprint)
            .err().expect("a missing obligation is fail-closed");
        assert!(error.contains("does not carry"), "{error}");
    }
}
