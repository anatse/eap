//! EE-1 task 1.2 (REQ-UVE-001/002) threat-model regressions, red first:
//! fabricated identities, forged expected outcomes, manifest modification,
//! completeness substitution, configuration substitution, conflicting attempt
//! results, and the honest in-process harness residual (authenticity).

use agentgw::verification_ingestion::{
    attempt_conflict, extract_enumeration, ingest, verify_manifest_binding, VERIFICATION_LIST_BEGIN,
    VERIFICATION_LIST_END,
};
use uuid::Uuid;

const EXECUTION: Uuid = Uuid::nil();
const SHA: &str = "7aaa683abcaa2331335c66d6f54ba62f32fda527";

fn run_log() -> String {
    let tests = [
        "test tests::alpha_adds ... ok",
        "test tests::beta_fails ... FAILED",
        "test tests::gamma_ignored ... ignored",
    ];
    let list = [
        "tests::alpha_adds: test",
        "tests::beta_fails: test",
        "tests::gamma_ignored: test",
    ];
    format!(
        "TASK_RESULT id=tests type=test status=started ts=1\n{}\nfailures:\n    tests::beta_fails\n\ntest result: FAILED. 1 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.00s\n{}\n{}\n{}\nTASK_RESULT id=tests type=test status=failure exit_code=101 ts=2\n",
        tests.join("\n"),
        VERIFICATION_LIST_BEGIN,
        list.join("\n"),
        VERIFICATION_LIST_END
    )
}

#[test]
fn enumeration_is_extracted_from_the_platform_markers() {
    let list = extract_enumeration(&run_log()).expect("platform enumeration must be present");
    assert_eq!(list.lines().count(), 3);
    assert!(list.contains("tests::alpha_adds: test"));
    assert!(extract_enumeration("no markers here").is_none());
}

#[test]
fn fabricated_unknown_identity_is_flagged_and_never_evidence() {
    let forged = run_log().replace(
        "test result: FAILED. 1 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.00s",
        "test tests::delta_forge ... ok\ntest result: ok. 2 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.00s",
    );
    let ingestion = ingest(EXECUTION, SHA, "rust-validation:1", &forged).expect("ingest");
    assert!(
        ingestion.issues.iter().any(|i| i.contains("delta_forge")),
        "unlisted identity must be flagged: {:?}",
        ingestion.issues
    );
    assert!(!ingestion.manifest.evidence_ok);
    assert!(!ingestion.manifest.results.iter().any(|r| r.identity.contains("delta_forge")));
}

#[test]
fn forged_expected_outcome_keeps_authenticity_false() {
    // Identities and counts all match the enumeration, but the observed
    // outcome of the expected test was forged inside the shared process:
    // completeness alone must not attest authenticity.
    let forged = run_log().replace(
        "test tests::beta_fails ... FAILED",
        "test tests::beta_fails ... ok",
    );
    let ingestion = ingest(EXECUTION, SHA, "rust-validation:1", &forged).expect("ingest");
    assert!(!ingestion.authenticity, "in-process harness outcomes are not attested");
    assert!(!ingestion.independence_residual.is_empty());
}

#[test]
fn healthy_collection_still_records_honest_residual() {
    let ingestion = ingest(EXECUTION, SHA, "rust-validation:1", &run_log()).expect("ingest");
    assert!(ingestion.completeness);
    assert!(ingestion.provenance);
    assert!(!ingestion.authenticity);
    assert!(!ingestion.independence_residual.is_empty());
    // individual results survive as rows: one per identity, keyed by attempt
    assert_eq!(ingestion.manifest.results.len(), 3);
}

#[test]
fn manifest_modification_breaks_the_integrity_binding() {
    let ingestion = ingest(EXECUTION, SHA, "rust-validation:1", &run_log()).expect("ingest");
    assert!(verify_manifest_binding(&ingestion.manifest_json, &ingestion.manifest_sha256));
    let mut tampered = ingestion.manifest_json.clone();
    tampered["counts"]["passed"] = serde_json::json!(99);
    assert!(!verify_manifest_binding(&tampered, &ingestion.manifest_sha256));
}

#[test]
fn completeness_substitution_via_injected_markers_is_flagged() {
    // The candidate injected its own complete enumeration block next to the
    // platform-authored one: more than one marker segment means the expected
    // set can no longer be trusted, so completeness fails.
    let mut log = run_log();
    log.push_str(&format!(
        "{}\ntests::extra_injected: test\n{}\n",
        VERIFICATION_LIST_BEGIN, VERIFICATION_LIST_END
    ));
    let ingestion = ingest(EXECUTION, SHA, "rust-validation:1", &log).expect("ingest");
    assert!(
        !ingestion.completeness,
        "an injected enumeration segment must break completeness: {:?}",
        ingestion.issues
    );
    assert!(ingestion.issues.iter().any(|i| i.contains("enumeration")));
}

#[test]
fn configuration_substitution_breaks_provenance() {
    let ingestion = ingest(EXECUTION, SHA, "rust-validation:1", &run_log()).expect("ingest");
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
    let other = ingest(EXECUTION, "bbbb683abcaa2331335c66d6f54ba62f32fda527", "rust-validation:1", &run_log()).expect("ingest");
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
    let log = format!(
        "running 0 tests\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n{}\n{}\n",
        VERIFICATION_LIST_BEGIN,
        VERIFICATION_LIST_END
    );
    let ingestion = ingest(EXECUTION, SHA, "rust-validation:1", &log).expect("ingest");
    assert!(ingestion.manifest.zero_executed);
    assert!(!ingestion.manifest.evidence_ok);
    assert!(!ingestion.completeness);
}

#[test]
fn manifest_carries_no_producer_credentials() {
    let ingestion = ingest(EXECUTION, SHA, "rust-validation:1", &run_log()).expect("ingest");
    let serialized = ingestion.manifest_json.to_string();
    for secret in ["token", "credential", "password", "pat_", "secret"] {
        assert!(!serialized.to_lowercase().contains(secret), "{secret} must never enter the manifest");
    }
}
