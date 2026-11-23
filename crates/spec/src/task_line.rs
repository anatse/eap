//! Structured reading of one `tasks.md` checklist line (REQ-SVW-001).
//!
//! The project's `rules.tasks` convention puts the metadata of a task in the
//! first top-level parenthesised group of the line, `;`-separated:
//!
//! ```text
//! - [ ] 2.1 Description (Sonnet; REQ-X-001; зависит от 1.1; доказательство: …; ловушка: …). Проверки: `evidence/x.md`.
//! ```
//!
//! There is no formal grammar — order and wording differ between changes — so
//! the reading is tolerant (design D2-A): every `;` segment is matched against
//! the known shapes, and **a segment that matches none stays in the
//! description** instead of being dropped. A malformed repository segment is
//! retained as a distinct field error so callers can reject it. The fields
//! are computed from the stored line at read time (D1-A); nothing is persisted.

use regex::Regex;
use serde::Serialize;
use std::sync::LazyLock;

static REQ_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"REQ-[A-Z][A-Z0-9]*-\d+").unwrap());
static TASK_NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+(?:\.\d+)+|\d+").unwrap());
static EVIDENCE_PATH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"evidence/[\w./\-]+").unwrap());
/// A model segment opens with a capitalised word, optionally an `A → B` chain.
static MODEL_HEAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Z][A-Za-z0-9.\-]*(?:\s*→\s*[A-Z][A-Za-z0-9.\-]*)*").unwrap());
static EVIDENCE_LABEL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(?:проверки и red/green|evidence)\s*:").unwrap());

/// The fields read from one task line. `description` is the line with every
/// recognised part removed; everything else is what was removed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, schemars::JsonSchema)]
pub struct TaskFields {
    pub description: String,
    /// Repository path declared by the task's metadata segment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository_path: Option<String>,
    /// Malformed text beginning with `репозиторий:`; retained for validation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository_binding_error: Option<String>,
    /// The model the line *declares* — a claim in text, not the model that ran.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// What follows the model name in its segment ("явный выбор пользователя …").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_note: Option<String>,
    pub requirements: Vec<String>,
    /// Task numbers of the same change.
    pub depends_on: Vec<String>,
    /// `evidence/…` paths, in order of appearance.
    pub evidence: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proof: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trap: Option<String>,
    /// Scenarios the line names with `сценарий:`; empty when it names none (the task then proves the scenarios of
    /// its requirements that declare a check).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub scenarios: Vec<ScenarioRef>,
    /// A `сценарий:` segment that does not read as `REQ-ID «name»`; kept so adoption blocks the task instead of
    /// silently proving something else.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scenario_error: Option<String>,
}

/// A scenario a task line names with `сценарий: REQ-X-001 «Scenario name»` (scenario-evidence-contract REQ-SEC-001).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
pub struct ScenarioRef {
    pub requirement_id: String,
    pub name: String,
}

/// Reads the value of a `сценарий:` segment: one requirement id and the scenario name in guillemets.
fn parse_scenario_ref(value: &str) -> Option<ScenarioRef> {
    let value = value.trim();
    let id = REQ_ID.find(value).filter(|m| m.start() == 0)?;
    let rest = value[id.end()..].trim();
    let name = rest.strip_prefix('«')?.strip_suffix('»')?.trim();
    (!name.is_empty() && !name.contains(['«', '»'])).then(|| ScenarioRef { requirement_id: id.as_str().to_string(), name: name.to_string() })
}

/// A repository participating in the task's change scope. `path` is the
/// repository path as it exists in the scope declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskRepositoryScope {
    pub repository_id: uuid::Uuid,
    pub path: String,
}

/// One invalid repository binding, anchored to the physical tasks.md line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskRepositoryBindingProblem {
    pub line_number: usize,
    pub path: Option<String>,
    pub detail: String,
}

/// Resolved repository for one parsed checklist item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskRepositoryBinding {
    /// Zero-based index in the `ChangeTask` slice passed to the resolver.
    pub task_index: usize,
    pub line_number: usize,
    pub repository_id: uuid::Uuid,
}

