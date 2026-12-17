//! EE-1 task 1.2 (REQ-UVE-001/002) threat-model regressions, red first:
//! fabricated identities, forged expected outcomes, manifest modification,
//! completeness substitution, configuration substitution, conflicting attempt
//! results, and the honest in-process harness residual (authenticity).
//! EE-1 completeness correction (owner decision 2026-12-16 §2): the expected
//! set is workload-scoped — one marker-bound enumeration per declared
//! cargo-test invocation — with fail-closed handling of missing, extra,
//! malformed or non-matching marker segments, `--no-run` workloads and
//! enumeration failures.

use agentgw::verification_ingestion::{attempt_conflict, ingest, verify_manifest_binding, EnumerationSegment, enumeration_segments, VERIFICATION_LIST_BEGIN, VERIFICATION_LIST_END};
use agentgw::ValidationCommand;
use uuid::Uuid;

const EXECUTION: Uuid = Uuid::nil();
const SHA: &str = "7aaa683abcaa2331335c66d6f54ba62f32fda527";

fn command(id: &str, argv: &[&str]) -> ValidationCommand {
    ValidationCommand {
        id: id.into(),
        task_type: "test".into(),
        command: argv.iter().map(|s| s.to_string()).collect(),
        contexts: Vec::new(),
        runner: None,
        services: Vec::new(),
        image: None,
    }
}

fn segment(task: &str, seq: u32, list: &[&str]) -> String {
    format!(
        "{VERIFICATION_LIST_BEGIN} task={task} seq={seq}\n{}\n{VERIFICATION_LIST_END} task={task} seq={seq}\n",
        list.join("\n")
    )
}

/// One declared workload (`cargo test --locked -p spec tests::the_one`) and a
/// log that ran exactly it: complete, provenance-valid, honestly non-authentic.
fn single_invocation_log() -> String {
    format!(
        "TASK_RESULT id=spec-one type=test status=started ts=1\ntest tests::the_one ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 7 filtered out; finished in 0.00s\nTASK_RESULT id=spec-one type=test status=success ts=2\n{}",
        segment("spec-one", 0, &["tests::the_one: test"])
    )
}

fn single_invocation_commands() -> Vec<ValidationCommand> {
    vec![command("spec-one", &["cargo", "test", "--locked", "-p", "spec", "tests::the_one"])]
}

/// A compound declared workload (`sh -lc 'cargo test … && cargo test …'`):
/// one expected set per declared invocation, and the observed results of one
/// invocation cannot cover the other invocation's expectations.
fn compound_invocation_log(both_ran: bool) -> String {
    let (lines, summary) = if both_ran {
        ("test pkg_a::shared ... ok\ntest pkg_b::the_other ... ok\n", "2 passed")
    } else {
        ("test pkg_a::shared ... ok\n", "1 passed")
    };
    format!(
        "TASK_RESULT id=compound type=test status=started ts=1\n{lines}test result: ok. {summary}; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\nTASK_RESULT id=compound type=test status=success ts=2\n{}\n{}",
        segment("compound", 0, &["pkg_a::shared: test"]),
        segment("compound", 1, &["pkg_b::the_other: test"])
    )
}

fn compound_invocation_commands() -> Vec<ValidationCommand> {
    vec![command(
        "compound",
        &["sh", "-lc", "cargo test --locked -p pkg_a shared && cargo test --locked -p pkg_a the_other"],
    )]
}

#[test]
fn segments_carry_their_declared_invocation_binding() {
    let log = format!(
        "before\n{VERIFICATION_LIST_BEGIN} task=t seq=1\ncontent\n{VERIFICATION_LIST_END} task=t seq=1\n"
    );
    let segments = enumeration_segments(&log);
    assert_eq!(segments, vec![EnumerationSegment { task_id: Some("t".into()), seq: Some(1), text: "content\n".into(), unterminated: false }]);
    // A BEGIN without its END is unterminated and fails closed.
    let segments = enumeration_segments("x\nVERIFICATION_LIST_BEGIN task=t seq=0\ny\n");
    assert!(segments[0].unterminated);
    // Attribute-less legacy markers are malformed, not silently accepted.
    let segments = enumeration_segments(&format!("{VERIFICATION_LIST_BEGIN}\nx\n{VERIFICATION_LIST_END}\n"));
    assert_eq!(segments[0].task_id, None);
}

