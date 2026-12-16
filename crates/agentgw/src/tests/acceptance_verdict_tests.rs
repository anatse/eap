    use crate::acceptance_verdict::acceptance_success_refusal;

    /// A real zero-test libtest run: `cargo test <renamed filter>` exits 0,
    /// prints `running 0 tests` and `test result: ok` — the c06907bb shape
    /// (fixtures/run-empty.txt of crates/verification-results, a real run).
    const ZERO_TESTS: &str =
        include_str!("../../../verification-results/tests/fixtures/run-empty.txt");

    fn wrapped(task_log: &str, status: &str) -> String {
        format!("TASK_RESULT id=spec-tests type=test status=started ts=1000\n{task_log}\nTASK_RESULT id=spec-tests type=test status={status} ts=1100\n")
    }

    /// The defect itself: exit 0, zero executed tests must not stand as
    /// success. Red on the pre-1.3 runner, which published `completed` →
    /// success Check Run for exactly this log (7 historical false positives
    /// on candidate c4b0dcec).
    #[test]
    fn exit_zero_with_zero_executed_tests_is_refused() {
        let refusal = acceptance_success_refusal(
            &wrapped(ZERO_TESTS, "success"),
            "spec-tests",
            Some("cargo test --locked -p spec a_missing_test"),
        );
        assert!(
            refusal.as_deref().is_some_and(|reason| reason.contains("zero executed tests")),
            "{refusal:?}"
        );
    }

    #[test]
    fn no_started_marker_at_all_is_refused() {
        let refusal = acceptance_success_refusal(
            "TASK_RESULT id=other type=build status=success ts=1\n",
            "spec-tests",
            Some("cargo test --locked -p spec"),
        );
        assert!(refusal.as_deref().is_some_and(|reason| reason.contains("never started")), "{refusal:?}");
    }

    /// Cancelled/timed out mid-task: started but no terminal marker.
    #[test]
    fn a_task_that_never_finished_is_refused() {
        let refusal = acceptance_success_refusal(
            "TASK_RESULT id=spec-tests type=test status=started ts=1000\npartial output\n",
            "spec-tests",
            Some("cargo test --locked -p spec"),
        );
        assert!(refusal.as_deref().is_some_and(|reason| reason.contains("terminal outcome")), "{refusal:?}");
    }

    #[test]
    fn a_compile_error_before_the_tests_is_refused() {
        let log = wrapped(
            "error[E0425]: cannot find function `ghost`\nerror: could not compile `spec`",
            "success",
        );
        let refusal =
            acceptance_success_refusal(&log, "spec-tests", Some("cargo test --locked -p spec"));
        assert!(refusal.as_deref().is_some_and(|reason| reason.contains("compile/build error")), "{refusal:?}");
    }

    /// A suite that ran and passed, but the one test the scenario declares
    /// was renamed: no `test <expected> ... ok` line exists.
    #[test]
    fn a_missing_expected_test_identity_is_refused_despite_a_green_suite() {
        let log = wrapped(
            "running 2 tests\ntest other::test_a ... ok\ntest other::test_b ... ok\ntest result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n",
            "success",
        );
        let refusal = acceptance_success_refusal(
            &log,
            "spec-tests",
            Some("cargo test --locked -p spec expected_test_identity"),
        );
        assert!(
            refusal.as_deref().is_some_and(|reason| reason.contains("expected test identity")),
            "{refusal:?}"
        );
    }

    /// The expected test was filtered out: it has no outcome line at all,
    /// while the rest of the suite passed.
    #[test]
    fn a_filtered_out_expected_test_is_refused() {
        let log = wrapped(
            "running 2 tests\ntest other::test_a ... ok\ntest other::test_b ... ok\ntest result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 3 filtered out; finished in 0.01s\n",
            "success",
        );
        let refusal = acceptance_success_refusal(
            &log,
            "spec-tests",
            Some("cargo test --locked -p spec expected_test_identity"),
        );
        assert!(refusal.is_some(), "{refusal:?}");
    }

    /// The expected test exists but is ignored/skipped: `... ignored` is not
    /// an `... ok` outcome.
    #[test]
    fn an_ignored_expected_test_is_refused() {
        let log = wrapped(
            "running 2 tests\ntest expected_test_identity ... ignored\ntest other::test_b ... ok\ntest result: ok. 1 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.01s\n",
            "success",
        );
        let refusal = acceptance_success_refusal(
            &log,
            "spec-tests",
            Some("cargo test --locked -p spec expected_test_identity"),
        );
        assert!(refusal.is_some(), "{refusal:?}");
    }

    #[test]
    fn a_failing_test_is_the_ordinary_failure_path_not_a_refusal() {
        let log = wrapped(
            "running 1 test\ntest expected_test_identity ... FAILED\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n",
            "failure",
        );
        assert_eq!(
            acceptance_success_refusal(
                &log,
                "spec-tests",
                Some("cargo test --locked -p spec expected_test_identity")
            ),
            None
        );
    }

    /// The honest green: the declared identity ran and passed.
    #[test]
    fn the_expected_identity_running_and_passing_is_no_refusal() {
        let log = wrapped(
            "running 2 tests\ntest spec::expected_test_identity ... ok\ntest spec::other ... ok\ntest result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n",
            "success",
        );
        assert_eq!(
            acceptance_success_refusal(
                &log,
                "spec-tests",
                Some("cargo test --locked -p spec expected_test_identity")
            ),
            None
        );
    }

    /// No named filter: the package-wide run's own green tally is the
    /// expectation (the acceptance-scenario-execution fixture command).
    #[test]
    fn a_package_wide_green_run_without_a_named_filter_is_no_refusal() {
        let log = wrapped(
            "running 5 tests\ntest a ... ok\ntest b ... ok\ntest c ... ok\ntest d ... ok\ntest e ... ok\ntest result: ok. 5 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n",
            "success",
        );
        assert_eq!(
            acceptance_success_refusal(&log, "spec-tests", Some("cargo test --locked -p spec")),
            None
        );
    }

    /// Specialized verification (design.md Р7): a scenario bound to a build
    /// or other non-test task keeps its own contract; no unit-test tally is
    /// demanded of it.
    #[test]
    fn a_non_test_declared_contract_is_out_of_scope() {
        let refusal = acceptance_success_refusal(
            &wrapped("build artifacts written", "success"),
            "build-task",
            Some("cargo build --locked -p spec"),
        );
        assert_eq!(refusal, None);
        let refusal = acceptance_success_refusal(
            &wrapped("custom verifier output", "success"),
            "verifier",
            None,
        );
        assert_eq!(refusal, None);
    }
