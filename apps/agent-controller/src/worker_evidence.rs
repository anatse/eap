//! scenario-evidence-contract REQ-SEC-003 (SEC-D3): the tests that prove a task are the names a test command lists after the
//! `write_test` stage and did not list before it. The name the model gave is a hint, never a condition.
//!
//! The command, its `list` and its `filter` come from the platform (the `evidence_command` record of the context pack,
//! REQ-ACI-039); the worker does not read `.platform/tasks.yaml`.

use std::collections::BTreeSet;

use serde_json::Value;

/// How to run a test command for one test: the argv template with `{test}`, and the form of the name.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EvidenceFilter {
    pub argv: Vec<String>,
    /// `identifier` (a path-like name such as `tests::a_b`); otherwise free text.
    pub identifier: bool,
}

/// One command of the platform's decision (`manifest.authoritative.evidence_command.commands[]`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EvidenceCommand {
    pub task_id: String,
    pub command: Vec<String>,
    pub list: Vec<String>,
    pub filter: Option<EvidenceFilter>,
}

/// A test the `write_test` stage added, and the command (index into the decision's commands) that runs it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NewTest {
    pub command: usize,
    pub name: String,
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().into_iter().flatten().filter_map(|item| item.as_str().map(str::to_owned)).collect()
}

/// The commands of a resolved decision. Any other state (`uncovered`, `no_scope`, `no_registry`, ...) gives none: the attempt
/// then goes the old way, with the command and the name of the deployment.
pub fn commands_from_pack(pack: &Value) -> Vec<EvidenceCommand> {
    let record = &pack["manifest"]["authoritative"]["evidence_command"];
    if record["state"] != "resolved" {
        return Vec::new();
    }
    record["commands"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|command| EvidenceCommand {
            task_id: command["task_id"].as_str().unwrap_or_default().to_owned(),
            command: strings(&command["command"]),
            list: strings(&command["list"]),
            filter: command["filter"]["argv"].as_array().map(|argv| EvidenceFilter {
                argv: argv.iter().filter_map(|part| part.as_str().map(str::to_owned)).collect(),
                identifier: command["filter"]["name"] == "identifier",
            }),
        })
        .filter(|command| !command.command.is_empty())
        .collect()
}

/// The test names in the output of a `cargo test -- --list` style command: the lines `<name>: test`. Output that has no such
/// line lists nothing; other runners' list formats are not read.
pub fn parse_test_names(output: &str) -> BTreeSet<String> {
    output.lines().filter_map(|line| line.trim().strip_suffix(": test")).filter(|name| !name.is_empty()).map(str::to_owned).collect()
}

/// The names of `after` that `before` did not list. The model's hint, when it is among them, comes first.
pub fn new_names(before: &BTreeSet<String>, after: &BTreeSet<String>, hint: Option<&str>) -> Vec<String> {
    let mut names: Vec<String> = after.difference(before).cloned().collect();
    if let Some(hint) = hint
        && let Some(at) = names.iter().position(|name| name == hint || name.rsplit("::").next() == Some(hint))
    {
        let hinted = names.remove(at);
        names.insert(0, hinted);
    }
    names
}

/// The command that runs one test: the `filter` with `{test}` put in place, or the whole command when it has no filter. A name
/// that a runner would read as an option is refused.
pub fn narrowed(command: &EvidenceCommand, test: &str) -> Result<Vec<String>, String> {
    let Some(filter) = &command.filter else { return Ok(command.command.clone()) };
    let plain = !test.is_empty() && !test.starts_with('-') && !test.contains('\n');
    let identifier_ok = !filter.identifier || test.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | ':' | '-' | '.'));
    if !plain || !identifier_ok {
        return Err(format!("the test name {test:?} cannot be put into a command line"));
    }
    Ok(filter.argv.iter().map(|part| part.replace("{test}", test)).collect())
}

/// What the platform decided about the proof command of the edit scope, as the context pack carries it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Decision {
    /// `resolved`, `uncovered`, `no_scope`, `no_registry`, `invalid_registry` or `no_paths`.
    pub state: String,
    pub uncovered: Vec<String>,
    pub commands: Vec<EvidenceCommand>,
}

/// The decision of the pack; `None` when the pack carries none (an older platform).
pub fn decision_from_pack(pack: &Value) -> Option<Decision> {
    let record = &pack["manifest"]["authoritative"]["evidence_command"];
    let state = record["state"].as_str()?.to_owned();
    Some(Decision { state, uncovered: strings(&record["uncovered_paths"]), commands: commands_from_pack(pack) })
}

/// Why a task cannot be proven; the reasons are the fixed list of REQ-SEC-004.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Invalid {
    NoEvidenceCommandForPath { paths: Vec<String> },
    ProgramNotAllowed { program: String, command: Vec<String> },
    MissingStageTool { stage: String, tool: String },
}

impl Invalid {
    pub fn reason(&self) -> &'static str {
        match self {
            Self::NoEvidenceCommandForPath { .. } => "no_evidence_command_for_path",
            Self::ProgramNotAllowed { .. } => "program_not_allowed",
            Self::MissingStageTool { .. } => "missing_stage_tool",
        }
    }

    /// The reasons a declared check of the scenario (path B) answers for: the platform runs that check, not the worker.
    pub fn is_about_the_path_a_command(&self) -> bool {
        !matches!(self, Self::MissingStageTool { .. })
    }

    pub fn text(&self) -> String {
        match self {
            Self::NoEvidenceCommandForPath { paths } => format!(
                "no_evidence_command_for_path: no test task of .platform/tasks.yaml declares `paths` that cover {}; add a task for them or change the task's scope",
                paths.join(", ")
            ),
            Self::ProgramNotAllowed { program, command } => format!(
                "program_not_allowed: the proof command `{}` starts `{program}`, which the worker profile does not allow; allow it in .platform/agent.yaml or change the command in .platform/tasks.yaml",
                command.join(" ")
            ),
            Self::MissingStageTool { stage, tool } => format!("missing_stage_tool: the stage {stage} names the tool {tool}, which this attempt's grant does not offer"),
        }
    }

    pub fn data(&self) -> Value {
        match self {
            Self::NoEvidenceCommandForPath { paths } => serde_json::json!({ "reason": self.reason(), "paths": paths }),
            Self::ProgramNotAllowed { program, command } => serde_json::json!({ "reason": self.reason(), "program": program, "command": command }),
            Self::MissingStageTool { stage, tool } => serde_json::json!({ "reason": self.reason(), "stage": stage, "tool": tool }),
        }
    }
}

