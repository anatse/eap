//! `spec/traceability` — Phase 9f's first structural coverage check.
//!
//! This is deliberately a fact check, not an AI guess about whether a line
//! of code "means" a requirement. The platform currently owns a durable
//! chain of facts: a requirement delta is scoped to a repository, an agent
//! task may adopt that repository change, and an agent action may record a
//! commit or Merge Request. This module reports the coverage of that chain
//! and catches two structural drift cases: a completed change with no
//! artifact, and an artifact commit that is no longer reachable from the
//! commit being checked.
//!
//! The result is a normal check run, so the existing Merge Gate sees it with
//! no new gate protocol. It is advisory by default: findings are published
//! with a successful conclusion, matching the architecture conformance
//! check's safe default. A future policy slice can opt this context into
//! blocking without changing the facts or the check-run contract.
//!
//! **The "advisory unless required" gate is a real branch-protection lookup,
//! not just a doc comment.** Found live (2026-09-06): `run_and_publish`
//! computed `scenario_evidence_blocks_merge_gate` and published it as the
//! check's own `conclusion` unconditionally -- so on a repo with *no*
//! branch-protection rule at all, `merge_gate::aggregate_required_check_state`
//! falls back to its own "empty required list -> consider every reported
//! check" historical behavior (`crates/metadata/src/merge_gate.rs`'s own doc),
//! and a real `Failure` conclusion here blocked merges platform-wide with no
//! operator ever having opted in. Mirrors `architecture_conformance.rs`'s own
//! `is_blocking` gate, except sourced from branch protection's own
//! `required_check_contexts` (this module's own doc already promised that,
//! not a separate per-repo toggle) rather than a dedicated column.

use common::{Oid, RepoId, Result};
use git::GitBackend;
use metadata::{
    BranchProtectionRepository, CheckConclusion, CheckRun, CheckRunRepository, CheckStatus,
};
use serde::Serialize;
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

pub const TRACEABILITY_CHECK_CONTEXT: &str = "spec/traceability";

/// The change directory this module reads candidate deltas from, per slug.
const CHANGES_DIR: &str = "openspec/changes";

#[derive(Clone)]
pub struct TraceabilityDeps {
    pub db_pool: PgPool,
    pub git_backend: Arc<dyn GitBackend>,
    pub check_runs: Arc<dyn CheckRunRepository>,
    pub branch_protection: Arc<dyn BranchProtectionRepository>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TraceabilityFinding {
    pub kind: String,
    pub requirement: Option<String>,
    pub repository_change_id: Uuid,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RequirementCoverage {
    pub requirement: String,
    pub operation: String,
    pub scoped: bool,
    pub task_adopted: bool,
    pub artifact_recorded: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScenarioEvidence {
    pub requirement: String,
    pub scenario: String,
    pub scenario_key: String,
    /// CAG task 1.1 (design D3): the stable identity — allocated `<!-- scenario-id: … -->` token,
    /// resolved through the recorded allocation, else the deterministic provisional id.
    pub canonical_scenario_id: String,
    /// CAG task 1.2 (design D4): the versioned content fingerprint, from the one shared implementation.
    pub scenario_fingerprint: String,
    pub required: bool,
    pub context: String,
    pub command: Option<String>,
    pub state: String,
    pub check_status: Option<String>,
    pub check_conclusion: Option<String>,
}

/// The one identity+fingerprint computation every evidence path shares: the canonical id of the
/// scenario under the (empty-by-default) allocation map and its `cag-fp/1` content fingerprint.
pub(crate) fn scenario_identity(
    requirement: &str,
    scenario: &spec::Scenario,
    verifications: &[spec::ScenarioVerification],
    allocation: &spec::scenario_identity::ScenarioAllocation,
) -> (String, String) {
    let id = spec::scenario_identity::canonical_scenario_id(
        requirement,
        &scenario.name,
        &scenario.text,
        allocation,
    );
    let fingerprints: Vec<spec::scenario_identity::FingerprintVerification> = verifications
        .iter()
        .map(
            |verification| spec::scenario_identity::FingerprintVerification {
                context: verification.context.clone(),
                command: verification.command.clone(),
            },
        )
        .collect();
    let fingerprint = spec::scenario_identity::scenario_fingerprint(
        requirement,
        &id,
        &scenario.name,
        &scenario.text,
        spec::scenario_requires_verification(&scenario.text),
        &fingerprints,
    );
    (id, fingerprint)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ChangeFacts {
    repository_change_id: Uuid,
    spec_change_id: Uuid,
    slug: String,
    status: String,
    requirements: Vec<(String, String)>,
    task_adopted: bool,
    artifact_recorded: bool,
    scenario_evidence: Vec<ScenarioEvidence>,
}

fn scenario_evidence_state(check: Option<&CheckRun>) -> &'static str {
    match check {
        Some(run)
            if run.status == CheckStatus::Completed
                && run.conclusion == Some(CheckConclusion::Success) =>
        {
            "passed"
        }
        Some(run) if run.status == CheckStatus::Completed => "failed",
        Some(_) => "pending",
        None => "missing",
    }
}

/// A scenario verification is a Merge Gate blocker whenever its named check
/// is not a successful result for the revision being checked. The check stays
/// visible as an ordinary advisory result when branch protection does not
/// require `spec/traceability`; once that context is required, publishing a
/// failure is what makes the existing Merge Gate enforce the evidence.
fn scenario_evidence_blocks_merge_gate(evidence: &[ScenarioEvidence]) -> bool {
    evidence
        .iter()
        .any(|item| item.required && item.state != "passed")
}

/// The exact pinned inputs evidence is judged against (design D6): only check runs recorded
/// for the pinned candidate SHA, with provenance written by the runner for the same identity.
struct EvidenceLookup<'a> {
    checks: &'a [CheckRun],
    historical: &'a [CheckRun],
    candidate_sha: &'a Oid,
    /// The repository's recorded provisional → allocated scenario map: the same view the
    /// runner resolves identity through when it writes evidence.
    allocation: &'a spec::scenario_identity::ScenarioAllocation,
    /// (execution id, check context) of this repository's succeeded validation executions
    /// for the pinned SHA — the server-internal record a forged check-run cannot fake —
    /// with whatever structured verification results were ingested for each.
    trusted_executions: &'a [TrustedExecution],
    /// The subset bound to the candidate's own repository change (provenance
    /// attribution). Test-based verification may reuse across changes (EE-1B,
    /// owner decision 2026-12-22 §2) — same repo, exact SHA, compatible
    /// configuration, identical checks; specialized evidence still requires
    /// the change-bound subset.
    change_bound_executions: &'a [TrustedExecution],
}

/// EE-1 correction task 1.1: the trusted executions, the test-based predicate and the
/// reserved context live in `metadata::verification_reuse` -- the reuse path and this gate
/// call the same functions, there is no second mirror of the predicate here.
#[allow(unused_imports)]
pub(crate) use metadata::verification_reuse::{execution_supports_test_based_evidence, TrustedExecution, TrustedExecutionManifest};

/// The declared checks of one scenario verification, derived exactly the way
/// `run_required_acceptance` derives them from the declared workload
/// (`acceptance_required_checks`' command branch) — one identity derivation,
/// no second mirror.
fn required_checks_for_verification(verification: &spec::ScenarioVerification) -> Vec<metadata::verification_planner::RequiredCheck> {
    let mut checks = Vec::new();
    if let Some(declared) = verification.command.as_deref().filter(|command| verification_results::is_cargo_test_command(command)) {
        let execution_config = serde_json::json!({ "command": declared.split_whitespace().collect::<Vec<_>>() });
        for identity in verification_results::declared_test_filters(declared) {
            checks.push(metadata::verification_planner::RequiredCheck {
                identity,
                execution_config: execution_config.clone(),
                declared_command: Some(declared.to_owned()),
            });
        }
    }
    checks
}

fn build_scenario_evidence(
    requirement: &str,
    requirement_text: &str,
    scenario: &spec::Scenario,
    verification: &spec::ScenarioVerification,
    all_verifications: &[spec::ScenarioVerification],
    lookup: &EvidenceLookup<'_>,
) -> ScenarioEvidence {
    let checks = lookup.checks;
    let historical_checks = lookup.historical;
    let scenario_key = spec::scenario_key(
        requirement,
        requirement_text,
        &scenario.name,
        &scenario.text,
    );
    let (canonical_scenario_id, scenario_fingerprint) =
        scenario_identity(requirement, scenario, all_verifications, lookup.allocation);
    let context = format!("acceptance/{scenario_key}/{}", verification.context);
    let check = checks.iter().find(|run| run.context == context);
    let applicable_executions = if verification.command.as_deref().is_some_and(verification_results::is_cargo_test_command) {
        // Test-based verification (EE-1B, owner decision 2026-12-22 §2): the
        // provenance binding of the producing execution stays untouched, but the
        // evidence applies across changes of the same repository — exact SHA,
        // compatible configuration, identical checks are enforced by the shared
        // predicate below and by the shared evaluator fallback.
        lookup.trusted_executions
    } else {
        // Specialized evidence (change-, object-, stand- or operation-bound)
        // keeps the change-bound subset.
        lookup.change_bound_executions
    };
    let valid_runner_evidence = check.is_some_and(|run| {
        // Design D6 (REQ-CAG-005): the runner's own record must name the pinned candidate
        // SHA — never an ancestor "rewritten" as the head — and carry the same scenario
        // identity, versioned fingerprint, verification context and command the candidate
        // declares. Anything else is not evidence for this scenario on this head.
        run.details
            .get("implementation_sha")
            .and_then(serde_json::Value::as_str)
            == Some(run.sha.as_str())
            && run.sha == *lookup.candidate_sha
            && run
                .details
                .get("requirement_id")
                .and_then(serde_json::Value::as_str)
                == Some(requirement)
            && run
                .details
                .get("scenario_key")
                .and_then(serde_json::Value::as_str)
                == Some(scenario_key.as_str())
            && run
                .details
                .get("canonical_scenario_id")
                .and_then(serde_json::Value::as_str)
                == Some(canonical_scenario_id.as_str())
            && run
                .details
                .get("scenario_fingerprint")
                .and_then(serde_json::Value::as_str)
                == Some(scenario_fingerprint.as_str())
            && run
                .details
                .get("verification_context")
                .and_then(serde_json::Value::as_str)
                == Some(verification.context.as_str())
            && run.details.get("command").and_then(serde_json::Value::as_str)
                == verification.command.as_deref()
            && run
                .details
                .get("task_id")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|value| !value.is_empty())
            // Trust (owner review §2): the details themselves are forgeable by any
            // check-run writer, so the claimed validation execution must exist as a
            // succeeded, server-internal record for this exact SHA and context.
            && metadata::verification_reuse::check_run_cites_trusted_execution(
                &run.details,
                &context,
                verification.command.as_deref(),
                run.sha.as_str(),
                applicable_executions,
            )
            // A run that executed its own Job is held to the test-based
            // predicate; a reused run's source executions are held to the stricter
            // reuse predicate -- both in `metadata::verification_reuse`, once.
            && applicable_executions.iter().any(|trusted| {
                if run.details.get("reused").and_then(serde_json::Value::as_bool) == Some(true) {
                    verification.command.as_deref().is_some_and(|command| metadata::verification_reuse::reused_evidence_supported(trusted, command, run.sha.as_str()))
                } else {
                    Some(trusted.id) == run.details.get("execution_id").and_then(serde_json::Value::as_str).and_then(|value| Uuid::parse_str(value).ok())
                        && execution_supports_test_based_evidence(trusted, verification.command.as_deref(), run.sha.as_str())
                }
            })
    });
    let mut state = if check.is_some_and(|run| run.status != CheckStatus::Completed) {
        "pending"
    } else if check.is_some() && !valid_runner_evidence {
        "failed"
    } else if check.is_none() && historical_checks.iter().any(|run| run.context == context) {
        "stale"
    } else {
        scenario_evidence_state(check)
    };
    // Automatic suite projection (EE-1B, owner decision 2026-12-22 §3): a green
    // suite with a complete declared invocation satisfies the scenario without a
    // per-scenario acceptance check run. The same authoritative evaluator as
    // `run_required_acceptance` — one mechanism, no diverging verdicts.
    if state != "passed" && !applicable_executions.is_empty() {
        let checks = required_checks_for_verification(verification);
        if metadata::verification_planner::scenario_satisfied_from_trusted(
            &checks,
            applicable_executions,
            &canonical_scenario_id,
            &scenario_fingerprint,
            lookup.candidate_sha.as_str(),
            metadata::verification_identity::RetryPolicy { max_attempts: 1 },
        )
        .is_some()
        {
            state = "passed";
        }
    }
    ScenarioEvidence {
        requirement: requirement.to_string(),
        scenario: scenario.name.clone(),
        scenario_key,
        canonical_scenario_id,
        scenario_fingerprint,
        required: verification.required,
        context,
        command: verification.command.clone(),
        state: state.to_string(),
        check_status: check.map(|run| run.status.as_str().to_string()),
        check_conclusion: check.and_then(|run| {
            run.conclusion
                .map(|conclusion| conclusion.as_str().to_string())
        }),
    }
}

/// Computes the live required acceptance blockers for one MR. CAG task 2.1 (REQ-CAG-001,
/// design D1): the candidate delta is read from the git tree at the **pinned source head
/// SHA** — not from the `spec_change_delta` projection of the default branch, which may not
/// exist yet (the SDEL bootstrap-deadlock this change removes). Every read goes to the exact
/// pinned coordinates: the head SHA argument, the target base pinned once below, and the
/// target branch name recorded but never re-resolved. A moved branch therefore cannot
/// retroactively change a pinned result; a new head is a new evaluation.
pub async fn required_scenario_blockers(
    db_pool: &PgPool,
    git_backend: &dyn GitBackend,
    check_runs: &dyn CheckRunRepository,
    mr_id: Uuid,
    repo_id: RepoId,
    sha: &Oid,
    target_branch: &str,
) -> Result<Vec<String>> {
    // Which changes this MR carries: the provenance join stays the *identity* source
    // (slug + spec_change), while the *content* always comes from the candidate tree.
    // CAG correction (owner decision 2026-12-11, design D1): a replacement MR — the same
    // branch re-opened as a new merge request — keeps the commits' own provenance rows,
    // whose `merge_request_id` still names the *previous* MR. Joining by the head commit's
    // own provenance (`propose_file_change` records it) keeps the binding alive; an
    // ambiguous slug→change resolution stays fail-closed below. Historical provenance
    // rows are read, never rewritten.
    let target_ref = if target_branch.starts_with("refs/heads/") {
        target_branch.to_owned()
    } else {
        format!("refs/heads/{target_branch}")
    };
    let default_ref = git_backend
        .resolve_head(repo_id)
        .await?
        .map(|branch| {
            if branch.starts_with("refs/heads/") { branch } else { format!("refs/heads/{branch}") }
        })
        .unwrap_or_default();
    let slugs: Vec<(String, Uuid, Option<String>, Uuid, String)> = sqlx::query_as(
        "SELECT DISTINCT sc.slug, sc.id, sc.created_from_sha, rc.id, COALESCE(line.line_key, 'legacy') \
         FROM agent_provenance ap \
         JOIN repository_change rc ON rc.id = ap.repository_change_id \
         JOIN spec_change sc ON sc.id = rc.spec_change_id \
         LEFT JOIN system_line line ON line.id = sc.line_id \
         LEFT JOIN spec_change_snapshot snapshot ON snapshot.spec_change_id = sc.id AND snapshot.repo_id = rc.repo_id \
         WHERE rc.repo_id = $2 AND (ap.merge_request_id = $1 OR ap.commit_sha = $3) \
           AND (snapshot.target_ref = $4 OR ($5 AND snapshot.target_ref IS NULL AND line.line_key IN ('main', 'legacy'))) \
         ORDER BY sc.slug",
    )
    .bind(mr_id)
    .bind(repo_id.as_uuid())
    .bind(sha.as_str())
    .bind(&target_ref)
    .bind(target_ref == default_ref)
    .fetch_all(db_pool)
    .await
    .map_err(|e| {
        common::Error::Other(format!(
            "failed to load the changes pinned to MR {mr_id}: {e}"
        ))
    })?;

    // Design D1: pin the target base once, before any candidate read. Unresolvable is a
    // fail-closed blocker (design D8), never a silent pass.
    let target_base_sha = match git_backend.list_refs(repo_id).await.ok().and_then(|refs| {
        refs.into_iter()
            .find(|reference| reference.name == format!("refs/heads/{target_branch}"))
            .map(|reference| reference.target)
    }) {
        Some(tip) => match git_backend
            .merge_base(repo_id, tip, sha.clone(), None)
            .await
        {
            Ok(base) => base,
            Err(error) => {
                return Ok(vec![format!(
                    "candidate baseline cannot be pinned: merge base of target branch {target_branch:?} with head {sha} is unresolvable (fail-closed): {error}"
                )]);
            }
        },
        None => {
            return Ok(vec![format!(
                "candidate baseline cannot be pinned: target branch {target_branch:?} is unresolvable (fail-closed)"
            )]);
        }
    };
    // The pinned target base IS the baseline for a new change (design D2); an amendment
    // resolves its own accepted snapshot instead.

    let current = check_runs.list_check_runs(repo_id, sha).await?;
    let history = check_runs
        .list_check_runs_by_context_prefix(repo_id, "acceptance/")
        .await?;
    // CAG REQ-CAG-003: the same recorded allocation view the evidence writers resolve
    // identity through — an allocated scenario keeps its identity across provisional →
    // allocated on both sides of the comparison.
    let allocation_rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT provisional, allocated FROM spec_scenario_allocation WHERE repo_id = $1",
    )
    .bind(repo_id.as_uuid())
    .fetch_all(db_pool)
    .await
    .map_err(|e| {
        common::Error::Other(format!("failed to read spec_scenario_allocation for repo {repo_id}: {e}"))
    })?;
    let allocation = spec::scenario_identity::ScenarioAllocation::from_pairs(allocation_rows);
    // Trust (design D6, owner review §2): succeeded validation executions for the pinned
    // SHA are the only source a check run's claimed execution id may be verified against.
    // EE-1 task 1.3 (REQ-UVE-009): the ingested structured results travel
    // with each trusted execution, so the gate can refuse evidence whose
    // execution never actually ran the expected tests.
    let trusted_executions = metadata::verification_reuse::trusted_executions_for_sha(db_pool, repo_id.as_uuid(), sha.as_str())
        .await
        .map_err(|e| {
            common::Error::Other(format!(
                "failed to read validation executions for repo {repo_id}: {e}"
            ))
        })?;
    // Design D8: one slug resolving to more than one spec change (two Systems carrying the
    // same slug, both pinned to this merge request through this repository) is an ambiguous
    // binding — fail-closed, never an arbitrary pick of one baseline. The current schema
    // already makes this unreachable (spec_source is keyed by repo, spec_change unique per
    // (system, slug)), so the guard is a defense if that ever changes — the gate must not
    // silently pick a baseline if it becomes reachable.
    let mut slug_changes: std::collections::HashMap<&str, std::collections::BTreeSet<Uuid>> =
        std::collections::HashMap::new();
    for (slug, spec_change_id, _, _, _) in &slugs {
        slug_changes
            .entry(slug.as_str())
            .or_default()
            .insert(*spec_change_id);
    }
    let mut blockers = Vec::new();
    let mut ambiguous_slugs = std::collections::HashSet::new();
    for (slug, ids) in &slug_changes {
        if ids.len() > 1 {
            ambiguous_slugs.insert((*slug).to_string());
            blockers.push(format!(
                "change {slug:?} resolves to {} different spec changes pinned to this merge request — ambiguous binding (fail-closed)",
                ids.len()
            ));
        }
    }

