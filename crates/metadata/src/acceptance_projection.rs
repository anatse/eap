//! Deterministic acceptance projection (EE-1 task 3.1, REQ-UVE-008/010).
//!
//! Projects a set of trusted individual verification results onto scenario
//! requirements: a scenario is satisfied only by a complete, compatible set
//! of trusted results across all of its bindings, on the exact candidate
//! SHA, with valid provenance and attempts within the retry policy.
//!
//! The projection is a pure function over immutable inputs: it never writes
//! evidence, so historical evidence stays unchanged by construction (the
//! task's own trap). One physical execution can confirm several scenarios:
//! the same [`TrustedResult`] may be referenced by many projections, because
//! scenario identity is deliberately not part of the result key.
//!
//! Classification (REQ-UVE-009's own rule, applied per binding): Failed,
//! Ignored, Skipped, Incomplete, Cancelled, TimedOut and zero-test outcomes
//! never create positive evidence; a Passed attempt outside the retry
//! policy does not create evidence either (REQ-UVE-010); conflicting
//! outcomes for one test identity within one attempt are fail-closed — they
//! satisfy nothing.

#![forbid(unsafe_code)]

use sha2::{Digest, Sha256};

/// The outcome of one individual test attempt, as recorded by the trusted
/// producer inside the platform-controlled execution boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Passed,
    Failed,
    Ignored,
    Skipped,
    /// The manifest is incomplete: the run's own completeness flag is off.
    Incomplete,
    /// Exit code was green but the expected test identity is absent from the
    /// manifest (REQ-UVE-009: identity is checked, not the passed count).
    ExpectedTestMissing,
    Cancelled,
    TimedOut,
}

/// One trusted individual result (a fact about one attempt of one test
/// identity). Immutable input of the projection.
#[derive(Debug, Clone, PartialEq)]
pub struct TrustedResult {
    /// Provenance: the platform execution record this result is bound to.
    pub execution_id: String,
    pub test_identity: String,
    /// Exact candidate SHA (REQ-UVE-008; cross-SHA reuse is out of scope).
    pub candidate_sha: String,
    /// Hash of the actual execution configuration (compatibility).
    pub config_hash: String,
    /// The attempt this result belongs to (history is preserved, not
    /// collapsed: failed attempts stay visible).
    pub attempt: i32,
    pub outcome: Outcome,
    /// The number of tests the manifest reports; `Some(0)` is a zero-test
    /// run and never creates positive evidence.
    pub tests_executed: Option<u64>,
    /// False when the provenance binding to the platform execution record
    /// is invalid.
    pub provenance_valid: bool,
}

/// One mandatory verification binding of a scenario: the concrete expected
/// test identity and the execution configuration it must run in.
#[derive(Debug, Clone, PartialEq)]
pub struct Binding {
    pub test_identity: String,
    pub config_hash: String,
}

/// One scenario requirement with all of its mandatory bindings.
#[derive(Debug, Clone, PartialEq)]
pub struct ScenarioRequirement {
    /// Canonical scenario identity.
    pub scenario: String,
    /// Normative fingerprint of the scenario's normative content.
    pub normative_fingerprint: String,
    /// Exact candidate SHA the scenario is evaluated on.
    pub candidate_sha: String,
    pub bindings: Vec<Binding>,
}

/// Reference to one individual result cited by the evidence.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct EvidenceRef {
    pub execution_id: String,
    pub test_identity: String,
    pub attempt: i32,
    pub outcome: &'static str,
}

/// The classification of one projected scenario.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AcceptanceState {
    /// Complete sufficient trusted set across all bindings.
    Satisfied,
    /// No result at all for at least one binding.
    Missing,
    /// Every attempt of some binding failed (within policy or not): the
    /// failures are preserved and cited, nothing positive is created.
    Failed,
    /// Results exist but on another candidate SHA: incompatible, never
    /// reused across SHAs (out of scope by design).
    Incompatible,
    /// Results exist but their provenance binding is invalid.
    InvalidProvenance,
    /// A green run that did not actually execute the expected test
    /// (ignored/skipped/missing identity/incomplete/zero tests).
    NoPositiveResult,
    /// Conflicting outcomes for one test identity within one attempt:
    /// fail-closed, acceptance is not picked from the convenient outcome.
    ConflictingResults,
}

/// The deterministic projection of one scenario (REQ-UVE-008: canonical
/// scenario identity, normative fingerprint, exact SHA, actual
/// configuration and references to the individual results are all carried).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ScenarioEvidence {
    pub scenario: String,
    pub normative_fingerprint: String,
    pub candidate_sha: String,
    pub state: AcceptanceState,
    /// The individual results the classification rests on: the satisfying
    /// references when satisfied, otherwise the preserved history of
    /// attempts (including every failure).
    pub cited_results: Vec<EvidenceRef>,
    /// The bindings that block the scenario, when it is not satisfied.
    pub unsatisfied_bindings: Vec<String>,
    /// Deterministic hash over the evidence content: the same inputs always
    /// produce the same evidence identity.
    pub evidence_hash: String,
}

