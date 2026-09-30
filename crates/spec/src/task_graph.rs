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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryTaskGraph {
    /// Tasks in dependency order, parsed from the repository's exact YAML bytes.
    pub tasks: Vec<RepositoryTask>,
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

#[derive(Debug, Deserialize)]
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
        if task
            .runner
            .as_deref()
            .is_some_and(|runner| runner != "local")
        {
            return Err(format!(
                "task {} uses unsupported runner {:?}",
                task.id, task.runner
            ));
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
    let mut included = BTreeSet::new();
    included.insert(task_id.to_owned());
    loop {
        let previous_count = included.len();
        for task in &graph.tasks {
            if included.contains(&task.id) {
                included.extend(task.depends_on.iter().cloned());
            }
        }
        if included.len() == previous_count {
            break;
        }
    }
    let tasks = graph
        .tasks
        .into_iter()
        .filter(|task| included.contains(&task.id))
        .collect();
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
