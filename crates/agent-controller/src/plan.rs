//! agent-coding-iteration REQ-ACI-010: the tactical edit plan a `plan` stage returns, and the
//! platform's check of it before any edit runs.
//!
//! A plan answers one question: which places, inside the area the platform already collected
//! (REQ-ACI-009), change to do the task that was already set. It is a list of places -- file,
//! symbol, what to change -- and nothing else: it cannot split the task or reword it, because the
//! structure has no room for that. Every place must name a file that exists in the area and a
//! symbol that exists in that file.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Most places one plan may name; a task that needs more is too large for one attempt (REQ-ACI-012).
pub const MAX_PLAN_PLACES: usize = 8;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PlanPlace {
    pub file: String,
    pub symbol: String,
    pub change: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PlanProblem {
    /// The reply holds no plan the platform can read.
    Unreadable(String),
    Empty,
    TooManyPlaces { found: usize, max: usize },
    /// A place has no description of the change.
    ChangeMissing { file: String },
    /// The file does not exist in the checkout.
    FileMissing { file: String },
    /// The file exists but the platform's area (REQ-ACI-009) does not contain it.
    OutsideScope { file: String },
    SymbolMissing { file: String, symbol: String },
}

impl fmt::Display for PlanProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable(why) => write!(f, "the reply holds no readable plan: {why}"),
            Self::Empty => write!(f, "the plan names no place"),
            Self::TooManyPlaces { found, max } => write!(f, "the plan names {found} places, at most {max} are allowed"),
            Self::ChangeMissing { file } => write!(f, "the place in {file} has no description of the change"),
            Self::FileMissing { file } => write!(f, "file {file} does not exist"),
            Self::OutsideScope { file } => write!(f, "file {file} is outside the area found for this task"),
            Self::SymbolMissing { file, symbol } => write!(f, "symbol {symbol} does not exist in {file}"),
        }
    }
}

/// Reads the plan out of a model reply: a JSON array of places, or an object with a `places`
/// array, bare or inside a fenced block or after a sentence of prose. Unknown fields are refused --
/// that is how a plan is kept from carrying a re-split of the task.
pub fn parse_plan(reply: &str) -> Result<Vec<PlanPlace>, PlanProblem> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Envelope {
        places: Vec<PlanPlace>,
    }
    fn plan_of(value: serde_json::Value) -> Result<Vec<PlanPlace>, String> {
        match value {
            serde_json::Value::Array(_) => serde_json::from_value(value).map_err(|e| e.to_string()),
            serde_json::Value::Object(_) => serde_json::from_value::<Envelope>(value).map(|e| e.places).map_err(|e| e.to_string()),
            _ => Err("the JSON is neither a list of places nor an object with `places`".into()),
        }
    }
    // Candidates in order of trust: the reply itself, fenced blocks, then any JSON value that
    // starts at a `[` or `{`. The first candidate that is a valid plan wins; when none is, the
    // problem of the first one that was JSON at all is reported.
    let mut texts: Vec<&str> = vec![reply.trim()];
    for (index, part) in reply.split("```").enumerate() {
        if index % 2 == 1 {
            texts.push(part.strip_prefix("json").unwrap_or(part).trim());
        }
    }
    let mut first_error: Option<String> = None;
    let mut try_value = |value: serde_json::Value| match plan_of(value) {
        Ok(places) => Some(places),
        Err(why) => {
            first_error.get_or_insert(why);
            None
        }
    };
    for text in texts {
        if let Some(places) = serde_json::from_str::<serde_json::Value>(text).ok().and_then(&mut try_value) {
            return Ok(places);
        }
    }
    // Only outermost values: once a value at `at` parsed, what lies inside it is not a candidate of
    // its own -- an object with a stray `tasks` key must not lose it by yielding its inner array.
    let mut skip_until = 0;
    for (at, _) in reply.match_indices(['[', '{']) {
        if at < skip_until {
            continue;
        }
        let mut values = serde_json::Deserializer::from_str(&reply[at..]).into_iter::<serde_json::Value>();
        if let Some(Ok(value)) = values.next() {
            skip_until = at + values.byte_offset();
            if let Some(places) = try_value(value) {
                return Ok(places);
            }
        }
    }
    Err(PlanProblem::Unreadable(first_error.unwrap_or_else(|| "no JSON found".into())))
}

/// Where the checkout's files are read from.
pub trait SourceView {
    /// The file's text, `None` when it does not exist.
    fn read(&self, file: &str) -> Option<String>;
}