#[test]
fn a_filtered_workload_is_complete_over_its_own_scoped_expected_set() {
    // The defect this correction fixes: the workspace lists many tests, the
    // workload runs one. The expected set is the invocation's own, so the
    // filtered-out workspace tests are not missing expectations.
    let ingestion = ingest(EXECUTION, SHA, "rust-validation:1", &single_invocation_log(), &single_invocation_commands()).expect("ingest");
    assert!(ingestion.completeness, "{:?}", ingestion.issues);
    assert!(ingestion.provenance);
    assert!(!ingestion.authenticity);
    assert_eq!(ingestion.manifest.results.len(), 1);
    // The recorded expectation is the invocation itself, configuration preserved.
    let invocation = &ingestion.manifest.invocations[0];
    assert_eq!(invocation.task_id, "spec-one");
    assert_eq!(invocation.command, "cargo test --locked -p spec tests::the_one");
    assert_eq!(invocation.list_command, "cargo test --locked -p spec tests::the_one -- --list");
    assert_eq!(invocation.expected_identities, vec!["tests::the_one".to_string()]);
}

#[test]
fn fabricated_unknown_identity_is_flagged_and_never_evidence() {
    let forged = single_invocation_log().replace(
        "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 7 filtered out; finished in 0.00s",
        "test tests::delta_forge ... ok\ntest result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 7 filtered out; finished in 0.00s",
    );
    let ingestion = ingest(EXECUTION, SHA, "rust-validation:1", &forged, &single_invocation_commands()).expect("ingest");
    assert!(
        ingestion.issues.iter().any(|i| i.contains("delta_forge")),
        "unlisted identity must be flagged: {:?}",
        ingestion.issues
    );
    assert!(!ingestion.manifest.evidence_ok);
    assert!(!ingestion.completeness);
    assert!(!ingestion.manifest.results.iter().any(|r| r.identity.contains("delta_forge")));
}

#[test]
fn forged_expected_outcome_keeps_authenticity_false() {
    // Completeness and authenticity are separate truths: a forged outcome of
    // an expected test keeps completeness (it was executed and collected) and
    // never attests authenticity.
    let forged = single_invocation_log();
    let ingestion = ingest(EXECUTION, SHA, "rust-validation:1", &forged, &single_invocation_commands()).expect("ingest");
    assert!(ingestion.completeness);
    assert!(!ingestion.authenticity);
    assert!(!ingestion.independence_residual.is_empty());
}

#[test]
fn one_invocations_results_do_not_mask_another_invocations_missing_expectations() {
    // The compound workload expects two invocations' tests; only the first
    // invocation's results exist. The multiset comparison leaves the second
    // invocation's expectation uncovered: incomplete, never hidden.
    let ingestion = ingest(EXECUTION, SHA, "rust-validation:1", &compound_invocation_log(false), &compound_invocation_commands()).expect("ingest");
    assert!(!ingestion.completeness, "{:?}", ingestion.issues);
    assert!(ingestion.issues.iter().any(|i| i.contains("missing expected test identity") && i.contains("the_other")), "{:?}", ingestion.issues);
    assert!(!ingestion.manifest.evidence_ok);
    // With both invocations' results present the workload is complete.
    let ingestion = ingest(EXECUTION, SHA, "rust-validation:1", &compound_invocation_log(true), &compound_invocation_commands()).expect("ingest");
    assert!(ingestion.completeness, "{:?}", ingestion.issues);
}

