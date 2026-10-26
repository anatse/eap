//! The verdict of one run of a task's evidence test (`agent-coding-iteration` REQ-ACI-015, ACI28).
//! One reading for the worker, which runs the test in its sandbox, and for the platform, which reads
//! the log of a declared check it ran itself.

/// The output of a failed check names a compiler error, as opposed to a test that ran and failed.
/// A heuristic on the log (rustc, cargo and tsc markers); an unknown log is `test_failed`.
/// A dependency whose build script cannot run (cargo's `failed to run custom build command`) is a build that
/// never got to the tests, and counts here as well.
pub fn check_output_is_compile_error(output: &str) -> bool {
    output.contains("error[E") || output.contains("could not compile") || output.contains("error: aborting") || output.contains("error TS") || output.contains("failed to run custom build command") || output.contains("failed to select a version for") || output.contains("no matching package named")
}

/// Tests that ran according to libtest's summary lines, summed over every test binary.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TestTally {
    pub passed: u64,
    pub failed: u64,
}

impl TestTally {
    pub fn ran(self) -> u64 {
        self.passed + self.failed
    }
}

/// `None` when the output has no `test result:` line at all (the tests never ran, or the runner is
/// not libtest): such a run proves nothing either way.
pub fn libtest_tally(output: &str) -> Option<TestTally> {
    let mut tally = None::<TestTally>;
    for line in output.lines() {
        let Some((_, summary)) = line.split_once("test result:") else { continue };
        let counted = tally.get_or_insert_with(TestTally::default);
        for part in summary.split(';') {
            let words: Vec<&str> = part.split_whitespace().collect();
            let [.., count, label] = words.as_slice() else { continue };
            let Ok(count) = count.parse::<u64>() else { continue };
            match *label {
                "passed" => counted.passed += count,
                "failed" => counted.failed += count,
                _ => {}
            }
        }
    }
    tally
}

/// What one run of the evidence test showed (REQ-ACI-015). Red and green both need at least one test
/// that ran: `cargo test <filter>` matching nothing exits 0 and is neither.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EvidenceVerdict {
    Red(TestTally),
    Green(TestTally),
    NoTests,
    CompileError,
    Unproven,
}

impl EvidenceVerdict {
    pub fn name(self) -> &'static str {
        match self {
            Self::Red(_) => "red",
            Self::Green(_) => "green",
            Self::NoTests => "no_tests",
            Self::CompileError => "compile_error",
            Self::Unproven => "unproven",
        }
    }

    pub fn tests_run(self) -> u64 {
        match self {
            Self::Red(tally) | Self::Green(tally) => tally.ran(),
            _ => 0,
        }
    }
}

pub fn evidence_verdict(exit_code: i32, output: &str) -> EvidenceVerdict {
    match libtest_tally(output) {
        Some(tally) if tally.failed > 0 && exit_code != 0 => EvidenceVerdict::Red(tally),
        Some(tally) if tally.ran() > 0 && tally.failed == 0 && exit_code == 0 => EvidenceVerdict::Green(tally),
        Some(tally) if tally.ran() == 0 => EvidenceVerdict::NoTests,
        None if exit_code != 0 && check_output_is_compile_error(output) => EvidenceVerdict::CompileError,
        _ => EvidenceVerdict::Unproven,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tail of what `cargo test -p agent-controller <name>` printed in a worker sandbox that has no `make`: the build
    /// script of `rdkafka-sys` panics. It is the log of that run, kept as it was (`testdata/build_script_failure.txt`),
    /// not a retyped sample of what such a log looks like.
    const BUILD_SCRIPT_FAILURE: &str = include_str!("testdata/build_script_failure.txt");

    /// Cargo stops before building anything when the dependency graph cannot be resolved: it prints the marker only.
    const DEPENDENCY_VERSION_SELECTION_FAILURE: &str = "\
error: failed to select a version for the requirement `rdkafka = \"^9.9\"`
candidate versions found which didn't match: 0.36.2, 0.36.1, 0.36.0
location searched: crates.io index
required by package `agent-controller-core v0.1.0 (/home/agent/work/crates/agent-controller)`
";

    /// The other shape of the same failure: the named package is not in the index at all.
    const DEPENDENCY_NO_MATCHING_PACKAGE: &str = "\
error: no matching package named `rdkafka-nope` found
location searched: crates.io index
required by package `agent-controller-core v0.1.0 (/home/agent/work/crates/agent-controller)`
";

    /// Run e3273e4c of context-fabric task 3.10 was given `unproven` for this log and failed with `test_not_red`, which
    /// told the next attempt nothing; a build that could not run is a compile error (`CompileError`).
    #[test]
    fn a_dependency_build_script_that_cannot_run_is_a_compile_error() {
        assert!(check_output_is_compile_error(BUILD_SCRIPT_FAILURE), "{BUILD_SCRIPT_FAILURE}");
        assert_eq!(evidence_verdict(101, BUILD_SCRIPT_FAILURE), EvidenceVerdict::CompileError);
    }

    /// The new marker must not turn a test that ran and failed into a compile error: the libtest summary decides first.
    #[test]
    fn a_failing_test_that_prints_the_build_script_message_is_still_red() {
        let output = format!("running 1 test\ntest a ... FAILED\n---- a stdout ----\n{BUILD_SCRIPT_FAILURE}\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n");
        assert_eq!(evidence_verdict(101, &output), EvidenceVerdict::Red(TestTally { passed: 0, failed: 1 }));
    }

    /// Cargo that cannot resolve the dependency graph prints neither `could not compile` nor `error[E`: the build never
    /// starts, so the two resolution markers are a compile error as well.
    #[test]
    fn a_dependency_that_cannot_be_resolved_is_a_compile_error() {
        for log in [DEPENDENCY_VERSION_SELECTION_FAILURE, DEPENDENCY_NO_MATCHING_PACKAGE] {
            assert!(check_output_is_compile_error(log), "{log}");
            assert_eq!(evidence_verdict(101, log), EvidenceVerdict::CompileError, "{log}");
        }
    }

    /// A test that ran and failed keeps its verdict even when its own stdout carries a resolution marker.
    #[test]
    fn a_failing_test_that_prints_a_resolution_marker_is_still_red() {
        for marker in DEPENDENCY_VERSION_SELECTION_FAILURE.lines().chain(DEPENDENCY_NO_MATCHING_PACKAGE.lines()) {
            let output = format!("running 1 test\ntest a ... FAILED\n---- a stdout ----\n{marker}\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n");
            assert_eq!(evidence_verdict(101, &output), EvidenceVerdict::Red(TestTally { passed: 0, failed: 1 }), "{marker}");
        }
    }
}