    // D2: only delta paths changed from the pinned base need their own provenance.
    // A resolved change in the same MR does not authorize an unrelated delta.
    let changed_slugs = match changed_delta_slugs(git_backend, repo_id, &target_base_sha, sha).await {
        Ok(slugs) => slugs,
        Err(message) => {
            blockers.push(message);
            return Ok(blockers);
        }
    };
    let unresolved_slugs: Vec<_> = changed_slugs
        .into_iter()
        .filter(|slug| !slug_changes.contains_key(slug.as_str()))
        .collect();
    if !unresolved_slugs.is_empty() {
        let registered: Vec<(String, i64)> = sqlx::query_as(
            "SELECT sc.slug, count(DISTINCT sc.id) \
             FROM spec_change sc \
             JOIN spec_source ss ON ss.system_id = sc.system_id \
             WHERE ss.repo_id = $1 AND sc.slug = ANY($2) \
             GROUP BY sc.slug ORDER BY sc.slug",
        )
        .bind(repo_id.as_uuid())
        .bind(&unresolved_slugs)
        .fetch_all(db_pool)
        .await
        .map_err(|e| {
            common::Error::Other(format!(
                "failed to resolve candidate change slugs for repo {repo_id}: {e}"
            ))
        })?;
        for (slug, changes) in registered {
            if changes > 1 {
                blockers.push(format!(
                    "change {slug:?} resolves to {changes} different spec changes for this repository — ambiguous traceability (fail-closed)"
                ));
            } else {
                blockers.push(format!(
                    "candidate changes delta for {slug:?} but no provenance resolves it to this merge request (neither the MR's own provenance nor its head commit's) — no traceability (fail-closed, REQ-CAG-002/007)"
                ));
            }
        }
    }
    for (slug, spec_change_id, created_from_sha, repository_change_id, line_key) in slugs {
        if ambiguous_slugs.contains(&slug) {
            continue;
        }
        // Read the candidate deltas for this slug from the tree at the pinned head. Any
        // read/parse failure is an explicit blocker: the gate never falls back to the
        // DB projection (that fallback is exactly what it exists to remove).
        let deltas = match read_change_deltas(git_backend, repo_id, sha, &slug, BaselineMode::Strict).await {
            Ok(deltas) => deltas,
            Err(message) => {
                blockers.push(message);
                continue;
            }
        };

        // The candidate's own scenario set, as (canonical id, required) pairs: what the
        // obligations below are compared against.
        let mut candidate_requirements = Vec::new();
        for delta in deltas
            .iter()
            .filter(|delta| delta.operation != spec::ChangeOperation::Removed)
        {
            let document = format!(
                "## Requirements\n### Requirement: {}\n<!-- id: {} -->\n{}\n",
                delta.name, delta.requirement_key, delta.text
            );
            let parsed = spec::parse(&delta.capability_key, &document).map_err(|error| {
                common::Error::Other(format!(
                    "failed to parse candidate acceptance contract for MR {mr_id} (change {slug:?}, requirement {}): {error}",
                    delta.requirement_key
                ))
            })?;
            candidate_requirements.extend(parsed.requirements);
        }

        // ---- Baseline (design D2, REQ-CAG-002) ----
        // An amendment (one accepted snapshot of this change in this repository) is held
        // against its own accepted tree; a new change against the accepted projection at
        // the pinned target base, plus the accepted obligations of every requirement the
        // candidate MODIFIES or REMOVES. Ambiguous or unresolvable is fail-closed.
        let snapshot_count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM spec_change_snapshot WHERE spec_change_id = $1 AND repo_id = $2",
        )
        .bind(spec_change_id)
        .bind(repo_id.as_uuid())
        .fetch_one(db_pool)
        .await
        .map_err(|e| {
            common::Error::Other(format!(
                "failed to load accepted snapshots of change {slug:?}: {e}"
            ))
        })?;
        // (capability, requirement id, scenario name, scenario text) of every required
        // scenario the accepted state carries — what the candidate must not silently drop
        // or downgrade.
        let mut obligations: Vec<(String, String, String, String)> = Vec::new();
        if snapshot_count > 1 {
            blockers.push(format!(
                "change {slug:?} has {snapshot_count} accepted snapshots in this repository — ambiguous amendment (fail-closed)"
            ));
        } else if snapshot_count == 1 {
            let Some(created_from) = created_from_sha
                .as_deref()
                .filter(|value| !value.is_empty())
            else {
                blockers.push(format!(
                    "change {slug:?} has an accepted snapshot but no created_from_sha to resolve it against (fail-closed)"
                ));
                continue;
            };
            match Oid::new(created_from.to_string()) {
                    Ok(accepted_oid) => match read_change_deltas(git_backend, repo_id, &accepted_oid, &slug, BaselineMode::Accepted).await {
                        Ok(accepted_deltas) => {
                            for delta in accepted_deltas.iter().filter(|delta| delta.operation != spec::ChangeOperation::Removed) {
                                collect_required_scenarios(&delta.capability_key, &delta.requirement_key, &delta.text, &mut obligations);
                            }
                        }
                        Err(message) => blockers.push(message),
                    },
                    Err(error) => blockers.push(format!(
                        "change {slug:?}'s accepted snapshot created_from_sha {created_from:?} does not resolve (fail-closed): {error}"
                    )),
                }
        } else {
            // CAG correction (design D3, owner decision 2026-12-11): a missing snapshot is
            // NOT sufficient to classify the change as genuinely new. If its change dir
            // already exists at the *pinned* target base, the change was accepted (its
            // seed merge landed); the immutable accepted snapshot is simply missing, and
            // the gate must not invent a baseline from a mutable branch — fail closed and
            // name the штатное recovery action (REQ-CAG-002/007).
            match git_backend
                .list_tree(repo_id, target_base_sha.clone(), &format!("{CHANGES_DIR}/{slug}/specs"))
                .await
            {
                Ok(Some(entries)) if !entries.is_empty() => {
                    blockers.push(format!(
                        "change {slug:?} is already accepted (its change dir exists at the pinned target base) but has no accepted snapshot in this repository (fail-closed, REQ-CAG-002/007); recover the baseline via create_spec_change_snapshot against the accepted seed merge before merging"
                    ));
                    continue;
                }
                Ok(_) => {}
                Err(error) => {
                    blockers.push(format!(
                        "accepted-baseline detection for change {slug:?} failed at pinned target base (fail-closed): {error}"
                    ));
                    continue;
                }
            }
            // New change: the accepted projection at the pinned target base is the baseline
            // for every requirement the candidate MODIFIES or REMOVES.
            let touched: std::collections::BTreeMap<&str, Vec<&str>> = deltas
                .iter()
                .filter(|delta| {
                    matches!(
                        delta.operation,
                        spec::ChangeOperation::Modified | spec::ChangeOperation::Removed
                    )
                })
                .fold(std::collections::BTreeMap::new(), |mut map, delta| {
                    map.entry(delta.capability_key.as_str())
                        .or_default()
                        .push(delta.requirement_key.as_str());
                    map
                });
            for (capability, requirement_ids) in touched {
                match read_projection_requirements(
                    git_backend,
                    repo_id,
                    &target_base_sha,
                    capability,
                )
                .await
                {
                    Ok(requirements) => {
                        for (requirement_id, scenarios) in requirements {
                            if !requirement_ids.contains(&requirement_id.as_str()) {
                                continue;
                            }
                            for scenario in scenarios {
                                if spec::scenario_requires_verification(&scenario.text) {
                                    obligations.push((
                                        capability.to_string(),
                                        requirement_id.clone(),
                                        scenario.name.clone(),
                                        scenario.text.clone(),
                                    ));
                                }
                            }
                        }
                    }
                    Err(message) => blockers.push(message),
                }
            }
        }
        // Consolidation (REQ-CAG-002/006/007): an obligation may move from an accepted
        // change delta into the canonical capability specification before the change is
        // archived. The archive copy is never normative. Only a requirement absent from
        // the candidate delta is resolved from the canonical spec, and only under the
        // capability that declared it; a matching canonical scenario is then classified by
        // the same identity/fingerprint rules as any candidate scenario.
        let candidate_keys: std::collections::HashSet<(String, String)> = deltas
            .iter()
            .filter(|delta| delta.operation != spec::ChangeOperation::Removed)
            .map(|delta| (delta.capability_key.clone(), delta.requirement_key.clone()))
            .collect();
        let removed_keys: std::collections::HashSet<(String, String)> = deltas
            .iter()
            .filter(|delta| delta.operation == spec::ChangeOperation::Removed)
            .map(|delta| (delta.capability_key.clone(), delta.requirement_key.clone()))
            .collect();
        let mut needed: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> =
            std::collections::BTreeMap::new();
        for (capability, requirement_id, _, _) in &obligations {
            if !removed_keys.contains(&(capability.clone(), requirement_id.clone())) {
                needed
                    .entry(capability.clone())
                    .or_default()
                    .insert(requirement_id.clone());
            }
        }
        for (capability, requirement_id) in &candidate_keys {
            needed
                .entry(capability.clone())
                .or_default()
                .insert(requirement_id.clone());
        }
        for (capability, requirement_ids) in needed {
            let missing: Vec<String> = requirement_ids
                .into_iter()
                .filter(|id| !candidate_keys.contains(&(capability.clone(), id.clone())))
                .collect();
            if missing.is_empty() {
                continue;
            }
            let canonical =
                match read_canonical_requirements(git_backend, repo_id, sha, &capability).await {
                    Ok(requirements) => requirements,
                    Err(message) => {
                        blockers.push(message);
                        continue;
                    }
                };
            let mut selected: Vec<spec::Requirement> = canonical
                .into_iter()
                .filter(|requirement| missing.iter().any(|id| id == requirement.id.as_str()))
                .collect();
            let mut seen_requirements = std::collections::HashSet::new();
            let mut seen_scenarios = std::collections::HashSet::new();
            let mut ambiguous = false;
            for requirement in &selected {
                if !seen_requirements.insert(requirement.id.as_str().to_string()) {
                    blockers.push(format!(
                        "canonical specification {capability:?} carries requirement {} more than once — ambiguous (fail-closed)",
                        requirement.id.as_str()
                    ));
                    ambiguous = true;
                }
                for scenario in &requirement.scenarios {
                    let canonical_id = spec::scenario_identity::canonical_scenario_id(
                        requirement.id.as_str(),
                        &scenario.name,
                        &scenario.text,
                        &allocation,
                    );
                    if !seen_scenarios.insert(canonical_id.clone()) {
                        blockers.push(format!(
                            "canonical specification {capability:?} carries scenario {canonical_id:?} more than once — ambiguous (fail-closed)"
                        ));
                        ambiguous = true;
                    }
                }
            }
            if !ambiguous {
                candidate_requirements.append(&mut selected);
            }
        }
        // ---- Classes (design D5, REQ-CAG-004): matched by canonical_scenario_id,
        // compared by scenario_fingerprint — never by scenario name. Removed and
        // downgraded hold the accepted obligation; modified re-demands evidence (the
        // evidence loop below, whose scenario_key follows the same content change).
        let baseline_entries: Vec<ScenarioClassInput> = obligations
            .iter()
            .map(|(_, requirement_id, name, text)| {
                let canonical = spec::scenario_identity::canonical_scenario_id(
                    requirement_id,
                    name,
                    text,
                    &allocation,
                );
                let verifications = spec::scenario_verifications(text);
                let fingerprint = spec::scenario_identity::scenario_fingerprint(
                    requirement_id,
                    &canonical,
                    name,
                    text,
                    true,
                    &verifications
                        .iter()
                        .map(|verification| spec::scenario_identity::FingerprintVerification {
                            context: verification.context.clone(),
                            command: verification.command.clone(),
                        })
                        .collect::<Vec<_>>(),
                );
                ScenarioClassInput {
                    canonical_id: canonical,
                    fingerprint,
                    required: true,
                    requirement_id: requirement_id.clone(),
                    name: name.clone(),
                }
            })
            .collect();
        let candidate_entries: Vec<ScenarioClassInput> = candidate_requirements
            .iter()
            .flat_map(|req| {
                req.scenarios.iter().map(|scenario| {
                    let verifications = spec::scenario_verifications(&scenario.text);
                    let fingerprint = spec::scenario_identity::scenario_fingerprint(
                        req.id.as_str(),
                        &scenario.id,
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
                    );
                    ScenarioClassInput {
                        canonical_id: allocation.resolve(&scenario.id),
                        fingerprint,
                        required: spec::scenario_requires_verification(&scenario.text),
                        requirement_id: req.id.as_str().to_string(),
                        name: scenario.name.clone(),
                    }
                })
            })
            .collect();
        // Substantive authorization (design D7, REQ-CAG-006; owner review §2): only a
        // recorded human authorization bound to this exact set of pinned coordinates —
        // head, target base, target branch AND the accepted baseline — lifts the
        // obligation. Any changed coordinate makes the grant worthless, and a grant pinned
        // to a different baseline is itself a fail-closed blocker: the owner authorized a
        // different accepted state than the one now being evaluated.
        let grants: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT a.canonical_scenario_id, a.operation, a.baseline_sha \
             FROM required_scenario_authorization a \
             WHERE a.merge_request_id = $1 AND a.candidate_sha = $2 \
               AND a.target_base_sha = $3 AND a.target_branch = $4",
        )
        .bind(mr_id)
        .bind(sha.as_str())
        .bind(target_base_sha.as_str())
        .bind(target_branch)
        .fetch_all(db_pool)
        .await
        .map_err(|e| {
            common::Error::Other(format!("failed to read required-scenario authorizations for MR {mr_id}: {e}"))
        })?;
        for (class, entry) in classify_scenarios(&baseline_entries, &candidate_entries) {
            match class {
                ScenarioClass::Removed => {
                    let granted = grants.iter().any(|(canonical, operation, baseline)| {
                        canonical == &entry.canonical_id
                            && operation == "removed"
                            && baseline == created_from_sha.as_deref().unwrap_or("")
                    });
                    if !granted {
                        blockers.push(format!(
                            "accepted required scenario {:?} ({}) is removed by the candidate; authorization REQ-CAG-006 required (fail-closed)",
                            entry.name, entry.requirement_id
                        ));
                    }
                }
                ScenarioClass::Downgraded => {
                    let granted = grants.iter().any(|(canonical, operation, baseline)| {
                        canonical == &entry.canonical_id
                            && operation == "downgraded"
                            && baseline == created_from_sha.as_deref().unwrap_or("")
                    });
                    if !granted {
                        blockers.push(format!(
                            "accepted required scenario {:?} ({}) is downgraded to optional by the candidate; authorization REQ-CAG-006 required (fail-closed)",
                            entry.name, entry.requirement_id
                        ));
                    }
                }
                // Added and modified re-demand evidence, which the loop below already does
                // on the pinned head; unchanged reuses it (task 3.1 tightens the reuse
                // predicate to exact SHA + fingerprint).
                ScenarioClass::Added | ScenarioClass::Modified | ScenarioClass::Unchanged => {}
            }
            // A grant naming this scenario but pinned to another accepted baseline is a
            // coordinate change, not a lift (owner review §2): fail-closed, even when the
            // obligation itself no longer exists in the new baseline.
            if grants.iter().any(|(canonical, _, baseline)| {
                canonical == &entry.canonical_id && baseline != created_from_sha.as_deref().unwrap_or("")
            }) {
                blockers.push(format!(
                    "authorization for scenario {:?} ({}) is pinned to a different accepted baseline (fail-closed)",
                    entry.name, entry.requirement_id
                ));
            }
        }

        // Evidence (task 2.1 behaviour unchanged): every candidate required scenario needs
        // its acceptance evidence on the pinned head.
        let require_change_binding = !matches!(line_key.as_str(), "main" | "legacy");
        // EE-1B (owner decision 2026-12-22 §2): test-based verification may apply
        // results of an execution initiated under a *different* change of the same
        // repository. An *unbound* (None) execution is not "another change" — the
        // release-line invariant (unbound same-SHA evidence never authorizes a
        // release change) is kept fail-closed.
        let change_executions: Vec<_> = trusted_executions
            .iter()
            .filter(|execution| {
                execution.repository_change_id.is_some()
                    || (!require_change_binding && execution.repository_change_id.is_none())
            })
            .cloned()
            .collect();
        for req in &candidate_requirements {
            for scenario in &req.scenarios {
                if !spec::scenario_requires_verification(&scenario.text) {
                    continue;
                }
                let verifications = spec::scenario_verifications(&scenario.text);
                if verifications.is_empty() {
                    blockers.push(format!(
                        "required scenario {:?} ({}) has missing verification",
                        scenario.name,
                        req.id.as_str()
                    ));
                    continue;
                }
                for verification in verifications.iter().filter(|item| item.required) {
                    let evidence = build_scenario_evidence(
                        req.id.as_str(),
                        &req.text,
                        scenario,
                        verification,
                        &verifications,
                        &EvidenceLookup {
                            checks: &current,
                            historical: &history,
                            candidate_sha: sha,
                            allocation: &allocation,
                            trusted_executions: &change_executions,
                            change_bound_executions: &change_executions,
                        },
                    );
                    if evidence.state != "passed" {
                        blockers.push(format!(
                            "required scenario {:?} ({}) acceptance evidence is {}",
                            scenario.name,
                            req.id.as_str(),
                            evidence.state
                        ));
                    }
                }
            }
        }
    }
    Ok(blockers)
}

