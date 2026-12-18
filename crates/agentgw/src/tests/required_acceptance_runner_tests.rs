    use super::*;

    const SPEC: &str = include_str!(
        "../../../../openspec/specs/acceptance-scenario-execution/spec.md"
    );
    const TASKS: &[u8] = include_bytes!("../../../spec/tests/fixtures/acceptance-repo/.platform/tasks.yaml");

    #[test]
    fn runner_script_contains_only_the_required_scenario_task_from_repository_artifacts(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let untrusted_annotation = SPEC.replace(
            "command=cargo test --locked -p spec",
            "command=touch /tmp/verify-injected",
        );
        let capability = spec::parse("acceptance-scenario-execution", &untrusted_annotation)?;
        let bindings = spec::bind_scenario_tasks(
            &capability,
            TASKS,
            "0123456789abcdef0123456789abcdef01234567",
        )?;
        let binding = bindings
            .iter()
            .find(|binding| binding.requirement_id == "REQ-ASE-001" && binding.required)
            .ok_or("required fixture binding is missing")?;
        let execution = spec::select_scenario_tasks(
            &capability,
            TASKS,
            "0123456789abcdef0123456789abcdef01234567",
            &binding.requirement_id,
            &binding.scenario_key,
            binding
                .context
                .as_deref()
                .ok_or("required binding has no context")?,
        )?;
        let selected: Vec<_> = execution
            .tasks
            .into_iter()
            .map(|task| ValidationCommand {
                id: task.id,
                task_type: task.task_type,
                command: task.command,
                contexts: task.contexts,
                runner: task.runner,
                services: task.services,
                image: task.image,
            })
            .collect();

        let script = validation_commands_script(&selected);
        assert!(script.contains("TASK_RESULT id=%s type=%s status=started"));
        // EE-1 task 1.2: the platform-authored expected-test enumeration segment
        assert!(script.contains("VERIFICATION_LIST_BEGIN"));
        assert!(script.contains("VERIFICATION_LIST_END"));
        assert!(script.contains("'cargo' 'test' '--locked' '-p' 'spec'"));
        assert!(!script.contains("unrelated-check"));
        assert!(!script.contains("cargo clippy"));
        assert!(!script.contains("touch /tmp/verify-injected"));
        assert!(!script.contains("verify: context="));
        Ok(())
    }

    #[test]
    fn acceptance_spec_path_is_limited_to_capability_locations() {
        assert!(valid_acceptance_spec_path(
            "openspec/specs/acceptance-scenario-execution/spec.md",
            "acceptance-scenario-execution"
        ));
        assert!(valid_acceptance_spec_path(
            "openspec/changes/spec-driven-acceptance-execution/specs/acceptance-scenario-execution/spec.md",
            "acceptance-scenario-execution"
        ));
        assert!(!valid_acceptance_spec_path(
            "openspec/changes/../spec.md",
            "acceptance-scenario-execution"
        ));
        assert!(!valid_acceptance_spec_path(
            "openspec/specs/other-capability/spec.md",
            "acceptance-scenario-execution"
        ));
    }
