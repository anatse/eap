use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::{Capability, RequirementId};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryTask {
    pub id: String,
    pub task_type: String,
    pub depends_on: Vec<String>,
    pub command: Vec<String>,
    pub runner: Option<String>,
    pub contexts: Vec<String>,
    /// Operator-owned fixture names; tasks cannot declare service container configuration.
    pub services: Vec<String>,
    /// `repository-native-build-tasks` REQ-RBT-003/REQ-RBT-004: opaque
    /// executor-facing properties. This crate does not interpret them --
    /// no Cargo/npm knowledge belongs here (design.md's own constraint) --
    /// it only carries them from the repository's exact YAML through to
    /// whichever executor (2.1/2.2) a future caller hands this task to.
    pub toolchain: Option<String>,
    pub image: Option<String>,
    pub network: Option<String>,
    pub cache: Option<String>,
    pub artifacts: Vec<String>,
    /// scenario-evidence-contract REQ-SEC-002 (SEC-D2): the paths (globs) this test command covers.
    pub paths: Vec<String>,
    /// How to run this command for one test only; `None` when the task does not say.
    pub filter: Option<TestFilter>,
    /// An argv that prints the names of the command's tests; empty when the task does not say.
    pub list: Vec<String>,
}

/// REQ-SEC-002: an argv template that narrows a test command to one test. `{test}` stands for the test's name, as a
/// whole argument or inside one (`--grep={test}`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TestFilter {
    pub argv: Vec<String>,
    pub name: TestNameFormat,
}

/// The form of the name put in place of `{test}`: the command declares it (MRH D7 option a, moved into the registry).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TestNameFormat {
    /// A path-like identifier such as `tests::a_b`.
    Identifier,
    /// Free text such as a test title.
    Text,
}

/// The placeholder a `filter` argv must carry.
pub const TEST_PLACEHOLDER: &str = "{test}";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryTaskGraph {
    /// Tasks in dependency order, parsed from the repository's exact YAML bytes.
    pub tasks: Vec<RepositoryTask>,
}

impl RepositoryTaskGraph {
    pub fn select(&self, ids: &[&str]) -> Result<Vec<RepositoryTask>, String> {
        let mut included: BTreeSet<&str> = ids.iter().copied().collect();
        for id in ids {
            if !self.tasks.iter().any(|task| task.id == *id) {
                return Err(format!("unknown task {id:?}"));
            }
        }
        for task in self.tasks.iter().rev() {
            if included.contains(task.id.as_str()) {
                included.extend(task.depends_on.iter().map(String::as_str));
            }
        }
        Ok(self.tasks.iter().filter(|task| included.contains(task.id.as_str())).cloned().collect())
    }
}

#[cfg(test)]
mod selection_tests {
    use super::parse_repository_task_graph;