/// REQ-SEC-004: the checks before the first model call. `fallback` is the command of the deployment, which proves path A when the
/// platform decided no command of the registry; `stages` are the model stages with the tools they name; `offered` are the tools the
/// attempt has. With `path_a` false the proof is a declared check of the scenario, run by the platform, and only the tools count.
pub fn precheck(
    decision: Option<&Decision>,
    fallback: &[String],
    allowed: &[String],
    stages: &[(String, Vec<String>)],
    offered: &BTreeSet<String>,
    path_a: bool,
) -> Result<(), Invalid> {
    if path_a {
        let mut commands: Vec<Vec<String>> = Vec::new();
        match decision {
            Some(decision) if decision.state == "uncovered" => return Err(Invalid::NoEvidenceCommandForPath { paths: decision.uncovered.clone() }),
            Some(decision) if decision.state == "resolved" => {
                for command in &decision.commands {
                    commands.push(command.command.clone());
                    commands.push(command.list.clone());
                    commands.extend(command.filter.iter().map(|filter| filter.argv.clone()));
                }
            }
            _ => commands.push(fallback.to_vec()),
        }
        for command in commands {
            if let Some(program) = command.first()
                && !allowed.iter().any(|known| known == program)
            {
                return Err(Invalid::ProgramNotAllowed { program: program.clone(), command });
            }
        }
    }
    for (stage, tools) in stages {
        // `*` names every tool; the worker's own `workspace__*` tools are always there.
        if let Some(tool) = tools.iter().find(|tool| tool.starts_with("mcp__") && !offered.contains(*tool)) {
            return Err(Invalid::MissingStageTool { stage: stage.clone(), tool: tool.clone() });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn names(list: &[&str]) -> BTreeSet<String> {
        list.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn only_a_resolved_decision_gives_commands() {
        let pack = |state: &str| json!({ "manifest": { "authoritative": { "evidence_command": { "state": state, "commands": [
            { "task_id": "t", "command": ["cargo", "test"], "list": ["cargo", "test", "--", "--list"], "filter": { "argv": ["cargo", "test", "{test}"], "name": "identifier" } }] } } } });
        let commands = commands_from_pack(&pack("resolved"));
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].filter, Some(EvidenceFilter { argv: vec!["cargo".into(), "test".into(), "{test}".into()], identifier: true }));
        for state in ["uncovered", "no_scope", "no_registry", "invalid_registry"] {
            assert!(commands_from_pack(&pack(state)).is_empty(), "{state}");
        }
        assert!(commands_from_pack(&json!({})).is_empty());
    }

    #[test]
    fn test_names_are_the_lines_ending_in_colon_test() {
        let output = "Finished dev profile\n    Running unittests src/lib.rs\ntests::a_b: test\nother::c: test\nbench_x: benchmark\n\n2 tests, 0 benchmarks\n";
        assert_eq!(parse_test_names(output), names(&["tests::a_b", "other::c"]));
        assert!(parse_test_names("nothing listed here").is_empty());
    }

    #[test]
    fn new_names_are_the_difference_and_the_hint_goes_first() {
        let before = names(&["tests::old"]);
        let after = names(&["tests::old", "tests::a_b", "tests::z_new"]);
        assert_eq!(new_names(&before, &after, None), ["tests::a_b", "tests::z_new"]);
        assert_eq!(new_names(&before, &after, Some("z_new")), ["tests::z_new", "tests::a_b"]);
        assert_eq!(new_names(&before, &after, Some("a b")), ["tests::a_b", "tests::z_new"], "a hint that is not a new name is no reason to refuse");
        assert!(new_names(&after, &after, Some("tests::a_b")).is_empty(), "a name the model gave that already existed is not new");
    }

    #[test]
    fn a_name_is_put_into_the_filter_and_an_option_like_name_is_refused() {
        let command = EvidenceCommand { task_id: "t".into(), command: vec!["cargo".into(), "test".into()], list: Vec::new(), filter: Some(EvidenceFilter { argv: vec!["cargo".into(), "test".into(), "--".into(), "--exact".into(), "{test}".into()], identifier: true }) };
        assert_eq!(narrowed(&command, "tests::a_b").unwrap(), ["cargo", "test", "--", "--exact", "tests::a_b"]);
        assert!(narrowed(&command, "--list").is_err());
        assert!(narrowed(&command, "a b").is_err(), "an identifier has no spaces");
        let unfiltered = EvidenceCommand { filter: None, ..command.clone() };
        assert_eq!(narrowed(&unfiltered, "tests::a_b").unwrap(), ["cargo", "test"], "no filter: the whole command");
        let text = EvidenceCommand { filter: Some(EvidenceFilter { argv: vec!["x".into(), "--grep={test}".into()], identifier: false }), ..command };
        assert_eq!(narrowed(&text, "shows a hint").unwrap(), ["x", "--grep=shows a hint"]);
    }
}
