use std::error::Error;
use std::fs;
use std::path::Path;
use std::process::Command;

use spec::{
    ScenarioTaskBinding, TaskBindingStatus, bind_scenario_tasks, parse, select_scenario_tasks,
};
use tempfile::TempDir;

const SPEC: &str = include_str!(
    "../../../openspec/changes/spec-driven-acceptance-execution/specs/acceptance-scenario-execution/spec.md"
);
const ARCHIVED_SPEC: &str = include_str!(
    "fixtures/acceptance-repo/openspec/archived/acceptance-scenario-execution.spec.md"
);
const TASKS: &[u8] = include_bytes!("fixtures/acceptance-repo/.platform/tasks.yaml");
const TASKS_MISSING: &[u8] =
    include_bytes!("fixtures/acceptance-repo/.platform/tasks-missing.yaml");
const TASKS_AMBIGUOUS: &[u8] =
    include_bytes!("fixtures/acceptance-repo/.platform/tasks-ambiguous.yaml");
const SPEC_PATH: &str = "openspec/changes/spec-driven-acceptance-execution/spec.md";
const TASKS_PATH: &str = ".platform/tasks.yaml";

fn git_output(repository: &Path, args: &[&str]) -> Result<Vec<u8>, Box<dyn Error>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repository)
        .args(args)
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(output.stdout)
}

fn committed_fixture(spec: &str, tasks: &[u8]) -> Result<(TempDir, String), Box<dyn Error>> {
    let repository = tempfile::tempdir()?;
    let spec_path = repository.path().join(SPEC_PATH);
    let tasks_path = repository.path().join(TASKS_PATH);
    fs::create_dir_all(spec_path.parent().ok_or("spec path has no parent")?)?;
    fs::create_dir_all(tasks_path.parent().ok_or("task path has no parent")?)?;
    fs::write(spec_path, spec)?;
    fs::write(tasks_path, tasks)?;
    git_output(repository.path(), &["init", "--quiet"])?;
    git_output(
        repository.path(),
        &["config", "user.name", "Acceptance fixture"],
    )?;
    git_output(
        repository.path(),
        &["config", "user.email", "acceptance-fixture@example.invalid"],
    )?;
    git_output(repository.path(), &["add", SPEC_PATH, TASKS_PATH])?;
    git_output(
        repository.path(),
        &[
            "commit",
            "--quiet",
            "-m",
            "fixture: add acceptance spec and task graph",
        ],
    )?;
    let sha = String::from_utf8(git_output(repository.path(), &["rev-parse", "HEAD"])?)?
        .trim()
        .to_owned();
    Ok((repository, sha))
}

fn committed_blob(repository: &Path, sha: &str, path: &str) -> Result<Vec<u8>, Box<dyn Error>> {
    git_output(repository, &["show", &format!("{sha}:{path}")])
}

fn committed_spec(repository: &Path, sha: &str, path: &str) -> Result<String, Box<dyn Error>> {
    Ok(String::from_utf8(committed_blob(repository, sha, path)?)?)
}

fn find_binding<'a>(
    bindings: &'a [ScenarioTaskBinding],
    name: &str,
) -> Result<&'a ScenarioTaskBinding, Box<dyn Error>> {
    bindings
        .iter()
        .find(|binding| binding.scenario_name == name)
        .ok_or_else(|| format!("scenario {name:?} has no binding row").into())
}

#[test]
fn required_scenario_binds_to_the_unique_task_from_the_exact_git_commit()
-> Result<(), Box<dyn Error>> {
    let (repository, sha) = committed_fixture(SPEC, TASKS)?;
    let spec = committed_spec(repository.path(), &sha, SPEC_PATH)?;
    let tasks = committed_blob(repository.path(), &sha, TASKS_PATH)?;
    let capability = parse("acceptance-scenario-execution", &spec)?;
    let bindings = bind_scenario_tasks(&capability, &tasks, &sha)?;

    let binding = find_binding(&bindings, "Сценарий изменён после проверки")?;
    assert_eq!(binding.requirement_id, "REQ-ASE-001");
    assert_eq!(binding.context.as_deref(), Some("ci/ase/identity"));
    assert_eq!(binding.task_id.as_deref(), Some("acceptance-link"));
    assert_eq!(binding.status, TaskBindingStatus::Resolved);
    assert_eq!(binding.implementation_sha, sha);
    assert_eq!(
        binding.command.as_deref(),
        Some("cargo test --locked -p spec")
    );
    assert!(binding.required);

    let descriptive = find_binding(&bindings, "Объявленная задача отсутствует")?;
    assert!(!descriptive.required);
    assert_eq!(descriptive.status, TaskBindingStatus::NotRequired);
    Ok(())
}