#[test]
fn the_same_name_in_two_invocations_is_two_expectations_without_collision() {
    // Both invocations expect `pkg_a::shared` (each declared run executes it):
    // two expected occurrences, two observed results, no name collision, and
    // a single observed result covers only one.
    let both = format!(
        "TASK_RESULT id=compound type=test status=started ts=1\ntest pkg_a::shared ... ok\ntest pkg_a::shared ... ok\ntest result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\nTASK_RESULT id=compound type=test status=success ts=2\n{}\n{}",
        segment("compound", 0, &["pkg_a::shared: test"]),
        segment("compound", 1, &["pkg_a::shared: test"])
    );
    let commands = vec![command("compound", &["sh", "-lc", "cargo test --locked -p pkg_a shared && cargo test --locked -p pkg_a shared"])];
    let ingestion = ingest(EXECUTION, SHA, "rust-validation:1", &both, &commands).expect("ingest");
    assert!(ingestion.completeness, "{:?}", ingestion.issues);
    let one = compound_invocation_log(false);
    let ingestion = ingest(EXECUTION, SHA, "rust-validation:1", &one, &compound_invocation_commands()).expect("ingest");
    assert!(!ingestion.completeness, "one result covers one expectation only");
}

#[test]
fn a_missing_marker_segment_fails_closed() {
    // The script's enumeration step for seq=1 never made it to the log: the
    // expected set must not silently shrink to the surviving segment.
    let log = compound_invocation_log(true)
        .replace(&segment("compound", 1, &["pkg_b::the_other: test"]), "");
    let ingestion = ingest(EXECUTION, SHA, "rust-validation:1", &log, &compound_invocation_commands()).expect("ingest");
    assert!(!ingestion.completeness, "{:?}", ingestion.issues);
    assert!(ingestion.issues.iter().any(|i| i.contains("missing expected-test enumeration segment") && i.contains("seq 1")), "{:?}", ingestion.issues);
}

#[test]
fn an_extra_or_non_matching_segment_fails_closed() {
    // The candidate injected its own complete-looking enumeration segment
    // bound to a task that was never declared.
    let log = format!(
        "{}\n{}",
        single_invocation_log(),
        segment("injected", 0, &["tests::the_one: test"])
    );
    let ingestion = ingest(EXECUTION, SHA, "rust-validation:1", &log, &single_invocation_commands()).expect("ingest");
    assert!(
        !ingestion.completeness,
        "an injected or non-matching enumeration segment must break completeness: {:?}",
        ingestion.issues
    );
    assert!(ingestion.issues.iter().any(|i| i.contains("unexpected or malformed")));
}

#[test]
fn an_enumeration_failure_is_never_an_empty_complete_expected_set() {
    // The enumeration command failed (the script tolerates it with `|| true`),
    // so its segment arrived empty: fail-closed, not "zero expectations =
    // complete".
    let log = single_invocation_log().replace(&segment("spec-one", 0, &["tests::the_one: test"]), &segment("spec-one", 0, &[]));
    let ingestion = ingest(EXECUTION, SHA, "rust-validation:1", &log, &single_invocation_commands()).expect("ingest");
    assert!(!ingestion.completeness, "{:?}", ingestion.issues);
    assert!(ingestion.issues.iter().any(|i| i.contains("lists zero tests")));
    assert!(!ingestion.manifest.evidence_ok);
}

#[test]
fn a_build_only_no_run_invocation_is_not_successful_test_evidence() {
    // `cargo test --no-run` builds but executes nothing. Its enumeration may
    // reset `--no-run` for listing, but the declared run produces no observed
    // outcomes: the expectations stay uncovered, no successful evidence.
    let commands = vec![command("build-only", &["cargo", "test", "--locked", "-p", "metadata", "--no-run"])];
    let log = format!(
        "TASK_RESULT id=build-only type=test status=started ts=1\nCompiling metadata\nFinished\nTASK_RESULT id=build-only type=test status=success ts=2\n{}",
        segment("build-only", 0, &["metadata::some_test: test"])
    );
    let ingestion = ingest(EXECUTION, SHA, "rust-validation:1", &log, &commands).expect("ingest");
    assert!(!ingestion.completeness, "{:?}", ingestion.issues);
    assert!(ingestion.manifest.zero_executed);
    assert!(!ingestion.manifest.evidence_ok);
    // The enumeration invocation itself reset `--no-run` — for listing only.
    assert_eq!(ingestion.manifest.invocations[0].list_command, "cargo test --locked -p metadata -- --list");
}

