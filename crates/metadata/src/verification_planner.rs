//! Unified verification planner (EE-1 task 2.2, REQ-UVE-004/005/006).
//!
//! Forms one validation plan from required checks: reuses already-executed
//! test identities, groups the missing ones into the fewest compatible
//! workloads, and reserves individual identities atomically so partially
//! overlapping workloads never replan the same check.
//!
//! The planner layers on top of [`VerificationIntentRepository`](crate::verification_identity::VerificationIntentRepository)
//! (EE-1 task 2.1): it groups required checks by execution config, opens a
//! durable intent per group, and calls `reserve_identities` which
//! atomically claims free identities and reports identities already held by
//! another workload or already executed (trusted results, reusable).

use std::collections::HashMap;

use serde_json::Value;
use sqlx::PgPool;

use crate::acceptance_projection::{
    project_scenario, AcceptanceState, Binding, Outcome, ScenarioEvidence, ScenarioRequirement, TrustedResult,
};

use crate::verification_identity::{
    build_identity_hash, execution_config_hash, workload_identity_hash, RetryPolicy,
    VerificationIntentRepository,
};
use crate::verification_reuse::{reused_evidence_supported, TrustedExecution};

/// One check the platform must cover for a candidate: a test identity plus
/// the execution configuration it needs.
#[derive(Debug, Clone, PartialEq)]
pub struct RequiredCheck {
    pub identity: String,
    pub execution_config: Value,
    /// The declared cargo-test invocation naming this identity; `None` falls
    /// back to the execution config's `command` argv.
    pub declared_command: Option<String>,
}

/// One workload in the plan: the identities it must execute and the ones it
/// can reuse or that are covered elsewhere.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkloadPlan {
    pub workload_hash: String,
    pub execution_config_hash: String,
    /// Identities this workload must actually run (newly reserved).
    pub reserved: Vec<String>,
    /// Identities already covered by a trusted executed result (REQ-UVE-006 reuse).
    pub reused: Vec<String>,
    /// Identities held by a live lease of another workload: covered, but not
    /// by this one — the caller must wait for that workload to finish.
    pub held_by_another: Vec<String>,
    /// Identities whose previous execution outcome is unknown and need
    /// reconciliation before they can be reused or reserved (REQ-UVE-007).
    pub awaiting_reconciliation: Vec<String>,
}

/// The complete plan for one candidate: one workload per compatible execution
/// configuration, each with the identities it must run versus reuse.
#[derive(Debug, Clone, PartialEq)]
pub struct Plan {
    pub workloads: Vec<WorkloadPlan>,
    pub total_reserved: usize,
    pub total_reused: usize,
}

/// Plans validation coverage for one candidate using durable intents.
pub struct VerificationPlanner {
    repo: VerificationIntentRepository,
}

impl VerificationPlanner {
    pub fn new(pool: PgPool) -> Self {
        Self {
            repo: VerificationIntentRepository::new(pool),
        }
    }

