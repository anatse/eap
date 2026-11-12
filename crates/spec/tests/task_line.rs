//! REQ-SVW-001: structured fields of a `tasks.md` line.
//!
//! Every test reads the repository's own `openspec/changes/**/tasks.md`
//! through the real `parse_tasks` (IMPLEMENTATION_PRINCIPLES §4b): no line
//! is copied into this file.

use spec::{parse_tasks, ChangeTask};
use std::path::{Path, PathBuf};

fn repo_openspec_changes() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../openspec/changes")
}

/// `(file label, tasks)` for every live and archived change.
fn real_tasks() -> Vec<(String, Vec<ChangeTask>)> {
    let root = repo_openspec_changes();
    let mut dirs: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(&root).unwrap().flatten() {
        let path = entry.path();
        if path.file_name().is_some_and(|n| n == "archive") {
            dirs.extend(std::fs::read_dir(&path).unwrap().flatten().map(|e| e.path()));
        } else {
            dirs.push(path);
        }
    }
    let mut out = Vec::new();
    for dir in dirs {
        let file = dir.join("tasks.md");
        let Ok(content) = std::fs::read_to_string(&file) else { continue };
        let tasks = parse_tasks(&content).unwrap_or_else(|e| panic!("{} must parse: {e}", file.display()));
        out.push((dir.file_name().unwrap().to_string_lossy().into_owned(), tasks));
    }
    assert!(out.len() > 30, "the repository's real changes were not found under {}", root.display());
    out
}

fn all_real(f: impl Fn(&str, &ChangeTask)) {
    for (change, tasks) in real_tasks() {
        for task in &tasks {
            f(&change, task);
        }
    }
}

#[test]
fn every_real_line_with_a_dependency_clause_yields_dependencies() {
    let checked = std::cell::Cell::new(0);
    all_real(|change, task| {
        // The clause as the convention writes it inside the metadata group: "; зависит от <number>".
        if has_numbered_clause(&task.text.to_lowercase()) {
            checked.set(checked.get() + 1);
            let clause = clause_of(&task.text.to_lowercase());
            if (clause.contains('–') || clause.contains('…')) && task.fields.depends_on.is_empty() {
                // A range across sections ("2.1–4.4") needs the whole task list to expand: it stays visible instead.
                assert!(task.fields.description.contains(&clause), "{change} {:?}: range clause {clause:?} lost", task.number);
            } else {
                assert!(!task.fields.depends_on.is_empty(), "{change} {:?}: dependency clause not extracted from {:?}", task.number, task.text);
            }
        }
    });
    assert!(checked.get() > 100, "too few real dependency clauses found ({}): the test is not reading the real files", checked.get());
}

/// The "зависит от …" clause up to the next `;` or `)`.
fn clause_of(lower: &str) -> String {
    let at = lower.find("зависит от ").unwrap();
    lower[at..].split([';', ')']).next().unwrap().trim().to_string()
}

fn has_numbered_clause(lower: &str) -> bool {
    ["(зависит от ", "; зависит от "].iter().any(|m| lower.find(m).is_some_and(|at| lower[at + m.len()..].chars().next().is_some_and(|c| c.is_ascii_digit())))
}

#[test]
fn a_dependency_is_a_task_number_of_the_same_change_never_a_tail() {
    for (change, tasks) in real_tasks() {
        let numbers: Vec<&str> = tasks.iter().filter_map(|t| t.number.as_deref()).collect();
        for task in &tasks {
            for dep in &task.fields.depends_on {
                assert!(dep.chars().all(|c| c.is_ascii_digit() || c == '.'), "{change} {:?}: dependency {dep:?} is not a task number", task.number);
                assert!(numbers.contains(&dep.as_str()), "{change} {:?}: dependency {dep:?} names no task of this change", task.number);
            }
        }
    }
}