    #[test]
    fn explicit_tasks_include_only_their_dependency_closure() {
        let yaml = br"tasks:
  - {id: setup, type: build, command: [true]}
  - {id: expensive, type: test, command: [true]}
  - {id: lint, type: test, command: [true], depends_on: [setup]}
  - {id: trace, type: test, command: [true], depends_on: [setup]}";
        let graph = parse_repository_task_graph(yaml).expect("task manifest");
        let tasks = graph.select(&["lint", "trace"]).expect("selected tasks");
        assert_eq!(tasks.iter().map(|task| task.id.as_str()).collect::<Vec<_>>(), ["setup", "lint", "trace"]);
        assert!(graph.select(&["typo"]).is_err());
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScenarioTaskBinding {
    pub requirement_id: String,
    /// Content-derived identity: stable across reimports and OpenSpec archive,
    /// changed whenever the scenario's name or body changes.
    pub scenario_key: String,
    pub scenario_name: String,
    pub context: Option<String>,
    /// Human-facing annotation only; it is never used as an executable command.
    pub command: Option<String>,
    pub task_id: Option<String>,
    /// All matching tasks. More than one match is retained as an explicit
    /// ambiguous result so callers cannot silently choose one.
    pub candidate_task_ids: Vec<String>,
    pub status: TaskBindingStatus,
    /// The implementation commit whose task graph supplied `task_id`.
    pub implementation_sha: String,
    pub required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScenarioTaskExecution {
    pub binding: ScenarioTaskBinding,
    /// The bound task and its dependencies, in repository task graph order.
    pub tasks: Vec<RepositoryTask>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskBindingStatus {
    NotRequired,
    MissingVerification,
    MissingTask,
    Ambiguous,
    Resolved,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TaskBindingError {
    #[error("invalid repository task graph: {0}")]
    InvalidGraph(String),
    #[error("implementation SHA must be a full 40- or 64-character hexadecimal object id")]
    InvalidSha,
    #[error("scenario verification declaration was not found")]
    VerificationNotFound,
    #[error("scenario verification declaration is not required")]
    VerificationNotRequired,
    #[error("scenario verification declaration is ambiguous")]
    AmbiguousVerification,
    #[error("scenario verification has no resolved repository task: {0:?}")]
    UnresolvedVerification(TaskBindingStatus),
}

#[derive(Debug, Deserialize)]
struct TaskFile {
    tasks: Vec<TaskRecord>,
}

/// An unknown task field is refused (scenario-evidence-contract 1.1, user decision 2026-11-12): before, serde dropped
/// it silently, so a misspelt `filter` would have meant "no filter" without a word.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskRecord {
    id: String,
    #[serde(rename = "type")]
    task_type: String,
    #[serde(default)]
    depends_on: Vec<String>,
    command: Vec<String>,
    #[serde(default)]
    runner: Option<String>,
    #[serde(default)]
    contexts: Vec<String>,
    #[serde(default)]
    services: Vec<String>,
    #[serde(default)]
    toolchain: Option<String>,
    #[serde(default)]
    image: Option<String>,
    #[serde(default)]
    network: Option<String>,
    #[serde(default)]
    cache: Option<String>,
    #[serde(default)]
    artifacts: Vec<String>,
    #[serde(default)]
    paths: Vec<String>,
    #[serde(default)]
    filter: Option<TestFilter>,
    #[serde(default)]
    list: Vec<String>,
}

/// Parse the repository-owned task graph, checking its references and returning
/// tasks in dependency order. Callers pass bytes read from the exact commit.
pub fn parse_repository_task_graph(bytes: &[u8]) -> Result<RepositoryTaskGraph, String> {
    let file: TaskFile = serde_yaml::from_slice(bytes).map_err(|error| error.to_string())?;
    if file.tasks.is_empty() {
        return Err("tasks must not be empty".into());
    }

    let mut by_id = BTreeMap::new();
    for task in file.tasks {
        if task.id.is_empty()
            || !task
                .id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        {
            return Err(format!("task id {:?} is invalid", task.id));
        }
        if !matches!(
            task.task_type.as_str(),
            "build" | "test" | "lint" | "package"
        ) {
            return Err(format!(
                "task {} has unknown type {:?}",
                task.id, task.task_type
            ));
        }
        // REQ-RBT-003/REQ-RBT-004: a repository names its own runner, image,
        // toolchain, network, cache and artifacts; this parser no longer
        // restricts `runner` to the platform's own built-in "local" value --
        // which concrete runners/images are actually dispatchable is the
        // executor's contract (2.1/2.2, deliberately deferred by design.md's
        // own "Отложенное решение"), not a rule this schema invents.
        if task.runner.as_deref().is_some_and(str::is_empty) {
            return Err(format!("task {} declares an empty runner", task.id));
        }
        if task.command.is_empty() || task.command.first().is_none_or(String::is_empty) {
            return Err(format!("task {} command must not be empty", task.id));
        }
        if task.contexts.iter().any(|context| !valid_context(context)) {
            return Err(format!(
                "task {} declares an invalid check context",
                task.id
            ));
        }
        if (!task.paths.is_empty() || task.filter.is_some() || !task.list.is_empty()) && task.task_type != "test" {
            return Err(format!("task {} declares paths, filter or list, which only a test task may declare", task.id));
        }
        if task.paths.iter().any(|path| path.trim().is_empty()) {
            return Err(format!("task {} declares an empty path", task.id));
        }
        if let Some(filter) = &task.filter {
            if filter.argv.first().is_none_or(|program| program.is_empty()) {
                return Err(format!("task {} filter argv must not be empty", task.id));
            }
            if !filter.argv.iter().any(|argument| argument.contains(TEST_PLACEHOLDER)) {
                return Err(format!("task {} filter argv must carry {TEST_PLACEHOLDER} where the test name goes", task.id));
            }
        }
        if task.list.first().is_some_and(String::is_empty) {
            return Err(format!("task {} list command must not start with an empty program", task.id));
        }
        let mut services = BTreeSet::new();
        for service in &task.services {
            if service != "postgres-vector" {
                return Err(format!("task {} declares unknown service profile {service:?}", task.id));
            }
            if !services.insert(service) {
                return Err(format!("task {} declares duplicate service profile {service:?}", task.id));
            }
        }
        if by_id.insert(task.id.clone(), task).is_some() {
            return Err("duplicate task id".into());
        }
    }

    fn visit(
        id: &str,
        by_id: &BTreeMap<String, TaskRecord>,
        states: &mut BTreeMap<String, u8>,
        ordered: &mut Vec<String>,
    ) -> Result<(), String> {
        match states.get(id).copied().unwrap_or(0) {
            1 => return Err(format!("dependency cycle includes task {id}")),
            2 => return Ok(()),
            _ => {}
        }
        let task = by_id
            .get(id)
            .ok_or_else(|| format!("unknown task {id:?}"))?;
        states.insert(id.to_owned(), 1);
        for dependency in &task.depends_on {
            if !by_id.contains_key(dependency) {
                return Err(format!(
                    "task {} depends on unknown task {dependency:?}",
                    task.id
                ));
            }
            visit(dependency, by_id, states, ordered)?;
        }
        states.insert(id.to_owned(), 2);
        ordered.push(id.to_owned());
        Ok(())
    }

    let mut states = BTreeMap::new();
    let mut ordered_ids = Vec::new();
    for id in by_id.keys() {
        visit(id, &by_id, &mut states, &mut ordered_ids)?;
    }
    let tasks = ordered_ids
        .into_iter()
        .filter_map(|id| by_id.remove(&id))
        .map(|task| RepositoryTask {
            id: task.id,
            task_type: task.task_type,
            depends_on: task.depends_on,
            command: task.command,
            runner: task.runner,
            contexts: task.contexts,
            services: task.services,
            toolchain: task.toolchain,
            image: task.image,
            network: task.network,
            cache: task.cache,
            artifacts: task.artifacts,
            paths: task.paths,
            filter: task.filter,
            list: task.list,
        })
        .collect();
    Ok(RepositoryTaskGraph { tasks })
}

/// Resolve each declared scenario context against one exact repository task graph.
/// A missing or multiply-provided context is an error; scenario names are display
/// text and are never used as the join key.
pub fn bind_scenario_tasks(
    capability: &Capability,
    task_graph: &[u8],
    implementation_sha: &str,
) -> Result<Vec<ScenarioTaskBinding>, TaskBindingError> {
    if !valid_sha(implementation_sha) {
        return Err(TaskBindingError::InvalidSha);
    }
    let graph = parse_repository_task_graph(task_graph).map_err(TaskBindingError::InvalidGraph)?;
    let mut bindings = Vec::new();
    for requirement in &capability.requirements {
        let requirement_id = match &requirement.id {
            RequirementId::Stable(value) => value,
            RequirementId::Provisional(value) => value,
        };
        for scenario in &requirement.scenarios {
            let verifications = crate::scenario_verifications(&scenario.text);
            let required = crate::scenario_requires_verification(&scenario.text);
            if verifications.is_empty() {
                let status = if required {
                    TaskBindingStatus::MissingVerification
                } else {
                    TaskBindingStatus::NotRequired
                };
                bindings.push(ScenarioTaskBinding {
                    requirement_id: requirement_id.clone(),
                    scenario_key: scenario_key(
                        requirement_id,
                        &requirement.text,
                        &scenario.name,
                        &scenario.text,
                    ),
                    scenario_name: scenario.name.clone(),
                    context: None,
                    command: None,
                    task_id: None,
                    candidate_task_ids: Vec::new(),
                    status,
                    implementation_sha: implementation_sha.to_ascii_lowercase(),
                    required,
                });
                continue;
            }
            let scenario_key = scenario_key(
                requirement_id,
                &requirement.text,
                &scenario.name,
                &scenario.text,
            );
            for verification in verifications {
                let task_ids: Vec<_> = graph
                    .tasks
                    .iter()
                    .filter(|task| {
                        task.contexts
                            .iter()
                            .any(|context| context == &verification.context)
                    })
                    .map(|task| task.id.clone())
                    .collect();
                let (status, task_id) = match task_ids.as_slice() {
                    [] => (TaskBindingStatus::MissingTask, None),
                    [task_id] => (TaskBindingStatus::Resolved, Some(task_id.clone())),
                    _ => (TaskBindingStatus::Ambiguous, None),
                };
                bindings.push(ScenarioTaskBinding {
                    requirement_id: requirement_id.clone(),
                    scenario_key: scenario_key.clone(),
                    scenario_name: scenario.name.clone(),
                    context: Some(verification.context),
                    command: verification.command,
                    task_id,
                    candidate_task_ids: task_ids,
                    status,
                    implementation_sha: implementation_sha.to_ascii_lowercase(),
                    required: verification.required,
                });
            }
        }
    }
    Ok(bindings)
}

/// Select a required scenario verification and its task dependency closure from
/// the repository task graph supplied for the same implementation SHA.
pub fn select_scenario_tasks(
    capability: &Capability,
    task_graph: &[u8],
    implementation_sha: &str,
    requirement_id: &str,
    scenario_key: &str,
    verification_context: &str,
) -> Result<ScenarioTaskExecution, TaskBindingError> {
    let bindings = bind_scenario_tasks(capability, task_graph, implementation_sha)?;
    let matches: Vec<_> = bindings
        .into_iter()
        .filter(|binding| {
            binding.requirement_id == requirement_id
                && binding.scenario_key == scenario_key
                && binding.context.as_deref() == Some(verification_context)
        })
        .collect();
    let binding = match matches.as_slice() {
        [] => return Err(TaskBindingError::VerificationNotFound),
        [binding] => binding.clone(),
        _ => return Err(TaskBindingError::AmbiguousVerification),
    };
    if !binding.required {
        return Err(TaskBindingError::VerificationNotRequired);
    }
    if binding.status != TaskBindingStatus::Resolved {
        return Err(TaskBindingError::UnresolvedVerification(binding.status));
    }
    let task_id = binding
        .task_id
        .as_deref()
        .ok_or(TaskBindingError::UnresolvedVerification(binding.status))?;
    let graph = parse_repository_task_graph(task_graph).map_err(TaskBindingError::InvalidGraph)?;
    let tasks = graph.select(&[task_id]).map_err(TaskBindingError::InvalidGraph)?;
    Ok(ScenarioTaskExecution { binding, tasks })
}

/// Why the declared checks of a task cannot be resolved on a commit (agent-coding-iteration ACI28):
/// the spec declares a check the base cannot run, which is `evidence_invalid`, never "no check".
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DeclaredCheckError {
    #[error("{0}")]
    Graph(TaskBindingError),
    #[error("scenario {scenario_name:?} of {requirement_id} declares a required check, but the commit has no repository task graph")]
    MissingTaskGraph { requirement_id: String, scenario_name: String },
    #[error("scenario {scenario_name:?} of {requirement_id} declares check {context:?}, which resolves to no single repository task ({status:?})")]
    Unresolved { requirement_id: String, scenario_name: String, context: Option<String>, status: TaskBindingStatus },
}

/// agent-coding-iteration ACI28 path B: the declared checks of a task that names `requirement_ids`
/// are the required, verified scenarios of those requirements, each with its repository task and
/// that task's dependencies. A task whose requirements declare no required scenario has none; a
/// required scenario that cannot be resolved is an error, so the caller never falls back to a test
/// the attempt writes itself where the spec's author declared one.
pub fn declared_task_checks(
    capability: &Capability,
    task_graph: Option<&[u8]>,
    implementation_sha: &str,
    requirement_ids: &BTreeSet<String>,
) -> Result<Vec<ScenarioTaskExecution>, DeclaredCheckError> {
    let named = |requirement: &crate::Requirement| match &requirement.id {
        RequirementId::Stable(value) | RequirementId::Provisional(value) => requirement_ids.contains(value),
    };
    let Some(task_graph) = task_graph else {
        let declared = capability.requirements.iter().filter(|requirement| named(requirement)).find_map(|requirement| {
            requirement
                .scenarios
                .iter()
                .find(|scenario| crate::scenario_requires_verification(&scenario.text))
                .map(|scenario| (requirement, scenario))
        });
        return match declared {
            Some((requirement, scenario)) => Err(DeclaredCheckError::MissingTaskGraph {
                requirement_id: match &requirement.id {
                    RequirementId::Stable(value) | RequirementId::Provisional(value) => value.clone(),
                },
                scenario_name: scenario.name.clone(),
            }),
            None => Ok(Vec::new()),
        };
    };
    let mut checks = Vec::new();
    for binding in bind_scenario_tasks(capability, task_graph, implementation_sha).map_err(DeclaredCheckError::Graph)? {
        if !binding.required || !requirement_ids.contains(&binding.requirement_id) {
            continue;
        }
        let Some(context) = binding.context.clone().filter(|_| binding.status == TaskBindingStatus::Resolved) else {
            return Err(DeclaredCheckError::Unresolved {
                requirement_id: binding.requirement_id,
                scenario_name: binding.scenario_name,
                context: binding.context,
                status: binding.status,
            });
        };
        checks.push(
            select_scenario_tasks(capability, task_graph, implementation_sha, &binding.requirement_id, &binding.scenario_key, &context)
                .map_err(DeclaredCheckError::Graph)?,
        );
    }
    Ok(checks)
}

pub fn scenario_key(
    requirement_id: &str,
    requirement_text: &str,
    scenario_name: &str,
    scenario_text: &str,
) -> String {
    let mut digest = Sha256::new();
    digest.update(requirement_id.as_bytes());
    digest.update([0]);
    digest.update(canonical_markdown(requirement_text).as_bytes());
    digest.update([0]);
    digest.update(canonical_markdown(scenario_name).as_bytes());
    digest.update([0]);
    digest.update(canonical_markdown(scenario_text).as_bytes());
    digest
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn canonical_markdown(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn valid_sha(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn valid_context(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value.chars().enumerate().all(|(index, character)| {
            character.is_ascii_alphanumeric()
                || (index > 0 && matches!(character, '-' | '_' | '.' | '/'))
        })
}

#[cfg(test)]
mod repository_native_build_tasks_tests {
    use super::*;

    #[test]
    fn a_legacy_local_only_document_still_parses_unchanged() {
        let yaml = b"tasks:\n  - id: build\n    type: build\n    command: [\"cargo\", \"build\"]\n  - id: test\n    type: test\n    depends_on: [build]\n    command: [\"cargo\", \"test\"]\n    contexts: [ci/test]\n";
        let graph = parse_repository_task_graph(yaml).expect("the pre-existing shape must keep parsing");
        assert_eq!(graph.tasks.len(), 2);
        assert_eq!(graph.tasks[0].runner, None);
        assert_eq!(graph.tasks[0].image, None);
    }

    #[test]
    fn an_external_runner_with_an_image_is_accepted_and_carried_through() {
        let yaml = b"tasks:\n  - id: build\n    type: build\n    toolchain: java\n    runner: jenkins\n    image: registry.internal/maven:3.9\n    network: restricted\n    cache: maven-local\n    artifacts: [target/app.jar]\n    command: [\"mvn\", \"-B\", \"package\"]\n";
        let graph = parse_repository_task_graph(yaml).expect("an external runner with an image is valid");
        let task = &graph.tasks[0];
        assert_eq!(task.runner.as_deref(), Some("jenkins"));
        assert_eq!(task.toolchain.as_deref(), Some("java"));
        assert_eq!(task.image.as_deref(), Some("registry.internal/maven:3.9"));
        assert_eq!(task.network.as_deref(), Some("restricted"));
        assert_eq!(task.cache.as_deref(), Some("maven-local"));
        assert_eq!(task.artifacts, vec!["target/app.jar".to_string()]);
    }

    #[test]
    fn an_external_runner_without_an_image_is_accepted_image_is_optional_metadata() {
        // design.md: which properties a given runner actually needs is the
        // executor's contract (2.1/2.2), deliberately deferred here -- this
        // parser only carries what the repository declared.
        let yaml = b"tasks:\n  - id: build\n    type: build\n    runner: jenkins\n    command: [\"mvn\", \"package\"]\n";
        let graph = parse_repository_task_graph(yaml).expect("an external runner without an image is still a valid declaration");
        assert_eq!(graph.tasks[0].runner.as_deref(), Some("jenkins"));
        assert_eq!(graph.tasks[0].image, None);
    }

    #[test]
    fn an_empty_runner_is_rejected() {
        let yaml = b"tasks:\n  - id: build\n    type: build\n    runner: \"\"\n    command: [\"cargo\", \"build\"]\n";
        let error = parse_repository_task_graph(yaml).unwrap_err();
        assert!(error.contains("empty runner"), "{error}");
    }

    #[test]
    fn the_design_md_example_document_parses() {
        let yaml = include_bytes!("../../../openspec/changes/archive/2026-10-07-repository-native-build-tasks/examples/tasks.yaml");
        let graph = parse_repository_task_graph(yaml).expect("the design.md example document must itself be valid");
        assert_eq!(graph.tasks.len(), 2);
    }
}

#[cfg(test)]
mod validation_service_profiles_tests {
    use super::*;

    fn document(services: &str) -> String {
        format!("tasks:\n  - id: test\n    type: test\n    command: [\"true\"]\n    services: {services}\n")
    }

    #[test]
    fn known_profile_is_carried_and_legacy_tasks_default_to_empty() {
        let graph = parse_repository_task_graph(document("[postgres-vector]").as_bytes()).unwrap();
        assert_eq!(graph.tasks[0].services, ["postgres-vector"]);
        let graph = parse_repository_task_graph(b"tasks:\n  - id: test\n    type: test\n    command: [\"true\"]\n").unwrap();
        assert!(graph.tasks[0].services.is_empty());
    }

    #[test]
    fn unknown_profiles_are_rejected() {
        let error = parse_repository_task_graph(document("[production-postgres]").as_bytes()).unwrap_err();
        assert!(error.contains("unknown service profile"), "{error}");
    }

    #[test]
    fn duplicate_profiles_are_rejected() {
        let error = parse_repository_task_graph(document("[postgres-vector, postgres-vector]").as_bytes()).unwrap_err();
        assert!(error.contains("duplicate service profile"), "{error}");
    }

    #[test]
    fn repository_cannot_supply_a_service_image_or_host_network() {
        assert!(parse_repository_task_graph(document("[{image: postgres:latest, hostNetwork: true}]").as_bytes()).is_err());
    }
}