async fn changed_delta_slugs(
    git_backend: &dyn GitBackend,
    repo_id: RepoId,
    target_base_sha: &Oid,
    sha: &Oid,
) -> std::result::Result<std::collections::BTreeSet<String>, String> {
    let paths = git_backend
        .diff_tree_paths(repo_id, target_base_sha.clone(), sha.clone())
        .await
        .map_err(|error| {
            format!("candidate delta diff from pinned base {target_base_sha} to head {sha} unreadable (fail-closed): {error}")
        })?;
    let mut slugs = std::collections::BTreeSet::new();
    for change in &paths {
        let old_path = match &change.kind {
            git::ChangeKind::Renamed { from, .. } => Some(from.as_str()),
            _ => None,
        };
        for path in std::iter::once(change.path.as_str()).chain(old_path) {
            let Some(relative) = path.strip_prefix(CHANGES_DIR).and_then(|suffix| suffix.strip_prefix('/')) else {
                continue;
            };
            let mut parts = relative.split('/');
            if let (Some(slug), Some("specs")) = (parts.next(), parts.next()) {
                slugs.insert(slug.to_owned());
            }
        }
    }
    Ok(slugs)
}

/// How strict `read_change_deltas` is about a delta file that parses to zero
/// requirement rows (CAG correction follow-up, REQ-SDEL-002 alignment):
/// - `Strict` (candidate trees, design D8): zero rows is an explicit blocker — a
///   mutated candidate whose delta says nothing must never silently pass. A candidate
///   placeholder is never accepted, marker or not.
/// - `Accepted` (immutable accepted baselines): a zero-row file is tolerated ONLY when
///   it explicitly declares the absence of a normative delta (`Normative delta: none`
///   — the file the proposal validator forces onto no-delta implementation
///   corrections). Prose WITHOUT the declaration is an unrecognized normative delta:
///   fail-closed. Read/parse errors stay fail-closed in both modes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum BaselineMode {
    Strict,
    Accepted,
}