    /// Build the plan: group required checks by execution config, open a
    /// durable intent per group (idempotent, REQ-UVE-004), and reserve
    /// identities atomically (REQ-UVE-004). Identities already executed are
    /// reported as reused (REQ-UVE-006); identities held by another live
    /// workload are reported as held_by_another; identities with expired
    /// foreign leases are reported as awaiting_reconciliation (REQ-UVE-007).
    /// Retries of terminal workloads run only within `retry_policy`
    /// (REQ-UVE-010).
    pub async fn plan(
        &self,
        repo_id: &str,
        candidate_sha: &str,
        build_identity_hash: &str,
        checks: &[RequiredCheck],
        retry_policy: RetryPolicy,
    ) -> Result<Plan, sqlx::Error> {
        // Group required checks by execution config hash. Identities with
        // different configs cannot share a workload (REQ-UVE-005: separate
        // compilation phases).
        let mut groups: HashMap<String, Vec<&RequiredCheck>> = HashMap::new();
        for check in checks {
            let config_hash = execution_config_hash(&check.execution_config);
            groups.entry(config_hash).or_default().push(check);
        }

        let mut workloads = Vec::new();
        let mut total_reserved = 0usize;
        let mut total_reused = 0usize;

        for (config_hash, group_checks) in groups {
            let identities: Vec<String> = group_checks.iter().map(|c| c.identity.clone()).collect();
            let workload_hash = workload_identity_hash(repo_id, candidate_sha, &identities, &config_hash);

            // Open or reuse the durable intent for this workload (REQ-UVE-004:
            // repeated compatible requests reuse the same intent, no second
            // execution). A `lost`/`unknown` intent is never reopened here
            // (REQ-UVE-007: an unknown outcome belongs to reconciliation):
            // the plan skips the intent and the identities below come back
            // as awaiting_reconciliation from the reservation.
            let config = group_checks[0].execution_config.clone();
            let intent_state = self.repo.get(&workload_hash).await.ok().map(|intent| intent.state);
            // Task 1.3 (REQ-UVE-007): a queued/running intent means an active
            // durable execution of this exact workload already exists — its
            // identities are withheld from re-dispatch until it lands.
            let intent_active = matches!(intent_state.as_deref(), Some("queued") | Some("running"));
            if matches!(intent_state.as_deref(), Some("lost") | Some("unknown")) {
                // REQ-UVE-007: an unknown outcome belongs to reconciliation,
                // not to a blind replan. The plan neither reopens the intent
                // nor renews its own reservation lease (which would look
                // like everything is fine); it only reports the withheld
                // identities so the scheduler reconciles first.
                workloads.push(WorkloadPlan {
                    workload_hash,
                    execution_config_hash: config_hash,
                    reserved: Vec::new(),
                    reused: Vec::new(),
                    held_by_another: Vec::new(),
                    awaiting_reconciliation: identities,
                });
                continue;
            }
            let _intent = self
                .repo
                .open_intent(
                    repo_id,
                    &workload_hash,
                    candidate_sha,
                    &identities,
                    &config,
                    build_identity_hash,
                    retry_policy,
                )
                .await?;

            // Atomically reserve individual identities (REQ-UVE-004).
            let reservation = self
                .repo
                .reserve_identities(repo_id, &workload_hash, &config_hash, &identities, 600)
                .await?;

            // Split held_elsewhere into reused (executed/trusted) vs
            // held_by_another (live lease of another workload). REQ-UVE-006:
            // only executed results are reusable.
            let mut reused = Vec::new();
            let mut held_by_another = Vec::new();
            for identity in &reservation.held_elsewhere {
                match self
                    .repo
                    .identity_reservation_state(repo_id, candidate_sha, identity, &config_hash)
                    .await?
                {
                    Some(state) if state == "executed" => {
                        reused.push(identity.clone());
                        total_reused += 1;
                    }
                    _ => held_by_another.push(identity.clone()),
                }
            }

            total_reserved += reservation.reserved.len();

            let mut reserved = reservation.reserved;
            if intent_active {
                // The workload is already being executed durably: report its
                // identities as held (REQ-UVE-007), never as newly runnable.
                held_by_another.append(&mut reserved);
            }

            workloads.push(WorkloadPlan {
                workload_hash,
                execution_config_hash: config_hash,
                reserved,
                reused,
                held_by_another,
                awaiting_reconciliation: reservation.awaiting_reconciliation,
            });
        }

        Ok(Plan {
            workloads,
            total_reserved,
            total_reused,
        })
    }

    /// Task 1.3: fenced CAS transitions for the workloads of an acceptance
    /// dispatch — `planned → queued` before the physical Job, and
    /// `queued/running → succeeded|failed` after it. A stale holder or a
    /// concurrent takeover is refused by the attempt guard, never overwritten.
    pub async fn transition_workloads(&self, workload_hashes: &[String], from_states: &[&str], to: &str) -> usize {
        let mut advanced = 0;
        for workload_hash in workload_hashes {
            let Ok(intent) = self.repo.get(workload_hash).await else {
                continue;
            };
            if self.repo.transition(workload_hash, from_states, to, intent.attempt).await.unwrap_or(false) {
                advanced += 1;
            }
        }
        advanced
    }