/// Every problem of `places`, empty when the plan may run. `scope` is the area the platform
/// collected; when it is empty (the task cites no file the platform could read) only existence
/// is checked.
pub fn check_plan(places: &[PlanPlace], scope: &[String], view: &impl SourceView) -> Vec<PlanProblem> {
    if places.is_empty() {
        return vec![PlanProblem::Empty];
    }
    let mut problems = Vec::new();
    if places.len() > MAX_PLAN_PLACES {
        problems.push(PlanProblem::TooManyPlaces { found: places.len(), max: MAX_PLAN_PLACES });
    }
    for place in places {
        let file = place.file.as_str();
        if place.change.trim().is_empty() {
            problems.push(PlanProblem::ChangeMissing { file: file.to_owned() });
        }
        // A path that leaves the checkout is treated as a file that is not there.
        let text = repository_relative(file).then(|| view.read(file)).flatten();
        let Some(text) = text else {
            problems.push(PlanProblem::FileMissing { file: file.to_owned() });
            continue;
        };
        if !scope.is_empty() && !in_area(scope, file) {
            problems.push(PlanProblem::OutsideScope { file: file.to_owned() });
            continue;
        }
        if !symbol_in(&text, &place.symbol) {
            problems.push(PlanProblem::SymbolMissing { file: file.to_owned(), symbol: place.symbol.clone() });
        }
    }
    problems
}

fn repository_relative(path: &str) -> bool {
    !path.is_empty() && !path.starts_with('/') && !path.contains('\\') && path.split('/').all(|part| !part.is_empty() && part != "..")
}

/// Whether `file` is inside the area `scope`. An entry is either one file or a directory: REQ-ACI-009 gives a task that
/// names a workspace member (`model-core`) the member's directory, so a plan may enter any file under it without the
/// area having to list every source file of the crate.
fn in_area(scope: &[String], file: &str) -> bool {
    scope.iter().any(|known| match known.strip_suffix('/') {
        Some(directory) => file.strip_prefix(directory).is_some_and(|rest| rest.starts_with('/') && rest.len() > 1),
        None => known == file,
    })
}

