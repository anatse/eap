//! scenario-evidence-contract 1.2 (REQ-SEC-001): what a task proves, bound at adoption.
//!
//! Every case reads fixture FILES -- a `tasks.md`, a delta spec, an accepted spec and a `.platform/tasks.yaml` -- through
//! the real `parse_tasks` and `parse` (IMPLEMENTATION_PRINCIPLES §4b); no task line or spec text is typed here.

use std::path::Path;

use spec::{BindingSource, EvidenceBinding, bind_task_evidence, parse, parse_tasks};

fn fixture(name: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/evidence-binding").join(name)).unwrap()
}

fn bind(number: &str, with_task_graph: bool) -> EvidenceBinding {
    let tasks = parse_tasks(&fixture("tasks.md")).unwrap();
    let line = tasks.iter().find(|task| task.number.as_deref() == Some(number)).unwrap_or_else(|| panic!("line {number}"));
    let delta = parse("demo", &fixture("delta-spec.md")).unwrap();
    let accepted = parse("demo", &fixture("accepted-spec.md")).unwrap();
    let graph = fixture("tasks.yaml");
    bind_task_evidence(&line.fields, &[delta], &[accepted], with_task_graph.then_some(graph.as_bytes()))
}

#[test]
fn a_named_scenario_of_the_delta_is_bound_to_the_task_that_runs_its_check() {
    let binding = bind("1.1", true);
    assert!(binding.unresolved.is_empty(), "{binding:?}");
    let [bound] = binding.scenarios.as_slice() else { panic!("{binding:?}") };
    assert_eq!((bound.requirement_id.as_str(), bound.scenario_name.as_str()), ("REQ-D-001", "Есть проверка"));
    assert_eq!((bound.context.as_str(), bound.repository_task_id.as_str(), bound.source), ("ci/unit", "unit", BindingSource::Delta));
    assert_eq!(bound.scenario_key.len(), 64, "the platform's own scenario key");
    assert!(bound.canonical_scenario_id.starts_with("PROV-SCEN-REQ-D-001-"), "the stable canonical identity is carried too: {}", bound.canonical_scenario_id);
    assert!(bound.scenario_fingerprint.starts_with("cag-fp/1:"), "the versioned fingerprint comes from the single shared implementation: {}", bound.scenario_fingerprint);
    assert_eq!(binding.blocking_reason(), None);
}

#[test]
fn a_named_scenario_that_is_already_accepted_is_bound_and_not_blocked() {
    let binding = bind("1.2", true);
    assert_eq!(binding.blocking_reason(), None, "the delta does not repeat an accepted scenario: {binding:?}");
    let [bound] = binding.scenarios.as_slice() else { panic!("{binding:?}") };
    assert_eq!((bound.requirement_id.as_str(), bound.source), ("REQ-A-001", BindingSource::Accepted));
}

#[test]
fn a_named_scenario_found_nowhere_blocks_the_task_and_is_named() {
    let binding = bind("1.3", true);
    assert!(binding.scenarios.is_empty());
    let reason = binding.blocking_reason().expect("blocked");
    assert!(reason.contains("REQ-D-001") && reason.contains("«Нет такого»") && reason.contains("no such scenario"), "{reason}");
    let reason = bind("1.8", true).blocking_reason().expect("blocked");
    assert!(reason.contains("REQ-Z-001") && reason.contains("no such requirement"), "{reason}");
}

#[test]
fn a_requirement_the_delta_changes_hides_its_accepted_scenarios() {
    let binding = bind("1.4", true);
    assert!(binding.scenarios.is_empty(), "the accepted wording of REQ-D-001 is replaced by the delta: {binding:?}");
    assert!(binding.blocking_reason().is_some());
}

#[test]
fn a_task_that_names_no_scenario_proves_the_scenarios_of_its_requirements_that_declare_a_check() {
    let binding = bind("1.5", true);
    let names: Vec<_> = binding.scenarios.iter().map(|s| s.scenario_name.as_str()).collect();
    assert_eq!(names, ["Есть проверка"], "a scenario with no check is descriptive and is not bound: {binding:?}");
    assert_eq!(binding.blocking_reason(), None);
}

#[test]
fn an_unresolved_context_blocks_only_where_the_scenario_requires_acceptance() {
    let binding = bind("1.6", true);
    let reason = binding.blocking_reason().expect("two required scenarios cannot resolve");
    assert!(reason.contains("«Контекст без задачи»") && reason.contains("no task"), "{reason}");
    assert!(reason.contains("«Неоднозначный контекст»") && reason.contains("dup-one, dup-two"), "{reason}");
    let optional = binding.unresolved.iter().find(|entry| entry.scenario_name.as_deref() == Some("Необязательный без задачи")).expect("shown");
    assert!(!optional.blocking, "a scenario that does not opt into blocking acceptance only shows the gap");
    assert!(!reason.contains("Необязательный"));
}

#[test]
fn a_broken_scenario_field_blocks_the_task_instead_of_binding_the_wrong_thing() {
    let binding = bind("1.7", true);
    assert!(binding.scenarios.is_empty(), "the field was malformed, so the requirement's scenarios are not guessed: {binding:?}");
    assert!(binding.blocking_reason().is_some_and(|reason| reason.contains("«name»")), "{binding:?}");
}

#[test]
fn a_repository_without_a_task_graph_cannot_resolve_a_named_check() {
    let reason = bind("1.1", false).blocking_reason().expect("blocked");
    assert!(reason.contains(".platform/tasks.yaml"), "{reason}");
}

#[test]
fn a_task_with_no_requirement_binds_nothing_and_is_not_blocked() {
    let binding = bind("1.9", true);
    assert!(binding.is_empty(), "{binding:?}");
}
