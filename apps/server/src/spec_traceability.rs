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
    pub context: String,
    pub command: Option<String>,
    pub state: String,
    pub check_status: Option<String>,
    pub check_conclusion: Option<String>,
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
    evidence.iter().any(|item| item.state != "passed")
}

fn build_scenario_evidence(
    requirement: &str,
    scenario: &str,
    verification: &spec::ScenarioVerification,
    checks: &[CheckRun],
) -> ScenarioEvidence {
    let check = checks
        .iter()
        .find(|run| run.context == verification.context);
    ScenarioEvidence {
        requirement: requirement.to_string(),
        scenario: scenario.to_string(),
        context: verification.context.clone(),
        command: verification.command.clone(),
        state: scenario_evidence_state(check).to_string(),
        check_status: check.map(|run| run.status.as_str().to_string()),
        check_conclusion: check.and_then(|run| {
            run.conclusion
                .map(|conclusion| conclusion.as_str().to_string())
        }),
    }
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
        type ScenarioRow = (String, Option<String>, Option<String>);
        let scenario_rows: Vec<ScenarioRow> = sqlx::query_as(
            "SELECT d.requirement_key, s.name, s.text \
             FROM spec_change_delta d \
             JOIN spec_change sc ON sc.id = d.spec_change_id \
             LEFT JOIN spec_requirement r ON r.repo_id = sc.repo_id AND r.requirement_key = d.requirement_key \
             LEFT JOIN spec_scenario s ON s.requirement_id = r.id \
             WHERE d.spec_change_id = $1 ORDER BY d.position, s.position",
        )
        .bind(spec_change_id)
        .fetch_all(&deps.db_pool)
        .await
        .map_err(|e| common::Error::Other(format!("failed to load scenario verification contracts for spec change {slug:?}: {e}")))?;
        let mut scenario_evidence = Vec::new();
        for (requirement, scenario, text) in scenario_rows {
            let (Some(scenario), Some(text)) = (scenario, text) else {
                continue;
            };
            for verification in spec::scenario_verifications(&text) {
                scenario_evidence.push(build_scenario_evidence(
                    &requirement,
                    &scenario,
                    &verification,
                    &checks,
                ));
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
            if evidence.state != "passed" {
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
        "version": 1,
        "scenario_evidence_incomplete": scenario_evidence_incomplete,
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
            "scenario verification contracts become Merge Gate blockers when spec/traceability is configured as a required branch check",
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
        let evidence = build_scenario_evidence("REQ-DEMO-001", "Build passes", &contract, &checks);
        assert_eq!(evidence.state, "missing");
        assert_eq!(evidence.command.as_deref(), Some("cargo test"));
        assert!(scenario_evidence_blocks_merge_gate(&[evidence]));
    }

    #[test]
    fn only_successful_scenario_evidence_keeps_traceability_check_passing() {
        let passed = ScenarioEvidence {
            requirement: "REQ-DEMO-001".to_string(),
            scenario: "Build passes".to_string(),
            context: "ci/build".to_string(),
            command: Some("cargo test".to_string()),
            state: "passed".to_string(),
            check_status: Some("completed".to_string()),
            check_conclusion: Some("success".to_string()),
        };
        assert!(!scenario_evidence_blocks_merge_gate(&[passed]));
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
