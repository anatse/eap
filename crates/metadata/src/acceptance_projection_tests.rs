use super::{
    project_scenario, AcceptanceState, Binding, Outcome, RetryPolicy, ScenarioRequirement, TrustedResult,
};
use serde_json::json;

fn result(execution: &str, identity: &str, sha: &str, config: &str, attempt: i32, outcome: Outcome) -> TrustedResult {
    TrustedResult {
        execution_id: execution.to_string(),
        test_identity: identity.to_string(),
        candidate_sha: sha.to_string(),
        config_hash: config.to_string(),
        attempt,
        outcome,
        tests_executed: Some(1),
        provenance_valid: true,
    }
}

fn scenario(scenario_name: &str, sha: &str, identities: &[(&str, &str)]) -> ScenarioRequirement {
    ScenarioRequirement {
        scenario: scenario_name.to_string(),
        normative_fingerprint: format!("fp-{scenario_name}"),
        candidate_sha: sha.to_string(),
        bindings: identities
            .iter()
            .map(|(identity, config)| Binding {
                test_identity: identity.to_string(),
                config_hash: config.to_string(),
            })
            .collect(),
    }
}

const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const CFG: &str = "cfg-hash-1";
const POLICY: RetryPolicy = RetryPolicy { max_attempts: 2 };

/// One physical execution confirms several scenarios: the same trusted
/// result is cited by both projections (scenario identity is not part of
/// the result key — Р1).
#[test]
fn one_execution_confirms_several_scenarios() {
    let results = vec![result("exec-1", "t1", SHA, CFG, 1, Outcome::Passed)];
    let a = scenario("s-a", SHA, &[("t1", CFG)]);
    let b = scenario("s-b", SHA, &[("t1", CFG)]);
    let evidence_a = project_scenario(&a, &results, POLICY);
    let evidence_b = project_scenario(&b, &results, POLICY);
    assert_eq!(evidence_a.state, AcceptanceState::Satisfied);
    assert_eq!(evidence_b.state, AcceptanceState::Satisfied);
    assert_eq!(evidence_a.cited_results, evidence_b.cited_results);
}

/// A multi-binding scenario is satisfied only by the complete sufficient
/// set across all bindings; partial coverage leaves it unsatisfied and the
/// Merge Gate explanation names the missing binding.
#[test]
fn multi_binding_scenario_needs_the_full_set() {
    let results = vec![result("exec-1", "t1", SHA, CFG, 1, Outcome::Passed)];
    let requirement = scenario("s-multi", SHA, &[("t1", CFG), ("t2", CFG)]);
    let evidence = project_scenario(&requirement, &results, POLICY);
    assert_eq!(evidence.state, AcceptanceState::Missing);
    assert_eq!(evidence.unsatisfied_bindings, vec!["t2: no trusted result"]);
    assert_ne!(evidence.evidence_hash, project_scenario(&requirement, &[], POLICY).evidence_hash);

    // Completing the set satisfies the scenario, deterministically.
    let complete = vec![
        result("exec-1", "t1", SHA, CFG, 1, Outcome::Passed),
        result("exec-2", "t2", SHA, CFG, 1, Outcome::Passed),
    ];
    let satisfied = project_scenario(&requirement, &complete, POLICY);
    assert_eq!(satisfied.state, AcceptanceState::Satisfied);
    assert!(satisfied.unsatisfied_bindings.is_empty());
}

/// Failed, ignored, incomplete, zero-test, non-execution and incompatible
/// results never create positive evidence (REQ-UVE-009's own rule).
#[test]
fn negative_and_non_execution_outcomes_create_no_evidence() {
    let cases = [
        (Outcome::Failed, AcceptanceState::Failed),
        (Outcome::Ignored, AcceptanceState::NoPositiveResult),
        (Outcome::Skipped, AcceptanceState::NoPositiveResult),
        (Outcome::Incomplete, AcceptanceState::NoPositiveResult),
        (Outcome::ExpectedTestMissing, AcceptanceState::NoPositiveResult),
        (Outcome::Cancelled, AcceptanceState::NoPositiveResult),
        (Outcome::TimedOut, AcceptanceState::NoPositiveResult),
    ];
    for (outcome, expected) in cases {
        let results = vec![result("exec-1", "t1", SHA, CFG, 1, outcome)];
        let evidence = project_scenario(&scenario("s", SHA, &[("t1", CFG)]), &results, POLICY);
        assert_eq!(evidence.state, expected, "outcome {outcome:?}");
        // The failure is preserved and cited, not hidden.
        assert_eq!(evidence.cited_results.len(), 1);
    }
    // A zero-test green run is not positive either (identity checked, not
    // the passed count).
    let mut zero = result("exec-1", "t1", SHA, CFG, 1, Outcome::Passed);
    zero.tests_executed = Some(0);
    let evidence = project_scenario(&scenario("s", SHA, &[("t1", CFG)]), &[zero], POLICY);
    assert_eq!(evidence.state, AcceptanceState::NoPositiveResult);

    // Results of another candidate SHA are incompatible, not missing.
    let results = vec![result("exec-1", "t1", "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", CFG, 1, Outcome::Passed)];
    let evidence = project_scenario(&scenario("s", SHA, &[("t1", CFG)]), &results, POLICY);
    assert_eq!(evidence.state, AcceptanceState::Incompatible);

    // Invalid provenance poisons the binding.
    let mut unbound = result("exec-1", "t1", SHA, CFG, 1, Outcome::Passed);
    unbound.provenance_valid = false;
    let evidence = project_scenario(&scenario("s", SHA, &[("t1", CFG)]), &[unbound], POLICY);
    assert_eq!(evidence.state, AcceptanceState::InvalidProvenance);
}

