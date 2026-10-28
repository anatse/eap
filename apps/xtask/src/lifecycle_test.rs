//! `lifecycle-test` (REQ-LCT-002): runs the scenarios kept beside a process definition against the platform's own rule.
//!
//! Stub (task 1.2 of `lifecycle-test`): the command is known but reads nothing and accepts every scenario, so the first test of the change
//! fails on a wrong verdict and not on a missing subcommand. Tasks 2.1 and 2.2 replace the body.

use std::process::ExitCode;

pub(crate) fn run(_args: &[String]) -> ExitCode {
    println!("xtask lifecycle-test: OK");
    ExitCode::SUCCESS
}
