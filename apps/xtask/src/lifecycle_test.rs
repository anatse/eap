//! `lifecycle-test` (REQ-LCT-001, REQ-LCT-002): reads the scenarios kept beside a process definition.
//!
//! A scenario is made of facts (Evidence rows in the platform's own vocabulary) and an expectation per named transition. It never says
//! what a row proves: that is for `metadata::evidence::satisfies` (LCT-D3). This step reads and checks the scenario file; the verdict
//! against `evaluate_requirements` is task 2.2 of `lifecycle-test`.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use metadata::evidence::KNOWN_PREDICATE_TYPES;
use serde::Deserialize;
use spec::{parse_product_process, ProductProcessDefinition};

const SCENARIOS_SUFFIX: &str = ".scenarios.yaml";
const DEFAULT_DIR: &str = "openspec/processes";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ScenarioFile {
    scenarios: Vec<Scenario>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Scenario {
    name: String,
    transition: String,
    /// The commits linked to the change, by name; a fact's `subject.ref` names one of them.
    commits: Vec<String>,
    evidence: Vec<Fact>,
    #[allow(dead_code)] // read by the verdict step (task 2.2)
    expect: Expect,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Fact {
    subject: Subject,
    predicate_type: String,
    #[allow(dead_code)] // read by the verdict step (task 2.2)
    predicate: serde_json::Value,
    #[allow(dead_code)] // read by the verdict step (task 2.2)
    produced_by: Producer,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Subject {
    kind: SubjectKind,
    #[serde(rename = "ref")]
    reference: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Producer {
    #[allow(dead_code)] // read by the verdict step (task 2.2)
    kind: ProducerKind,
    #[allow(dead_code)] // read by the verdict step (task 2.2)
    id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum SubjectKind {
    Commit,
    AgentRun,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ProducerKind {
    Execution,
    Human,
    ExternalSystem,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Expect {
    Allowed,
    Blocked,
}

pub(crate) fn run(args: &[String]) -> ExitCode {
    let dir = args.first().map_or_else(|| PathBuf::from(DEFAULT_DIR), PathBuf::from);
    match check_dir(&dir) {
        Ok(files) => {
            println!("xtask lifecycle-test: OK ({files} scenario file(s))");
            ExitCode::SUCCESS
        }
        Err(errors) => {
            eprintln!("xtask lifecycle-test: {} problem(s):", errors.len());
            for error in errors {
                eprintln!("  {error}");
            }
            ExitCode::FAILURE
        }
    }
}

/// Reads every `<slug>.scenarios.yaml` of the directory against `<slug>.yaml`; returns how many files were read.
fn check_dir(dir: &Path) -> Result<usize, Vec<String>> {
    let entries = std::fs::read_dir(dir).map_err(|error| vec![format!("{}: {error}", dir.display())])?;
    let mut files: Vec<PathBuf> = entries.filter_map(Result::ok).map(|entry| entry.path()).filter(|path| file_name(path).ends_with(SCENARIOS_SUFFIX)).collect();
    files.sort();
    let mut errors = Vec::new();
    for path in &files {
        if let Err(mut found) = check_file(path) {
            errors.append(&mut found);
        }
    }
    if errors.is_empty() { Ok(files.len()) } else { Err(errors) }
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

fn check_file(scenarios_path: &Path) -> Result<(), Vec<String>> {
    let label = scenarios_path.display().to_string();
    let slug = file_name(scenarios_path).trim_end_matches(SCENARIOS_SUFFIX).to_owned();
    let definition_path = scenarios_path.with_file_name(format!("{slug}.yaml"));
    let read = |path: &Path| std::fs::read_to_string(path).map_err(|error| vec![format!("{}: {error}", path.display())]);
    let definition = parse_product_process(&slug, &read(&definition_path)?).map_err(|error| vec![format!("{}: {error}", definition_path.display())])?.definition;
    let file: ScenarioFile = serde_yaml::from_str(&read(scenarios_path)?).map_err(|error| vec![format!("{label}: {error}")])?;
    let errors: Vec<String> = file.scenarios.iter().flat_map(|scenario| check_scenario(&label, &definition, scenario)).collect();
    if errors.is_empty() { Ok(()) } else { Err(errors) }
}

/// What the scenario names must exist: the transition in the definition, the statement types the platform produces, and the commits
/// that a fact is about.
fn check_scenario(label: &str, definition: &ProductProcessDefinition, scenario: &Scenario) -> Vec<String> {
    let place = format!("{label}: scenario {:?}", scenario.name);
    let mut errors = Vec::new();
    if !definition.transitions.iter().any(|transition| transition.id == scenario.transition) {
        errors.push(format!("{place}: transition {:?} is not in the definition `{}`", scenario.transition, definition.slug));
    }
    for fact in &scenario.evidence {
        if !KNOWN_PREDICATE_TYPES.contains(&fact.predicate_type.as_str()) {
            errors.push(format!("{place}: predicate_type {:?} is not a statement type of the platform (known: {})", fact.predicate_type, KNOWN_PREDICATE_TYPES.join(", ")));
        }
        if fact.subject.kind == SubjectKind::Commit && !scenario.commits.contains(&fact.subject.reference) {
            errors.push(format!("{place}: subject ref {:?} is not one of the scenario's commits", fact.subject.reference));
        }
    }
    errors
}
