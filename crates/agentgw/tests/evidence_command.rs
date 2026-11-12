//! scenario-evidence-contract 2.1 (REQ-ACI-039): the proof command of a path-A task, decided from the registry by the
//! paths of the edit scope. The registry is a real `.platform/tasks.yaml` fixture file read from disk (§4b).

use agentgw::evidence_command::{EvidenceResolution, evidence_command_record, resolve_evidence_commands};

fn registry() -> Vec<u8> {
    std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/evidence-command/tasks.yaml")).unwrap()
}

fn paths(list: &[&str]) -> Vec<String> {
    list.iter().map(|path| (*path).to_owned()).collect()
}

#[test]
fn a_rust_path_gets_the_controller_command_with_its_filter_and_list() {
    let EvidenceResolution::Resolved(commands) = resolve_evidence_commands(Some(&registry()), &paths(&["apps/agent-controller/src/worker.rs"])) else { panic!("not resolved") };
    let [command] = commands.as_slice() else { panic!("{commands:?}") };
    assert_eq!(command.task_id, "controller");
    assert_eq!(command.command, ["cargo", "test", "-p", "agent-controller"]);
    assert_eq!(command.list.last().map(String::as_str), Some("--list"));
    assert!(command.filter.as_ref().is_some_and(|filter| filter.argv.iter().any(|argument| argument == "{test}")));
    assert_eq!(command.covers, ["apps/agent-controller/src/worker.rs"]);
}

#[test]
fn a_web_path_gets_the_web_command_and_not_the_controller_one() {
    let EvidenceResolution::Resolved(commands) = resolve_evidence_commands(Some(&registry()), &paths(&["web/src/components/models/admissionProgress.test.ts"])) else { panic!("not resolved") };
    assert_eq!(commands.iter().map(|command| command.task_id.as_str()).collect::<Vec<_>>(), ["web"]);
    assert_eq!(commands[0].paths, ["web/**"]);
}

#[test]
fn a_mixed_scope_gets_every_command_once_in_registry_order() {
    let EvidenceResolution::Resolved(commands) = resolve_evidence_commands(Some(&registry()), &paths(&["web/src/a.ts", "crates/spec/src/lib.rs", "web/src/b.ts"])) else { panic!("not resolved") };
    assert_eq!(commands.iter().map(|command| command.task_id.as_str()).collect::<Vec<_>>(), ["web", "controller"], "first appearance in the scope");
    assert_eq!(commands[0].covers, ["web/src/a.ts", "web/src/b.ts"]);
}

#[test]
fn a_path_no_test_task_covers_is_named_and_a_task_without_paths_covers_nothing() {
    let EvidenceResolution::Uncovered { commands, paths: uncovered } = resolve_evidence_commands(Some(&registry()), &paths(&["docs/guide.md", "web/src/a.ts", "scripts/x.sh"])) else { panic!("not uncovered") };
    assert_eq!(uncovered, ["docs/guide.md", "scripts/x.sh"], "`lint` is not a test and `no-paths` declares no paths");
    assert_eq!(commands.len(), 1);
}

#[test]
fn no_scope_no_registry_and_a_broken_registry_are_told_apart() {
    assert_eq!(resolve_evidence_commands(Some(&registry()), &[]), EvidenceResolution::NoScope);
    assert_eq!(resolve_evidence_commands(None, &paths(&["web/a.ts"])), EvidenceResolution::NoRegistry);
    assert!(matches!(resolve_evidence_commands(Some(b"tasks: [ {id: x, no_such_field: 1} ]"), &paths(&["web/a.ts"])), EvidenceResolution::InvalidRegistry(_)));
}

#[test]
fn the_record_names_the_state_the_base_commit_and_the_uncovered_paths() {
    let resolution = resolve_evidence_commands(Some(&registry()), &paths(&["web/src/a.ts", "docs/x.md"]));
    let record = evidence_command_record(&resolution, &"a".repeat(40));
    assert_eq!((record["state"].as_str(), record["source_sha"].as_str()), (Some("uncovered"), Some("a".repeat(40).as_str())));
    assert_eq!(record["uncovered_paths"], serde_json::json!(["docs/x.md"]));
    assert_eq!(record["commands"][0]["task_id"], "web");
}

#[test]
fn a_registry_where_no_test_task_declares_paths_is_not_uncovered() {
    let registry = b"tasks:\n  - id: all\n    type: test\n    command: [\"cargo\", \"test\"]\n";
    let resolution = resolve_evidence_commands(Some(registry), &paths(&["web/src/a.ts"]));
    assert_eq!(resolution, EvidenceResolution::NoPaths, "a repository that declared no paths has not taken the contract");
    assert_eq!(evidence_command_record(&resolution, &"a".repeat(40))["state"], "no_paths");
}