/// The last name of `symbol` (`Worker::run` -> `run`, `run()` -> `run`) stands in `text` as a whole word.
fn symbol_in(text: &str, symbol: &str) -> bool {
    let name = symbol.split('(').next().unwrap_or("").rsplit(['.', '#', '/']).next().unwrap_or("");
    let name = name.rsplit("::").next().unwrap_or("").trim();
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return false;
    }
    let word = |c: char| c.is_alphanumeric() || c == '_';
    text.match_indices(name).any(|(at, _)| !text[..at].chars().next_back().is_some_and(word) && !text[at + name.len()..].chars().next().is_some_and(word))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn place(file: &str, symbol: &str, change: &str) -> PlanPlace {
        PlanPlace { file: file.into(), symbol: symbol.into(), change: change.into() }
    }

    struct Files(HashMap<&'static str, &'static str>);
    impl SourceView for Files {
        fn read(&self, file: &str) -> Option<String> {
            self.0.get(file).map(|text| (*text).to_owned())
        }
    }

    fn checkout() -> Files {
        Files(HashMap::from([
            ("src/a.rs", "pub fn render_task_context() {}\nimpl Worker { fn run(&self) {} }\n"),
            ("src/b.rs", "struct Plan;\n"),
            ("src/outside.rs", "fn elsewhere() {}\n"),
            ("crates/model-core/src/usage.rs", "fn normalize_usage() {}\n"),
        ]))
    }

    #[test]
    fn a_plan_is_read_from_bare_json_a_fence_or_prose() {
        let bare = r#"[{"file":"src/a.rs","symbol":"render_task_context","change":"show the plan"}]"#;
        let wrapped = format!("{{\"places\": {bare}}}");
        let fenced = format!("Here is the plan:\n```json\n{bare}\n```\nDone.");
        let prose = format!("I will change one place. {wrapped} That is all.");
        for reply in [bare.to_owned(), wrapped, fenced, prose] {
            assert_eq!(parse_plan(&reply).unwrap(), vec![place("src/a.rs", "render_task_context", "show the plan")], "{reply}");
        }
    }

    #[test]
    fn a_reply_without_a_plan_or_with_a_task_split_is_unreadable() {
        assert!(matches!(parse_plan("I think we should refactor everything."), Err(PlanProblem::Unreadable(_))));
        assert!(matches!(parse_plan("[{\"file\":\"a\",\"symbol\":\"s\"}]"), Err(PlanProblem::Unreadable(_))), "a place without `change` is not a place");
        // No room for a re-split of the task: unknown fields are refused, not ignored.
        let split = r#"{"places":[{"file":"src/a.rs","symbol":"run","change":"x","new_task":"do something else"}]}"#;
        assert!(matches!(parse_plan(split), Err(PlanProblem::Unreadable(_))));
        let with_tasks = r#"{"places":[{"file":"src/a.rs","symbol":"run","change":"x"}],"tasks":["1. a","2. b"]}"#;
        assert!(matches!(parse_plan(with_tasks), Err(PlanProblem::Unreadable(_))));
    }

    #[test]
    fn a_plan_over_existing_files_and_symbols_inside_the_area_has_no_problem() {
        let scope = vec!["src/a.rs".to_owned(), "src/b.rs".to_owned()];
        let plan = [place("src/a.rs", "render_task_context", "show it"), place("src/a.rs", "Worker::run", "call it"), place("src/b.rs", "Plan", "add a field")];
        assert_eq!(check_plan(&plan, &scope, &checkout()), Vec::new());
    }

    /// The scenario of REQ-ACI-010: a function the file does not have.
    #[test]
    fn a_symbol_the_file_does_not_have_is_named_in_the_problem() {
        let scope = vec!["src/a.rs".to_owned()];
        let problems = check_plan(&[place("src/a.rs", "no_such_function", "x")], &scope, &checkout());
        assert_eq!(problems, vec![PlanProblem::SymbolMissing { file: "src/a.rs".into(), symbol: "no_such_function".into() }]);
        assert!(problems[0].to_string().contains("no_such_function"));
    }

    #[test]
    fn a_symbol_that_is_only_part_of_a_longer_name_does_not_exist() {
        let scope = vec!["src/a.rs".to_owned()];
        let problems = check_plan(&[place("src/a.rs", "render_task", "x")], &scope, &checkout());
        assert_eq!(problems.len(), 1, "{problems:?}");
    }

    #[test]
    fn a_file_under_a_named_workspace_member_directory_is_inside_the_area() {
        // REQ-ACI-009: a task that names a workspace member (`model-core`) instead of one path has a directory in its
        // area; a plan may enter any existing file under it, and still not a file outside it.
        let scope = vec!["crates/model-core/".to_owned()];
        assert_eq!(check_plan(&[place("crates/model-core/src/usage.rs", "normalize_usage", "normalize here")], &scope, &checkout()), Vec::new());
        assert_eq!(
            check_plan(&[place("src/outside.rs", "elsewhere", "x")], &scope, &checkout()),
            vec![PlanProblem::OutsideScope { file: "src/outside.rs".into() }]
        );
    }

    #[test]
    fn a_missing_file_and_a_file_outside_the_area_are_different_problems() {
        let scope = vec!["src/a.rs".to_owned()];
        let plan = [place("src/gone.rs", "x", "y"), place("src/outside.rs", "elsewhere", "y"), place("../etc/passwd", "x", "y")];
        let problems = check_plan(&plan, &scope, &checkout());
        assert_eq!(
            problems,
            vec![
                PlanProblem::FileMissing { file: "src/gone.rs".into() },
                PlanProblem::OutsideScope { file: "src/outside.rs".into() },
                PlanProblem::FileMissing { file: "../etc/passwd".into() },
            ]
        );
    }

    #[test]
    fn without_an_area_only_existence_is_checked() {
        let plan = [place("src/outside.rs", "elsewhere", "y")];
        assert_eq!(check_plan(&plan, &[], &checkout()), Vec::new());
        assert_eq!(check_plan(&[place("src/gone.rs", "x", "y")], &[], &checkout()).len(), 1);
    }

    #[test]
    fn an_empty_plan_a_bloated_plan_and_an_empty_change_are_problems() {
        let scope = vec!["src/a.rs".to_owned()];
        assert_eq!(check_plan(&[], &scope, &checkout()), vec![PlanProblem::Empty]);
        let many: Vec<PlanPlace> = (0..9).map(|_| place("src/a.rs", "render_task_context", "x")).collect();
        assert!(check_plan(&many, &scope, &checkout()).contains(&PlanProblem::TooManyPlaces { found: 9, max: MAX_PLAN_PLACES }));
        assert_eq!(check_plan(&[place("src/a.rs", "render_task_context", "  ")], &scope, &checkout()), vec![PlanProblem::ChangeMissing { file: "src/a.rs".into() }]);
    }
}