/// Resolve each task against repository scope using the rules shared by
/// proposal validation and adoption. A single-repository scope supplies the
/// default for unbound lines.
pub fn resolve_task_repository_bindings(
    tasks: &[crate::ChangeTask],
    scope: &[TaskRepositoryScope],
) -> Result<Vec<TaskRepositoryBinding>, Vec<TaskRepositoryBindingProblem>> {
    let mut problems = Vec::new();
    let mut bindings = Vec::with_capacity(tasks.len());
    for (task_index, task) in tasks.iter().enumerate() {
        let line_number = task.line_number;
        if let Some(error) = &task.fields.repository_binding_error {
            problems.push(TaskRepositoryBindingProblem {
                line_number,
                path: None,
                detail: format!("malformed repository binding: {error}"),
            });
            continue;
        }
        let Some(path) = &task.fields.repository_path else {
            if scope.len() > 1 {
                problems.push(TaskRepositoryBindingProblem {
                    line_number,
                    path: None,
                    detail: format!(
                        "repository binding is required when the change has multiple repositories -- name the line's repository by its path in the parenthesized group, e.g. 'репозиторий: <path>'; one of: {}",
                        scope.iter().map(|repository| repository.path.as_str()).collect::<Vec<_>>().join(", ")
                    ),
                });
            } else if let Some(repository) = scope.first() {
                bindings.push(TaskRepositoryBinding { task_index, line_number, repository_id: repository.repository_id });
            } else {
                problems.push(TaskRepositoryBindingProblem { line_number, path: None, detail: "the change scope has no repositories".into() });
            }
            continue;
        };
        let matches = scope.iter().filter(|repository| repository.path == *path).collect::<Vec<_>>();
        match matches.as_slice() {
            [] => problems.push(TaskRepositoryBindingProblem {
                line_number,
                path: Some(path.clone()),
                detail: format!("repository path {path:?} is outside the change scope"),
            }),
            [repository] => bindings.push(TaskRepositoryBinding { task_index, line_number, repository_id: repository.repository_id }),
            _ => problems.push(TaskRepositoryBindingProblem {
                line_number,
                path: Some(path.clone()),
                detail: format!("repository path {path:?} is ambiguous within the change scope"),
            }),
        }
    }
    if problems.is_empty() { Ok(bindings) } else { Err(problems) }
}

/// Top-level `( … )` groups outside backticks, as byte ranges including the parens.
fn paren_groups(text: &str) -> Vec<(usize, usize)> {
    let mut groups = Vec::new();
    let (mut depth, mut start, mut in_code) = (0usize, 0usize, false);
    for (i, c) in text.char_indices() {
        match c {
            '`' => in_code = !in_code,
            '(' if !in_code => {
                if depth == 0 {
                    start = i;
                }
                depth += 1;
            }
            ')' if !in_code && depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    groups.push((start, i + 1));
                }
            }
            _ => {}
        }
    }
    groups
}

/// Splits on `;` outside backticks and nested parens.
fn split_segments(inner: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut in_code, mut from) = (0usize, false, 0usize);
    for (i, c) in inner.char_indices() {
        match c {
            '`' => in_code = !in_code,
            '(' if !in_code => depth += 1,
            ')' if !in_code => depth = depth.saturating_sub(1),
            ';' if !in_code && depth == 0 => {
                out.push(&inner[from..i]);
                from = i + 1;
            }
            _ => {}
        }
    }
    out.push(&inner[from..]);
    out.into_iter().map(str::trim).filter(|s| !s.is_empty()).collect()
}

fn lower_starts(segment: &str, prefix: &str) -> bool {
    segment.to_lowercase().starts_with(prefix)
}

fn is_metadata_group(inner: &str) -> bool {
    let lower = inner.to_lowercase();
    if REQ_ID.is_match(inner)
        || [
            "зависит от",
            "без зависимостей",
            "доказательство:",
            "ловушка:",
            "репозиторий:",
            "сценарий:",
        ]
            .iter()
            .any(|m| lower.contains(m))
    {
        return true;
    }
    // "(Sonnet; …)" / "(Opus → Sonnet)": a model word opening a multi-part group.
    inner.contains(';') && MODEL_HEAD.is_match(inner.trim())
}

