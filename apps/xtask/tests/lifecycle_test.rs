#![allow(clippy::unwrap_used)] // Test fixture setup must fail immediately on an I/O or process error.
use std::path::Path;
use std::process::Command;

const TRANSITION: &str = "task_plan_to_coding";

/// The real shipped definition with one `requires` added, written beside a scenarios file in a temporary directory.
fn processes_dir(expect: &str) -> tempfile::TempDir {
    let real = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../openspec/processes/ai-product-lifecycle.yaml");
    let document = std::fs::read_to_string(real).unwrap();
    let with_requires = document.replacen(
        "id: task_plan_to_coding\n    from: task_plan\n    to: coding\n    kind: forward\n    condition: always",
        "id: task_plan_to_coding\n    from: task_plan\n    to: coding\n    kind: forward\n    condition: always\n    requires:\n      - kind: check_passed\n        context: ci/unit",
        1,
    );
    assert_ne!(with_requires, document, "the variant must actually change the real definition");
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("ai-product-lifecycle.yaml"), with_requires).unwrap();
    // The only fact is what the agent said about itself: it is a message and closes no check.
    let scenarios = format!(
        "scenarios:\n  - name: the agent says it succeeded\n    transition: {TRANSITION}\n    commits: [c1]\n    evidence:\n      - subject: {{ kind: agent_run, ref: run-1 }}\n        predicate_type: agent.reported\n        predicate: {{ outcome: success, status: completed }}\n        produced_by: {{ kind: external_system, id: agent }}\n    expect: {expect}\n"
    );
    std::fs::write(dir.path().join("ai-product-lifecycle.scenarios.yaml"), scenarios).unwrap();
    dir
}

/// Execute the shipped CLI on files, not a second copy of the rule: an agent message must not open a transition that waits for a check.
#[test]
fn an_agent_message_does_not_open_a_transition_that_requires_a_check() {
    let run = |expect: &str| {
        let dir = processes_dir(expect);
        Command::new(env!("CARGO_BIN_EXE_xtask")).arg("lifecycle-test").arg(dir.path()).output().unwrap()
    };
    let blocked = run("blocked");
    assert!(blocked.status.success(), "a scenario that expects `blocked` matches the rule: {}", String::from_utf8_lossy(&blocked.stderr));
    let allowed = run("allowed");
    assert!(!String::from_utf8_lossy(&allowed.stderr).contains("unknown subcommand"), "the command must exist");
    assert!(!allowed.status.success(), "a scenario that expects `allowed` on an agent message alone must fail");
    let stderr = String::from_utf8_lossy(&allowed.stderr);
    assert!(stderr.contains(TRANSITION), "the message names the transition: {stderr}");
}