/// The explicit marker distinguishing a declared no-normative-delta file (REQ-SDEL-002)
/// from an unrecognized one. The proposal validator forces exactly this file into every
/// no-delta implementation correction today (known REQ-SDEL-002 gap, recorded
/// separately — the validator fix belongs to the remaining SDEL work).
const NO_NORMATIVE_DELTA_MARKER: &str = "Normative delta: none";

async fn read_change_deltas(
    git_backend: &dyn GitBackend,
    repo_id: RepoId,
    oid: &Oid,
    slug: &str,
    mode: BaselineMode,
) -> std::result::Result<Vec<spec::ChangeDelta>, String> {
    let specs_dir = format!("{CHANGES_DIR}/{slug}/specs");
    let entries = git_backend
        .list_tree(repo_id, oid.clone(), &specs_dir)
        .await
        .map_err(|error| format!("candidate tree {specs_dir:?} unreadable at pinned head {oid} (fail-closed): {error}"))?
        .unwrap_or_default();
    let mut deltas = Vec::new();
    for entry in entries.iter().filter(|entry| entry.is_dir) {
        let path = format!("{specs_dir}/{}/spec.md", entry.name);
        let bytes = git_backend
            .read_blob_at_path(repo_id, oid.clone(), &path)
            .await
            .map_err(|error| format!("candidate delta {path:?} unreadable at pinned head {oid} (fail-closed): {error}"))?;
        let Some(bytes) = bytes else { continue };
        let content = String::from_utf8(bytes).map_err(|_| {
            format!(
                "candidate delta {path:?} is not valid UTF-8 at pinned head {oid} (fail-closed)"
            )
        })?;
        let (rows, _findings) = spec::parse_delta_file(&entry.name, &content).map_err(|error| {
            format!(
                "candidate delta {path:?} unparseable at pinned head {oid} (fail-closed): {error}"
            )
        })?;
        // Design D8: a delta file that parses to nothing (plain prose, a lost heading) is
        // unparseable for gating purposes — silently treating it as "no obligations" would
        // be exactly the fallback this gate exists to remove.
        if rows.is_empty() {
            match mode {
                BaselineMode::Strict => {
                    return Err(format!(
                        "candidate delta {path:?} carries no recognizable delta at pinned head {oid} (fail-closed)"
                    ));
                }
                BaselineMode::Accepted => {
                    if content.contains(NO_NORMATIVE_DELTA_MARKER) {
                        continue;
                    }
                    return Err(format!(
                        "accepted delta {path:?} parses to no requirements and declares no normative-delta exemption (fail-closed, REQ-CAG-007)"
                    ));
                }
            }
        }
        deltas.extend(rows);
    }
    Ok(deltas)
}

/// Reads the accepted projection's requirements (with their scenarios) for one capability
/// from `openspec/specs/<capability>/spec.md` at `base`. A missing file is an empty set —
/// there is no accepted requirement to hold — but a read or parse failure is fail-closed.
/// Reads the canonical capability specification at a pinned candidate head. Unlike the
/// accepted projection read for the target base, this is the candidate's own result: a
/// consolidated obligation must be judged there, never from an `archive/` copy.
async fn read_canonical_requirements(
    git_backend: &dyn GitBackend,
    repo_id: RepoId,
    oid: &Oid,
    capability: &str,
) -> std::result::Result<Vec<spec::Requirement>, String> {
    let path = format!("openspec/specs/{capability}/spec.md");
    let Some(bytes) = git_backend
        .read_blob_at_path(repo_id, oid.clone(), &path)
        .await
        .map_err(|error| {
            format!("canonical specification {path:?} unreadable at pinned candidate {oid} (fail-closed): {error}")
        })?
    else {
        return Ok(Vec::new());
    };
    let content = String::from_utf8(bytes).map_err(|_| {
        format!("canonical specification {path:?} is not valid UTF-8 at pinned candidate {oid} (fail-closed)")
    })?;
    spec::parse(capability, &content)
        .map(|parsed| parsed.requirements)
        .map_err(|error| {
            format!("canonical specification {path:?} unparseable at pinned candidate {oid} (fail-closed): {error}")
        })
}

async fn read_projection_requirements(
    git_backend: &dyn GitBackend,
    repo_id: RepoId,
    base: &Oid,
    capability: &str,
) -> std::result::Result<Vec<(String, Vec<spec::Scenario>)>, String> {
    let path = format!("openspec/specs/{capability}/spec.md");
    let Some(bytes) = git_backend
        .read_blob_at_path(repo_id, base.clone(), &path)
        .await
        .map_err(|error| format!("accepted projection {path:?} unreadable at pinned target base {base} (fail-closed): {error}"))?
    else {
        return Ok(Vec::new());
    };
    let content = String::from_utf8(bytes)
        .map_err(|_| format!("accepted projection {path:?} is not valid UTF-8 at pinned target base {base} (fail-closed)"))?;
    let parsed = spec::parse(capability, &content)
        .map_err(|error| format!("accepted projection {path:?} unparseable at pinned target base {base} (fail-closed): {error}"))?;
    Ok(parsed
        .requirements
        .into_iter()
        .map(|req| (req.id.as_str().to_string(), req.scenarios))
        .collect())
}

/// Collects a delta text's required scenarios (capability, requirement id, scenario name,
/// body) into `out`, for baseline obligation tracking.
fn collect_required_scenarios(
    capability: &str,
    requirement_id: &str,
    requirement_text: &str,
    out: &mut Vec<(String, String, String, String)>,
) {
    let document = format!(
        "## Requirements\n### Requirement: placeholder\n<!-- id: {requirement_id} -->\n{requirement_text}\n"
    );
    let Ok(parsed) = spec::parse("baseline", &document) else {
        return;
    };
    for req in parsed.requirements {
        for scenario in req.scenarios {
            if spec::scenario_requires_verification(&scenario.text) {
                out.push((
                    capability.to_string(),
                    requirement_id.to_string(),
                    scenario.name,
                    scenario.text,
                ));
            }
        }
    }
}

/// One scenario as the classifier (design D5, REQ-CAG-004) sees it: identity, content
/// fingerprint and requiredness, plus the naming the blocker messages cite.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ScenarioClassInput {
    canonical_id: String,
    fingerprint: String,
    required: bool,
    requirement_id: String,
    name: String,
}

/// The five comparison classes of design D5.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ScenarioClass {
    Added,
    Modified,
    Unchanged,
    Removed,
    Downgraded,
}

/// Classifies every scenario of the union of baseline and candidate, matched strictly by
/// `canonical_id` (never by name: a rename with an allocated token is modified, not
/// remove+add) and compared by the full `fingerprint`.
fn classify_scenarios(
    baseline: &[ScenarioClassInput],
    candidate: &[ScenarioClassInput],
) -> Vec<(ScenarioClass, ScenarioClassInput)> {
    let mut result = Vec::new();
    for entry in candidate {
        match baseline.iter().find(|accepted| accepted.canonical_id == entry.canonical_id) {
            None => result.push((ScenarioClass::Added, entry.clone())),
            Some(accepted) => {
                let class = if accepted.required && !entry.required {
                    ScenarioClass::Downgraded
                } else if accepted.fingerprint != entry.fingerprint {
                    ScenarioClass::Modified
                } else {
                    ScenarioClass::Unchanged
                };
                result.push((class, accepted.clone()));
            }
        }
    }
    for accepted in baseline {
        if !candidate.iter().any(|entry| entry.canonical_id == accepted.canonical_id) {
            result.push((ScenarioClass::Removed, accepted.clone()));
        }
    }
    result
}

fn status_is_at_least(status: &str, threshold: &str) -> bool {
    const ORDER: [&str; 6] = [
        "PLANNED",
        "READY",
        "IN_PROGRESS",
        "COMPLETED",
        "VERIFIED",
        "MERGED",
    ];
    let Some(status_index) = ORDER.iter().position(|value| *value == status) else {
        return false;
    };
    let Some(threshold_index) = ORDER.iter().position(|value| *value == threshold) else {
        return false;
    };
    status_index >= threshold_index
}

/// Pure coverage projection pinned by unit tests. `task_adopted` and
/// `artifact_recorded` are facts for the repository change, so every delta
/// in that change receives the same change-level coverage state. The output
/// says that explicitly rather than inventing a delta-to-file relationship
/// that the schema does not own yet.
fn coverage_for_change(change: &ChangeFacts) -> Vec<RequirementCoverage> {
    change
        .requirements
        .iter()
        .map(|(requirement, operation)| RequirementCoverage {
            requirement: requirement.clone(),
            operation: operation.clone(),
            scoped: true,
            task_adopted: change.task_adopted,
            artifact_recorded: change.artifact_recorded,
        })
        .collect()
}

