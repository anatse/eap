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
use metadata::{BranchProtectionRepository, CheckConclusion, CheckRun, CheckRunRepository, CheckStatus};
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
fn scenario_identity(
    requirement: &str,
    scenario: &spec::Scenario,
    verifications: &[spec::ScenarioVerification],
) -> (String, String) {
    let allocation = spec::scenario_identity::ScenarioAllocation::default();
    let id = spec::scenario_identity::canonical_scenario_id(requirement, &scenario.name, &scenario.text, &allocation);
    let fingerprints: Vec<spec::scenario_identity::FingerprintVerification> = verifications
        .iter()
        .map(|verification| spec::scenario_identity::FingerprintVerification {
            context: verification.context.clone(),
            command: verification.command.clone(),
        })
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
    evidence.iter().any(|item| item.required && item.state != "passed")
}

fn build_scenario_evidence(
    requirement: &str,
    requirement_text: &str,
    scenario: &spec::Scenario,
    verification: &spec::ScenarioVerification,
    all_verifications: &[spec::ScenarioVerification],
    checks: &[CheckRun],
    historical_checks: &[CheckRun],
) -> ScenarioEvidence {
    let scenario_key = spec::scenario_key(requirement, requirement_text, &scenario.name, &scenario.text);
    let (canonical_scenario_id, scenario_fingerprint) = scenario_identity(requirement, scenario, all_verifications);
    let context = format!("acceptance/{scenario_key}/{}", verification.context);
    let check = checks
        .iter()
        .find(|run| run.context == context);
    let valid_runner_evidence = check.is_some_and(|run| {
        run.details.get("implementation_sha").and_then(serde_json::Value::as_str) == Some(run.sha.as_str())
            && run.details.get("requirement_id").and_then(serde_json::Value::as_str) == Some(requirement)
            && run.details.get("scenario_key").and_then(serde_json::Value::as_str) == Some(scenario_key.as_str())
            && run.details.get("verification_context").and_then(serde_json::Value::as_str) == Some(verification.context.as_str())
            && run.details.get("task_id").and_then(serde_json::Value::as_str).is_some_and(|value| !value.is_empty())
    });
    let state = if check.is_some_and(|run| run.status != CheckStatus::Completed) {
        "pending"
    } else if check.is_some() && !valid_runner_evidence {
        "failed"
    } else if check.is_none() && historical_checks.iter().any(|run| run.context == context) {
        "stale"
    } else {
        scenario_evidence_state(check)
    };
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
    let slugs: Vec<(String, Uuid)> = sqlx::query_as(
        "SELECT DISTINCT sc.slug, sc.id \
         FROM agent_provenance ap \
         JOIN repository_change rc ON rc.id = ap.repository_change_id \
         JOIN spec_change sc ON sc.id = rc.spec_change_id \
         WHERE ap.merge_request_id = $1 AND rc.repo_id = $2 \
         ORDER BY sc.slug",
    )
    .bind(mr_id)
    .bind(repo_id.as_uuid())
    .fetch_all(db_pool)
    .await
    .map_err(|e| common::Error::Other(format!("failed to load the changes pinned to MR {mr_id}: {e}")))?;

    // Design D1: pin the target base once, before any candidate read. Unresolvable is a
    // fail-closed blocker (design D8), never a silent pass.
    let target_base_sha = match git_backend
        .list_refs(repo_id)
        .await
        .ok()
        .and_then(|refs| {
            refs.into_iter()
                .find(|reference| reference.name == format!("refs/heads/{target_branch}"))
                .map(|reference| reference.target)
        }) {
        Some(tip) => match git_backend.merge_base(repo_id, tip, sha.clone(), None).await {
            Ok(base) => Some(base),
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
    // Task 2.2 replaces this pin with the amendment/new-change baseline resolution; Stage A
    // task 2.1 only fixes the pin itself.
    let _baseline_sha = target_base_sha;

    let current = check_runs.list_check_runs(repo_id, sha).await?;
    let history = check_runs.list_check_runs_by_context_prefix(repo_id, "acceptance/").await?;
    let mut blockers = Vec::new();
    for (slug, _spec_change_id) in slugs {
        // Read the candidate deltas for this slug from the tree at the pinned head. Any
        // read/parse failure is an explicit blocker: the gate never falls back to the
        // DB projection (that fallback is exactly what it exists to remove).
        let specs_dir = format!("{CHANGES_DIR}/{slug}/specs");
        let entries = match git_backend.list_tree(repo_id, sha.clone(), &specs_dir).await {
            Ok(entries) => entries.unwrap_or_default(),
            Err(error) => {
                blockers.push(format!(
                    "candidate tree {specs_dir:?} unreadable at pinned head {sha} (fail-closed): {error}"
                ));
                continue;
            }
        };
        let mut deltas = Vec::new();
        for entry in entries.iter().filter(|entry| entry.is_dir) {
            let path = format!("{specs_dir}/{}/spec.md", entry.name);
            let bytes = match git_backend.read_blob_at_path(repo_id, sha.clone(), &path).await {
                Ok(Some(bytes)) => bytes,
                Ok(None) => continue, // a capability directory without spec.md gates on nothing
                Err(error) => {
                    blockers.push(format!(
                        "candidate delta {path:?} unreadable at pinned head {sha} (fail-closed): {error}"
                    ));
                    continue;
                }
            };
            let content = match String::from_utf8(bytes) {
                Ok(content) => content,
                Err(_) => {
                    blockers.push(format!(
                        "candidate delta {path:?} is not valid UTF-8 at pinned head {sha} (fail-closed)"
                    ));
                    continue;
                }
            };
            match spec::parse_delta_file(&entry.name, &content) {
                Ok((rows, _findings)) => deltas.extend(rows),
                Err(error) => blockers.push(format!(
                    "candidate delta {path:?} unparseable at pinned head {sha} (fail-closed): {error}"
                )),
            }
        }

        for delta in deltas.iter().filter(|delta| delta.operation != spec::ChangeOperation::Removed) {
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
            for req in parsed.requirements {
                for scenario in req.scenarios {
                    if !spec::scenario_requires_verification(&scenario.text) {
                        continue;
                    }
                    let verifications = spec::scenario_verifications(&scenario.text);
                    if verifications.is_empty() {
                        blockers.push(format!("required scenario {:?} ({}) has missing verification", scenario.name, delta.requirement_key));
                        continue;
                    }
                    for verification in verifications.iter().filter(|item| item.required) {
                        let evidence = build_scenario_evidence(
                            &delta.requirement_key,
                            &req.text,
                            &scenario,
                            verification,
                            &verifications,
                            &current,
                            &history,
                        );
                        if evidence.state != "passed" {
                            blockers.push(format!("required scenario {:?} ({}) acceptance evidence is {}", scenario.name, delta.requirement_key, evidence.state));
                        }
                    }
                }
            }
        }
    }
    Ok(blockers)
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
) -> Result<CheckRun> {
    type ChangeRow = (Uuid, Uuid, String, String);
    let rows: Vec<ChangeRow> = sqlx::query_as(
        "SELECT rc.id, rc.spec_change_id, sc.slug, rc.status \
         FROM repository_change rc \
         JOIN spec_change sc ON sc.id = rc.spec_change_id \
         WHERE rc.repo_id = $1 \
         ORDER BY sc.slug, rc.id",
    )
    .bind(repo_id.as_uuid())
    .fetch_all(&deps.db_pool)
    .await
    .map_err(|e| {
        common::Error::Other(format!(
            "failed to load repository changes for spec traceability: {e}"
        ))
    })?;

    let mut changes = Vec::with_capacity(rows.len());
    let checks = deps.check_runs.list_check_runs(repo_id, sha).await?;
    let historical_acceptance_checks = deps.check_runs.list_check_runs_by_context_prefix(repo_id, "acceptance/").await?;
    for (repository_change_id, spec_change_id, slug, status) in rows {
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
            let document = format!("## Requirements\n### Requirement: {name}\n<!-- id: {requirement} -->\n{text}\n");
            let Ok(parsed) = spec::parse(&capability, &document) else {
                continue;
            };
            for req in parsed.requirements {
                for scenario in req.scenarios {
                    let verifications = spec::scenario_verifications(&scenario.text);
                    if spec::scenario_requires_verification(&scenario.text) && verifications.is_empty() {
                        let (canonical_scenario_id, scenario_fingerprint) =
                            scenario_identity(&requirement, &scenario, &verifications);
                        scenario_evidence.push(ScenarioEvidence {
                            requirement: requirement.clone(),
                            scenario: scenario.name.clone(),
                            scenario_key: spec::scenario_key(&requirement, &req.text, &scenario.name, &scenario.text),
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
                            &checks,
                            &historical_acceptance_checks,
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
    let context_is_required = metadata::matching_rule(&rules, &ref_name)
        .is_some_and(|rule| rule.required_check_contexts.iter().any(|context| context == TRACEABILITY_CHECK_CONTEXT));
    let scenario_evidence_blocks_merge_gate = scenario_evidence_incomplete && context_is_required;
    let details = serde_json::json!({
        "check": "spec-traceability",
        "version": 2,
        "scenario_evidence_incomplete": scenario_evidence_incomplete,
        "acceptance_gate": {
            "required_scenarios": true,
            "blocking": scenario_evidence_incomplete,
        },
        "blocking": scenario_evidence_blocks_merge_gate,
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
    let conclusion = if scenario_evidence_blocks_merge_gate {
        CheckConclusion::Failure
    } else {
        CheckConclusion::Success
    };
    deps.check_runs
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
        .await
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)] // see main.rs's own test-module comment for why
mod tests {
    use super::*;

    fn demo_scenario(name: &str, text: &str) -> spec::Scenario {
        let id = spec::scenario_identity::scenario_id("REQ-DEMO-001", name, text);
        spec::Scenario { name: name.to_string(), text: text.to_string(), id }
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
            sha,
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
        let evidence = build_scenario_evidence("REQ-DEMO-001", "requirement", &demo_scenario("Build passes", "scenario"), &contract, std::slice::from_ref(&contract), &checks, &[]);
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
            id: Uuid::new_v4(), repo_id, sha,
            context: format!("acceptance/{key}/ci/build"),
            status: CheckStatus::Completed,
            conclusion: Some(CheckConclusion::Success),
            details: serde_json::json!({ "implementation_sha": "2222222222222222222222222222222222222222" }),
            target_url: None, annotations: Vec::new(), created_at: chrono::Utc::now(), updated_at: chrono::Utc::now(),
        };
        let contract = spec::ScenarioVerification { context: "ci/build".to_string(), command: None, required: true };
        let evidence = build_scenario_evidence("REQ-DEMO-001", "requirement", &demo_scenario("Build passes", "scenario"), &contract, std::slice::from_ref(&contract), &[check], &[]);
        assert_eq!(evidence.state, "failed");
        assert!(scenario_evidence_blocks_merge_gate(&[evidence]));
    }

    #[test]
    fn evidence_only_on_another_sha_is_stale() {
        let repo_id = RepoId::new(Uuid::new_v4());
        let old_sha = Oid::new("3333333333333333333333333333333333333333".to_string()).unwrap();
        let contract = spec::ScenarioVerification { context: "ci/build".to_string(), command: None, required: true };
        let key = spec::scenario_key("REQ-DEMO-001", "requirement", "Build passes", "scenario");
        let historic = CheckRun {
            id: Uuid::new_v4(), repo_id, sha: old_sha,
            context: format!("acceptance/{key}/ci/build"),
            status: CheckStatus::Completed,
            conclusion: Some(CheckConclusion::Success),
            details: serde_json::json!({}), target_url: None, annotations: Vec::new(),
            created_at: chrono::Utc::now(), updated_at: chrono::Utc::now(),
        };
        let evidence = build_scenario_evidence("REQ-DEMO-001", "requirement", &demo_scenario("Build passes", "scenario"), &contract, std::slice::from_ref(&contract), &[], &[historic]);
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
        let scenario_text = "scenario";
        let verification_context = "ci/build";
        let key = spec::scenario_key(requirement, requirement_text, scenario_name, scenario_text);
        let check = CheckRun {
            id: Uuid::new_v4(), repo_id, sha,
            context: format!("acceptance/{key}/{verification_context}"),
            status: CheckStatus::Completed,
            conclusion: Some(CheckConclusion::Success),
            details: serde_json::json!({
                "implementation_sha": sha_text,
                "requirement_id": requirement,
                "scenario_key": key,
                "verification_context": verification_context,
                "task_id": "test-build"
            }),
            target_url: None, annotations: Vec::new(), created_at: chrono::Utc::now(), updated_at: chrono::Utc::now(),
        };
        let contract = spec::ScenarioVerification { context: verification_context.to_string(), command: None, required: true };
        let evidence = build_scenario_evidence(requirement, requirement_text, &demo_scenario(scenario_name, scenario_text), &contract, std::slice::from_ref(&contract), &[check], &[]);
        assert_eq!(evidence.state, "passed");
        assert!(!scenario_evidence_blocks_merge_gate(&[evidence]));
    }

    #[test]
    fn coverage_is_explicit_about_the_change_level() {
        let result = coverage_for_change(&change("IN_PROGRESS", true, false));
        assert_eq!(result.len(), 1);
        assert!(result[0].scoped);
        assert!(result[0].task_adopted);
        assert!(!result[0].artifact_recorded);
    }

    #[test]
    fn completed_change_threshold_is_ordered() {
        assert!(!status_is_at_least("IN_PROGRESS", "COMPLETED"));
        assert!(status_is_at_least("VERIFIED", "COMPLETED"));
        assert!(status_is_at_least("MERGED", "COMPLETED"));
    }
}
