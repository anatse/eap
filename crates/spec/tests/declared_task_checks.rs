//! agent-coding-iteration ACI28 path B: the declared checks of a coding task are the required,
//! verified scenarios of the requirements the task names, bound to the repository's own tasks.

use std::collections::BTreeSet;

use spec::{declared_task_checks, DeclaredCheckError, TaskBindingStatus};

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

const SPEC: &str = "# demo Specification

## Purpose
Demo.

## Requirements

### Requirement: Answer is exact
<!-- id: REQ-DEMO-001 -->
The answer MUST be 42.

#### Scenario: Answer checked
<!-- acceptance: required -->
<!-- verify: context=ci/demo/answer -->
- **WHEN** the answer is asked
- **THEN** it is 42

#### Scenario: Described only
- **WHEN** someone reads it
- **THEN** nothing runs

### Requirement: Other behaviour
<!-- id: REQ-DEMO-002 -->
Other MUST hold.

#### Scenario: Other checked
<!-- acceptance: required -->
<!-- verify: context=ci/demo/other -->
- **WHEN** other
- **THEN** holds

### Requirement: Loose behaviour
<!-- id: REQ-DEMO-003 -->
Loose MUST hold.

#### Scenario: Loose described
- **WHEN** loose
- **THEN** holds
";

const GRAPH: &[u8] = b"tasks:
  - id: build
    type: build
    command: [\"cargo\", \"build\", \"-p\", \"demo\"]
  - id: answer
    type: test
    depends_on: [build]
    contexts: [ci/demo/answer]
    command: [\"cargo\", \"test\", \"-p\", \"demo\", \"answer_is_exact\"]
";

fn ids(values: &[&str]) -> BTreeSet<String> {
    values.iter().map(|value| value.to_string()).collect()
}

#[test]
fn only_the_named_requirements_required_scenarios_become_checks_with_their_task_closure() {
    let capability = spec::parse("demo", SPEC).unwrap();

    let checks = declared_task_checks(&capability, Some(GRAPH), SHA, &ids(&["REQ-DEMO-001"])).unwrap();

    assert_eq!(checks.len(), 1, "the descriptive scenario is not a check: {checks:?}");
    assert_eq!(checks[0].binding.context.as_deref(), Some("ci/demo/answer"));
    let commands: Vec<&[String]> = checks[0].tasks.iter().map(|task| task.command.as_slice()).collect();
    assert_eq!(commands, [&["cargo", "build", "-p", "demo"][..], &["cargo", "test", "-p", "demo", "answer_is_exact"][..]]);
}

#[test]
fn a_task_whose_requirements_declare_nothing_has_no_checks_even_without_a_task_graph() {
    let capability = spec::parse("demo", SPEC).unwrap();
    assert_eq!(declared_task_checks(&capability, None, SHA, &ids(&["REQ-DEMO-003"])).unwrap(), Vec::new());
    assert_eq!(declared_task_checks(&capability, Some(GRAPH), SHA, &ids(&["REQ-OTHER-001"])).unwrap(), Vec::new());
}

/// A declared check the base commit cannot run is not silently dropped: path A must not stand in
/// for a check the author of the spec declared (ACI28, `evidence_invalid`).
#[test]
fn a_declared_check_that_cannot_be_resolved_is_an_error_not_an_empty_list() {
    let capability = spec::parse("demo", SPEC).unwrap();

    let missing_task = declared_task_checks(&capability, Some(GRAPH), SHA, &ids(&["REQ-DEMO-001", "REQ-DEMO-002"])).unwrap_err();
    assert!(
        matches!(&missing_task, DeclaredCheckError::Unresolved { requirement_id, status: TaskBindingStatus::MissingTask, .. } if requirement_id == "REQ-DEMO-002"),
        "{missing_task:?}"
    );
    let no_graph = declared_task_checks(&capability, None, SHA, &ids(&["REQ-DEMO-001"])).unwrap_err();
    assert!(matches!(no_graph, DeclaredCheckError::MissingTaskGraph { .. }), "{no_graph:?}");
}