/// Runs the structural check for one repository commit and publishes it as
/// `(repo_id, sha, "spec/traceability")`. Artifact commits are validated by
/// git ancestry rather than by trusting a string in provenance.
pub async fn run_and_publish(
    deps: &TraceabilityDeps,
    repo_id: RepoId,
    sha: &Oid,
    branch: &str,
) -> Result<Option<CheckRun>> {
    // EE-1 task 1.3 (REQ-UVE-009): the ingested structured results travel
    // with each trusted execution, so the gate can refuse evidence whose
    // execution never actually ran the expected tests.
    let trusted_executions = metadata::verification_reuse::trusted_executions_for_sha(&deps.db_pool, repo_id.as_uuid(), sha.as_str())
        .await
        .map_err(|e| {
            common::Error::Other(format!(
                "failed to read validation executions for repo {repo_id}: {e}"
            ))
        })?;
    let target_ref = if branch.starts_with("refs/heads/") {
        branch.to_owned()
    } else {
        format!("refs/heads/{branch}")
    };
    let default_ref = deps
        .git_backend
        .resolve_head(repo_id)
        .await?
        .map(|branch| {
            if branch.starts_with("refs/heads/") { branch } else { format!("refs/heads/{branch}") }
        })
        .unwrap_or_default();
    type ChangeRow = (Uuid, Uuid, String, String, String);
    let rows: Vec<ChangeRow> = sqlx::query_as(
        "SELECT rc.id, rc.spec_change_id, sc.slug, rc.status, COALESCE(line.line_key, 'legacy') \
         FROM repository_change rc \
         JOIN spec_change sc ON sc.id = rc.spec_change_id \
         LEFT JOIN system_line line ON line.id = sc.line_id \
         LEFT JOIN spec_change_snapshot snapshot ON snapshot.spec_change_id = sc.id AND snapshot.repo_id = rc.repo_id \
         WHERE rc.repo_id = $1 \
           AND (snapshot.target_ref = $2 \
                OR EXISTS (SELECT 1 FROM agent_provenance ap \
                           JOIN merge_request mr ON mr.id = ap.merge_request_id \
                           WHERE ap.repository_change_id = rc.id \
                             AND mr.status = 'open' \
                             AND mr.source_repo_id = rc.repo_id \
                             AND mr.source_branch = $4 \
                             AND snapshot.target_ref = 'refs/heads/' || mr.target_branch) \
                OR ($3 AND snapshot.target_ref IS NULL AND line.line_key IN ('main', 'legacy'))) \
         ORDER BY sc.slug, rc.id",
    )
    .bind(repo_id.as_uuid())
    .bind(&target_ref)
    .bind(target_ref == default_ref)
    .bind(branch.trim_start_matches("refs/heads/"))
    .fetch_all(&deps.db_pool)
    .await
    .map_err(|e| {
        common::Error::Other(format!(
            "failed to load repository changes for spec traceability: {e}"
        ))
    })?;

    let mut changes = Vec::with_capacity(rows.len());
    let checks = deps.check_runs.list_check_runs(repo_id, sha).await?;
    // CAG REQ-CAG-003: the same allocation view the evidence writers resolve identity through.
    let allocation_rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT provisional, allocated FROM spec_scenario_allocation WHERE repo_id = $1",
    )
    .bind(repo_id.as_uuid())
    .fetch_all(&deps.db_pool)
    .await
    .map_err(|e| common::Error::Other(format!("failed to read spec_scenario_allocation for repo {repo_id}: {e}")))?;
    let allocation = spec::scenario_identity::ScenarioAllocation::from_pairs(allocation_rows);
    let historical_acceptance_checks = deps
        .check_runs
        .list_check_runs_by_context_prefix(repo_id, "acceptance/")
        .await?;
    for (repository_change_id, spec_change_id, slug, status, line_key) in rows {
        let change_executions: Vec<_> = trusted_executions
            .iter()
            .filter(|execution| {
                execution.repository_change_id.is_some()
                    || (matches!(line_key.as_str(), "main" | "legacy")
                        && execution.repository_change_id.is_none())
            })
            .cloned()
            .collect();
        let requirements: Vec<(String, String)> = sqlx::query_as(
            "SELECT requirement_key, operation FROM spec_change_delta \
             WHERE spec_change_id = $1 ORDER BY position",
        )
        .bind(spec_change_id)
        .fetch_all(&deps.db_pool)
        .await
        .map_err(|e| {
            common::Error::Other(format!(
                "failed to load requirement deltas for spec change {slug:?}: {e}"
            ))
        })?;

        let task_count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM agent_task WHERE repository_change_id = $1",
        )
        .bind(repository_change_id)
        .fetch_one(&deps.db_pool)
        .await
        .map_err(|e| {
            common::Error::Other(format!(
                "failed to load adopted tasks for repository change {repository_change_id}: {e}"
            ))
        })?;

        let artifact_rows: Vec<(Option<String>, Option<Uuid>)> = sqlx::query_as(
            "SELECT commit_sha, merge_request_id FROM agent_provenance \
             WHERE repository_change_id = $1 \
               AND (commit_sha IS NOT NULL OR merge_request_id IS NOT NULL)",
        )
        .bind(repository_change_id)
        .fetch_all(&deps.db_pool)
        .await
        .map_err(|e| {
            common::Error::Other(format!(
                "failed to load artifacts for repository change {repository_change_id}: {e}"
            ))
        })?;

        // A scenario's verification contract is authored in the SPEC repo's
        // current projection. The check evidence, however, belongs to the
        // implementation repository and the exact commit being checked.
        // The LEFT JOIN keeps an ADDED delta visible even before its new
        // requirement has reached the current spec projection.
        type DeltaRow = (String, String, String, String, String);
        let deltas: Vec<DeltaRow> = sqlx::query_as(
            "SELECT capability_key, requirement_key, name, text, operation \
             FROM spec_change_delta WHERE spec_change_id = $1 AND operation != 'REMOVED' ORDER BY position",
        )
        .bind(spec_change_id)
        .fetch_all(&deps.db_pool)
        .await
        .map_err(|e| common::Error::Other(format!("failed to load scenario verification contracts for spec change {slug:?}: {e}")))?;
        let mut scenario_evidence = Vec::new();
        for (capability, requirement, name, text, _operation) in deltas {
            let document = format!(
                "## Requirements\n### Requirement: {name}\n<!-- id: {requirement} -->\n{text}\n"
            );
            let Ok(parsed) = spec::parse(&capability, &document) else {
                continue;
            };
            for req in parsed.requirements {
                for scenario in req.scenarios {
                    let verifications = spec::scenario_verifications(&scenario.text);
                    if spec::scenario_requires_verification(&scenario.text)
                        && verifications.is_empty()
                    {
                        let (canonical_scenario_id, scenario_fingerprint) =
                            scenario_identity(&requirement, &scenario, &verifications, &allocation);
                        scenario_evidence.push(ScenarioEvidence {
                            requirement: requirement.clone(),
                            scenario: scenario.name.clone(),
                            scenario_key: spec::scenario_key(
                                &requirement,
                                &req.text,
                                &scenario.name,
                                &scenario.text,
                            ),
                            canonical_scenario_id,
                            scenario_fingerprint,
                            required: true,
                            context: String::new(),
                            command: None,
                            state: "missing".to_string(),
                            check_status: None,
                            check_conclusion: None,
                        });
                        continue;
                    }
                    for verification in &verifications {
                        scenario_evidence.push(build_scenario_evidence(
                            &requirement,
                            &req.text,
                            &scenario,
                            verification,
                            &verifications,
                            &EvidenceLookup {
                                checks: &checks,
                                historical: &historical_acceptance_checks,
                                candidate_sha: sha,
                                allocation: &allocation,
                                trusted_executions: &change_executions,
                                change_bound_executions: &change_executions,
                            },
                        ));
                    }
                }
            }
        }

        changes.push(ChangeFacts {
            repository_change_id,
            spec_change_id,
            slug,
            status,
            requirements,
            task_adopted: task_count > 0,
            artifact_recorded: !artifact_rows.is_empty(),
            scenario_evidence,
        });
    }

    let mut findings = Vec::new();
    let mut coverage = Vec::new();
    let mut scenario_evidence = Vec::new();
    let mut artifact_commits = BTreeSet::new();
    for change in &changes {
        coverage.extend(coverage_for_change(change));
        scenario_evidence.extend(change.scenario_evidence.clone());
        for evidence in &change.scenario_evidence {
            if evidence.required && evidence.state != "passed" {
                findings.push(TraceabilityFinding {
                    kind: format!("scenario_evidence_{}", evidence.state),
                    requirement: Some(evidence.requirement.clone()),
                    repository_change_id: change.repository_change_id,
                    detail: format!(
                        "scenario {:?} requires check context {:?}, but evidence is {}",
                        evidence.scenario, evidence.context, evidence.state
                    ),
                });
            }
        }
        if status_is_at_least(&change.status, "COMPLETED") && !change.artifact_recorded {
            findings.push(TraceabilityFinding {
                kind: "completed_change_without_artifact".to_string(),
                requirement: None,
                repository_change_id: change.repository_change_id,
                detail: format!(
                    "repository change {:?} is {} but has no recorded commit or Merge Request",
                    change.slug, change.status
                ),
            });
        }

        let commits: Vec<Option<String>> = sqlx::query_scalar(
            "SELECT commit_sha FROM agent_provenance \
             WHERE repository_change_id = $1 AND commit_sha IS NOT NULL",
        )
        .bind(change.repository_change_id)
        .fetch_all(&deps.db_pool)
        .await
        .map_err(|e| {
            common::Error::Other(format!(
                "failed to load artifact commits for repository change {}: {e}",
                change.repository_change_id
            ))
        })?;
        artifact_commits.extend(
            commits
                .into_iter()
                .flatten()
                .map(|commit| (commit, change.repository_change_id)),
        );
    }

    for (artifact_sha, repository_change_id) in artifact_commits {
        let artifact_oid = match Oid::new(artifact_sha.clone()) {
            Ok(oid) => oid,
            Err(_) => {
                findings.push(TraceabilityFinding {
                    kind: "invalid_artifact_commit".to_string(),
                    requirement: None,
                    repository_change_id,
                    detail: format!("provenance contains an invalid commit SHA {artifact_sha:?}"),
                });
                continue;
            }
        };
        match deps.git_backend.merge_base(repo_id, artifact_oid.clone(), sha.clone(), None).await {
            Ok(base) if base == artifact_oid => {}
            Ok(base) => findings.push(TraceabilityFinding {
                kind: "artifact_commit_not_reachable".to_string(),
                requirement: None,
                repository_change_id,
                detail: format!("artifact commit {artifact_sha} is not an ancestor of checked commit {}; common ancestor is {base}", sha),
            }),
            Err(error) => findings.push(TraceabilityFinding {
                kind: "artifact_commit_unresolvable".to_string(),
                requirement: None,
                repository_change_id,
                detail: format!("artifact commit {artifact_sha} cannot be resolved from checked commit {sha}: {error}"),
            }),
        }
    }

    let scenario_evidence_incomplete = scenario_evidence_blocks_merge_gate(&scenario_evidence);
    // The real branch-protection lookup this module's own doc comment
    // already promised (see the module doc header for why this is now a
    // real check, not an unconditional publish) -- same pattern
    // `merge_requests::evaluate_merge_gate_for` uses to decide which
    // context names are "required" for a given target branch.
    let rules = deps.branch_protection.list_effective_rules(repo_id).await?;
    let ref_name = format!("refs/heads/{branch}");
    let context_is_required = metadata::matching_rule(&rules, &ref_name).is_some_and(|rule| {
        rule.required_check_contexts
            .iter()
            .any(|context| context == TRACEABILITY_CHECK_CONTEXT)
    });
    let check_blocks_merge_gate = scenario_evidence_incomplete && context_is_required;
    let details = serde_json::json!({
        "check": "spec-traceability",
        "version": 2,
        "scenario_evidence_incomplete": scenario_evidence_incomplete,
        "acceptance_gate": {
            "required_scenarios": true,
            "blocking": scenario_evidence_incomplete,
        },
        "blocking": check_blocks_merge_gate,
        "scope": {
            "repository_changes": changes.len(),
            "requirements": coverage.len(),
        },
        "coverage": coverage,
        "scenario_evidence": scenario_evidence,
        "findings": findings,
        "limitations": [
            "coverage is change-level because the current model does not yet map individual requirement deltas to source files or tests",
            "the synchronous Merge Gate blocks only explicitly required acceptance scenarios; the structural traceability check remains governed by branch protection",
            "semantic implementation verification is intentionally not part of structural Phase 9f",
        ],
    });
    // Keep the check advisory when it is not named by branch protection, but
    // publish a failure for missing/failed/pending scenario evidence so the
    // existing Merge Gate blocks the MR when this context is required.
    let conclusion = if check_blocks_merge_gate {
        CheckConclusion::Failure
    } else {
        CheckConclusion::Success
    };
    // New SDC snapshots get an immutable, per-change result alongside the
    // legacy Check Run. The shared Check Run key cannot distinguish lines
    // whose commits happen to have the same SHA.
    let projection_rules = deps.branch_protection.list_effective_rules(repo_id).await?;
    let mut has_release_projection = false;
    type LineProjectionTarget = (Option<Uuid>, Option<String>, Option<String>, Option<Uuid>);
    for change in &changes {
        let target: Option<LineProjectionTarget> = sqlx::query_as(
            "SELECT sc.line_id, line.line_key, snapshot.target_ref, snapshot.binding_generation_id \
             FROM repository_change rc \
             JOIN spec_change sc ON sc.id = rc.spec_change_id \
             LEFT JOIN system_line line ON line.id = sc.line_id \
             LEFT JOIN spec_change_snapshot snapshot ON snapshot.spec_change_id = sc.id AND snapshot.repo_id = rc.repo_id \
             WHERE rc.id = $1 AND rc.repo_id = $2",
        )
        .bind(change.repository_change_id)
        .bind(repo_id.as_uuid())
        .fetch_optional(&deps.db_pool)
        .await
        .map_err(|error| common::Error::Other(format!("failed to resolve line-aware traceability target: {error}")))?;
        let Some((Some(line_id), Some(line_key), Some(target_ref), Some(binding_generation_id))) = target else {
            continue;
        };
        has_release_projection |= !matches!(line_key.as_str(), "main" | "legacy");
        let context_required = metadata::matching_rule(&projection_rules, &target_ref)
            .is_some_and(|rule| rule.required_check_contexts.iter().any(|context| context == TRACEABILITY_CHECK_CONTEXT));
        let incomplete = scenario_evidence_blocks_merge_gate(&change.scenario_evidence);
        let projection_conclusion = if context_required && incomplete { "failure" } else { "success" };
        let change_coverage = coverage_for_change(change);
        let change_findings: Vec<_> = findings.iter()
            .filter(|finding| finding.repository_change_id == change.repository_change_id)
            .collect();
        let projection_details = serde_json::json!({
            "check": "spec-traceability",
            "version": 1,
            "repository_change_id": change.repository_change_id,
            "spec_change_id": change.spec_change_id,
            "line_id": line_id,
            "target_ref": target_ref,
            "binding_generation_id": binding_generation_id,
            "sha": sha.as_str(),
            "scenario_evidence_incomplete": incomplete,
            "coverage": change_coverage,
            "scenario_evidence": change.scenario_evidence,
            "findings": change_findings,
        });
        crate::line_check_projection::upsert(
            &deps.db_pool,
            change.repository_change_id,
            repo_id.as_uuid(),
            line_id,
            &target_ref,
            binding_generation_id,
            sha.as_str(),
            TRACEABILITY_CHECK_CONTEXT,
            projection_conclusion,
            projection_details,
        ).await?;
    }
    if has_release_projection {
        return Ok(None);
    }
    let check = deps.check_runs
        .upsert_check_run(
            repo_id,
            sha,
            TRACEABILITY_CHECK_CONTEXT,
            CheckStatus::Completed,
            Some(conclusion),
            details,
            None,
            &[],
        )
        .await?;
    Ok(Some(check))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)] // see main.rs's own test-module comment for why
mod tests {
    use super::*;

    fn demo_scenario(name: &str, text: &str) -> spec::Scenario {
        let id = spec::scenario_identity::scenario_id("REQ-DEMO-001", name, text);
        spec::Scenario {
            name: name.to_string(),
            text: text.to_string(),
            id,
        }
    }

    fn default_allocation() -> spec::scenario_identity::ScenarioAllocation {
        spec::scenario_identity::ScenarioAllocation::default()
    }

    /// The execution id a real runner record names, and the trust set that verifies it.
    fn trusted_executions_for(context: &str) -> (Uuid, Vec<TrustedExecution>) {
        let id = Uuid::new_v4();
        (
            id,
            vec![TrustedExecution { id, repository_change_id: None, context: context.to_string(), commands: Vec::new(), manifest: None }],
        )
    }

