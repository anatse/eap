//! What a proposal written by an agent must be before a person is asked to
//! approve it (`agent-authored-proposal`, REQ-AAP-002 and REQ-AAP-003).
//!
//! The checks answer one question the parser does not: is this a real change or the
//! platform's own placeholder text? A requirement needs an id the platform issued,
//! a normative word and a scenario; a task needs a requirement it serves, a proof, a
//! trap and dependencies that exist and do not loop. The parser is reused, not
//! copied, so what is checked here is what the projection would store.

use crate::{parse_change_class_file, parse_delta_file, parse_tasks, resolve_task_repository_bindings, ChangeOperation, TaskRepositoryScope};
use regex::Regex;
use serde::Serialize;
use std::collections::BTreeSet;
use std::sync::LazyLock;

/// The files of one proposal, as text.
pub struct ProposalFiles<'a> {
    pub intent: &'a str,
    pub proposal: &'a str,
    pub design: &'a str,
    pub tasks: &'a str,
    /// `(capability key, spec.md)` for each `specs/<capability>/spec.md`.
    pub specs: &'a [(&'a str, &'a str)],
    /// The change's `change.yaml` (D-01, REQ-SDEL-001); empty means a
    /// `functional` change, the historical default.
    pub change: &'a str,
}

/// One reason a proposal is not ready. `code` is stable and meant for a machine (and
/// for the agent's repair pass); `detail` says what to change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProposalProblem {
    pub code: &'static str,
    pub subject: String,
    pub detail: String,
}

/// Wording only the platform's fixed template contains. A proposal carrying it was not
/// written by an agent about this request, whoever submitted it.
const TEMPLATE_PHRASES: &[&str] = &[
    "вертикальный срез goal-001",
    "запустить repository-native validation",
    "предъявить evidence и запросить",
    "change сохраняет трассировку session",
    "проверяемый результат для goal-001",
    "изменение выполняется как вертикальный срез",
];

static REQUIREMENT_REF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"REQ-[A-Z][A-Z0-9]*-\d{3,}").expect("static regex"));
static NORMATIVE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(MUST|SHOULD|MAY)\b").expect("static regex"));

fn problem(code: &'static str, subject: impl Into<String>, detail: impl Into<String>) -> ProposalProblem {
    ProposalProblem { code, subject: subject.into(), detail: detail.into() }
}

/// Every requirement id (`REQ-…-NNN`) mentioned in `text`, once each. The caller looks
/// these up with the platform before [`check_proposal`], which is synchronous.
pub fn requirement_ids_in(text: &str) -> BTreeSet<String> {
    static ANY_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"REQ-[A-Z][A-Z0-9]*(?:-[A-Z][A-Z0-9]*)*-\d+").expect("static regex"));
    ANY_ID.find_iter(text).map(|m| m.as_str().to_owned()).collect()
}

/// What the platform holds about requirement ids before the synchronous check: whether it
/// stands behind an id, and the accepted text it holds for it. Two lookups, one place, so a
/// caller cannot answer one question and silently leave the other to a default.
#[derive(Clone, Copy)]
pub struct RequirementCatalog<'a> {
    /// The id was issued by `allocate_requirement_ids` or is already projected for the System.
    pub issued: &'a dyn Fn(&str) -> bool,
    /// The accepted text of a requirement, rendered the way a delta's own text is. `None` when
    /// the platform holds no accepted text for it (reserved but never consolidated, or a
    /// requirement this very change adds).
    pub accepted_text: &'a dyn Fn(&str) -> Option<String>,
}

impl RequirementCatalog<'_> {
    /// A catalogue that only answers "does the platform stand behind this id", for callers that
    /// have no projection at hand. The fictional-delta check then has nothing to compare with,
    /// which is honest: it never reports a duplicate it did not actually see.
    pub fn issued_only(issued: &dyn Fn(&str) -> bool) -> RequirementCatalog<'_> {
        RequirementCatalog { issued, accepted_text: &|_| None }
    }
}

/// A text comparison that ignores the whitespace a hand edit leaves behind: trailing spaces per
/// line and blank lines at either end. Anything else -- wording, word order, a changed scenario --
/// is a real difference and stays one.
fn comparable(text: &str) -> String {
    text.lines().map(str::trim_end).collect::<Vec<_>>().join("\n").trim().to_string()
}