/// REQ-UVE-010: a Passed attempt outside the retry policy does not create
/// evidence; the failed attempt stays visible; a policy-allowed retry does
/// satisfy — with both the failed and the successful attempts preserved.
#[test]
fn retries_are_policy_gated_and_history_is_preserved() {
    let failed = result("exec-1", "t1", SHA, CFG, 1, Outcome::Failed);
    let late_pass = result("exec-2", "t1", SHA, CFG, 3, Outcome::Passed);
    let results = vec![failed, late_pass];

    // Attempt 3 is beyond the policy: no evidence, failure preserved.
    let evidence = project_scenario(&scenario("s", SHA, &[("t1", CFG)]), &results, POLICY);
    assert_eq!(evidence.state, AcceptanceState::Failed);
    let cited: Vec<(i32, &str)> = evidence.cited_results.iter().map(|r| (r.attempt, r.outcome)).collect();
    assert_eq!(cited, vec![(1, "failed"), (3, "passed")], "history is preserved, not rewritten");

    // The same attempts under a policy that allows attempt 3 satisfy the
    // scenario; the earlier failure is still cited.
    let evidence = project_scenario(&scenario("s", SHA, &[("t1", CFG)]), &results, RetryPolicy { max_attempts: 3 });
    assert_eq!(evidence.state, AcceptanceState::Satisfied);
    let cited: Vec<(i32, &str)> = evidence.cited_results.iter().map(|r| (r.attempt, r.outcome)).collect();
    assert_eq!(cited, vec![(1, "failed"), (3, "passed")]);
}

/// Conflicting outcomes of one test identity within one attempt are
/// fail-closed: no two independent success records, no convenient pick.
#[test]
fn conflicting_results_within_one_attempt_are_fail_closed() {
    let results = vec![
        result("exec-1", "t1", SHA, CFG, 1, Outcome::Passed),
        result("exec-2", "t1", SHA, CFG, 1, Outcome::Failed),
    ];
    let evidence = project_scenario(&scenario("s", SHA, &[("t1", CFG)]), &results, POLICY);
    assert_eq!(evidence.state, AcceptanceState::ConflictingResults);
    assert_eq!(evidence.cited_results.len(), 2, "both conflicting records are preserved");
}

/// The projection is deterministic (same inputs, same evidence including
/// the hash) and pure (the inputs are never mutated: the trap
/// «переписывание historical evidence» is impossible by construction).
#[test]
fn projection_is_deterministic_and_pure() {
    let results = vec![
        result("exec-2", "t2", SHA, CFG, 1, Outcome::Passed),
        result("exec-1", "t1", SHA, CFG, 2, Outcome::Passed),
        result("exec-0", "t1", SHA, CFG, 1, Outcome::Failed),
    ];
    let requirement = scenario("s", SHA, &[("t1", CFG), ("t2", CFG)]);
    let snapshot = results.clone();
    let requirement_snapshot = requirement.clone();

    let a = project_scenario(&requirement, &results, POLICY);
    let b = project_scenario(&requirement, &results, POLICY);
    assert_eq!(a, b, "same inputs, same evidence");
    assert_eq!(json!(a.cited_results), json!(b.cited_results));
    assert_ne!(a.evidence_hash, project_scenario(&scenario("s", SHA, &[("t1", CFG)]), &results, POLICY).evidence_hash, "different scenario, different evidence identity");
    assert_eq!(results, snapshot, "the projection never mutates its inputs");
    assert_eq!(requirement, requirement_snapshot);

    // Citations are deterministic regardless of input order: the earliest
    // policy-allowed attempt wins.
    let reordered = vec![
        result("exec-0", "t1", SHA, CFG, 1, Outcome::Failed),
        result("exec-1", "t1", SHA, CFG, 2, Outcome::Passed),
        result("exec-2", "t2", SHA, CFG, 1, Outcome::Passed),
    ];
    assert_eq!(project_scenario(&requirement, &reordered, POLICY), a);
}