    /// A trusted execution carrying an ingested manifest built from real
    /// libtest fixtures (the run/list fixtures of crates/verification-results,
    /// or inline real-shaped outputs where the declared identity matters).
    #[allow(clippy::too_many_arguments)]
    fn trusted_execution_with_manifest(
        id: Uuid,
        context: &str,
        sha: &str,
        run_fixture: &str,
        list_fixture: &str,
        completeness: bool,
        provenance: bool,
    ) -> TrustedExecution {
        let manifest = verification_results::build_manifest(
            &id.to_string(),
            sha,
            "rust-1.98",
            "",
            &[],
            &[],
            "spec",
            1,
            run_fixture,
            &verification_results::parse_list_output(list_fixture),
            Vec::new(),
        );
        let manifest_json = serde_json::to_value(&manifest).expect("manifest serialization");
        let manifest_sha256 = verification_results::manifest_digest(&manifest_json);
        TrustedExecution {
            id,
            repository_change_id: None,
            context: context.to_string(),
            commands: Vec::new(),
            manifest: Some(TrustedExecutionManifest {
                manifest_json,
                manifest_sha256,
                completeness,
                authenticity: false,
                provenance,
            }),
        }
    }

    /// The acceptance contract of the new regression tests: a test-based
    /// scenario whose declared command names the expected test identity.
    fn test_based_contract() -> spec::ScenarioVerification {
        spec::ScenarioVerification {
            context: "ci/build".to_string(),
            command: Some("cargo test --locked -p spec expected_test_identity".to_string()),
            required: true,
        }
    }

    /// Details of a check run naming the test-based command, with the
    /// canonical identity and fingerprint computed the same way
    /// `build_scenario_evidence` computes them (the real runner writes both
    /// from the spec's own verification contract, command included).
    fn runner_details_for_test_based_contract(
        requirement: &str,
        requirement_text: &str,
        scenario_name: &str,
        scenario_text: &str,
        sha_text: &str,
        verification_context: &str,
        execution_id: Uuid,
    ) -> serde_json::Value {
        let contract = test_based_contract();
        let (canonical0, fingerprint0) = scenario_identity(
            requirement,
            &demo_scenario(scenario_name, scenario_text),
            std::slice::from_ref(&contract),
            &default_allocation(),
        );
        runner_details(
            requirement,
            requirement_text,
            scenario_name,
            scenario_text,
            sha_text,
            verification_context,
            serde_json::json!({
                "execution_id": execution_id,
                "command": "cargo test --locked -p spec expected_test_identity",
                "canonical_scenario_id": canonical0,
                "scenario_fingerprint": fingerprint0,
            }),
        )
    }

    fn change(status: &str, task_adopted: bool, artifact_recorded: bool) -> ChangeFacts {
        ChangeFacts {
            repository_change_id: Uuid::new_v4(),
            spec_change_id: Uuid::new_v4(),
            slug: "demo-change".to_string(),
            status: status.to_string(),
            requirements: vec![("REQ-DEMO-001".to_string(), "MODIFIED".to_string())],
            task_adopted,
            artifact_recorded,
            scenario_evidence: Vec::new(),
        }
    }

    #[test]
    fn scenario_evidence_requires_a_successful_named_check() {
        let repo_id = RepoId::new(Uuid::new_v4());
        let sha = Oid::new("1111111111111111111111111111111111111111".to_string()).unwrap();
        let checks = vec![CheckRun {
            id: Uuid::new_v4(),
            repo_id,
            sha: sha.clone(),
            context: "ci/optional".to_string(),
            status: CheckStatus::Completed,
            conclusion: Some(CheckConclusion::Success),
            details: serde_json::json!({}),
            target_url: None,
            annotations: Vec::new(),
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }];
        let contract = spec::ScenarioVerification {
            context: "ci/build".to_string(),
            command: Some("cargo test".to_string()),
            required: false,
        };
        let evidence = build_scenario_evidence(
            "REQ-DEMO-001",
            "requirement",
            &demo_scenario("Build passes", "scenario"),
            &contract,
            std::slice::from_ref(&contract),
            &EvidenceLookup { checks: &checks, historical: &[], candidate_sha: &sha, allocation: &default_allocation(), trusted_executions: &[], change_bound_executions: &[] },
        );
        assert_eq!(evidence.state, "missing");
        assert_eq!(evidence.command.as_deref(), Some("cargo test"));
        assert!(!scenario_evidence_blocks_merge_gate(&[evidence]));
    }

    #[test]
    fn only_successful_scenario_evidence_keeps_traceability_check_passing() {
        let passed = ScenarioEvidence {
            requirement: "REQ-DEMO-001".to_string(),
            scenario: "Build passes".to_string(),
            scenario_key: "scenario-key".to_string(),
            canonical_scenario_id: "PROV-SCEN-test".to_string(),
            scenario_fingerprint: "cag-fp/1:test".to_string(),
            required: true,
            context: "ci/build".to_string(),
            command: Some("cargo test".to_string()),
            state: "passed".to_string(),
            check_status: Some("completed".to_string()),
            check_conclusion: Some("success".to_string()),
        };
        assert!(!scenario_evidence_blocks_merge_gate(&[passed]));
    }

    #[test]
    fn optional_scenarios_do_not_block_and_manual_success_is_not_runner_evidence() {
        let optional = ScenarioEvidence {
            requirement: "REQ-DEMO-001".to_string(),
            scenario: "Documented only".to_string(),
            scenario_key: "scenario-key".to_string(),
            canonical_scenario_id: "PROV-SCEN-test".to_string(),
            scenario_fingerprint: "cag-fp/1:test".to_string(),
            required: false,
            context: "acceptance/scenario-key/ci/build".to_string(),
            command: None,
            state: "missing".to_string(),
            check_status: None,
            check_conclusion: None,
        };
        assert!(!scenario_evidence_blocks_merge_gate(&[optional]));

        let repo_id = RepoId::new(Uuid::new_v4());
        let sha = Oid::new("2222222222222222222222222222222222222222".to_string()).unwrap();
        let key = spec::scenario_key("REQ-DEMO-001", "requirement", "Build passes", "scenario");
        let check = CheckRun {
            id: Uuid::new_v4(),
            repo_id,
            sha: sha.clone(),
            context: format!("acceptance/{key}/ci/build"),
            status: CheckStatus::Completed,
            conclusion: Some(CheckConclusion::Success),
            details: serde_json::json!({ "implementation_sha": "2222222222222222222222222222222222222222" }),
            target_url: None,
            annotations: Vec::new(),
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        };
        let contract = spec::ScenarioVerification {
            context: "ci/build".to_string(),
            command: None,
            required: true,
        };
        let evidence = build_scenario_evidence(
            "REQ-DEMO-001",
            "requirement",
            &demo_scenario("Build passes", "scenario"),
            &contract,
            std::slice::from_ref(&contract),
            &EvidenceLookup { checks: &[check], historical: &[], candidate_sha: &sha, allocation: &default_allocation(), trusted_executions: &[], change_bound_executions: &[] },
        );
        assert_eq!(evidence.state, "failed");
        assert!(scenario_evidence_blocks_merge_gate(&[evidence]));
    }

    #[test]
    fn evidence_only_on_another_sha_is_stale() {
        let repo_id = RepoId::new(Uuid::new_v4());
        let old_sha = Oid::new("3333333333333333333333333333333333333333".to_string()).unwrap();
        let contract = spec::ScenarioVerification {
            context: "ci/build".to_string(),
            command: None,
            required: true,
        };
        let key = spec::scenario_key("REQ-DEMO-001", "requirement", "Build passes", "scenario");
        let historic = CheckRun {
            id: Uuid::new_v4(),
            repo_id,
            sha: old_sha.clone(),
            context: format!("acceptance/{key}/ci/build"),
            status: CheckStatus::Completed,
            conclusion: Some(CheckConclusion::Success),
            details: serde_json::json!({}),
            target_url: None,
            annotations: Vec::new(),
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        };
        let evidence = build_scenario_evidence(
            "REQ-DEMO-001",
            "requirement",
            &demo_scenario("Build passes", "scenario"),
            &contract,
            std::slice::from_ref(&contract),
            &EvidenceLookup { checks: &[], historical: &[historic], candidate_sha: &old_sha, allocation: &default_allocation(), trusted_executions: &[], change_bound_executions: &[] },
        );
        assert_eq!(evidence.state, "stale");
        assert!(scenario_evidence_blocks_merge_gate(&[evidence]));
    }

    #[test]
    fn runner_success_for_the_exact_scenario_and_sha_passes() {
        let repo_id = RepoId::new(Uuid::new_v4());
        let sha_text = "4444444444444444444444444444444444444444";
        let sha = Oid::new(sha_text.to_string()).unwrap();
        let requirement = "REQ-DEMO-001";
        let requirement_text = "requirement";
        let scenario_name = "Build passes";
        let scenario_text = "<!-- acceptance: required -->\n<!-- verify: context=ci/build -->";
        let verification_context = "ci/build";
        let key = spec::scenario_key(requirement, requirement_text, scenario_name, scenario_text);
        let (execution_id, trusted) = trusted_executions_for(&format!("acceptance/{key}/{verification_context}"));
        let check = completed_check(
            repo_id,
            &sha,
            format!("acceptance/{key}/{verification_context}"),
            runner_details(
                requirement,
                requirement_text,
                scenario_name,
                scenario_text,
                sha_text,
                verification_context,
                serde_json::json!({ "execution_id": execution_id }),
            ),
        );
        let contract = contract_for(verification_context, None);
        let evidence = build_scenario_evidence(
            requirement,
            requirement_text,
            &demo_scenario(scenario_name, scenario_text),
            &contract,
            std::slice::from_ref(&contract),
            &EvidenceLookup { checks: &[check], historical: &[], candidate_sha: &sha, allocation: &default_allocation(), trusted_executions: &trusted, change_bound_executions: &trusted },
        );
        assert_eq!(evidence.state, "passed");
        assert!(!scenario_evidence_blocks_merge_gate(&[evidence]));
    }

    #[test]
    fn a_forged_record_without_a_real_execution_is_not_evidence() {
        // Owner review §2: perfectly matching check details mean nothing without a
        // succeeded, server-internal validation execution to back the claimed id.
        let repo_id = RepoId::new(Uuid::new_v4());
        let sha_text = "4444444444444444444444444444444444444444";
        let sha = Oid::new(sha_text.to_string()).unwrap();
        let requirement = "REQ-DEMO-001";
        let requirement_text = "requirement";
        let scenario_name = "Build passes";
        let scenario_text = "<!-- acceptance: required -->\n<!-- verify: context=ci/build -->";
        let verification_context = "ci/build";
        let key = spec::scenario_key(requirement, requirement_text, scenario_name, scenario_text);
        let check = completed_check(
            repo_id,
            &sha,
            format!("acceptance/{key}/{verification_context}"),
            runner_details(requirement, requirement_text, scenario_name, scenario_text, sha_text, verification_context, serde_json::json!({})),
        );
        let contract = contract_for(verification_context, None);
        let evidence = build_scenario_evidence(
            requirement,
            requirement_text,
            &demo_scenario(scenario_name, scenario_text),
            &contract,
            std::slice::from_ref(&contract),
            &EvidenceLookup { checks: &[check], historical: &[], candidate_sha: &sha, allocation: &default_allocation(), trusted_executions: &[], change_bound_executions: &[] },
        );
        assert_eq!(evidence.state, "failed");
        assert!(scenario_evidence_blocks_merge_gate(&[evidence]));
    }

    #[test]
    fn a_fingerprint_drift_at_the_exact_sha_is_not_evidence() {
        // The trap of design D6: a green runner record that claims the candidate's SHA but
        // was written for different scenario content must stay a blocker, not be rewritten
        // as evidence for the head.
        let repo_id = RepoId::new(Uuid::new_v4());
        let sha_text = "4444444444444444444444444444444444444444";
        let sha = Oid::new(sha_text.to_string()).unwrap();
        let requirement = "REQ-DEMO-001";
        let requirement_text = "requirement";
        let scenario_name = "Build passes";
        let scenario_text = "<!-- acceptance: required -->\n<!-- verify: context=ci/build -->";
        let verification_context = "ci/build";
        let key = spec::scenario_key(requirement, requirement_text, scenario_name, scenario_text);
        let check = completed_check(
            repo_id,
            &sha,
            format!("acceptance/{key}/{verification_context}"),
            runner_details(
                requirement,
                requirement_text,
                scenario_name,
                scenario_text,
                sha_text,
                verification_context,
                serde_json::json!({ "scenario_fingerprint": "cag-fp/1:diverged" }),
            ),
        );
        let contract = contract_for(verification_context, None);
        let evidence = build_scenario_evidence(
            requirement,
            requirement_text,
            &demo_scenario(scenario_name, scenario_text),
            &contract,
            std::slice::from_ref(&contract),
            &EvidenceLookup { checks: &[check], historical: &[], candidate_sha: &sha, allocation: &default_allocation(), trusted_executions: &[], change_bound_executions: &[] },
        );
        assert_eq!(evidence.state, "failed");
        assert!(scenario_evidence_blocks_merge_gate(&[evidence]));
    }