    /// EE-1 correction tasks 1.1/1.2 (REQ-UVE-004/005/006/008, design
    /// D-1/D-2): plan the coverage of `checks` — each check's execution
    /// config is `{"command": <argv>}` — and classify which identities the
    /// trusted results of the general suite already cover on `candidate_sha`.
    /// Full coverage (`full: Some`) closes the plan's intents as `succeeded`
    /// and marks every reserved identity `executed` (no Job); partial coverage
    /// records the covered identities durably as `executed` and reports the
    /// missing ones so the caller runs only those. Identities held by an
    /// active foreign workload or awaiting reconciliation (REQ-UVE-007) come
    /// back in `held_identities`: the caller never re-dispatches them, it
    /// waits for their durable owner (task 1.3) or reconciles first. `None`
    /// means the plan is empty (nothing test-based) or internally
    /// inconsistent: the caller keeps the physical path unchanged (D-4).
    #[allow(clippy::too_many_arguments)]
    pub async fn acceptance_coverage(
        &self,
        repo_id: &str,
        candidate_sha: &str,
        checks: &[RequiredCheck],
        trusted: &[TrustedExecution],
        scenario: &str,
        normative_fingerprint: &str,
        retry_policy: RetryPolicy,
    ) -> Result<Option<AcceptanceCoverage>, sqlx::Error> {
        let no_build_identity = build_identity_hash(repo_id, candidate_sha, "", "", &[], &Value::Null, &Value::Null);
        let plan = self.plan(repo_id, candidate_sha, &no_build_identity, checks, retry_policy).await?;
        if plan.workloads.is_empty() {
            return Ok(None);
        }
        // Task 1.3 (REQ-UVE-007): identities held by an active foreign
        // workload, or whose foreign lease expired without reconciliation,
        // are reported — never silently taken over and never re-dispatched.
        let held_identities: Vec<String> = plan
            .workloads
            .iter()
            .flat_map(|workload| workload.held_by_another.iter().chain(&workload.awaiting_reconciliation).cloned())
            .collect();
        let mut results = Vec::new();
        let mut source_execution_ids = Vec::new();
        let mut reused_identities = Vec::new();
        let mut missing_identities = Vec::new();
        let mut covered_by_workload: Vec<(String, String, Vec<String>)> = Vec::new();
        for workload in &plan.workloads {
            let mut covered_here = Vec::new();
            for identity in workload.reserved.iter().chain(&workload.reused) {
                let config_hash = workload.execution_config_hash.clone();
                let Some(check) = checks
                    .iter()
                    .find(|check| check.identity == *identity && execution_config_hash(&check.execution_config) == config_hash)
                else {
                    return Ok(None);
                };
                match trusted_coverage::match_identity(identity, check, trusted, candidate_sha) {
                    Some((result, execution_id)) => {
                        results.push(result);
                        if !source_execution_ids.contains(&execution_id) {
                            source_execution_ids.push(execution_id);
                        }
                        reused_identities.push(identity.clone());
                        covered_here.push(identity.clone());
                    }
                    None => missing_identities.push(identity.clone()),
                }
            }
            if !covered_here.is_empty() {
                covered_by_workload.push((workload.workload_hash.clone(), workload.execution_config_hash.clone(), covered_here));
            }
        }
        let evidence = project_scenario(
            &ScenarioRequirement {
                scenario: scenario.to_owned(),
                normative_fingerprint: normative_fingerprint.to_owned(),
                candidate_sha: candidate_sha.to_owned(),
                bindings: checks
                    .iter()
                    .map(|check| Binding {
                        test_identity: check.identity.clone(),
                        config_hash: execution_config_hash(&check.execution_config),
                    })
                    .collect(),
            },
            &results,
            crate::acceptance_projection::RetryPolicy { max_attempts: retry_policy.max_attempts },
        );
        if evidence.state == AcceptanceState::Satisfied && missing_identities.is_empty() && held_identities.is_empty() {
            for workload in &plan.workloads {
                self.repo.mark_executed(&workload.workload_hash, &workload.execution_config_hash, &workload.reserved).await?;
                let intent = self.repo.get(&workload.workload_hash).await?;
                self.repo.transition(&workload.workload_hash, &["planned", "queued", "running"], "succeeded", intent.attempt).await?;
            }
            return Ok(Some(AcceptanceCoverage {
                full: Some(ReusableCoverage {
                    source_execution_ids,
                    reused_identities: reused_identities.clone(),
                    evidence,
                }),
                reused_identities,
                missing_identities,
                held_identities,
            }));
        }
        // Partial (or no) coverage: the identities already proven by the
        // trusted suite become durable `executed` facts; the missing ones stay
        // reserved for the caller's physical workload of only what is missing.
        for (workload_hash, config_hash, covered) in &covered_by_workload {
            self.repo.mark_executed(workload_hash, config_hash, covered).await?;
        }
        Ok(Some(AcceptanceCoverage {
            full: None,
            reused_identities,
            missing_identities,
            held_identities,
        }))
    }