/// Every reason `files` is not a proposal a person should be asked to approve; empty when
/// it is. `id_issued` says whether the platform issued (or already stores) a requirement
/// id for this System.
pub fn check_proposal(files: &ProposalFiles<'_>, catalog: &RequirementCatalog<'_>) -> Vec<ProposalProblem> {
    let id_issued = catalog.issued;
    let mut problems = Vec::new();

    for (name, text) in [("intent.md", files.intent), ("proposal.md", files.proposal), ("design.md", files.design), ("tasks.md", files.tasks)] {
        if text.trim().is_empty() {
            problems.push(problem("missing_file", name, format!("{name} is empty")));
        }
    }
    // D-01 (REQ-SDEL-001): the classification a proposal declares governs what it must
    // carry, and it cannot route around the specification of new functionality. An absent
    // `change.yaml` is a `functional` change (the historical default).
    let class_file = if files.change.trim().is_empty() {
        Default::default()
    } else {
        match parse_change_class_file(files.change) {
            Ok(parsed) => parsed,
            Err(error) => {
                problems.push(problem("change_class_unreadable", "change.yaml", error));
                Default::default()
            }
        }
    };
    let class = class_file.change_class.clone().unwrap_or_else(|| "functional".to_owned());
    // REQ-SDEL-002: a correction says what it saw, what it expects, how to reproduce it, how far it
    // may reach and how it will be verified. The refs alone are the *identity* of the correction;
    // these are its evidence, and a missing one is refused rather than assumed.
    if class == "implementation_correction" {
        let artifacts = class_file.correction.clone().unwrap_or_default();
        let missing = artifacts.missing();
        if !missing.is_empty() {
            problems.push(problem(
                "correction_artifacts_missing",
                "change.yaml",
                format!(
                    "implementation_correction must declare correction.{}, all of observed/expected/reproduction/scope/verification are required",
                    missing.join(", correction.")
                ),
            ));
        }
    }
    // REQ-SDEL-002: a correction that cites the stable requirements it corrects needs no
    // normative delta -- not even a `specs/` stub. Every other class still does.
    let no_delta_correction = class == "implementation_correction" && !class_file.requirements.is_empty();
    if (files.specs.is_empty() || files.specs.iter().all(|(_, text)| text.trim().is_empty())) && !no_delta_correction {
        problems.push(problem("missing_file", "specs", "the change carries no spec delta"));
    }

    let everything = [files.intent, files.proposal, files.design, files.tasks].into_iter().chain(files.specs.iter().map(|(_, text)| *text)).collect::<Vec<_>>().join("\n").to_lowercase();
    for phrase in TEMPLATE_PHRASES {
        if everything.contains(phrase) {
            problems.push(problem("template_text", *phrase, "this is the platform's placeholder wording, not something written about this request"));
        }
    }

    // Requirements: an id the platform issued, a normative word, a scenario with WHEN and THEN.
    let mut requirement_ids: BTreeSet<String> = BTreeSet::new();
    let mut delta_requirements = 0usize;
    let mut added_requirements = 0usize;
    for (capability, text) in files.specs {
        let deltas = match parse_delta_file(capability, text) {
            Ok((deltas, _findings)) => deltas,
            Err(error) => {
                problems.push(problem("spec_unreadable", *capability, error.to_string()));
                continue;
            }
        };
        delta_requirements += deltas.iter().filter(|delta| delta.operation != ChangeOperation::Removed).count();
        added_requirements += deltas.iter().filter(|delta| delta.operation == ChangeOperation::Added).count();
        for delta in deltas.iter().filter(|delta| delta.operation != ChangeOperation::Removed) {
            let subject = if delta.requirement_key.starts_with("REQ-") { delta.requirement_key.clone() } else { delta.name.clone() };
            if !delta.requirement_key.starts_with("REQ-") {
                problems.push(problem("requirement_without_id", subject.clone(), format!("requirement {:?} has no `<!-- id: REQ-… -->` from allocate_requirement_ids", delta.name)));
            } else {
                requirement_ids.insert(delta.requirement_key.clone());
                if !id_issued(&delta.requirement_key) {
                    problems.push(problem("requirement_id_not_issued", subject.clone(), "the platform never issued this id: take ids from allocate_requirement_ids"));
                }
            }
            if !NORMATIVE.is_match(&delta.text) {
                problems.push(problem("requirement_without_normative_word", subject.clone(), "the requirement states no MUST, SHOULD or MAY"));
            }
            let scenarios: Vec<&str> = delta.text.split("#### Scenario:").skip(1).collect();
            if scenarios.is_empty() {
                problems.push(problem("requirement_without_scenario", subject.clone(), "the requirement has no `#### Scenario:`"));
            }
            for scenario in scenarios {
                if !(scenario.contains("WHEN") && scenario.contains("THEN")) {
                    problems.push(problem("scenario_without_when_then", subject.clone(), "a scenario needs both WHEN and THEN"));
                }
            }
            // REQ-SDEL-002: a `MODIFIED` delta that repeats the accepted requirement changes
            // nothing. It is the shape a correction used to take to slip past the delta rule, so
            // it is refused rather than stored as if it had amended the normative text.
            if delta.operation == ChangeOperation::Modified
                && let Some(accepted) = (catalog.accepted_text)(&delta.requirement_key)
                && comparable(&delta.text) == comparable(&accepted)
            {
                problems.push(problem(
                    "fictional_modified_delta",
                    subject.clone(),
                    "this MODIFIED delta repeats the accepted requirement word for word: it amends nothing, and a correction is declared with `change_class: implementation_correction`",
                ));
            }
        }
    }

    // D-01 (REQ-SDEL-001): the class rules below share the parsed file above.
    if class == "functional" && delta_requirements == 0 {
        problems.push(problem(
            "functional_without_delta",
            "change.yaml",
            "a functional change must carry a normative spec delta (`specs/<capability>/spec.md`); declare the class implementation_correction with requirement refs, or write the delta",
        ));
    }
    if class != "functional" && added_requirements > 0 {
        problems.push(problem(
            "classification_bypasses_specification",
            "change.yaml",
            format!("{class} cannot add requirements: new functionality is specified by a functional change, whatever repository_change.kind says"),
        ));
    }
    if class == "implementation_correction" && delta_requirements == 0 && class_file.requirements.is_empty() {
        problems.push(problem(
            "correction_without_refs",
            "change.yaml",
            "an implementation_correction without a delta must reference the stable requirements it corrects (`requirements: [{id: REQ-…, relation: corrects}]`)",
        ));
    }
    // REQ-SDEL-002: a correction points at *existing stable* requirement ids. A ref the platform
    // cannot vouch for is an id a model made up, and the correction it describes corrects nothing.
    for reference in &class_file.requirements {
        if !id_issued(&reference.id) {
            problems.push(problem(
                "correction_requirement_not_issued",
                "change.yaml",
                format!("{} is not a stable requirement id of this System: take it from get_requirement, not from memory", reference.id),
            ));
        }
    }

    // Tasks: content, a requirement served, proof, trap, dependencies that exist and do not loop.
    let tasks = match parse_tasks(files.tasks) {
        Ok(tasks) => tasks,
        Err(error) => {
            problems.push(problem("tasks_unreadable", "tasks.md", error.to_string()));
            Vec::new()
        }
    };
    if tasks.is_empty() && !files.tasks.trim().is_empty() {
        problems.push(problem("no_tasks", "tasks.md", "no `- [ ] N.M` checklist line was found"));
    }
    let numbers: BTreeSet<String> = tasks.iter().filter_map(|task| task.number.clone()).collect();
    for task in &tasks {
        let label = task.number.clone().unwrap_or_else(|| task.text.chars().take(40).collect());
        let lower = task.text.to_lowercase();
        let title = task.text.split(" (").next().unwrap_or(&task.text);
        if title.split_whitespace().count() < 4 {
            problems.push(problem("task_generic", label.clone(), "the task text is too short to say what is done"));
        }
        let refs: Vec<&str> = REQUIREMENT_REF.find_iter(&task.text).map(|m| m.as_str()).collect();
        if refs.is_empty() {
            problems.push(problem("task_without_requirement_ref", label.clone(), "name the requirement(s) this task serves (REQ-…)"));
        }
        for reference in refs {
            if !requirement_ids.contains(reference) && !id_issued(reference) {
                problems.push(problem("task_unknown_requirement_ref", label.clone(), format!("{reference} is neither in this change nor a requirement the platform knows")));
            }
        }
        if !(lower.contains("доказательство:") || lower.contains("evidence:")) {
            problems.push(problem("task_without_evidence", label.clone(), "state the proof: `доказательство: …`"));
        }
        if !(lower.contains("ловушка:") || lower.contains("trap:")) {
            problems.push(problem("task_without_trap", label.clone(), "state the trap: `ловушка: …`"));
        }
        // The reading of the clause is shared with adoption (`common::task_dependencies`), so what the validator
        // accepts is exactly what adoption turns into dependencies.
        if task.number.is_some() {
            for dependency in common::task_dependencies::declared_task_dependencies(&task.text) {
                if !numbers.contains(&dependency) {
                    problems.push(problem("task_unknown_dependency", label.clone(), format!("depends on {dependency}, which is not a task of this change")));
                }
            }
        }
    }
    // The cycles are found by the function adoption uses, so a proposal that passes here has no cycle to refuse there.
    for cycle in crate::declared_dependency_cycles(&tasks) {
        problems.push(problem("task_dependency_cycle", cycle.join(", "), format!("tasks {} depend, directly or through others, on each other", cycle.join(", "))));
    }
    problems
}