    #[test]
    fn evidence_for_an_ancestor_sha_does_not_pass_for_the_head() {
        // implementation_sha claiming the head while the run itself sits on an ancestor is
        // the "rewrite as candidate-SHA" move D6 forbids; and an honestly-run ancestor
        // check never passes for the head either.
        let repo_id = RepoId::new(Uuid::new_v4());
        let head_text = "4444444444444444444444444444444444444444";
        let ancestor_text = "3333333333333333333333333333333333333333";
        let head = Oid::new(head_text.to_string()).unwrap();
        let ancestor = Oid::new(ancestor_text.to_string()).unwrap();
        let requirement = "REQ-DEMO-001";
        let requirement_text = "requirement";
        let scenario_name = "Build passes";
        let scenario_text = "<!-- acceptance: required -->\n<!-- verify: context=ci/build -->";
        let verification_context = "ci/build";
        let key = spec::scenario_key(requirement, requirement_text, scenario_name, scenario_text);
        let rewritten = completed_check(
            repo_id,
            &ancestor,
            format!("acceptance/{key}/{verification_context}"),
            runner_details(requirement, requirement_text, scenario_name, scenario_text, head_text, verification_context, serde_json::json!({})),
        );
        let contract = contract_for(verification_context, None);
        let scenario = demo_scenario(scenario_name, scenario_text);
        let evidence = build_scenario_evidence(
            requirement,
            requirement_text,
            &scenario,
            &contract,
            std::slice::from_ref(&contract),
            &EvidenceLookup { checks: std::slice::from_ref(&rewritten), historical: &[], candidate_sha: &head, allocation: &default_allocation(), trusted_executions: &[], change_bound_executions: &[] },
        );
        assert_ne!(evidence.state, "passed", "a rewritten ancestor record is not evidence: {evidence:?}");
        let honest = completed_check(
            repo_id,
            &ancestor,
            format!("acceptance/{key}/{verification_context}"),
            runner_details(requirement, requirement_text, scenario_name, scenario_text, ancestor_text, verification_context, serde_json::json!({})),
        );
        let evidence = build_scenario_evidence(
            requirement,
            requirement_text,
            &scenario,
            &contract,
            std::slice::from_ref(&contract),
            &EvidenceLookup { checks: &[], historical: &[honest, rewritten], candidate_sha: &head, allocation: &default_allocation(), trusted_executions: &[], change_bound_executions: &[] },
        );
        assert_eq!(evidence.state, "stale", "an honest ancestor run is stale for the head, never reused");
    }

    #[test]
    fn coverage_is_explicit_about_the_change_level() {
        let result = coverage_for_change(&change("IN_PROGRESS", true, false));
        assert_eq!(result.len(), 1);
        assert!(result[0].scoped);
        assert!(result[0].task_adopted);
        assert!(!result[0].artifact_recorded);
    }

    // ---- CAG task 3.1 (REQ-CAG-005, design D6): exact-SHA runner evidence ----

    /// Builds the check-run details the way the real runner does (see
    /// agentgw's `change_write`): identity, versioned fingerprint, context and command,
    /// all bound to one exact SHA. Overriding fields models a forged or drifted record.
    fn runner_details(
        requirement: &str,
        requirement_text: &str,
        scenario_name: &str,
        scenario_text: &str,
        sha_text: &str,
        verification_context: &str,
        overrides: serde_json::Value,
    ) -> serde_json::Value {
        let key = spec::scenario_key(requirement, requirement_text, scenario_name, scenario_text);
        let scenario = demo_scenario(scenario_name, scenario_text);
        let verifications = spec::scenario_verifications(scenario_text);
        let (canonical, fingerprint) = scenario_identity(requirement, &scenario, &verifications, &default_allocation());
        let mut details = serde_json::json!({
            "implementation_sha": sha_text,
            "requirement_id": requirement,
            "scenario_key": key,
            "canonical_scenario_id": canonical,
            "scenario_fingerprint": fingerprint,
            "verification_context": verification_context,
            "command": serde_json::Value::Null,
            "task_id": "test-build",
            "execution_id": Uuid::nil(),
        });
        if let serde_json::Value::Object(map) = overrides {
            for (field, value) in map {
                details[field] = value;
            }
        }
        details
    }