/// A retry policy: a Passed attempt creates evidence only when
/// `attempt <= max_attempts` (REQ-UVE-010; the first attempt is 1).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RetryPolicy {
    pub max_attempts: i32,
}

fn outcome_name(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Passed => "passed",
        Outcome::Failed => "failed",
        Outcome::Ignored => "ignored",
        Outcome::Skipped => "skipped",
        Outcome::Incomplete => "incomplete",
        Outcome::ExpectedTestMissing => "expected_test_missing",
        Outcome::Cancelled => "cancelled",
        Outcome::TimedOut => "timed_out",
    }
}

fn outcome_is_positive(outcome: Outcome) -> bool {
    matches!(outcome, Outcome::Passed)
}

/// States that mean "the attempt did not actually execute the expected
/// test" — green or not, they never count as a positive result
/// (REQ-UVE-009).
fn outcome_is_non_execution(outcome: Outcome) -> bool {
    matches!(
        outcome,
        Outcome::Ignored | Outcome::Skipped | Outcome::Incomplete | Outcome::ExpectedTestMissing | Outcome::Cancelled | Outcome::TimedOut
    )
}

fn evidence_ref(result: &TrustedResult) -> EvidenceRef {
    EvidenceRef {
        execution_id: result.execution_id.clone(),
        test_identity: result.test_identity.clone(),
        attempt: result.attempt,
        outcome: outcome_name(result.outcome),
    }
}

/// Project one scenario onto the trusted results. Deterministic: the same
/// inputs always yield the same [`ScenarioEvidence`], including the
/// `evidence_hash`; the inputs are never mutated and nothing is written.
pub fn project_scenario(
    requirement: &ScenarioRequirement,
    results: &[TrustedResult],
    retry_policy: RetryPolicy,
) -> ScenarioEvidence {
    // Results applicable to this scenario's exact candidate SHA, grouped by
    // binding; everything on another SHA is cited as incompatible context
    // but never satisfies a binding.
    let on_candidate: Vec<&TrustedResult> = results
        .iter()
        .filter(|r| r.candidate_sha == requirement.candidate_sha)
        .collect();
    let elsewhere: Vec<&TrustedResult> = results
        .iter()
        .filter(|r| r.candidate_sha != requirement.candidate_sha)
        .collect();

    let mut cited: Vec<EvidenceRef> = Vec::new();
    let mut unsatisfied: Vec<String> = Vec::new();
    let mut state = AcceptanceState::Satisfied;

    // Deterministic evaluation order: bindings sorted by identity.
    let mut bindings: Vec<&Binding> = requirement.bindings.iter().collect();
    bindings.sort_by(|a, b| (&a.test_identity, &a.config_hash).cmp(&(&b.test_identity, &b.config_hash)));

    if bindings.is_empty() {
        unsatisfied.push("scenario has no bindings".to_string());
        state = AcceptanceState::Missing;
    }

    for binding in bindings {
        let mut matching: Vec<&TrustedResult> = on_candidate
            .iter()
            .copied()
            .filter(|r| r.test_identity == binding.test_identity && r.config_hash == binding.config_hash)
            .collect();
        matching.sort_by_key(|r| (r.attempt, r.execution_id.clone()));

        if matching.is_empty() {
            // No result on this SHA/config: if the same identity ran on
            // another SHA, that is incompatibility, not absence.
            let ran_elsewhere = elsewhere
                .iter()
                .any(|r| r.test_identity == binding.test_identity && r.config_hash == binding.config_hash);
            if ran_elsewhere {
                state = worst(state, AcceptanceState::Incompatible);
                unsatisfied.push(format!("{}: results exist only for another candidate SHA", binding.test_identity));
            } else {
                state = worst(state, AcceptanceState::Missing);
                unsatisfied.push(format!("{}: no trusted result", binding.test_identity));
            }
            continue;
        }

        // Invalid provenance poisons the binding (fail-closed).
        if matching.iter().any(|r| !r.provenance_valid) {
            state = worst(state, AcceptanceState::InvalidProvenance);
            unsatisfied.push(format!("{}: invalid provenance", binding.test_identity));
            cited.extend(matching.iter().map(|r| evidence_ref(r)));
            continue;
        }

        // Conflicting outcomes within one attempt: fail-closed. Detect on
        // the identity's attempts regardless of policy — the conflict must
        // be visible even when the attempts are beyond the policy.
        let mut by_attempt: std::collections::BTreeMap<i32, Vec<&TrustedResult>> = Default::default();
        for r in &matching {
            by_attempt.entry(r.attempt).or_default().push(r);
        }
        let conflicted: Vec<i32> = by_attempt
            .iter()
            .filter(|(_, rows)| {
                rows.iter().any(|r| outcome_is_positive(r.outcome)) && rows.iter().any(|r| !outcome_is_positive(r.outcome))
            })
            .map(|(attempt, _)| *attempt)
            .collect();
        if !conflicted.is_empty() {
            state = worst(state, AcceptanceState::ConflictingResults);
            unsatisfied.push(format!("{}: conflicting outcomes within attempt(s) {:?}", binding.test_identity, conflicted));
            cited.extend(matching.iter().map(|r| evidence_ref(r)));
            continue;
        }

        // The earliest policy-allowed attempt whose outcome is a real
        // execution and positive. Non-execution outcomes (ignored, skipped,
        // incomplete, cancelled, timed out, missing identity, zero tests)
        // never satisfy a binding, whatever the exit code was.
        let passed = matching
            .iter()
            .find(|r| {
                r.attempt <= retry_policy.max_attempts
                    && outcome_is_positive(r.outcome)
                    && !outcome_is_non_execution(r.outcome)
                    && r.tests_executed.unwrap_or(0) > 0
            });
        match passed {
            Some(result) => cited.push(evidence_ref(result)),
            None => {
                // Every attempt failed, was outside the policy, or did not
                // execute the expected test. Preserve the whole history.
                state = if matching.iter().all(|r| {
                    outcome_is_non_execution(r.outcome)
                        || (outcome_is_positive(r.outcome) && r.tests_executed.unwrap_or(0) == 0)
                }) {
                    worst(state, AcceptanceState::NoPositiveResult)
                } else {
                    worst(state, AcceptanceState::Failed)
                };
                unsatisfied.push(format!("{}: no policy-allowed passed attempt", binding.test_identity));
                cited.extend(matching.iter().map(|r| evidence_ref(r)));
            }
        }
    }

    // Failures are never hidden: when satisfied, also cite the preserved
    // failed attempts of the satisfied bindings (history, not noise).
    let mut cited = dedup_sorted(cited);
    if state == AcceptanceState::Satisfied {
        let mut failures: Vec<EvidenceRef> = on_candidate
            .iter()
            .copied()
            .filter(|r| !outcome_is_positive(r.outcome))
            .map(evidence_ref)
            .collect();
        failures = dedup_sorted(failures);
        cited.extend(failures);
        cited = dedup_sorted(cited);
    }

    let mut evidence = ScenarioEvidence {
        scenario: requirement.scenario.clone(),
        normative_fingerprint: requirement.normative_fingerprint.clone(),
        candidate_sha: requirement.candidate_sha.clone(),
        state,
        cited_results: cited,
        unsatisfied_bindings: unsatisfied,
        evidence_hash: String::new(),
    };
    evidence.evidence_hash = evidence_hash(&evidence);
    evidence
}

