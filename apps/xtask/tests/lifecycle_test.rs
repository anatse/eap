#![allow(clippy::unwrap_used)] // Test fixture setup must fail immediately on an I/O or process error.
use std::path::Path;
use std::process::Command;

const TRANSITION: &str = "task_plan_to_coding";

/// The real shipped definition with one `requires` added, written beside the given scenarios text in a temporary directory.
fn dir_with(scenarios: &str) -> tempfile::TempDir {
    let real = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../openspec/processes/ai-product-lifecycle.yaml");
    let mut document = std::fs::read_to_string(real).unwrap();
    // The shipped definition declares `requires` on three more transitions (condition-to-requires) and has scenarios of its own. The
    // tests here are about one transition, so the labels that demand a `requires` go back to `always` in the copy.
    for (condition, requirement) in [("checks_passed", "check_passed"), ("dev_verified", "dev_verified"), ("review_resolved", "review_approved")] {
        let block = if condition == "checks_passed" {
            "condition: checks_passed\n    requires:\n      - kind: check_passed\n        context: architecture/conformance\n      - kind: check_passed\n        context: spec/traceability\n".to_owned()
        } else {
            format!("condition: {condition}\n    requires:\n      - kind: {requirement}\n")
        };
        assert!(document.contains(&block), "the shipped definition declares {requirement} on {condition}");
        document = document.replacen(&block, "condition: always\n", 1);
    }
    let with_requires = document.replacen(
        "id: task_plan_to_coding\n    from: task_plan\n    to: coding\n    kind: forward\n    condition: always",
        "id: task_plan_to_coding\n    from: task_plan\n    to: coding\n    kind: forward\n    condition: always\n    requires:\n      - kind: check_passed\n        context: ci/unit",
        1,
    );
    assert_ne!(with_requires, document, "the variant must actually change the real definition");
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("ai-product-lifecycle.yaml"), with_requires).unwrap();
    std::fs::write(dir.path().join("ai-product-lifecycle.scenarios.yaml"), scenarios).unwrap();
    dir
}

/// One scenario; the placeholders are the parts a refusal test changes. The only fact is what the agent said about itself.
fn scenario(transition: &str, predicate_type: &str, subject_extra: &str, expect: &str) -> String {
    format!(
        "scenarios:\n  - name: the agent says it succeeded\n    transition: {transition}\n    commits: [c1]\n    evidence:\n      - subject: {{ kind: agent_run, ref: run-1{subject_extra} }}\n        predicate_type: {predicate_type}\n        predicate: {{ outcome: success, status: completed }}\n        produced_by: {{ kind: external_system, id: agent }}\n    expect: {expect}\n"
    )
}

/// The two scenarios that cover `TRANSITION`: the check passed, and nothing happened. Added to the scenario a test is about, so that the
/// test reads its own verdict and not the coverage rule (REQ-LCT-003).
const COVER: &str = "  - name: the check passed\n    transition: task_plan_to_coding\n    commits: [c1]\n    evidence:\n      - subject: { kind: commit, ref: c1 }\n        predicate_type: check.completed\n        predicate: { context: ci/unit, conclusion: success }\n        produced_by: { kind: external_system, id: jenkins }\n    expect: allowed\n  - name: nothing happened\n    transition: task_plan_to_coding\n    commits: [c1]\n    evidence: []\n    expect: blocked\n";

fn run_on(dir: &Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_xtask")).arg("lifecycle-test").arg(dir).output().unwrap()
}

/// The scenario under test plus the covering pair.
fn lifecycle_test(scenarios: &str) -> std::process::Output {
    run_on(dir_with(&format!("{scenarios}{COVER}")).path())
}

/// The scenarios exactly as written.
fn lifecycle_test_raw(scenarios: &str) -> std::process::Output {
    run_on(dir_with(scenarios).path())
}

/// Execute the shipped CLI on files, not a second copy of the rule: an agent message must not open a transition that waits for a check.
#[test]
fn an_agent_message_does_not_open_a_transition_that_requires_a_check() {
    let run = |expect: &str| lifecycle_test(&scenario(TRANSITION, "agent.reported", "", expect));
    let blocked = run("blocked");
    assert!(blocked.status.success(), "a scenario that expects `blocked` matches the rule: {}", String::from_utf8_lossy(&blocked.stderr));
    let allowed = run("allowed");
    assert!(!String::from_utf8_lossy(&allowed.stderr).contains("unknown subcommand"), "the command must exist");
    assert!(!allowed.status.success(), "a scenario that expects `allowed` on an agent message alone must fail");
    let stderr = String::from_utf8_lossy(&allowed.stderr);
    assert!(stderr.contains(TRANSITION), "the message names the transition: {stderr}");
}