    fn completed_check(repo_id: RepoId, sha: &Oid, context: String, details: serde_json::Value) -> CheckRun {
        CheckRun {
            id: Uuid::new_v4(),
            repo_id,
            sha: sha.clone(),
            context,
            status: CheckStatus::Completed,
            conclusion: Some(CheckConclusion::Success),
            details,
            target_url: None,
            annotations: Vec::new(),
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    fn contract_for(context: &str, command: Option<&str>) -> spec::ScenarioVerification {
        spec::ScenarioVerification {
            context: context.to_string(),
            command: command.map(str::to_string),
            required: true,
        }
    }

    #[test]
    fn completed_change_threshold_is_ordered() {
        assert!(!status_is_at_least("IN_PROGRESS", "COMPLETED"));
        assert!(status_is_at_least("VERIFIED", "COMPLETED"));
        assert!(status_is_at_least("MERGED", "COMPLETED"));
    }

    // ---- CAG task 2.3 (REQ-CAG-004, design D5): the five classes ----

    fn class_entry(id: &str, fingerprint: &str, required: bool) -> ScenarioClassInput {
        ScenarioClassInput {
            canonical_id: id.to_string(),
            fingerprint: fingerprint.to_string(),
            required,
            requirement_id: "REQ-DEMO-001".to_string(),
            name: "Scenario".to_string(),
        }
    }

    fn classes(result: &[(ScenarioClass, ScenarioClassInput)]) -> Vec<(ScenarioClass, String)> {
        result.iter().map(|(class, entry)| (*class, entry.canonical_id.clone())).collect()
    }

    #[test]
    fn the_five_classes_follow_identity_fingerprint_and_requiredness() {
        let baseline = [
            class_entry("kept", "fp-a", true),
            class_entry("edited", "fp-b", true),
            class_entry("optional-kept", "fp-c", false),
            class_entry("demoted", "fp-d", true),
            class_entry("dropped", "fp-e", true),
        ];
        let candidate = [
            class_entry("kept", "fp-a", true),          // unchanged
            class_entry("edited", "fp-b2", true),       // modified: same id, new fingerprint
            class_entry("optional-kept", "fp-c", false), // optional stays optional (not downgraded)
            class_entry("demoted", "fp-d", false),      // downgraded: required true -> false
            class_entry("fresh", "fp-f", true),         // added
            // "dropped" absent from the candidate: removed
        ];
        let result = classify_scenarios(&baseline, &candidate);
        let mut actual = classes(&result);
        actual.sort();
        let mut expected = [
            (ScenarioClass::Added, "fresh"),
            (ScenarioClass::Unchanged, "kept"),
            (ScenarioClass::Modified, "edited"),
            (ScenarioClass::Unchanged, "optional-kept"),
            (ScenarioClass::Downgraded, "demoted"),
            (ScenarioClass::Removed, "dropped"),
        ]
        .map(|(class, id)| (class, id.to_string()));
        expected.sort();
        assert_eq!(actual, expected);
    }

    #[test]
    fn a_rename_with_an_allocated_token_is_modified_not_remove_add() {
        // The name is not the identity (design D5's own trap): the same allocated id with a
        // new name changes the fingerprint, and the class is modified.
        let baseline = [ScenarioClassInput {
            name: "Old name".to_string(),
            ..class_entry("SC-9", "fp-old", true)
        }];
        let candidate = [ScenarioClassInput {
            name: "New name".to_string(),
            ..class_entry("SC-9", "fp-new", true)
        }];
        assert_eq!(
            classes(&classify_scenarios(&baseline, &candidate)),
            [(ScenarioClass::Modified, "SC-9")].map(|(class, id)| (class, id.to_string()))
        );
        // And a genuinely different id under the same name is remove+add, never "unchanged".
        let candidate = [class_entry("SC-10", "fp-old", true)];
        assert_eq!(
            classes(&classify_scenarios(&baseline, &candidate)),
            [(ScenarioClass::Added, "SC-10"), (ScenarioClass::Removed, "SC-9")]
                .map(|(class, id)| (class, id.to_string()))
        );
    }

    // ---- EE-1 task 1.3 (REQ-UVE-009/010): the trusted execution itself must
    // prove the expected tests ran. Red on the pre-1.3 gate, which accepted
    // any succeeded execution as backing evidence for a green check run —
    // exactly how the seven c06907bb false positives stood as "passed".

    /// A zero-test trusted execution (real run-empty fixture) never backs
    /// success, even under a forged green check run: the gate refuses.
    #[test]
    fn a_zero_test_trusted_execution_is_not_evidence() {
        let repo_id = RepoId::new(Uuid::new_v4());
        let sha_text = "4444444444444444444444444444444444444444";
        let sha = Oid::new(sha_text.to_string()).unwrap();
        let requirement = "REQ-DEMO-001";
        let requirement_text = "requirement";
        let scenario_name = "Build passes";
        let scenario_text = "<!-- acceptance: required -->\n<!-- verify: context=ci/build -->";
        let verification_context = "ci/build";
        let key = spec::scenario_key(requirement, requirement_text, scenario_name, scenario_text);
        let context = format!("acceptance/{key}/{verification_context}");
        let execution_id = Uuid::new_v4();
        let trusted = vec![trusted_execution_with_manifest(
            execution_id,
            &context,
            sha_text,
            include_str!("../../../crates/verification-results/tests/fixtures/run-empty.txt"),
            include_str!("../../../crates/verification-results/tests/fixtures/list.txt"),
            true,
            true,
        )];
        let check = completed_check(
            repo_id,
            &sha,
            context,
            runner_details_for_test_based_contract(
                requirement, requirement_text, scenario_name, scenario_text, sha_text,
                verification_context, execution_id,
            ),
        );
        let contract = test_based_contract();
        let evidence = build_scenario_evidence(
            requirement, requirement_text,
            &demo_scenario(scenario_name, scenario_text),
            &contract,
            std::slice::from_ref(&contract),
            &EvidenceLookup { checks: &[check], historical: &[], candidate_sha: &sha, allocation: &default_allocation(), trusted_executions: &trusted, change_bound_executions: &trusted },
        );
        assert_eq!(evidence.state, "failed");
        assert!(scenario_evidence_blocks_merge_gate(&[evidence]));
    }

    /// A green suite that never executed the scenario's declared test
    /// identity (renamed / filtered out): the passed-counter is not evidence.
    #[test]
    fn a_trusted_execution_without_the_expected_identity_is_not_evidence() {
        let repo_id = RepoId::new(Uuid::new_v4());
        let sha_text = "4444444444444444444444444444444444444444";
        let sha = Oid::new(sha_text.to_string()).unwrap();
        let requirement = "REQ-DEMO-001";
        let requirement_text = "requirement";
        let scenario_name = "Build passes";
        let scenario_text = "<!-- acceptance: required -->\n<!-- verify: context=ci/build -->";
        let verification_context = "ci/build";
        let key = spec::scenario_key(requirement, requirement_text, scenario_name, scenario_text);
        let context = format!("acceptance/{key}/{verification_context}");
        let execution_id = Uuid::new_v4();
        // run.txt + list.txt: a real green run whose identities do not
        // include the declared `expected_test_identity` filter.
        let trusted = vec![trusted_execution_with_manifest(
            execution_id,
            &context,
            sha_text,
            include_str!("../../../crates/verification-results/tests/fixtures/run.txt"),
            include_str!("../../../crates/verification-results/tests/fixtures/list.txt"),
            true,
            true,
        )];
        let check = completed_check(
            repo_id,
            &sha,
            context,
            runner_details_for_test_based_contract(
                requirement, requirement_text, scenario_name, scenario_text, sha_text,
                verification_context, execution_id,
            ),
        );
        let contract = test_based_contract();
        let evidence = build_scenario_evidence(
            requirement, requirement_text,
            &demo_scenario(scenario_name, scenario_text),
            &contract,
            std::slice::from_ref(&contract),
            &EvidenceLookup { checks: &[check], historical: &[], candidate_sha: &sha, allocation: &default_allocation(), trusted_executions: &trusted, change_bound_executions: &trusted },
        );
        assert_eq!(evidence.state, "failed");
    }

    /// An incomplete manifest (the collector flagged composition problems) is
    /// refused even when the trusted execution itself succeeded.
    #[test]
    fn an_incomplete_manifest_is_not_evidence() {
        let repo_id = RepoId::new(Uuid::new_v4());
        let sha_text = "4444444444444444444444444444444444444444";
        let sha = Oid::new(sha_text.to_string()).unwrap();
        let requirement = "REQ-DEMO-001";
        let requirement_text = "requirement";
        let scenario_name = "Build passes";
        let scenario_text = "<!-- acceptance: required -->\n<!-- verify: context=ci/build -->";
        let verification_context = "ci/build";
        let key = spec::scenario_key(requirement, requirement_text, scenario_name, scenario_text);
        let context = format!("acceptance/{key}/{verification_context}");
        let execution_id = Uuid::new_v4();
        let mut trusted = trusted_execution_with_manifest(
            execution_id,
            &context,
            sha_text,
            include_str!("../../../crates/verification-results/tests/fixtures/run.txt"),
            include_str!("../../../crates/verification-results/tests/fixtures/list.txt"),
            true,
            true,
        );
        trusted.manifest.as_mut().expect("manifest").completeness = false;
        let check = completed_check(
            repo_id,
            &sha,
            context,
            runner_details_for_test_based_contract(
                requirement, requirement_text, scenario_name, scenario_text, sha_text,
                verification_context, execution_id,
            ),
        );
        let contract = test_based_contract();
        let evidence = build_scenario_evidence(
            requirement, requirement_text,
            &demo_scenario(scenario_name, scenario_text),
            &contract,
            std::slice::from_ref(&contract),
            &EvidenceLookup { checks: &[check], historical: &[], candidate_sha: &sha, allocation: &default_allocation(), trusted_executions: std::slice::from_ref(&trusted), change_bound_executions: std::slice::from_ref(&trusted) },
        );
        assert_eq!(evidence.state, "failed");
    }

    /// Invalid provenance: a manifest bound to another candidate SHA never
    /// backs this head's evidence.
    #[test]
    fn a_manifest_bound_to_another_sha_is_not_evidence() {
        let repo_id = RepoId::new(Uuid::new_v4());
        let sha_text = "4444444444444444444444444444444444444444";
        let sha = Oid::new(sha_text.to_string()).unwrap();
        let requirement = "REQ-DEMO-001";
        let requirement_text = "requirement";
        let scenario_name = "Build passes";
        let scenario_text = "<!-- acceptance: required -->\n<!-- verify: context=ci/build -->";
        let verification_context = "ci/build";
        let key = spec::scenario_key(requirement, requirement_text, scenario_name, scenario_text);
        let context = format!("acceptance/{key}/{verification_context}");
        let execution_id = Uuid::new_v4();
        let trusted = vec![trusted_execution_with_manifest(
            execution_id,
            &context,
            "5555555555555555555555555555555555555555",
            include_str!("../../../crates/verification-results/tests/fixtures/run.txt"),
            include_str!("../../../crates/verification-results/tests/fixtures/list.txt"),
            true,
            true,
        )];
        let check = completed_check(
            repo_id,
            &sha,
            context,
            runner_details_for_test_based_contract(
                requirement, requirement_text, scenario_name, scenario_text, sha_text,
                verification_context, execution_id,
            ),
        );
        let contract = test_based_contract();
        let evidence = build_scenario_evidence(
            requirement, requirement_text,
            &demo_scenario(scenario_name, scenario_text),
            &contract,
            std::slice::from_ref(&contract),
            &EvidenceLookup { checks: &[check], historical: &[], candidate_sha: &sha, allocation: &default_allocation(), trusted_executions: &trusted, change_bound_executions: &trusted },
        );
        assert_eq!(evidence.state, "failed");
    }

    /// A test-based scenario with no ingested manifest at all: fail-closed.
    #[test]
    fn test_based_evidence_without_a_manifest_is_refused() {
        let repo_id = RepoId::new(Uuid::new_v4());
        let sha_text = "4444444444444444444444444444444444444444";
        let sha = Oid::new(sha_text.to_string()).unwrap();
        let requirement = "REQ-DEMO-001";
        let requirement_text = "requirement";
        let scenario_name = "Build passes";
        let scenario_text = "<!-- acceptance: required -->\n<!-- verify: context=ci/build -->";
        let verification_context = "ci/build";
        let key = spec::scenario_key(requirement, requirement_text, scenario_name, scenario_text);
        let context = format!("acceptance/{key}/{verification_context}");
        let execution_id = Uuid::new_v4();
        let trusted = vec![TrustedExecution { id: execution_id, repository_change_id: None, context: context.clone(), commands: Vec::new(), manifest: None }];
        let check = completed_check(
            repo_id,
            &sha,
            context,
            runner_details_for_test_based_contract(
                requirement, requirement_text, scenario_name, scenario_text, sha_text,
                verification_context, execution_id,
            ),
        );
        let contract = test_based_contract();
        let evidence = build_scenario_evidence(
            requirement, requirement_text,
            &demo_scenario(scenario_name, scenario_text),
            &contract,
            std::slice::from_ref(&contract),
            &EvidenceLookup { checks: &[check], historical: &[], candidate_sha: &sha, allocation: &default_allocation(), trusted_executions: &trusted, change_bound_executions: &trusted },
        );
        assert_eq!(evidence.state, "failed");
        assert!(scenario_evidence_blocks_merge_gate(&[evidence]));
    }

    /// Specialized verification (design.md Р7): a scenario whose declared
    /// command is not a cargo-test invocation keeps its own contract — the
    /// manifest requirement does not apply to it.
    #[test]
    fn a_specialized_non_test_contract_keeps_its_own_rules() {
        let repo_id = RepoId::new(Uuid::new_v4());
        let sha_text = "4444444444444444444444444444444444444444";
        let sha = Oid::new(sha_text.to_string()).unwrap();
        let requirement = "REQ-DEMO-001";
        let requirement_text = "requirement";
        let scenario_name = "Build passes";
        let scenario_text = "<!-- acceptance: required -->\n<!-- verify: context=ci/build -->";
        let verification_context = "ci/build";
        let key = spec::scenario_key(requirement, requirement_text, scenario_name, scenario_text);
        let context = format!("acceptance/{key}/{verification_context}");
        let execution_id = Uuid::new_v4();
        let trusted = vec![TrustedExecution { id: execution_id, repository_change_id: None, context: context.clone(), commands: Vec::new(), manifest: None }];
        let contract = contract_for(verification_context, None);
        let check = completed_check(
            repo_id,
            &sha,
            context,
            runner_details(
                requirement, requirement_text, scenario_name, scenario_text, sha_text,
                verification_context,
                serde_json::json!({ "execution_id": execution_id }),
            ),
        );
        let evidence = build_scenario_evidence(
            requirement, requirement_text,
            &demo_scenario(scenario_name, scenario_text),
            &contract,
            std::slice::from_ref(&contract),
            &EvidenceLookup { checks: &[check], historical: &[], candidate_sha: &sha, allocation: &default_allocation(), trusted_executions: &trusted, change_bound_executions: &trusted },
        );
        assert_eq!(evidence.state, "passed");
        assert!(!scenario_evidence_blocks_merge_gate(&[evidence]));
    }

    /// The honest full path: a trusted execution whose collected results
    /// really contain the declared identity as passed is evidence.
    #[test]
    fn a_manifest_with_the_expected_identity_passed_is_evidence() {
        let repo_id = RepoId::new(Uuid::new_v4());
        let sha_text = "4444444444444444444444444444444444444444";
        let sha = Oid::new(sha_text.to_string()).unwrap();
        let requirement = "REQ-DEMO-001";
        let requirement_text = "requirement";
        let scenario_name = "Build passes";
        let scenario_text = "<!-- acceptance: required -->\n<!-- verify: context=ci/build -->";
        let verification_context = "ci/build";
        let key = spec::scenario_key(requirement, requirement_text, scenario_name, scenario_text);
        let context = format!("acceptance/{key}/{verification_context}");
        let execution_id = Uuid::new_v4();
        // The run fixture really contains the declared identity as passed, and
        // the enumeration lists exactly what ran.
        let run_fixture = "running 2 tests\ntest expected_test_identity ... ok\ntest spec::other ... ok\ntest result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n";
        let list_fixture = "expected_test_identity: test\nspec::other: test\n";
        let trusted = vec![trusted_execution_with_manifest(
            execution_id,
            &context,
            sha_text,
            run_fixture,
            list_fixture,
            true,
            true,
        )];
        let check = completed_check(
            repo_id,
            &sha,
            context,
            runner_details_for_test_based_contract(
                requirement, requirement_text, scenario_name, scenario_text, sha_text,
                verification_context, execution_id,
            ),
        );
        let contract = test_based_contract();
        let evidence = build_scenario_evidence(
            requirement, requirement_text,
            &demo_scenario(scenario_name, scenario_text),
            &contract,
            std::slice::from_ref(&contract),
            &EvidenceLookup { checks: &[check], historical: &[], candidate_sha: &sha, allocation: &default_allocation(), trusted_executions: &trusted, change_bound_executions: &trusted },
        );
        assert_eq!(evidence.state, "passed");
        assert!(!scenario_evidence_blocks_merge_gate(&[evidence]));
    }

    /// EE-1B (owner decision 2026-12-22 §2): a test-based scenario obligation is
    /// satisfied by a trusted suite initiated under a *different* repository
    /// change — same repo, exact SHA, declared command, complete invocation. The
    /// producing execution keeps its own provenance attribution; the gate
    /// consumes the shared evaluator, not the change filter.
    #[test]
    fn a_suite_from_another_change_satisfies_a_test_based_scenario() {
        let repo_id = RepoId::new(Uuid::new_v4());
        let sha_text = "4444444444444444444444444444444444444444";
        let sha = Oid::new(sha_text.to_string()).unwrap();
        let requirement = "REQ-DEMO-001";
        let requirement_text = "requirement";
        let scenario_name = "Build passes";
        let scenario_text = "<!-- acceptance: required -->\n<!-- verify: context=ci/build; command=cargo test --locked -p spec expected_test_identity -->";
        let key = spec::scenario_key(requirement, requirement_text, scenario_name, scenario_text);
        let run_fixture = "running 1 test\ntest expected_test_identity ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n";
        let list_fixture = "expected_test_identity: test\n";
        let execution_id = Uuid::new_v4();
        let manifest = verification_results::build_manifest(
            &execution_id.to_string(),
            sha_text,
            "rust-1.98",
            "",
            &[],
            &[],
            "spec",
            1,
            run_fixture,
            &verification_results::parse_list_output(list_fixture),
            vec![verification_results::InvocationExpectation {
                task_id: "fixture".to_string(),
                seq: 0,
                command: "cargo test --locked -p spec expected_test_identity".to_string(),
                list_command: "cargo test --locked -p spec expected_test_identity -- --list".to_string(),
                expected_identities: vec!["expected_test_identity".to_string()],
                complete: false,
            }],
        );
        let manifest_json = serde_json::to_value(&manifest).expect("manifest serialization");
        let manifest_sha256 = verification_results::manifest_digest(&manifest_json);
        // The producing execution belongs to another repository change; its
        // ingested manifest declares the invocation the scenario runs.
        let mut trusted = trusted_execution_with_manifest(execution_id, "ci/other-suite", sha_text, run_fixture, list_fixture, true, true);
        trusted.repository_change_id = Some(Uuid::new_v4());
        trusted.commands = vec![vec!["cargo".into(), "test".into(), "--locked".into(), "-p".into(), "spec".into(), "expected_test_identity".into()]];
        trusted.manifest = Some(TrustedExecutionManifest {
            manifest_json,
            manifest_sha256,
            completeness: true,
            authenticity: false,
            provenance: true,
        });
        let contract = test_based_contract();
        let evidence = build_scenario_evidence(
            requirement, requirement_text,
            &demo_scenario(scenario_name, scenario_text),
            &contract,
            std::slice::from_ref(&contract),
            &EvidenceLookup { checks: &[], historical: &[], candidate_sha: &sha, allocation: &default_allocation(), trusted_executions: std::slice::from_ref(&trusted), change_bound_executions: &[] },
        );
        assert_eq!(evidence.state, "passed", "the cross-change suite projection satisfies the scenario");
        assert!(!scenario_evidence_blocks_merge_gate(&[evidence]));
    }

    /// EE-1B (owner decision 2026-12-22 §2, boundary): a specialized (non
    /// test-based) verification keeps the change-bound restriction — a trusted
    /// suite from another change never stands in for it.
    #[test]
    fn a_specialized_verification_still_requires_the_change_bound_evidence() {
        let repo_id = RepoId::new(Uuid::new_v4());
        let sha_text = "4444444444444444444444444444444444444444";
        let sha = Oid::new(sha_text.to_string()).unwrap();
        let requirement = "REQ-DEMO-001";
        let requirement_text = "requirement";
        let scenario_name = "Specialized holds";
        let scenario_text = "<!-- acceptance: required -->\n<!-- verify: context=ci/special -->";
        let requirement2 = requirement;
        let _ = requirement2;
        let mut trusted = trusted_execution_with_manifest(Uuid::new_v4(), "ci/other-suite", sha_text, "", "", true, true);
        trusted.repository_change_id = Some(Uuid::new_v4());
        let contract = spec::ScenarioVerification { context: "ci/special".to_string(), command: None, required: true };
        let evidence = build_scenario_evidence(
            requirement, requirement_text,
            &demo_scenario(scenario_name, scenario_text),
            &contract,
            std::slice::from_ref(&contract),
            &EvidenceLookup { checks: &[], historical: &[], candidate_sha: &sha, allocation: &default_allocation(), trusted_executions: std::slice::from_ref(&trusted), change_bound_executions: &[] },
        );
        assert_ne!(evidence.state, "passed", "specialized evidence must not reuse a foreign change's suite");
    }
}