/// Severity order for combining per-binding states into the scenario state:
/// a conflict outranks a failure, an absence is the weakest signal.
fn worst(current: AcceptanceState, incoming: AcceptanceState) -> AcceptanceState {
    use AcceptanceState::*;
    let rank = |s: AcceptanceState| match s {
        Satisfied => 0,
        Missing => 1,
        NoPositiveResult => 2,
        Incompatible => 3,
        InvalidProvenance => 4,
        Failed => 5,
        ConflictingResults => 6,
    };
    if rank(incoming) >= rank(current) { incoming } else { current }
}

fn dedup_sorted(mut refs: Vec<EvidenceRef>) -> Vec<EvidenceRef> {
    refs.sort_by(|a, b| {
        (&a.test_identity, &a.execution_id, a.attempt, a.outcome).cmp(&(&b.test_identity, &b.execution_id, b.attempt, b.outcome))
    });
    refs.dedup();
    refs
}

/// Deterministic hash over the evidence content: canonical serialization of
/// the projection's own fields (sorted refs, no ambient state).
fn evidence_hash(evidence: &ScenarioEvidence) -> String {
    let mut canonical = String::new();
    canonical.push_str(&format!(
        "scenario={}|fingerprint={}|sha={}|state={:?}|bindings={}",
        evidence.scenario,
        evidence.normative_fingerprint,
        evidence.candidate_sha,
        evidence.state,
        evidence.unsatisfied_bindings.join(";"),
    ));
    for r in &evidence.cited_results {
        canonical.push_str(&format!("|{}/{}/{}/{}", r.test_identity, r.execution_id, r.attempt, r.outcome));
    }
    let digest = Sha256::digest(canonical.as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
#[path = "acceptance_projection_tests.rs"]
mod acceptance_projection_tests;