/// REQ-LCT-001: a scenario the platform cannot read as facts is refused, and the message names the place of the error.
#[test]
fn a_scenario_with_an_unknown_transition_predicate_kind_or_extra_field_is_refused_with_its_place() {
    let refuse = |scenarios: String, needle: &str| {
        let out = lifecycle_test(&scenarios);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "must be refused: {needle}");
        assert!(stderr.contains(needle), "the message names `{needle}`: {stderr}");
    };
    refuse(scenario("no_such_transition", "agent.reported", "", "blocked"), "no_such_transition");
    refuse(scenario(TRANSITION, "agent.said_so", "", "blocked"), "agent.said_so");
    // The extra field sits one level down, in `subject`: a `deny_unknown_fields` on the top level alone would let it through.
    refuse(scenario(TRANSITION, "agent.reported", ", verdict: closed", "blocked"), "verdict");
}

/// EGT-D6 through the command: on one commit and one check the later row decides, so the order of the facts is the order of time.
#[test]
fn a_late_red_check_cancels_an_early_green_one_and_a_late_green_one_closes_an_early_red_one() {
    let check = |conclusion: &str| {
        format!("      - subject: {{ kind: commit, ref: c1 }}\n        predicate_type: check.completed\n        predicate: {{ context: ci/unit, conclusion: {conclusion} }}\n        produced_by: {{ kind: external_system, id: jenkins }}\n")
    };
    let scenarios = |first: &str, second: &str, expect: &str| format!("scenarios:\n  - name: two runs of the check\n    transition: {TRANSITION}\n    commits: [c1]\n    evidence:\n{}{}    expect: {expect}\n", check(first), check(second));
    let ok = |out: std::process::Output| {
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    };
    ok(lifecycle_test(&scenarios("success", "failure", "blocked")));
    ok(lifecycle_test(&scenarios("failure", "success", "allowed")));
    // The opposite expectations are refused, so neither answer is a default.
    assert!(!lifecycle_test(&scenarios("success", "failure", "allowed")).status.success());
    assert!(!lifecycle_test(&scenarios("failure", "success", "blocked")).status.success());
}

/// REQ-LCT-003: a transition with `requires` needs a scenario that expects it allowed and one that expects it blocked.
#[test]
fn a_transition_with_requires_needs_an_allowed_and_a_blocked_scenario() {
    let allowed_only = "scenarios:\n  - name: the check passed\n    transition: task_plan_to_coding\n    commits: [c1]\n    evidence:\n      - subject: { kind: commit, ref: c1 }\n        predicate_type: check.completed\n        predicate: { context: ci/unit, conclusion: success }\n        produced_by: { kind: external_system, id: jenkins }\n    expect: allowed\n";
    let blocked_only = "scenarios:\n  - name: nothing happened\n    transition: task_plan_to_coding\n    commits: [c1]\n    evidence: []\n    expect: blocked\n";
    for (scenarios, missing) in [(allowed_only, "blocked"), (blocked_only, "allowed")] {
        let out = lifecycle_test_raw(scenarios);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "a missing `{missing}` scenario is an error, not a warning");
        assert!(stderr.contains(TRANSITION) && stderr.contains(missing), "the message names the transition and the missing kind: {stderr}");
    }
    let both = lifecycle_test_raw(&format!("scenarios:\n{}", COVER));
    assert!(both.status.success(), "{}", String::from_utf8_lossy(&both.stderr));

    // A definition with `requires` and no scenarios file at all is the same error.
    let dir = dir_with("scenarios: []\n");
    std::fs::remove_file(dir.path().join("ai-product-lifecycle.scenarios.yaml")).unwrap();
    let out = run_on(dir.path());
    assert!(!out.status.success(), "a definition with requires and no scenarios is an error");
    assert!(String::from_utf8_lossy(&out.stderr).contains(TRANSITION));
}

/// REQ-LCT-003: the command is in the routine `make lint` and in CI, not only available.
#[test]
fn the_command_runs_in_make_lint_and_in_ci() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let makefile = std::fs::read_to_string(root.join("Makefile")).unwrap();
    let lint = makefile.lines().find(|line| line.starts_with("lint:")).unwrap();
    assert!(lint.contains("lint-lifecycle"), "`make lint` depends on lint-lifecycle: {lint}");
    let recipe = makefile.split("lint-lifecycle:").nth(1).unwrap_or_default().lines().nth(1).unwrap_or_default();
    assert!(recipe.contains("xtask -- lifecycle-test"), "the lint-lifecycle recipe runs the command: {recipe}");
    let ci = std::fs::read_to_string(root.join(".github/workflows/ci.yml")).unwrap();
    assert!(ci.contains("xtask -- lifecycle-test"), "CI runs the command");
}
