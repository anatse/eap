//! `lifecycle-test` (REQ-LCT-001, REQ-LCT-002): reads the scenarios kept beside a process definition.
//!
//! A scenario is made of facts (Evidence rows in the platform's own vocabulary) and an expectation per named transition. It never says
//! what a row proves: that is for `metadata::evidence::satisfies` (LCT-D3). The command reads and checks the scenario file, then asks
//! `spec::unmet_requirements`, the code the platform runs, whether the transition is open on those facts, and compares the answer with
//! the expectation. It reaches no database, network or execution.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use metadata::evidence::{self, Evidence, KNOWN_PREDICATE_TYPES};
use serde::Deserialize;
use spec::{parse_product_process, unmet_requirements, ProductProcessDefinition};
use uuid::Uuid;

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
    expect: Expect,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Fact {
    subject: Subject,
    predicate_type: String,
    predicate: serde_json::Value,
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
    kind: ProducerKind,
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
    let dirs: Vec<PathBuf> = if args.is_empty() { vec![PathBuf::from(DEFAULT_DIR)] } else { args.iter().map(PathBuf::from).collect() };
    let mut errors = Vec::new();
    let mut files = 0;
    for dir in &dirs {
        match check_dir(dir) {
            Ok(count) => files += count,
            Err(mut found) => errors.append(&mut found),
        }
    }
    if errors.is_empty() {
        println!("xtask lifecycle-test: OK ({files} scenario file(s))");
        return ExitCode::SUCCESS;
    }
    eprintln!("xtask lifecycle-test: {} problem(s):", errors.len());
    for error in errors {
        eprintln!("  {error}");
    }
    ExitCode::FAILURE
}