#[test]
fn extracting_a_field_removes_it_from_the_description() {
    // Older lines carry free-prose status notes after the metadata group;
    // such prose is unrecognised on purpose (D2-A) and may mention a REQ id
    // again. What must hold everywhere: each extracted value left the description.
    all_real(|change, task| {
        let f = &task.fields;
        for value in f.requirements.iter().chain(&f.evidence) {
            let (in_text, in_description) = (task.text.matches(value.as_str()).count(), f.description.matches(value.as_str()).count());
            assert!(in_description < in_text, "{change} {:?}: {value} was extracted but not removed from {:?}", task.number, f.description);
        }
        assert!(!f.description.is_empty(), "{change} {:?}: empty description", task.number);
    });
}

#[test]
fn the_noisiest_real_change_has_a_clean_description_on_every_line() {
    // REQ-SVW-001 / acceptance: ai-product-lifecycle-workbench is the case the page is judged on.
    for (change, tasks) in real_tasks().into_iter().filter(|(c, _)| c == "ai-product-lifecycle-workbench" || c == "spec-reading-view") {
        assert!(tasks.len() >= 5);
        for task in &tasks {
            let d = &task.fields.description;
            for noise in ["evidence/", "REQ-", "доказательство:", "ловушка:", "Luna", "Sonnet", "Opus", "Haiku"] {
                assert!(!d.contains(noise), "{change} {:?}: {noise:?} left in {d:?}", task.number);
            }
        }
    }
}

#[test]
fn nothing_is_lost_every_extracted_value_and_the_source_line_stay_available() {
    all_real(|change, task| {
        for req in &task.fields.requirements {
            assert!(task.text.contains(req.as_str()), "{change}: {req} not from the line");
        }
        for ev in &task.fields.evidence {
            assert!(task.text.contains(ev.as_str()), "{change}: {ev} not from the line");
        }
        // The description never grows beyond the source plus the " (…)" wrapper of kept fragments.
        assert!(task.fields.description.len() <= task.text.len() + 4, "{change} {:?}: description longer than its source", task.number);
    });
}

#[test]
fn a_dependency_stops_at_the_semicolon_on_the_real_trap_line() {
    // The line the design names: "зависит от 2.2; visits синхронно …".
    let (_, tasks) = real_tasks().into_iter().find(|(c, _)| c == "ai-product-lifecycle-workbench").unwrap();
    let task = tasks.iter().find(|t| t.text.contains("visits синхронно")).expect("the real trap line exists in the repository");
    assert_eq!(task.fields.depends_on, vec!["2.2".to_string()], "the tail after `;` leaked into the dependencies");
    assert!(task.fields.description.contains("visits синхронно"), "the unrecognised fragment must stay in the description");
    assert!(task.fields.trap.is_some() && task.fields.proof.is_some());
}

#[test]
fn the_model_is_taken_as_declared_and_its_note_is_kept_apart() {
    let (_, tasks) = real_tasks().into_iter().find(|(c, _)| c == "ai-product-lifecycle-workbench").unwrap();
    let first = &tasks[0];
    assert_eq!(first.fields.model.as_deref(), Some("Luna"));
    assert!(first.fields.model_note.as_deref().is_some_and(|n| n.contains("явный выбор пользователя")));
    assert_eq!(first.fields.requirements, vec!["REQ-PLW-001".to_string()]);
    assert_eq!(first.fields.evidence, vec!["evidence/ai-product-lifecycle-workbench-1-1.md".to_string()]);
    assert!(first.fields.depends_on.is_empty());
    assert!(!first.fields.description.contains("Luna") && !first.fields.description.contains("Sonnet"));
}

#[test]
fn text_that_fits_no_field_stays_in_the_description() {
    let tasks = parse_tasks("- [ ] 1.1 Do it (nothing recognisable here; and neither here)\n- [ ] 1.2 Plain line without a group\n").unwrap();
    assert_eq!(tasks[0].fields.description, tasks[0].text);
    assert_eq!(tasks[1].fields.description, "Plain line without a group");
    assert!(tasks[0].fields.depends_on.is_empty() && tasks[0].fields.model.is_none());
}

