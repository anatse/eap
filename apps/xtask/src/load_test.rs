//! P3-1 (`tasks/phase-3-scale-out.md`) — CLI entry point for the Ref-CAS
//! load test under stateless multi-node concurrency.
//!
//! **The actual harness lives inside `apps/server`'s own test module**
//! (`load_test_ref_cas_under_multi_node_concurrency`, `#[ignore]`d so it
//! never runs as part of a normal `cargo test`) — it needs `apps/server`'s
//! full composition root (`build_state`/`build_app`/`AppState`, real
//! Postgres, the real P1-10 shared-fs mount, PFIX-7's already-proven
//! `spawn_test_node` pattern), none of which is worth extracting into a
//! library surface just for one CLI wrapper (`apps/server` has no `[lib]`
//! target today, and adding one is out of scope for what this subcommand
//! actually needs). This subcommand's whole job is shelling out to that
//! test with the right parameters as env vars, and reporting the result —
//! the reusable "harness" P3-9 (write-ceiling measurement) is meant to
//! build on is this test-plus-parameters shape, not a new binary.
//!
//! Run via `cargo run -p xtask -- load-test [--nodes N] [--repos M]
//! [--concurrency K] [--duration SECS]`. Needs the real dev stack
//! (Postgres, Redpanda) and the shared-fs mount
//! (`./scripts/setup-shared-fs-mount.sh`) up first — same requirement
//! every other multi-node test in `apps/server` already has.

use std::process::{Command, ExitCode, Stdio};

const TEST_NAME: &str = "load_test_ref_cas_under_multi_node_concurrency";

pub fn run(args: &[String]) -> ExitCode {
    let mut nodes = "3".to_string();
    let mut repos = "3".to_string();
    let mut concurrency = "4".to_string();
    let mut duration = "15".to_string();

    let mut i = 0;
    while i < args.len() {
        let value = args.get(i + 1).cloned();
        match (args[i].as_str(), value) {
            ("--nodes", Some(v)) => nodes = v,
            ("--repos", Some(v)) => repos = v,
            ("--concurrency", Some(v)) => concurrency = v,
            ("--duration", Some(v)) => duration = v,
            (other, _) => {
                eprintln!("xtask load-test: unrecognized argument {other:?}");
                eprintln!("usage: cargo run -p xtask -- load-test [--nodes N] [--repos M] [--concurrency K] [--duration SECS]");
                return ExitCode::FAILURE;
            }
        }
        i += 2;
    }

    println!("xtask load-test: nodes={nodes} repos={repos} concurrency={concurrency} duration={duration}s");
    println!(
        "xtask load-test: needs the real dev stack (Postgres, Redpanda) and the P1-10 shared-fs \
         mount (./scripts/setup-shared-fs-mount.sh) up first -- IMPLEMENTATION_PRINCIPLES.md §1."
    );

    // `--release`: the numbers this produces are only meaningful against
    // an optimized build -- a debug build's own overhead would dominate
    // the measurement, not the ref-CAS mechanism under test.
    let status = Command::new("cargo")
        .args(["test", "--release", "-p", "server", "--bin", "server", TEST_NAME, "--", "--ignored", "--nocapture"])
        .env("LOAD_TEST_NODES", &nodes)
        .env("LOAD_TEST_REPOS", &repos)
        .env("LOAD_TEST_CONCURRENCY", &concurrency)
        .env("LOAD_TEST_DURATION_SECS", &duration)
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .expect("failed to spawn cargo test");

    if status.success() {
        ExitCode::SUCCESS
    } else {
        eprintln!("xtask load-test: the load test failed -- see output above");
        ExitCode::FAILURE
    }
}