    /// Full-coverage view of [`VerificationPlanner::acceptance_coverage`]:
    /// `Some` only when every check is covered and the projection classified
    /// the scenario `Satisfied`.
    #[allow(clippy::too_many_arguments)]
    pub async fn covered_by_trusted_results(
        &self,
        repo_id: &str,
        candidate_sha: &str,
        checks: &[RequiredCheck],
        trusted: &[TrustedExecution],
        scenario: &str,
        normative_fingerprint: &str,
        retry_policy: RetryPolicy,
    ) -> Result<Option<ReusableCoverage>, sqlx::Error> {
        Ok(self
            .acceptance_coverage(repo_id, candidate_sha, checks, trusted, scenario, normative_fingerprint, retry_policy)
            .await?
            .and_then(|coverage| coverage.full))
    }
}

fn declared_command(check: &RequiredCheck) -> Option<String> {
    if let Some(command) = &check.declared_command {
        return Some(command.clone());
    }
    let command = check.execution_config.get("command")?.clone();
    serde_json::from_value::<Vec<String>>(command).ok().map(|argv| argv.join(" "))
}

/// The authoritative reuse evaluation of one declared check against trusted
/// executions, shared verbatim by `run_required_acceptance`, the Merge Gate
/// and the MCP surface (EE-1B unification, 21dcc54c class): the verdicts
/// cannot diverge because every surface calls this one function.
pub(crate) mod trusted_coverage {
    use super::*;

    /// Match one declared identity against trusted manifests. `Some` yields the
    /// trusted result for the projection plus the citing execution id.
    pub(super) fn match_identity(
        identity: &str,
        check: &RequiredCheck,
        trusted: &[TrustedExecution],
        candidate_sha: &str,
    ) -> Option<(TrustedResult, uuid::Uuid)> {
        let declared = declared_command(check)?;
        let matched = trusted.iter().find_map(|execution| {
            if !reused_evidence_supported(execution, &declared, candidate_sha) {
                return None;
            }
            let manifest = execution.manifest.as_ref()?;
            let parsed: verification_results::Manifest = serde_json::from_value(manifest.manifest_json.clone()).ok()?;
            let attempt = parsed
                .results
                .iter()
                .find(|result| result.identity.contains(identity) && result.status == verification_results::Status::Passed)
                .map(|result| i32::try_from(result.attempt).unwrap_or(i32::MAX))?;
            Some((execution, manifest, parsed, attempt))
        })?;
        let (execution, manifest, parsed, attempt) = matched;
        let integrity = verification_results::verify_manifest_binding(&manifest.manifest_json, &manifest.manifest_sha256);
        Some((
            TrustedResult {
                execution_id: execution.id.to_string(),
                test_identity: identity.to_string(),
                candidate_sha: candidate_sha.to_owned(),
                config_hash: execution_config_hash(&check.execution_config),
                attempt,
                outcome: Outcome::Passed,
                tests_executed: Some(parsed.counts.executed),
                provenance_valid: integrity && manifest.provenance,
            },
            execution.id,
        ))
    }

