//! scenario-evidence-contract REQ-ACI-039 (SEC-D2): which command of `.platform/tasks.yaml` proves a task that
//! declares no scenario check (path A), decided by the platform from the paths the attempt will edit, not by the model.
//!
//! The decision is read from the task graph at the attempt's own base commit and recorded in the context pack, so it
//! exists before the first model call and does not move when the default branch does.

use serde_json::{Value, json};

/// One command of the registry that covers some of the edit scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceCommand {
    pub task_id: String,
    pub command: Vec<String>,
    /// The globs the registry task declares.
    pub paths: Vec<String>,
    pub filter: Option<spec::TestFilter>,
    pub list: Vec<String>,
    /// The paths of the edit scope this command covers.
    pub covers: Vec<String>,
}

/// What the registry says about the edit scope of an attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvidenceResolution {
    /// The task has no file in its edit scope yet; the new test's own path decides later (REQ-SEC-003).
    NoScope,
    /// The repository has no `.platform/tasks.yaml` at the base commit.
    NoRegistry,
    /// `.platform/tasks.yaml` does not parse; the reason is the parser's.
    InvalidRegistry(String),
    /// The registry parses but no `test` task declares `paths`: the repository has not taken the contract yet, so the
    /// command of its deployment still proves path A (REQ-SEC-004 stops an attempt only in a repository that declared paths).
    NoPaths,
    /// Every path of the scope is covered; the commands are in registry order.
    Resolved(Vec<EvidenceCommand>),
    /// Some paths are covered by no `test` task that declares `paths`.
    Uncovered { commands: Vec<EvidenceCommand>, paths: Vec<String> },
}

/// Decides the proof command(s) for `scope_paths` from the registry bytes (`None`: no file).
pub fn resolve_evidence_commands(task_graph: Option<&[u8]>, scope_paths: &[String]) -> EvidenceResolution {
    if scope_paths.is_empty() {
        return EvidenceResolution::NoScope;
    }
    let Some(bytes) = task_graph else { return EvidenceResolution::NoRegistry };
    let graph = match spec::parse_repository_task_graph(bytes) {
        Ok(graph) => graph,
        Err(error) => return EvidenceResolution::InvalidRegistry(error),
    };
    if !graph.tasks.iter().any(|task| task.task_type == "test" && !task.paths.is_empty()) {
        return EvidenceResolution::NoPaths;
    }
    let mut commands: Vec<EvidenceCommand> = Vec::new();
    let mut uncovered = Vec::new();
    for path in scope_paths {
        let covering: Vec<&spec::RepositoryTask> = graph
            .tasks
            .iter()
            .filter(|task| task.task_type == "test" && task.paths.iter().any(|glob| git::glob::glob_covers_path(glob, path)))
            .collect();
        if covering.is_empty() {
            uncovered.push(path.clone());
            continue;
        }
        for task in covering {
            match commands.iter_mut().find(|known| known.task_id == task.id) {
                Some(known) => known.covers.push(path.clone()),
                None => commands.push(EvidenceCommand {
                    task_id: task.id.clone(),
                    command: task.command.clone(),
                    paths: task.paths.clone(),
                    filter: task.filter.clone(),
                    list: task.list.clone(),
                    covers: vec![path.clone()],
                }),
            }
        }
    }
    if uncovered.is_empty() { EvidenceResolution::Resolved(commands) } else { EvidenceResolution::Uncovered { commands, paths: uncovered } }
}

/// The record the context pack carries (`authoritative.evidence_command`).
pub fn evidence_command_record(resolution: &EvidenceResolution, source_sha: &str) -> Value {
    let command = |c: &EvidenceCommand| {
        json!({
            "task_id": c.task_id, "command": c.command, "paths": c.paths, "list": c.list, "covers": c.covers,
            "filter": c.filter.as_ref().map(|f| json!({"argv": f.argv, "name": match f.name { spec::TestNameFormat::Identifier => "identifier", spec::TestNameFormat::Text => "text" }})),
        })
    };
    let (state, commands, uncovered, error): (&str, &[EvidenceCommand], &[String], Option<&str>) = match resolution {
        EvidenceResolution::NoScope => ("no_scope", &[], &[], None),
        EvidenceResolution::NoRegistry => ("no_registry", &[], &[], None),
        EvidenceResolution::InvalidRegistry(error) => ("invalid_registry", &[], &[], Some(error)),
        EvidenceResolution::NoPaths => ("no_paths", &[], &[], None),
        EvidenceResolution::Resolved(commands) => ("resolved", commands, &[], None),
        EvidenceResolution::Uncovered { commands, paths } => ("uncovered", commands, paths, None),
    };
    json!({
        "source_sha": source_sha, "state": state, "commands": commands.iter().map(command).collect::<Vec<_>>(),
        "uncovered_paths": uncovered, "error": error,
    })
}
