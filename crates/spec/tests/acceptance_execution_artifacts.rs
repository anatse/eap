use spec::{TaskBindingStatus, parse, select_scenario_tasks};

const SPEC: &str = include_str!(
    "../../../openspec/changes/spec-driven-acceptance-execution/specs/acceptance-scenario-execution/spec.md"
);
const TASKS: &[u8] = include_bytes!("../../../.platform/tasks.yaml");
const IMPLEMENTATION_SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SCENARIO_KEY: &str = "7fc15de25ff2f98625a7fc1cb3bc35d1db383512060c97d50187775e985e3074";

#[test]
fn required_identity_scenario_resolves_from_the_checked_out_artifacts() {
    let capability = parse("acceptance-scenario-execution", SPEC)
        .expect("the checked-out OpenSpec delta parses");
    let execution = select_scenario_tasks(
        &capability,
        TASKS,
        IMPLEMENTATION_SHA,
        "REQ-ASE-001",
        SCENARIO_KEY,
        "ci/ase/identity",
    )
    .expect("the required scenario resolves to its task");

    assert_eq!(execution.binding.status, TaskBindingStatus::Resolved);
    assert_eq!(execution.binding.task_id.as_deref(), Some("acceptance-link"));
    assert_eq!(execution.tasks.len(), 1);
    assert_eq!(execution.tasks[0].id, "acceptance-link");
}
