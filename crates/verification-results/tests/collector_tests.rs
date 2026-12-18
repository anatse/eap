use verification_results::{build_manifest, parse_list_output, parse_run_output};

const RUN: &str = include_str!("fixtures/run.txt");
const LIST: &str = include_str!("fixtures/list.txt");
const RUN_EMPTY: &str = include_str!("fixtures/run-empty.txt");
const LIST_EMPTY: &str = include_str!("fixtures/list-empty.txt");

fn args(run: &str, list: &str) -> verification_results::Manifest {
    build_manifest(
        "11111111-1111-1111-1111-111111111111",
        "7aaa683abcaa2331335c66d6f54ba62f32fda527",
        "rustc 1.100.1",
        "x86_64-unknown-linux-gnu",
        &[],
        &[],
        "sample-lib",
        1,
        run,
        &verification_results::parse_list_output(list),
        Vec::new(),
    )
}

#[test]
fn parser_reads_real_run_sections() {
    let sections = parse_run_output(RUN);
    assert_eq!(sections.len(), 1);
    let s = &sections[0];
    assert_eq!(s.results.len(), 3);
    assert!(s
        .results
        .contains(&("tests::alpha_adds".into(), verification_results::Status::Passed)));
    assert!(s
        .results
        .contains(&("tests::beta_fails".into(), verification_results::Status::Failed)));
    assert!(s
        .results
        .contains(&("tests::gamma_ignored".into(), verification_results::Status::Ignored)));
    assert_eq!((s.passed, s.failed, s.ignored), (1, 1, 1));
    assert_eq!(s.summary.as_deref(), Some("FAILED"));
}

#[test]
fn parser_reads_real_list_enumeration() {
    let ids = parse_list_output(LIST);
    assert_eq!(
        ids,
        vec!["tests::alpha_adds", "tests::beta_fails", "tests::gamma_ignored"]
    );
}

#[test]
fn manifest_is_incomplete_when_a_test_failed() {
    let m = args(RUN, LIST);
    // collection is complete (every expected identity observed), but the
    // failed outcome blocks evidence: failure is reported, never hidden
    assert!(m.complete, "all expected identities must be collected");
    assert_eq!(m.counts.failed, 1, "failed test must be reported, not hidden");
    assert!(!m.evidence_ok, "failed test must not produce evidence");
    assert_eq!(m.counts.executed, 2);
    assert_eq!(m.counts.ignored, 1);
}

#[test]
fn zero_test_success_exit_zero_is_not_evidence() {
    // c06907bb: empty crate, `test result: ok. 0 passed`, exit 0.
    let m = args(RUN_EMPTY, LIST_EMPTY);
    assert_eq!(parse_list_output(LIST_EMPTY).len(), 0);
    assert!(m.zero_executed, "zero executed must be explicit");
    assert!(!m.evidence_ok, "exit-code-0 with zero tests is not evidence");
    assert!(m.issues.iter().any(|i| i.contains("zero tests")));
}

#[test]
fn fabricated_test_line_is_detected_by_expected_set() {
    // Candidate-controlled stdout forges an outcome for a test that the
    // platform-side enumeration never listed.
    let forged = RUN.replace(
        "test result: FAILED. 1 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.00s",
        "test tests::delta_forge ... ok\n\ntest result: ok. 2 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.00s",
    );
    let m = args(&forged, LIST);
    assert!(
        m.issues.iter().any(|i| i.contains("delta_forge")),
        "unlisted identity must be flagged: {:?}",
        m.issues
    );
    assert!(!m.evidence_ok, "forged outcome must not become evidence");
}

#[test]
fn summary_counts_disagreement_marks_manifest_incomplete() {
    // Summary says 2 passed but only one passed line exists: collector cannot
    // trust the pairing, the manifest is incomplete rather than evidence.
    let tampered = RUN.replace(
        "test result: FAILED. 1 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.00s",
        "test result: ok. 2 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.00s",
    );
    let m = args(&tampered, LIST);
    assert!(!m.complete);
    assert!(m.issues.iter().any(|i| i.contains("count")));
    assert!(!m.evidence_ok);
}