    /// The full scenario answer over trusted results only — no durable state,
    /// no leases: `Some` only when every declared check is covered, nothing is
    /// missing, and the acceptance projection classified the scenario
    /// `Satisfied`. This is the automatic suite projection (EE-1B): a green
    /// suite with complete invocations satisfies the scenario without a
    /// per-scenario acceptance check run.
    pub fn scenario_satisfied(
        checks: &[RequiredCheck],
        trusted: &[TrustedExecution],
        scenario: &str,
        normative_fingerprint: &str,
        candidate_sha: &str,
        retry_policy: RetryPolicy,
    ) -> Option<ReusableCoverage> {
        if checks.is_empty() {
            return None;
        }
        let mut results = Vec::new();
        let mut source_execution_ids = Vec::new();
        let mut reused_identities = Vec::new();
        for check in checks {
            match match_identity(&check.identity, check, trusted, candidate_sha) {
                Some((result, execution_id)) => {
                    if !source_execution_ids.contains(&execution_id) {
                        source_execution_ids.push(execution_id);
                    }
                    reused_identities.push(check.identity.clone());
                    results.push(result);
                }
                None => return None,
            }
        }
        let evidence = project_scenario(
            &ScenarioRequirement {
                scenario: scenario.to_owned(),
                normative_fingerprint: normative_fingerprint.to_owned(),
                candidate_sha: candidate_sha.to_owned(),
                bindings: checks
                    .iter()
                    .map(|check| Binding {
                        test_identity: check.identity.clone(),
                        config_hash: execution_config_hash(&check.execution_config),
                    })
                    .collect(),
            },
            &results,
            crate::acceptance_projection::RetryPolicy { max_attempts: retry_policy.max_attempts },
        );
        if evidence.state != AcceptanceState::Satisfied {
            return None;
        }
        Some(ReusableCoverage { source_execution_ids, reused_identities, evidence })
    }
}

/// Scenario satisfaction over trusted results only — the one authoritative
/// evaluation the Merge Gate consumes. Exposes [`trusted_coverage`].
pub fn scenario_satisfied_from_trusted(
    checks: &[RequiredCheck],
    trusted: &[TrustedExecution],
    scenario: &str,
    normative_fingerprint: &str,
    candidate_sha: &str,
    retry_policy: RetryPolicy,
) -> Option<ReusableCoverage> {
    trusted_coverage::scenario_satisfied(checks, trusted, scenario, normative_fingerprint, candidate_sha, retry_policy)
}

/// The trusted-results classification of one acceptance plan (EE-1 correction
/// task 1.2, REQ-UVE-005): which identities are reused and which are missing.
/// `full` is present only when nothing is missing and the projection is
/// satisfied — then the plan's intents are closed as `succeeded`.
#[derive(Debug, Clone, PartialEq)]
pub struct AcceptanceCoverage {
    pub full: Option<ReusableCoverage>,
    pub reused_identities: Vec<String>,
    pub missing_identities: Vec<String>,
    /// Identities held by an active foreign workload or awaiting
    /// reconciliation (REQ-UVE-007): reported, never re-dispatched here.
    pub held_identities: Vec<String>,
}

/// The full-coverage answer of [`VerificationPlanner::covered_by_trusted_results`]:
/// the suite executions the evidence cites, the identities they cover, and
/// the acceptance projection that classified the scenario satisfied.
#[derive(Debug, Clone, PartialEq)]
pub struct ReusableCoverage {
    pub source_execution_ids: Vec<uuid::Uuid>,
    pub reused_identities: Vec<String>,
    pub evidence: ScenarioEvidence,
}

#[cfg(test)]
#[path = "verification_planner_tests.rs"]
mod verification_planner_tests;