/// Checks every definition `<slug>.yaml` of the directory against its `<slug>.scenarios.yaml`; returns how many scenario files were read.
/// A scenarios file without a definition is an error, and so is a definition with `requires` and no scenarios (REQ-LCT-003).
fn check_dir(dir: &Path) -> Result<usize, Vec<String>> {
    let entries = std::fs::read_dir(dir).map_err(|error| vec![format!("{}: {error}", dir.display())])?;
    let mut paths: Vec<PathBuf> = entries.filter_map(Result::ok).map(|entry| entry.path()).filter(|path| path.is_file()).collect();
    paths.sort();
    let mut errors = Vec::new();
    let mut read = 0;
    for path in &paths {
        let name = file_name(path);
        if name.ends_with(SCENARIOS_SUFFIX) {
            if !path.with_file_name(format!("{}.yaml", name.trim_end_matches(SCENARIOS_SUFFIX))).is_file() {
                errors.push(format!("{}: no definition `{}.yaml` beside the scenarios", path.display(), name.trim_end_matches(SCENARIOS_SUFFIX)));
            }
        } else if name.ends_with(".yaml") {
            match check_definition(path) {
                Ok(had_scenarios) => read += usize::from(had_scenarios),
                Err(mut found) => errors.append(&mut found),
            }
        }
    }
    if errors.is_empty() { Ok(read) } else { Err(errors) }
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Returns whether a scenarios file was beside the definition.
fn check_definition(definition_path: &Path) -> Result<bool, Vec<String>> {
    let slug = file_name(definition_path).trim_end_matches(".yaml").to_owned();
    let scenarios_path = definition_path.with_file_name(format!("{slug}{SCENARIOS_SUFFIX}"));
    let label = scenarios_path.display().to_string();
    let read = |path: &Path| std::fs::read_to_string(path).map_err(|error| vec![format!("{}: {error}", path.display())]);
    let definition = parse_product_process(&slug, &read(definition_path)?).map_err(|error| vec![format!("{}: {error}", definition_path.display())])?.definition;
    let scenarios = if scenarios_path.is_file() {
        serde_yaml::from_str::<ScenarioFile>(&read(&scenarios_path)?).map_err(|error| vec![format!("{label}: {error}")])?.scenarios
    } else {
        Vec::new()
    };
    let mut errors: Vec<String> = scenarios.iter().flat_map(|scenario| check_scenario(&label, &definition, scenario)).collect();
    // A verdict on a scenario that names something unknown would be a verdict on nothing.
    if errors.is_empty() {
        errors = scenarios.iter().filter_map(|scenario| verdict(&format!("{label}: scenario {:?}", scenario.name), &definition, scenario)).collect();
        errors.extend(coverage(&label, &definition, &scenarios));
    }
    if errors.is_empty() { Ok(scenarios_path.is_file()) } else { Err(errors) }
}

/// A transition with `requires` must have a scenario that expects it allowed and one that expects it blocked (REQ-LCT-003).
fn coverage(label: &str, definition: &ProductProcessDefinition, scenarios: &[Scenario]) -> Vec<String> {
    let mut errors = Vec::new();
    for transition in definition.transitions.iter().filter(|transition| !transition.requires.is_empty()) {
        for (expect, word) in [(Expect::Allowed, "allowed"), (Expect::Blocked, "blocked")] {
            if !scenarios.iter().any(|scenario| scenario.transition == transition.id && scenario.expect == expect) {
                errors.push(format!("{label}: transition {:?} has `requires` but no scenario that expects it {word}", transition.id));
            }
        }
    }
    errors
}

impl SubjectKind {
    fn platform(self) -> evidence::SubjectKind {
        match self {
            SubjectKind::Commit => evidence::SubjectKind::Commit,
            SubjectKind::AgentRun => evidence::SubjectKind::AgentRun,
        }
    }
}

impl ProducerKind {
    fn platform(self) -> evidence::ProducerKind {
        match self {
            ProducerKind::Execution => evidence::ProducerKind::Execution,
            ProducerKind::Human => evidence::ProducerKind::Human,
            ProducerKind::ExternalSystem => evidence::ProducerKind::ExternalSystem,
        }
    }
}

/// The facts as the Evidence rows the platform would store. The order of the list is the order of time (`produced_at` grows by a second
/// for each fact), so the rule "the last row per commit and question decides" is read from the scenario's own order.
fn evidence_rows(scenario: &Scenario) -> Vec<Evidence> {
    let base = chrono::DateTime::<chrono::Utc>::from_timestamp(1_700_000_000, 0).unwrap_or_default();
    scenario
        .evidence
        .iter()
        .enumerate()
        .map(|(index, fact)| {
            let offset = i64::try_from(index).unwrap_or(i64::MAX);
            Evidence {
                id: Uuid::from_u128(u128::try_from(index).unwrap_or(0) + 1),
                digest: evidence::canonical_digest(fact.subject.kind.platform(), &fact.subject.reference, &fact.predicate_type, &fact.predicate, fact.produced_by.kind.platform(), &fact.produced_by.id),
                repo_id: Uuid::nil(),
                subject_kind: fact.subject.kind.platform().as_str().to_owned(),
                subject_ref: fact.subject.reference.clone(),
                predicate_type: fact.predicate_type.clone(),
                predicate: fact.predicate.clone(),
                produced_by_kind: fact.produced_by.kind.platform().as_str().to_owned(),
                produced_by_id: fact.produced_by.id.clone(),
                repository_change_id: None,
                agent_task_id: None,
                produced_at: base + chrono::Duration::seconds(offset),
            }
        })
        .collect()
}

/// Whether the transition is open on the scenario's facts, by the platform's own rule, and a mismatch with the expectation.
fn verdict(place: &str, definition: &ProductProcessDefinition, scenario: &Scenario) -> Option<String> {
    let transition = definition.transitions.iter().find(|transition| transition.id == scenario.transition)?;
    let unmet = unmet_requirements(&transition.requires, &scenario.commits, &evidence_rows(scenario));
    let actual = if unmet.is_empty() { Expect::Allowed } else { Expect::Blocked };
    if actual == scenario.expect {
        return None;
    }
    let gaps = serde_json::to_string(&unmet).unwrap_or_default();
    Some(format!("{place}: transition {:?} expected {:?} but the platform's rule says {:?}; unmet requirements: {gaps}", scenario.transition, scenario.expect, actual))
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