/// Words and punctuation that carry no content on their own.
fn is_residue(text: &str) -> bool {
    text.chars().all(|c| c.is_whitespace() || matches!(c, ',' | '.' | ';' | ':' | '–' | '—' | '-' | '`')) || text.trim() == "и"
}

/// "2.4–2.7" -> 2.4, 2.5, 2.6, 2.7: only a range inside one group (same prefix).
fn expand_range(item: &str) -> Option<Vec<String>> {
    let (from, to) = item.split_once('–').or_else(|| item.split_once('-'))?;
    let (from, to) = (from.trim(), to.trim());
    let (prefix, first) = from.rsplit_once('.')?;
    let (to_prefix, last) = to.rsplit_once('.')?;
    let (first, last): (u32, u32) = (first.parse().ok()?, last.parse().ok()?);
    (prefix == to_prefix && first <= last && last - first < 50).then(|| (first..=last).map(|n| format!("{prefix}.{n}")).collect())
}

fn push_unique(list: &mut Vec<String>, value: String) {
    if !list.contains(&value) {
        list.push(value);
    }
}

fn collect_evidence(text: &str, into: &mut Vec<String>) {
    for m in EVIDENCE_PATH.find_iter(text) {
        push_unique(into, m.as_str().trim_end_matches('.').to_string());
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Open {
    None,
    Proof,
    Trap,
}

/// Reads the fields of one task line (the text after the checkbox and the number).
pub fn parse_task_line(text: &str) -> TaskFields {
    let mut fields = TaskFields::default();
    let group = paren_groups(text).into_iter().find(|&(s, e)| is_metadata_group(&text[s + 1..e - 1]));
    // Older lines skip the parentheses: "Description; зависит от 1.1; доказательство: …".
    // Read that shape only when a later segment is unmistakably a field.
    let bare: Option<usize> = match group {
        Some(_) => None,
        None => {
            let segments = split_segments(text);
            let marked = segments.iter().skip(1).any(|s| {
                [
                    "зависит от",
                    "без зависимостей",
                    "доказательство:",
                    "ловушка:",
                    "репозиторий:",
                ]
                    .iter()
                    .any(|k| lower_starts(s, k))
            });
            marked.then(|| text.find(';').unwrap_or(text.len()))
        }
    };
    let (head, tail) = match (group, bare) {
        (Some((s, e)), _) => (&text[..s], &text[e..]),
        (None, Some(cut)) => (&text[..cut], ""),
        (None, None) => (text, ""),
    };
    let field_source = match (group, bare) {
        (Some((s, e)), _) => Some(&text[s + 1..e - 1]),
        (None, Some(cut)) => Some(&text[(cut + 1).min(text.len())..]),
        (None, None) => None,
    };
    let mut kept: Vec<String> = Vec::new();

    if let Some(source) = field_source {
        let mut open = Open::None;
        // A bare line has no model segment: its first piece is the description.
        let model_slot = if bare.is_some() { usize::MAX } else { 0 };
        for (index, segment) in split_segments(source).into_iter().enumerate() {
            if lower_starts(segment, "репозиторий:") {
                let value = segment["репозиторий:".len()..].trim();
                let mut paths = value.split_whitespace();
                match (paths.next(), paths.next()) {
                    (Some(path), None)
                        if fields.repository_path.is_none()
                            && fields.repository_binding_error.is_none() =>
                    {
                        fields.repository_path = Some(path.to_string());
                    }
                    _ => {
                        fields.repository_path = None;
                        fields.repository_binding_error =
                            Some(match fields.repository_binding_error.take() {
                                Some(previous) => format!("{previous}; {segment}"),
                                None => segment.to_string(),
                            });
                    }
                }
                open = Open::None;
            } else if lower_starts(segment, "сценарий:") {
                open = Open::None;
                match parse_scenario_ref(&segment[segment.find(':').unwrap() + 1..]) {
                    Some(reference) => {
                        if !fields.scenarios.contains(&reference) {
                            fields.scenarios.push(reference);
                        }
                    }
                    None => {
                        fields.scenario_error = Some(match fields.scenario_error.take() {
                            Some(previous) => format!("{previous}; {segment}"),
                            None => segment.to_string(),
                        });
                    }
                }
            } else if lower_starts(segment, "доказательство:") {
                fields.proof = Some(segment[segment.find(':').unwrap() + 1..].trim().to_string());
                open = Open::Proof;
            } else if lower_starts(segment, "ловушка:") {
                fields.trap = Some(segment[segment.find(':').unwrap() + 1..].trim().to_string());
                open = Open::Trap;
            } else if lower_starts(segment, "без зависимостей") {
                open = Open::None;
            } else if lower_starts(segment, "зависит от") {
                open = Open::None;
                let rest = segment["зависит от".len()..].trim();
                // Items are whole task numbers; anything else ("design.md §5",
                // a change slug) is not a dependency on a task and stays visible.
                let mut other: Vec<&str> = Vec::new();
                for item in rest.split(',').flat_map(|part| part.split(" и ")).map(str::trim).filter(|i| !i.is_empty()) {
                    if TASK_NUMBER.find(item).is_some_and(|m| m.as_str() == item) {
                        push_unique(&mut fields.depends_on, item.to_string());
                    } else if let Some(range) = expand_range(item) {
                        for n in range {
                            push_unique(&mut fields.depends_on, n);
                        }
                    } else if item != "ничего" {
                        other.push(item);
                    }
                }
                if !other.is_empty() {
                    kept.push(format!("зависит от {}", other.join(", ")));
                }
            } else if (lower_starts(segment, "evidence") || lower_starts(segment, "проверки и red/green")) && EVIDENCE_PATH.is_match(segment) {
                open = Open::None;
                collect_evidence(segment, &mut fields.evidence);
                let leftover = EVIDENCE_LABEL.replace_all(&EVIDENCE_PATH.replace_all(segment, ""), "").to_string();
                if !is_residue(&leftover) {
                    kept.push(segment.to_string());
                }
            } else if segment.starts_with("REQ-") {
                open = Open::None;
                for m in REQ_ID.find_iter(segment) {
                    push_unique(&mut fields.requirements, m.as_str().to_string());
                }
                let leftover = REQ_ID.replace_all(segment, "");
                if !is_residue(&leftover) {
                    kept.push(leftover.trim().trim_matches(',').trim().to_string());
                }
            } else if index == model_slot && MODEL_HEAD.is_match(segment) {
                let name = MODEL_HEAD.find(segment).unwrap();
                fields.model = Some(name.as_str().to_string());
                let note = segment[name.end()..].trim_start_matches(|c: char| c.is_whitespace() || c == '—' || c == '–' || c == '-' || c == ':' || c == ',').trim();
                if !note.is_empty() {
                    fields.model_note = Some(note.to_string());
                }
            } else {
                // Not a field of its own: a continuation of an open proof/trap, else kept.
                match open {
                    Open::Proof => fields.proof = Some(format!("{}; {segment}", fields.proof.take().unwrap_or_default())),
                    Open::Trap => fields.trap = Some(format!("{}; {segment}", fields.trap.take().unwrap_or_default())),
                    Open::None => kept.push(segment.to_string()),
                }
            }
        }
    }

    // After the group: `Проверки и red/green: `evidence/x.md`.` — peel the references, keep other prose.
    let mut tail_rest = tail.to_string();
    if EVIDENCE_PATH.is_match(tail) {
        collect_evidence(tail, &mut fields.evidence);
        tail_rest = EVIDENCE_LABEL.replace_all(&EVIDENCE_PATH.replace_all(tail, ""), "").to_string();
    }

    let mut description = head.trim_end().to_string();
    if !kept.is_empty() {
        description.push_str(&format!(" ({})", kept.join("; ")));
    }
    let tail_rest = tail_rest.trim();
    if !is_residue(tail_rest) {
        description.push(' ');
        description.push_str(tail_rest);
    }
    let description = description.trim().to_string();
    fields.description = if description.is_empty() { text.trim().to_string() } else { description };
    fields
}