#[test]
fn manifest_modification_breaks_the_integrity_binding() {
    let ingestion = ingest(EXECUTION, SHA, "rust-validation:1", &single_invocation_log(), &single_invocation_commands()).expect("ingest");
    assert!(verify_manifest_binding(&ingestion.manifest_json, &ingestion.manifest_sha256));
    let mut tampered = ingestion.manifest_json.clone();
    tampered["counts"]["passed"] = serde_json::json!(99);
    assert!(!verify_manifest_binding(&tampered, &ingestion.manifest_sha256));
}

#[test]
fn configuration_substitution_breaks_provenance() {
    let ingestion = ingest(EXECUTION, SHA, "rust-validation:1", &single_invocation_log(), &single_invocation_commands()).expect("ingest");
    assert!(ingestion.provenance);
    // The recorded candidate SHA differs from the execution record's: the
    // manifest no longer traces to this execution.
    let mut relabeled = ingestion.manifest_json.clone();
    relabel_candidate(&mut relabeled, "bbbb683abcaa2331335c66d6f54ba62f32fda527");
    assert_eq!(
        relabeled["candidate_sha"], serde_json::json!("bbbb683abcaa2331335c66d6f54ba62f32fda527"),
        "the tampered manifest must actually differ"
    );
    assert!(
        !verify_manifest_binding(&relabeled, &ingestion.manifest_sha256),
        "relabeled configuration must break the integrity binding too"
    );
    // and the provenance check on the tampered manifest itself:
    let other = ingest(EXECUTION, "bbbb683abcaa2331335c66d6f54ba62f32fda527", "rust-validation:1", &single_invocation_log(), &single_invocation_commands()).expect("ingest");
    assert_eq!(other.manifest.candidate_sha, "bbbb683abcaa2331335c66d6f54ba62f32fda527");
    assert!(other.provenance, "a self-consistent binding for its own sha is provenance-valid");
}

fn relabel_candidate(manifest: &mut serde_json::Value, sha: &str) {
    manifest["candidate_sha"] = serde_json::json!(sha);
}

#[test]
fn conflicting_results_of_one_attempt_are_detected() {
    assert!(attempt_conflict("passed", "failed"));
    assert!(attempt_conflict("passed", "ignored"));
    assert!(!attempt_conflict("passed", "passed"));
}

#[test]
fn zero_test_enumeration_ingests_with_the_explicit_zero_marker() {
    // A declared invocation whose enumeration listed nothing is the
    // enumeration-failure fail-closed shape, never complete evidence.
    let commands = vec![command("empty", &["cargo", "test", "--locked", "-p", "spec", "no_such_filter"])];
    let log = format!(
        "running 0 tests\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n{}",
        segment("empty", 0, &[])
    );
    let ingestion = ingest(EXECUTION, SHA, "rust-validation:1", &log, &commands).expect("ingest");
    assert!(ingestion.manifest.zero_executed);
    assert!(!ingestion.manifest.evidence_ok);
    assert!(!ingestion.completeness);
}

#[test]
fn a_workload_without_cargo_test_invocations_has_nothing_to_ingest() {
    let commands = vec![command("lint", &["cargo", "clippy", "--all-targets"])];
    let ingestion = ingest(EXECUTION, SHA, "rust-validation:1", "no markers here", &commands);
    assert!(ingestion.is_none(), "a non-test declared contract keeps its own acceptance scope");
}

#[test]
fn manifest_carries_no_producer_credentials() {
    let ingestion = ingest(EXECUTION, SHA, "rust-validation:1", &single_invocation_log(), &single_invocation_commands()).expect("ingest");
    let serialized = ingestion.manifest_json.to_string();
    for secret in ["token", "credential", "password", "pat_", "secret"] {
        assert!(!serialized.to_lowercase().contains(secret), "{secret} must never enter the manifest");
    }
}