#[test]
fn repository_binding_is_extracted_and_invalid_bindings_remain_visible() {
    let bound = parse_tasks(
        "- [ ] 1.1 Build API (Sonnet; репозиторий: services/api; REQ-TRB-001)\n",
    )
    .unwrap();
    let fields = &bound[0].fields;
    assert_eq!(fields.repository_path.as_deref(), Some("services/api"));
    assert!(fields.repository_binding_error.is_none());
    assert_eq!(fields.model.as_deref(), Some("Sonnet"));
    assert!(!fields.description.contains("репозиторий:"));
    assert!(!fields.description.contains("services/api"));

    let repository_only = parse_tasks("- [ ] 1.1 Build API (репозиторий: services/api)\n").unwrap();
    assert_eq!(
        repository_only[0].fields.repository_path.as_deref(),
        Some("services/api")
    );
    assert!(repository_only[0].fields.model.is_none());

    let unbound = parse_tasks("- [ ] 1.2 Build UI (Sonnet; REQ-TRB-001)\n").unwrap();
    assert!(unbound[0].fields.repository_path.is_none());
    assert!(unbound[0].fields.repository_binding_error.is_none());

    for (line, expected) in [
        ("- [ ] 1.3 Broken (репозиторий:)\n", "репозиторий:"),
        (
            "- [ ] 1.4 Broken (репозиторий: services/api services/web)\n",
            "services/api services/web",
        ),
    ] {
        let task = parse_tasks(line).unwrap();
        assert!(task[0].fields.repository_path.is_none());
        let error = task[0]
            .fields
            .repository_binding_error
            .as_deref()
            .expect("malformed repository binding must be distinguishable");
        assert!(
            error.contains(expected),
            "{error:?} must identify {expected:?}"
        );
        assert!(!task[0].fields.description.contains("репозиторий:"));
    }

    let combined = parse_tasks(
        "- [ ] 1.5 Build API (Sonnet; репозиторий: services/api; зависит от 1.2; REQ-TRB-001)\n",
    )
    .unwrap();
    let fields = &combined[0].fields;
    assert_eq!(fields.repository_path.as_deref(), Some("services/api"));
    assert_eq!(fields.depends_on, vec!["1.2"]);
    assert_eq!(fields.model.as_deref(), Some("Sonnet"));
    assert!(!fields.description.contains("репозиторий:"));
}

/// scenario-evidence-contract 1.2 (REQ-SEC-001): the `сценарий:` segment, read by the real `parse_tasks` from a real
/// `tasks.md` file, not from a string typed in the test.
#[test]
fn a_scenario_segment_names_requirement_and_scenario_and_a_broken_one_is_kept_as_an_error() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/scenario-field/tasks.md");
    let tasks = parse_tasks(&std::fs::read_to_string(path).unwrap()).unwrap();
    let line = |number: &str| tasks.iter().find(|task| task.number.as_deref() == Some(number)).unwrap_or_else(|| panic!("line {number}"));
    let names = |number: &str| line(number).fields.scenarios.iter().map(|s| (s.requirement_id.as_str(), s.name.as_str())).collect::<Vec<_>>();

    assert_eq!(names("1.1"), [("REQ-X-001", "Названный сценарий")]);
    assert_eq!(line("1.1").fields.requirements, ["REQ-X-001"]);
    assert_eq!(line("1.1").fields.proof.as_deref(), Some("тест"), "the field does not swallow its neighbours");
    assert!(!line("1.1").fields.description.contains("сценарий"), "a recognised field leaves the description");
    assert_eq!(names("1.2"), [("REQ-X-001", "Первый"), ("REQ-X-002", "Второй сценарий с пробелами")]);
    assert_eq!(line("1.2").fields.depends_on, ["1.1"]);
    assert!(names("1.3").is_empty() && line("1.3").fields.scenario_error.is_none());
    for broken in ["1.4", "1.5"] {
        assert!(names(broken).is_empty(), "{broken}: a malformed segment names no scenario");
        assert!(line(broken).fields.scenario_error.as_deref().is_some_and(|e| e.starts_with("сценарий:")), "{broken}: kept as an error");
    }
}