/// Check a proposal and resolve every task's repository against the scope that
/// will be written beside the proposal. The same resolver is used by adoption.
pub fn check_proposal_with_scope(
    files: &ProposalFiles<'_>,
    scope: &[TaskRepositoryScope],
    catalog: &RequirementCatalog<'_>,
) -> Vec<ProposalProblem> {
    let mut problems = check_proposal(files, catalog);
    if let Ok(tasks) = parse_tasks(files.tasks)
        && let Err(bindings) = resolve_task_repository_bindings(&tasks, scope)
    {
        for binding in bindings {
            let subject = format!("tasks.md:{}", binding.line_number);
            problems.push(problem("task_repository_binding", subject, binding.detail));
        }
    }
    problems
}

/// What a proposing run actually had in front of it: the messages of its conversation and
/// the files and requirements its own read tools returned. A source a requirement cites
/// must be in here (REQ-AAP-005): checking the *name* of a file would accept one the agent
/// never opened.
#[derive(Debug, Default, Clone)]
pub struct SourceLedger {
    /// `sequence` of each message event of the conversation.
    pub message_sequences: BTreeSet<i64>,
    /// `file:<path>` and `requirement:<REQ-…>` strings the run's read tools returned.
    pub seen: BTreeSet<String>,
}

/// Each requirement of the change must cite its sources on a `Источник: …` (or `Source: …`)
/// line, as `message:<sequence>`, `file:<path>` or `requirement:<REQ-…>`, and each cited
/// source must be one the run had.
pub fn check_sources(files: &ProposalFiles<'_>, ledger: &SourceLedger) -> Vec<ProposalProblem> {
    static SOURCE_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?im)^\s*(?:источник(?:и)?|sources?)\s*:\s*(.+?)\s*$").expect("static regex"));
    let mut problems = Vec::new();
    for (capability, text) in files.specs {
        let Ok((deltas, _)) = parse_delta_file(capability, text) else { continue };
        for delta in deltas.iter().filter(|delta| delta.operation != ChangeOperation::Removed) {
            let subject = if delta.requirement_key.starts_with("REQ-") { delta.requirement_key.clone() } else { delta.name.clone() };
            let cited: Vec<&str> = SOURCE_LINE.captures_iter(&delta.text).flat_map(|caps| caps.get(1).map(|m| m.as_str()).into_iter()).flat_map(|line| line.split(|c: char| c == ',' || c.is_whitespace())).filter(|token| !token.is_empty()).collect();
            if cited.is_empty() {
                problems.push(problem("requirement_without_source", subject, "cite where this requirement comes from: `Источник: message:<n>, file:<path>, requirement:<REQ-…>`"));
                continue;
            }
            for token in cited {
                let Some((kind, reference)) = token.split_once(':') else {
                    problems.push(problem("source_malformed", subject.clone(), format!("{token:?} is not `message:<n>`, `file:<path>` or `requirement:<REQ-…>`")));
                    continue;
                };
                match kind {
                    "message" => match reference.parse::<i64>() {
                        Ok(sequence) if ledger.message_sequences.contains(&sequence) => {}
                        _ => problems.push(problem("source_unknown_message", subject.clone(), format!("message {reference} is not a message of this conversation"))),
                    },
                    "file" | "requirement" => {
                        if !ledger.seen.contains(&format!("{kind}:{reference}")) {
                            problems.push(problem("source_not_seen", subject.clone(), format!("{kind} {reference} was not returned by any read tool of this run: read it first")));
                        }
                    }
                    _ => problems.push(problem("source_malformed", subject.clone(), format!("{token:?} is not `message:<n>`, `file:<path>` or `requirement:<REQ-…>`"))),
                }
            }
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEC: &str = "## ADDED Requirements\n\n### Requirement: Модель видна под ответом\n<!-- id: REQ-XYZ-001 -->\nСтраница разговора MUST показывать модель, которой дан ответ.\n\n#### Scenario: Ответ с моделью\n- **WHEN** explorer ответил\n- **THEN** под ответом видна модель\n\n### Requirement: Модель берётся из запуска\n<!-- id: REQ-XYZ-002 -->\nМодель MUST браться из запуска, а не подставляться вручную.\n\n#### Scenario: Смена модели\n- **WHEN** развёртывание сменило модель\n- **THEN** новый ответ показывает новую модель\n";
    const TASKS: &str = "# План\n\n## 1. Сервер\n\n- [ ] 1.1 Добавить модель запуска в событие ответа explorer'а (Sonnet; REQ-XYZ-002; доказательство: тест читает поле модели из события; ловушка: поле подставляется вручную)\n\n## 2. Страница\n\n- [ ] 2.1 Показать модель под ответом на странице разговора (Sonnet; зависит от 1.1; REQ-XYZ-001; доказательство: живой прогон показывает модель ответа; ловушка: страница берёт модель из настроек, а не из запуска)\n";

    fn issued(id: &str) -> bool {
        id.starts_with("REQ-XYZ-")
    }

    fn run(spec: &str, tasks: &str) -> Vec<ProposalProblem> {
        let scope = [TaskRepositoryScope { repository_id: uuid::Uuid::nil(), path: "fixture".into() }];
        run_with_scope(spec, tasks, &scope)
    }

    /// D-01: the same proposal under an explicit `change.yaml`.
    /// A correction that satisfies REQ-SDEL-002's whole contract: refs plus the five artifacts.
    const CORRECTION_WITH_ARTIFACTS: &str = "change_class: implementation_correction\nrequirements:\n  - id: REQ-XYZ-001\n    relation: corrects\ncorrection:\n  observed: \"модель ответа видна только админу\"\n  expected: \"модель ответа видна автору\"\n  reproduction: \"открыть ответ обычным пользователем\"\n  scope: \"crates/spec proposal_check\"\n  verification: \"red→green unit test\"\n";

    fn run_class(change: &str, spec: &str) -> Vec<ProposalProblem> {
        run_class_against("", change, spec)
    }

    /// The same check against a platform that already holds `accepted` as the text of
    /// `REQ-XYZ-001` -- the baseline a `MODIFIED` delta is compared with.
    fn run_class_against(accepted: &str, change: &str, spec: &str) -> Vec<ProposalProblem> {
        let accepted = accepted.to_owned();
        let accepted_text = move |id: &str| (!accepted.is_empty() && id == "REQ-XYZ-001").then(|| accepted.clone());
        let catalog = RequirementCatalog { issued: &issued, accepted_text: &accepted_text };
        let specs = [("model-display", spec)];
        let scope = [TaskRepositoryScope { repository_id: uuid::Uuid::nil(), path: "fixture".into() }];
        check_proposal_with_scope(
            &ProposalFiles { intent: "# Модель ответа\n", proposal: "# Почему\nЧеловек просит видеть модель.\n", design: "# Дизайн\nСобытие несёт модель.\n", tasks: TASKS, specs: &specs, change },
            &scope,
            &catalog,
        )
    }

    fn run_with_scope(spec: &str, tasks: &str, scope: &[TaskRepositoryScope]) -> Vec<ProposalProblem> {
        let specs = [("model-display", spec)];
        let catalog = RequirementCatalog::issued_only(&issued);
        check_proposal_with_scope(
            &ProposalFiles { intent: "# Модель ответа\n", proposal: "# Почему\nЧеловек просит видеть модель.\n", design: "# Дизайн\nСобытие несёт модель.\n", tasks, specs: &specs, change: "" },
            scope,
            &catalog,
        )
    }

    fn codes(problems: &[ProposalProblem]) -> Vec<&'static str> {
        problems.iter().map(|p| p.code).collect()
    }

    #[test]
    fn a_real_proposal_has_no_problems() {
        assert_eq!(run(SPEC, TASKS), vec![]);
    }

    /// D-01 (REQ-SDEL-001): the classification rules. Red until `change.yaml`
    /// and its delta rules exist in the validator.
    #[test]
    fn a_functional_change_without_a_delta_is_refused() {
        // No change.yaml at all is the historical default: functional.
        let found = run_class("", "");
        assert!(found.iter().any(|p| p.code == "functional_without_delta"), "{found:?}");
        let found = run("", TASKS);
        assert!(found.iter().any(|p| p.code == "functional_without_delta"), "{found:?}");
    }

    #[test]
    fn a_functional_change_with_a_delta_is_not_named_by_the_class_rules() {
        assert!(!run_class("", SPEC).iter().any(|p| p.code == "functional_without_delta"), "{:?}", run_class("", SPEC));
        assert!(!run_class("change_class: functional\n", SPEC).iter().any(|p| p.code == "functional_without_delta"));
    }

    #[test]
    fn a_nonfunctional_class_cannot_add_requirements() {
        let change = "change_class: operational\n";
        let found = run_class(change, SPEC);
        assert!(found.iter().any(|p| p.code == "classification_bypasses_specification"), "{found:?}");
        // A MODIFIED-only delta is not new functionality: technical improvement may carry it.
        let modified = SPEC.replace("## ADDED Requirements", "## MODIFIED Requirements");
        assert!(!run_class("change_class: technical_improvement\n", &modified).iter().any(|p| p.code == "classification_bypasses_specification"));
    }

    #[test]
    fn an_implementation_correction_needs_refs_when_it_has_no_delta() {
        let found = run_class("change_class: implementation_correction\n", "");
        assert!(found.iter().any(|p| p.code == "correction_without_refs"), "{found:?}");
        let with_refs = "change_class: implementation_correction\nrequirements:\n  - id: REQ-XYZ-001\n    relation: corrects\n";
        assert!(!run_class(with_refs, "").iter().any(|p| p.code == "correction_without_refs"), "{:?}", run_class(with_refs, ""));
    }

    /// REQ-SDEL-002: refs to existing requirements are the whole contract of a
    /// no-delta correction; it is accepted with no `specs/` file at all, and with
    /// the explicit no-normative-delta stub an adopted baseline may carry.
    #[test]
    fn an_implementation_correction_with_refs_is_accepted_without_a_normative_delta() {
        let with_refs = CORRECTION_WITH_ARTIFACTS;
        assert_eq!(run_class(with_refs, ""), vec![], "a no-delta correction with refs and artifacts must be accepted");
        let declared_none = "# model-display Specification\n\n> Normative delta: none.\n";
        assert_eq!(run_class(with_refs, declared_none), vec![], "the explicit no-delta stub must stay accepted");
    }

    /// REQ-SDEL-002: refs name the correction; the five artifacts are its evidence. A correction
    /// that cannot say how it is reproduced or verified is refused, and the refusal names every
    /// field it is missing rather than the first one.
    #[test]
    fn an_implementation_correction_without_its_artifacts_is_refused() {
        let only_refs = "change_class: implementation_correction\nrequirements:\n  - id: REQ-XYZ-001\n    relation: corrects\n";
        let found = run_class(only_refs, "");
        let problem = found.iter().find(|p| p.code == "correction_artifacts_missing").unwrap_or_else(|| panic!("{found:?}"));
        assert!(problem.detail.contains("observed") && problem.detail.contains("verification"), "{problem:?}");

        // A correction that declares the artifacts but leaves one blank is refused too: the field
        // being present is not the same as it saying something.
        let blank = CORRECTION_WITH_ARTIFACTS.replace("  verification: \"red→green unit test\"\n", "  verification: \"   \"\n");
        let found = run_class(&blank, "");
        let problem = found.iter().find(|p| p.code == "correction_artifacts_missing").unwrap_or_else(|| panic!("{found:?}"));
        assert!(problem.detail.contains("correction.verification") && !problem.detail.contains("correction.observed"), "{problem:?}");
    }

    /// REQ-SDEL-002: the correction names *existing stable* ids. A ref the platform cannot vouch
    /// for is a ref a model wrote from memory; it corrects nothing and is named as such.
    #[test]
    fn a_correction_referencing_an_id_the_platform_never_issued_is_refused() {
        let invented = CORRECTION_WITH_ARTIFACTS.replace("REQ-XYZ-001", "REQ-INVENTED-900");
        let found = run_class(invented.as_str(), "");
        let problem = found
            .iter()
            .find(|p| p.code == "correction_requirement_not_issued")
            .unwrap_or_else(|| panic!("{found:?}"));
        assert!(problem.detail.contains("REQ-INVENTED-900"), "{problem:?}");
    }

    /// REQ-SDEL-002: a `MODIFIED` delta that repeats the accepted requirement is the old way of
    /// passing the delta rule without amending anything. It is refused; a delta that does change
    /// the text is not.
    #[test]
    fn a_modified_delta_that_repeats_the_accepted_requirement_is_refused() {
        let accepted = "Страница разговора MUST показывать модель, которой дан ответ.\n\n#### Scenario: Ответ с моделью\n- **WHEN** explorer ответил\n- **THEN** под ответом видна модель";
        let repeating = format!("## MODIFIED Requirements\n\n### Requirement: Модель видна под ответом\n<!-- id: REQ-XYZ-001 -->\n{accepted}\n");
        let found = run_class_against(accepted, "change_class: implementation_correction\nrequirements:\n  - id: REQ-XYZ-001\n    relation: corrects\ncorrection:\n  observed: \"a\"\n  expected: \"b\"\n  reproduction: \"c\"\n  scope: \"d\"\n  verification: \"e\"\n", &repeating);
        assert!(codes(&found).contains(&"fictional_modified_delta"), "{found:?}");

        // The same delta with one changed sentence is a real amendment and stays accepted.
        let amended = repeating.replace("MUST показывать модель", "MUST показывать и модель");
        let found = run_class_against(accepted, "change_class: technical_improvement\n", &amended);
        assert!(!codes(&found).contains(&"fictional_modified_delta"), "{found:?}");
    }

    /// REQ-SDEL-001/002: only a correction with refs earns the no-delta exemption;
    /// a functional change without a delta is still refused, and a real normative
    /// delta on another class is still validated as before.
    #[test]
    fn a_normative_delta_is_still_required_and_validated_outside_the_correction_exemption() {
        assert!(run_class("", "").iter().any(|p| p.code == "functional_without_delta"));
        let with_refs_but_functional = "change_class: functional\nrequirements:\n  - id: REQ-XYZ-001\n    relation: touches\n";
        assert!(run_class(with_refs_but_functional, "").iter().any(|p| p.code == "functional_without_delta"));

        let violation = SPEC.replace("## ADDED Requirements", "## MODIFIED Requirements").replace(" MUST ", " ");
        for class in ["technical_improvement", "operational"] {
            let found = run_class(&format!("change_class: {class}\n"), &violation);
            assert!(found.iter().any(|p| p.code == "requirement_without_normative_word"), "{class}: {found:?}");
        }
    }

    #[test]
    fn an_unknown_class_is_refused_not_guessed() {
        let found = run_class("change_class: experimental\n", SPEC);
        assert!(found.iter().any(|p| p.code == "change_class_unreadable"), "{found:?}");
        // Refused outright: a class the platform cannot name is never silently re-read as one it can.
    }

    #[test]
    fn an_id_the_platform_never_issued_is_named() {
        let bad = SPEC.replace("REQ-XYZ-002", "REQ-OTHER-777");
        let found = run(&bad, &TASKS.replace("REQ-XYZ-002", "REQ-OTHER-777"));
        assert!(found.iter().any(|p| p.code == "requirement_id_not_issued" && p.subject == "REQ-OTHER-777"), "{found:?}");
    }

    #[test]
    fn a_requirement_without_an_id_is_named() {
        let bad = SPEC.replace("<!-- id: REQ-XYZ-001 -->\n", "");
        let found = run(&bad, TASKS);
        assert!(found.iter().any(|p| p.code == "requirement_without_id" && p.subject.contains("Модель видна под ответом")), "{found:?}");
    }

    #[test]
    fn a_requirement_without_a_scenario_or_a_normative_word_is_named() {
        let no_scenario = "## ADDED Requirements\n\n### Requirement: Модель видна\n<!-- id: REQ-XYZ-001 -->\nСтраница MUST показывать модель.\n";
        assert!(codes(&run(no_scenario, TASKS)).contains(&"requirement_without_scenario"));
        let no_word = SPEC.replace("MUST показывать", "показывает").replace("MUST браться", "берётся");
        assert!(codes(&run(&no_word, TASKS)).contains(&"requirement_without_normative_word"));
        let no_then = SPEC.replace("- **THEN** под ответом видна модель\n", "");
        assert!(codes(&run(&no_then, TASKS)).contains(&"scenario_without_when_then"));
    }

    #[test]
    fn no_tasks_and_generic_tasks_are_named() {
        assert!(codes(&run(SPEC, "# План\n")).contains(&"no_tasks"));
        let generic = "## 1. Работа\n\n- [ ] 1.1 Реализовать вертикальный срез GOAL-001\n- [ ] 1.2 Запустить repository-native validation\n";
        let found = run(SPEC, generic);
        assert!(codes(&found).contains(&"template_text"), "{found:?}");
    }

    #[test]
    fn malformed_repository_binding_is_rejected_by_the_real_proposal_checker() {
        let malformed = TASKS.replace("ловушка: поле подставляется вручную", "ловушка: поле подставляется вручную; репозиторий:");
        let found = run(SPEC, &malformed);
        assert!(found.iter().any(|p| p.code == "task_repository_binding" && p.subject == "tasks.md:5"), "{found:?}");
    }

    #[test]
    fn multi_repository_scope_rejects_unbound_lines_with_physical_line_numbers() {
        let scope = [
            TaskRepositoryScope { repository_id: uuid::Uuid::new_v4(), path: "services/api".into() },
            TaskRepositoryScope { repository_id: uuid::Uuid::new_v4(), path: "apps/web".into() },
        ];
        let found = run_with_scope(SPEC, TASKS, &scope);
        let binding_problems = found.iter().filter(|problem| problem.code == "task_repository_binding").collect::<Vec<_>>();
        assert_eq!(binding_problems.iter().map(|problem| problem.subject.as_str()).collect::<Vec<_>>(), ["tasks.md:5", "tasks.md:9"]);
    }

    #[test]
    fn out_of_scope_path_error_names_the_line_and_path() {
        let scope = [TaskRepositoryScope { repository_id: uuid::Uuid::new_v4(), path: "services/api".into() }];
        let tasks = TASKS.replace("ловушка: поле подставляется вручную", "ловушка: поле подставляется вручную; репозиторий: old/services-api");
        let found = run_with_scope(SPEC, &tasks, &scope);
        assert!(found.iter().any(|problem| problem.code == "task_repository_binding" && problem.subject == "tasks.md:5" && problem.detail.contains("old/services-api")), "{found:?}");
    }

    #[test]
    fn duplicate_scope_paths_are_rejected_as_ambiguous() {
        let scope = [
            TaskRepositoryScope { repository_id: uuid::Uuid::new_v4(), path: "services/api".into() },
            TaskRepositoryScope { repository_id: uuid::Uuid::new_v4(), path: "services/api".into() },
        ];
        let tasks = TASKS.replace("ловушка: поле подставляется вручную", "ловушка: поле подставляется вручную; репозиторий: services/api");
        let found = run_with_scope(SPEC, &tasks, &scope);
        assert!(found.iter().any(|problem| problem.code == "task_repository_binding" && problem.subject == "tasks.md:5" && problem.detail.contains("ambiguous")), "{found:?}");
    }

    #[test]
    fn a_task_needs_a_requirement_a_proof_and_a_trap() {
        let bare = "## 1. Работа\n\n- [ ] 1.1 Добавить модель запуска в событие ответа explorer'а (Sonnet)\n";
        let found = codes(&run(SPEC, bare));
        for code in ["task_without_requirement_ref", "task_without_evidence", "task_without_trap"] {
            assert!(found.contains(&code), "{code} in {found:?}");
        }
        let unknown = TASKS.replace("REQ-XYZ-001", "REQ-ZZZ-099");
        assert!(codes(&run(SPEC, &unknown)).contains(&"task_unknown_requirement_ref"));
    }

    #[test]
    fn a_dependency_on_a_task_that_does_not_exist_or_a_cycle_is_named() {
        let unknown = TASKS.replace("зависит от 1.1", "зависит от 9.9");
        assert!(codes(&run(SPEC, &unknown)).contains(&"task_unknown_dependency"));
        let cycle = TASKS.replace("(Sonnet; REQ-XYZ-002", "(Sonnet; зависит от 2.1; REQ-XYZ-002");
        let found = run(SPEC, &cycle);
        assert!(found.iter().any(|p| p.code == "task_dependency_cycle"), "{found:?}");
    }

    #[test]
    fn a_dependency_on_another_change_is_not_read_as_a_task_of_this_one() {
        let other = TASKS.replace("зависит от 1.1", "зависит от 1.1 и `other-change` 4.2");
        assert_eq!(run(SPEC, &other), vec![]);
    }

    #[test]
    fn the_platforms_own_placeholder_text_is_never_a_proposal() {
        let template_spec = "## ADDED Requirements\n\n### Requirement: Change сохраняет трассировку session\n<!-- id: REQ-XYZ-001 -->\nChange MUST сохранять трассировку session.\n\n#### Scenario: Трасса\n- **WHEN** change создан\n- **THEN** трасса сохранена\n";
        let found = run(template_spec, TASKS);
        assert!(codes(&found).contains(&"template_text"), "{found:?}");
    }

    fn ledger() -> SourceLedger {
        SourceLedger {
            message_sequences: [1, 3].into_iter().collect(),
            seen: ["file:apps/server/src/conversations.rs", "requirement:REQ-OLD-004"].into_iter().map(str::to_owned).collect(),
        }
    }

    fn with_source(source: &str) -> String {
        SPEC.replace("Страница разговора MUST показывать модель, которой дан ответ.\n", &format!("Страница разговора MUST показывать модель, которой дан ответ.\nИсточник: {source}\n")).replace(
            "Модель MUST браться из запуска, а не подставляться вручную.\n",
            &format!("Модель MUST браться из запуска, а не подставляться вручную.\nИсточник: {source}\n"),
        )
    }

    fn source_problems(spec: &str) -> Vec<ProposalProblem> {
        let specs = [("model-display", spec)];
        check_sources(&ProposalFiles { intent: "i", proposal: "p", design: "d", tasks: TASKS, specs: &specs, change: "" }, &ledger())
    }

    #[test]
    fn sources_the_run_really_had_are_accepted_in_every_form() {
        let good = with_source("message:1, file:apps/server/src/conversations.rs, requirement:REQ-OLD-004");
        assert_eq!(source_problems(&good), vec![]);
        assert_eq!(source_problems(&with_source("message:3")), vec![]);
    }

    #[test]
    fn a_requirement_with_no_source_line_is_named_even_when_another_requirement_has_one() {
        let one_only = SPEC.replace("Страница разговора MUST показывать модель, которой дан ответ.\n", "Страница разговора MUST показывать модель, которой дан ответ.\nИсточник: message:1\n");
        let found = source_problems(&one_only);
        assert!(found.iter().any(|p| p.code == "requirement_without_source" && p.subject == "REQ-XYZ-002"), "{found:?}");
        assert!(!found.iter().any(|p| p.subject == "REQ-XYZ-001"), "{found:?}");
    }

    #[test]
    fn a_source_that_is_not_in_the_grammar_is_named() {
        let found = source_problems(&with_source("вики компании"));
        assert!(found.iter().any(|p| p.code == "source_malformed"), "{found:?}");
    }

    #[test]
    fn a_message_that_is_not_in_the_conversation_is_named() {
        let found = source_problems(&with_source("message:99"));
        assert!(found.iter().any(|p| p.code == "source_unknown_message" && p.detail.contains("99")), "{found:?}");
    }

    /// The trap of the task: a path that exists in the repository is not a source unless
    /// the run's own tools returned it.
    #[test]
    fn a_file_or_requirement_the_run_never_saw_is_named() {
        let found = source_problems(&with_source("file:apps/server/src/never_opened.rs, requirement:REQ-OLD-005"));
        assert!(found.iter().any(|p| p.code == "source_not_seen" && p.detail.contains("never_opened.rs")), "{found:?}");
        assert!(found.iter().any(|p| p.code == "source_not_seen" && p.detail.contains("REQ-OLD-005")), "{found:?}");
    }
}