#[test]
fn missing_and_ambiguous_contexts_are_reported_without_selecting_a_task()
-> Result<(), Box<dyn Error>> {
    for (tasks, expected) in [
        (TASKS_MISSING, TaskBindingStatus::MissingTask),
        (TASKS_AMBIGUOUS, TaskBindingStatus::Ambiguous),
    ] {
        let (repository, sha) = committed_fixture(SPEC, tasks)?;
        let spec = committed_spec(repository.path(), &sha, SPEC_PATH)?;
        let task_graph = committed_blob(repository.path(), &sha, TASKS_PATH)?;
        let capability = parse("acceptance-scenario-execution", &spec)?;
        let bindings = bind_scenario_tasks(&capability, &task_graph, &sha)?;
        let binding = find_binding(&bindings, "Сценарий изменён после проверки")?;
        assert_eq!(binding.status, expected);
        assert!(binding.task_id.is_none());
        assert!(binding.required);
        assert!(matches!(
            select_scenario_tasks(
                &capability,
                &task_graph,
                &sha,
                &binding.requirement_id,
                &binding.scenario_key,
                binding.context.as_deref().ok_or("missing context")?,
            ),
            Err(spec::TaskBindingError::UnresolvedVerification(status)) if status == expected
        ));
        if expected == TaskBindingStatus::Ambiguous {
            assert_eq!(binding.candidate_task_ids.len(), 2);
        }
    }
    Ok(())
}

#[test]
fn required_scenario_execution_selects_only_the_bound_task_from_the_exact_commit()
-> Result<(), Box<dyn Error>> {
    let (repository, sha) = committed_fixture(SPEC, TASKS)?;
    let spec_text = committed_spec(repository.path(), &sha, SPEC_PATH)?;
    let task_graph = committed_blob(repository.path(), &sha, TASKS_PATH)?;
    let capability = parse("acceptance-scenario-execution", &spec_text)?;
    let bindings = bind_scenario_tasks(&capability, &task_graph, &sha)?;
    let binding = find_binding(&bindings, "Сценарий изменён после проверки")?;

    let execution = select_scenario_tasks(
        &capability,
        &task_graph,
        &sha,
        &binding.requirement_id,
        &binding.scenario_key,
        binding
            .context
            .as_deref()
            .ok_or("required scenario has no context")?,
    )?;

    assert_eq!(execution.binding.implementation_sha, sha);
    assert_eq!(execution.binding.task_id.as_deref(), Some("acceptance-link"));
    assert_eq!(
        execution
            .tasks
            .iter()
            .map(|task| task.id.as_str())
            .collect::<Vec<_>>(),
        vec!["acceptance-link"]
    );
    assert_eq!(
        execution
            .tasks
            .iter()
            .map(|task| task.command.clone())
            .collect::<Vec<_>>(),
        vec![vec![
            "cargo".to_string(),
            "test".to_string(),
            "--locked".to_string(),
            "-p".to_string(),
            "spec".to_string(),
        ]]
    );
    Ok(())
}

