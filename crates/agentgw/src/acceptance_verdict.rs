//! The platform's own refusal of a completed acceptance run that proved
//! nothing (EE-1 task 1.3, REQ-UVE-009/010 — the c06907bb correction on the
//! actual acceptance path). The runner wrote a success Check Run for any
//! `exit 0`, so `cargo test <filter>` that matched nothing — or a declared
//! test that was renamed, filtered out, ignored or skipped — was published as
//! successful acceptance evidence. This module decides, from the
//! platform-collected Job log alone, whether a completed run may stand as
//! success at all; `run_validation_with_commands` turns a refusal into a
//! failed Check Run with the reason recorded.
//!
//! Scope (design.md Р7): test-based verification only. A scenario whose
//! declared command is not a cargo-test invocation keeps its own acceptance
//! contract; `None` here never blocks it.

use crate::{TaskMarkerStatus, parse_task_result_line, task_logs_slice};
use verification_results::{declared_test_filters, is_cargo_test_command};

/// Why a completed acceptance run must not stand as success, or `None` when
/// the run may (including the case where it legitimately failed a real test —
/// that refusal is the ordinary failure path, not this one).
pub fn acceptance_success_refusal(
    logs: &str,
    task_id: &str,
    declared_command: Option<&str>,
) -> Option<String> {
    // A non-test declared contract is out of REQ-UVE-009's scope entirely.
    let command = declared_command.unwrap_or_default();
    if !is_cargo_test_command(command) {
        return None;
    }
    let mut started = false;
    let mut terminal = None;
    for line in logs.lines() {
        if let Some(marker) = parse_task_result_line(line) {
            if marker.id != task_id {
                continue;
            }
            match marker.status {
                TaskMarkerStatus::Started => started = true,
                TaskMarkerStatus::Success | TaskMarkerStatus::Failure => terminal = Some(marker),
            }
        }
    }
    if !started {
        return Some(format!("the declared acceptance task {task_id:?} never started; no test evidence exists (fail-closed, REQ-UVE-009)"));
    }
    // Started with no terminal marker: cancelled or timed out mid-task. The
    // execution-level outcome covers some of these; the check must not be a
    // success either way.
    let Some(marker) = terminal else {
        return Some(format!("the declared acceptance task {task_id:?} never reached a terminal outcome (cancelled or timed out); a partial run is not evidence (fail-closed, REQ-UVE-009)"));
    };
    if marker.status == TaskMarkerStatus::Failure {
        // A test that ran and failed: the ordinary red path — the aggregate
        // check is a failure already, nothing extra to refuse.
        return None;
    }
    let slice = task_logs_slice(logs, task_id);
    use agent_controller_core::evidence::{
        EvidenceVerdict::*, check_output_is_compile_error, evidence_verdict,
    };
    // A "successful" task whose output is really a build failure: the script's
    // exit code lies only if the command itself swallowed it (e.g. `|| true`);
    // the compile markers are the honest signal then.
    if check_output_is_compile_error(&slice) {
        return Some(format!("the declared acceptance task {task_id:?} never reached its tests: the output is a compile/build error, not a passing run (fail-closed, REQ-UVE-009)"));
    }
    match evidence_verdict(0, &slice) {
        Green(_) => {}
        NoTests => {
            return Some(format!("the declared acceptance task {task_id:?} exited 0 with zero executed tests (c06907bb): no libtest test ran, so nothing is proven (fail-closed, REQ-UVE-009)"));
        }
        CompileError => unreachable!("handled by the compile-marker check above"),
        Unproven => {
            return Some(format!("the declared acceptance task {task_id:?} left no libtest summary; whether any expected test ran cannot be proven (fail-closed, REQ-UVE-009)"));
        }
        Red(_) => {
            return Some(format!("the declared acceptance task {task_id:?} exited 0 but its summary counts failed tests; a contradictory outcome is refused (fail-closed, REQ-UVE-010)"));
        }
    }
    // Identity, not a passed-counter: every test name the declared command
    // itself names must have actually run and passed. Renamed, filtered-out,
    // ignored and skipped expected tests all fail here.
    for filter in declared_test_filters(command) {
        let identity_ok = slice.lines().any(|line| {
            line.trim_start()
                .strip_prefix("test ")
                .and_then(|rest| rest.split_once(" ... "))
                .is_some_and(|(name, outcome)| {
                    name.trim().contains(filter.as_str()) && outcome.trim() == "ok"
                })
        });
        if !identity_ok {
            return Some(format!("the expected test identity {filter:?} has no `... ok` outcome in the run (renamed, filtered out, ignored or skipped); a passed-counter alone is not evidence (fail-closed, REQ-UVE-009)"));
        }
    }
    None
}