#[test]
fn reimport_and_archive_keep_scenario_identity_but_spec_edits_and_commits_do_not_reuse_results()
-> Result<(), Box<dyn Error>> {
    let (repository, original_sha) = committed_fixture(SPEC, TASKS)?;
    let original_spec = committed_spec(repository.path(), &original_sha, SPEC_PATH)?;
    let original_tasks = committed_blob(repository.path(), &original_sha, TASKS_PATH)?;
    let original_capability = parse("acceptance-scenario-execution", &original_spec)?;
    let first_import = bind_scenario_tasks(&original_capability, &original_tasks, &original_sha)?;
    let repeated_import =
        bind_scenario_tasks(&original_capability, &original_tasks, &original_sha)?;
    let first = find_binding(&first_import, "Сценарий изменён после проверки")?;
    let repeated = find_binding(&repeated_import, "Сценарий изменён после проверки")?;
    assert_eq!(first.scenario_key, repeated.scenario_key);

    let archived_path = "openspec/specs/acceptance-scenario-execution/spec.md";
    let archived_parent = repository
        .path()
        .join("openspec/specs/acceptance-scenario-execution");
    fs::create_dir_all(&archived_parent)?;
    git_output(repository.path(), &["mv", SPEC_PATH, archived_path])?;
    fs::write(archived_parent.join("spec.md"), ARCHIVED_SPEC)?;
    git_output(
        repository.path(),
        &[
            "commit",
            "--quiet",
            "-m",
            "fixture: archive the OpenSpec change",
        ],
    )?;
    let archived_sha = String::from_utf8(git_output(repository.path(), &["rev-parse", "HEAD"])?)?
        .trim()
        .to_owned();
    let archived_spec = committed_spec(repository.path(), &archived_sha, archived_path)?;
    let archived_tasks = committed_blob(repository.path(), &archived_sha, TASKS_PATH)?;
    let archived_capability = parse("acceptance-scenario-execution", &archived_spec)?;
    let archived_bindings =
        bind_scenario_tasks(&archived_capability, &archived_tasks, &archived_sha)?;
    let archived = find_binding(&archived_bindings, "Сценарий изменён после проверки")?;
    assert_eq!(first.scenario_key, archived.scenario_key);
    assert_ne!(first.implementation_sha, archived.implementation_sha);
    let archived_execution = select_scenario_tasks(
        &archived_capability,
        &archived_tasks,
        &archived_sha,
        &archived.requirement_id,
        &first.scenario_key,
        archived
            .context
            .as_deref()
            .ok_or("archived scenario has no context")?,
    )?;
    assert_eq!(archived_execution.binding.implementation_sha, archived_sha);

    let changed_spec =
        archived_spec.replace("публикует новую версию", "публикует изменённую версию");
    fs::write(archived_parent.join("spec.md"), changed_spec)?;
    git_output(repository.path(), &["add", archived_path])?;
    git_output(
        repository.path(),
        &[
            "commit",
            "--quiet",
            "-m",
            "fixture: change the scenario contract",
        ],
    )?;
    let changed_sha = String::from_utf8(git_output(repository.path(), &["rev-parse", "HEAD"])?)?
        .trim()
        .to_owned();
    let changed_spec = committed_spec(repository.path(), &changed_sha, archived_path)?;
    let changed_tasks = committed_blob(repository.path(), &changed_sha, TASKS_PATH)?;
    let changed_capability = parse("acceptance-scenario-execution", &changed_spec)?;
    let changed_bindings = bind_scenario_tasks(&changed_capability, &changed_tasks, &changed_sha)?;
    let changed = find_binding(&changed_bindings, "Сценарий изменён после проверки")?;
    assert_ne!(first.scenario_key, changed.scenario_key);
    assert_ne!(archived.implementation_sha, changed.implementation_sha);
    assert!(matches!(
        select_scenario_tasks(
            &changed_capability,
            &changed_tasks,
            &changed_sha,
            &changed.requirement_id,
            &first.scenario_key,
            changed
                .context
                .as_deref()
                .ok_or("changed scenario has no context")?,
        ),
        Err(spec::TaskBindingError::VerificationNotFound)
    ));

    let changed_requirement = archived_spec.replace(
        "Платформа MUST сохранять связь обязательного сценария OpenSpec с его требованием,",
        "Платформа MUST сохранять новую связь обязательного сценария OpenSpec с его требованием,",
    );
    let changed_requirement_capability =
        parse("acceptance-scenario-execution", &changed_requirement)?;
    let changed_requirement_bindings = bind_scenario_tasks(
        &changed_requirement_capability,
        &archived_tasks,
        &archived_sha,
    )?;
    let changed_requirement_binding = find_binding(
        &changed_requirement_bindings,
        "Сценарий изменён после проверки",
    )?;
    assert_ne!(
        archived.scenario_key,
        changed_requirement_binding.scenario_key
    );
    Ok(())
}

#[test]
fn a_required_scenario_without_a_verify_declaration_is_visible_as_missing()
-> Result<(), Box<dyn Error>> {
    let missing_verification_spec = SPEC.replace(
        "<!-- verify: context=ci/ase/identity; command=cargo test --locked -p spec -->\n",
        "",
    );
    let (repository, sha) = committed_fixture(&missing_verification_spec, TASKS)?;
    let spec = committed_spec(repository.path(), &sha, SPEC_PATH)?;
    let tasks = committed_blob(repository.path(), &sha, TASKS_PATH)?;
    let capability = parse("acceptance-scenario-execution", &spec)?;
    let bindings = bind_scenario_tasks(&capability, &tasks, &sha)?;
    let binding = find_binding(&bindings, "Сценарий изменён после проверки")?;
    assert_eq!(binding.status, TaskBindingStatus::MissingVerification);
    assert!(binding.required);
    assert!(binding.task_id.is_none());
    Ok(())
}
