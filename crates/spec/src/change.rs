//! `openspec/changes/<slug>/` (task 9b-1, `ARCHITECTURE.md` §4.15,
//! `tasks/phase-9-specification-traceability.md`). A change is `proposal.md`
//! (prose), `tasks.md` (a checklist), and `specs/<capability>/spec.md` (one
//! or more *delta* files carrying the operation as a heading — `## ADDED
//! Requirements`, `## MODIFIED Requirements`, `## REMOVED Requirements` —
//! over the exact same `### Requirement:`/`#### Scenario:` body shape
//! [`crate::parser`] already parses for a capability's own `spec.md`).
//!
//! **I/O-free, like [`crate::parser`].** This module hands the importer
//! (`apps/server/src/spec_import.rs`) structured data or a
//! [`ChangeParseError`] worth recording — it knows nothing about git or
//! Postgres. [`crate::store`] owns the projection
//! (`spec_change`/`spec_change_delta`/`spec_change_task`).
//!
//! # Reusing [`crate::parser`]'s machinery, not copying it
//!
//! A delta file's `### Requirement:`/`#### Scenario:`/`<!-- id: -->` shape
//! **is** a capability file's shape — same identity rule (D4), same
//! degrade-don't-refuse findings (D5's `MissingId`/`MisplacedId`/
//! `MalformedId`). [`parser::parse_document`] was factored out of
//! [`parser::parse`] specifically so this module could reuse it instead of
//! re-implementing the line scanner: it returns [`parser::ParsedDocument`],
//! whose [`parser::RequirementGroup`]s are the `## `-heading-delimited runs
//! parser.rs's own scanner already produces — a capability file has one
//! meaningful group (`## Requirements`); a delta file has up to three, and
//! *which* group a requirement landed in **is** its ADDED/MODIFIED/REMOVED
//! operation. [`parse_delta_file`] below does nothing but that mapping.
//!
//! # No existence check on `requirement_key` — by design (D9)
//!
//! An `ADDED` delta is *by definition* about a requirement the System's
//! specs do not have yet; `MODIFIED`/`REMOVED` can just as legitimately be
//! projected before the push that would satisfy them (a change is drafted
//! before it lands), or reference a requirement that is later renamed.
//! `spec_change_delta.requirement_key` is therefore a plain `TEXT` link by
//! stable id, never a foreign key into `spec_requirement`, and this module
//! performs no existence check — a dangling reference is normal, not an
//! error. Where the id is entirely absent from the delta text at all, the
//! same [`parser::FindingKind::MissingId`]/`MisplacedId`/`MalformedId`
//! degrade-don't-refuse handling already applies (the requirement still
//! projects, under a provisional key) — real drift detection is 9f's job,
//! not this one's.
//!
//! # Identity is the slug, never the directory basename
//!
//! An archived change lives at `openspec/changes/archive/<YYYY-MM-DD>-
//! <slug>/` (the 9a-2 spike's own finding, confirmed by running
//! `openspec archive` for real — see `tasks/phase-9-context.md`). The date
//! prefix is an archival fact, not part of the change's identity: getting
//! this wrong would make an archived change look like a *different* change
//! from the one that was active. [`parse_archived_dir_name`] is the one
//! place that peels the prefix off; the importer must call it rather than
//! ever treating an archive subdirectory's raw basename as a slug.

use crate::parser::{self, Finding, ParseError, Requirement};
use crate::task_line::{parse_task_line, TaskFields};
use regex::Regex;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use std::sync::LazyLock;

/// Same order-of-magnitude tripwire as [`crate::parser::MAX_FILE_BYTES`] —
/// a change's prose files are small and hand- or agent-authored.
pub const MAX_PROPOSAL_BYTES: usize = 1024 * 1024;
pub const MAX_TASKS_BYTES: usize = 1024 * 1024;
/// Per change, not per System — a tripwire against a corrupt or hostile
/// `tasks.md`, never a ceiling a real change is expected to approach.
pub const MAX_TASKS: usize = 2_000;

/// A change directory's own name, or the slug half of an archived one —
/// `openspec/changes/<slug>/` and its delta capability directories
/// (`openspec/changes/<slug>/specs/<capability>/`) are both path segments
/// from an attacker-controlled git tree, so both get the same shape check
/// `crate::parser::CAPABILITY_ID` already applies to a plain capability
/// directory. Delta capability keys are validated for free inside
/// [`parser::parse_document`] itself; this one is for the slug, which
/// never goes through that function.
static SLUG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9._-]{0,127}$").expect("static regex"));

/// `<YYYY-MM-DD>-<slug>`, exactly the shape `openspec archive` emits.
static ARCHIVED_DIR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\d{4}-\d{2}-\d{2})-(.+)$").expect("static regex"));

/// `- [ ] 1.1 Some task` / `- [x] 1.1 Some task` — the checkbox and
/// everything after it. Tolerant of `[X]` too.
static TASK_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^-\s*\[( |x|X)\]\s*(.*)$").expect("static regex"));
/// A leading `1.1 ` / `2.10 ` ordinal on a task line, split from its text.
static TASK_NUMBER_PREFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\d+(?:\.\d+)*)\s+(.*)$").expect("static regex"));

// ---------------------------------------------------------------------
// Model
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ChangeOperation {
    Added,
    Modified,
    Removed,
}

impl ChangeOperation {
    fn from_heading(heading: &str) -> Option<Self> {
        match heading {
            "ADDED Requirements" => Some(Self::Added),
            "MODIFIED Requirements" => Some(Self::Modified),
            "REMOVED Requirements" => Some(Self::Removed),
            _ => None,
        }
    }
}

/// One requirement carried by one `openspec/changes/<slug>/specs/
/// <capability>/spec.md` file. `requirement_key` is [`Requirement::id`]'s
/// own string — stable (`REQ-...`) when the delta text carries a
/// correctly-placed `<!-- id: -->`, provisional (`PROV-...`) otherwise;
/// either way it is never checked for existence here (this module's own
/// doc, D9).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChangeDelta {
    pub capability_key: String,
    pub requirement_key: String,
    pub operation: ChangeOperation,
    pub name: String,
    /// The requirement's body plus every scenario's own heading and body,
    /// verbatim — `spec_change_delta` has no equivalent of
    /// `spec_scenario`, so a scenario's text has nowhere else to live
    /// (this module's own doc). Deliberately excludes the `<!-- id: -->`
    /// comment itself (that is `requirement_key`) and the `### Requirement:`
    /// heading (that is `name`), matching `spec_requirement.text`'s own
    /// convention of not re-embedding what a sibling column already holds.
    pub text: String,
}

/// One `- [ ]`/`- [x]` line from `tasks.md`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChangeTask {
    /// One-based physical line where this checklist item starts.
    #[serde(skip)]
    pub line_number: usize,
    /// The `## <heading>` this task fell under (e.g. `"1. Implementation"`,
    /// verbatim), or `None` for a checkbox with no group heading above it.
    pub section: Option<String>,
    /// The leading ordinal (`"1.1"`), when the line carries one.
    pub number: Option<String>,
    /// The line exactly as stored (after the checkbox and the number) --
    /// the source `fields` is computed from, never altered by it.
    pub text: String,
    pub done: bool,
    /// Computed from `text` at construction (REQ-SVW-001); not stored.
    #[serde(flatten)]
    pub fields: TaskFields,
    /// User-reported: the checklist a human reads (this type) and the
    /// real, adopted `agent_task` queue an implementation repository
    /// runs against were two disconnected views of the same fact, with
    /// no way for a caller to line one item up with the other. `None`
    /// from the pure parser (`parse_tasks`, no database involved --
    /// there is no stable id to give yet); `Some(spec_change_task.id)`
    /// when read back from the store (`SpecStore::get_change`), the same
    /// id `agent_task.spec_change_task_id` points at once a task is
    /// adopted -- see `apps/server::spec_api::SpecChangeAdoptedTaskResponse`'s
    /// own `spec_change_task_id`, the field this is meant to be joined
    /// against.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<uuid::Uuid>,
}

impl ChangeTask {
    /// The one place a task is built, so the structured fields always come
    /// from the same reading of `text` -- REST and MCP cannot diverge.
    pub fn new(section: Option<String>, number: Option<String>, text: String, done: bool, id: Option<uuid::Uuid>) -> Self {
        Self::new_at_line(section, number, text, done, id, 0)
    }

    fn new_at_line(section: Option<String>, number: Option<String>, text: String, done: bool, id: Option<uuid::Uuid>, line_number: usize) -> Self {
        let fields = parse_task_line(&text);
        Self { section, number, text, done, fields, id, line_number }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedProposal {
    /// A leading `# <Title>` line, if `proposal.md` carries one — the real
    /// tool's own template does not emit one (confirmed by generating a
    /// real change with `@fission-ai/openspec@1.11.0` and reading
    /// `show --json`, which reports the change's own directory name as
    /// its `title`), so this is commonly `None`; kept for the same reason
    /// a capability's own `# <Title>` is optional-but-honoured.
    pub title: Option<String>,
    /// `proposal.md`, byte-for-byte — `spec_change.proposal` is documented
    /// as "the raw proposal.md", not a structured breakdown of its `##
    /// Why`/`## What Changes`/`## Impact` sections.
    pub raw: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ChangeParseError {
    #[error(transparent)]
    Document(#[from] ParseError),
    #[error("`### Requirement: {requirement:?}` appears before any `## ADDED/MODIFIED/REMOVED Requirements` heading")]
    RequirementOutsideOperationSection { requirement: String },
    #[error("`## {heading}` is not a recognised change-delta operation (expected `ADDED Requirements`, `MODIFIED Requirements`, or `REMOVED Requirements`)")]
    UnrecognizedOperationHeading { heading: String },
    #[error("tasks.md declares {actual} checklist items, over the {limit} limit")]
    TooManyTasks { limit: usize, actual: usize },
}

fn check_size(content: &str, limit: usize) -> Result<(), ParseError> {
    if content.len() > limit {
        return Err(ParseError::TooLarge { limit_bytes: limit, actual_bytes: content.len() });
    }
    Ok(())
}

// ---------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------

/// A change directory's own name is its slug when it is a safe path
/// segment and not the reserved `archive` directory.
pub fn is_valid_slug(name: &str) -> bool {
    name != "archive" && SLUG.is_match(name)
}

/// Peels the `<YYYY-MM-DD>-` prefix off an `openspec/changes/archive/`
/// entry, returning `(archived_date, slug)` — `None` if `name` isn't that
/// shape at all (not a date prefix, or the remainder isn't a safe slug).
/// **The identity is the returned slug, never `name` itself** — see this
/// module's own doc.
pub fn parse_archived_dir_name(name: &str) -> Option<(chrono::NaiveDate, String)> {
    let caps = ARCHIVED_DIR.captures(name)?;
    let date = chrono::NaiveDate::parse_from_str(&caps[1], "%Y-%m-%d").ok()?;
    let slug = caps[2].to_string();
    is_valid_slug(&slug).then_some((date, slug))
}

/// `proposal.md` — kept verbatim (`spec_change.proposal`); the only
/// structure extracted is an optional leading `# ` title line.
pub fn parse_proposal(content: &str) -> Result<ParsedProposal, ChangeParseError> {
    check_size(content, MAX_PROPOSAL_BYTES)?;
    let title = content.lines().map(str::trim).find(|l| !l.is_empty()).and_then(|l| l.strip_prefix("# ")).map(|s| s.trim().to_string());
    Ok(ParsedProposal { title, raw: content.to_string() })
}

/// The platform-owned `scope.yaml` of a change (`repositories: [{repo_id}]`),
/// in the order it declares. Kept in one place so the importer, the proposal
/// submission and the adoption fence agree on what the file means.
///
/// An absent file (`None` from Git) is a change with no declared scope, not
/// an invalid one: the importer keeps that valid so a draft can be projected
/// before planning is complete.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChangeScopeFile {
    #[serde(default)]
    repositories: Vec<ChangeScopeRepository>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChangeScopeRepository {
    repo_id: Uuid,
}

/// Parses `scope.yaml`. Refuses unknown keys (the importer used to) and a
/// repository listed twice -- the latter would make one tasks.md line's
/// position ambiguous.
pub fn parse_scope_file(content: &str) -> Result<Vec<Uuid>, String> {
    let parsed: ChangeScopeFile = serde_yaml::from_str(content).map_err(|error| error.to_string())?;
    let mut repository_ids = Vec::with_capacity(parsed.repositories.len());
    for repository in parsed.repositories {
        if repository_ids.contains(&repository.repo_id) {
            return Err(format!("scope.yaml lists repository {} more than once", repository.repo_id));
        }
        repository_ids.push(repository.repo_id);
    }
    Ok(repository_ids)
}

/// Renders the `scope.yaml` a proposal writes, one repository per declared
/// position.
pub fn render_scope_file(repositories: &[Uuid]) -> String {
    let mut out = String::from("repositories:\n");
    for repo_id in repositories {
        out.push_str(&format!("  - repo_id: {repo_id}\n"));
    }
    out
}

/// D-01 (REQ-SDEL-001): the platform-owned `change.yaml` of a change — its
/// class and its direct requirement references. An absent file means
/// `functional` (the historical default), never an unclassified change.
#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ChangeClassFile {
    #[serde(default)]
    pub change_class: Option<String>,
    #[serde(default)]
    pub requirements: Vec<ChangeRequirementRef>,
    /// REQ-SDEL-002: the structured evidence an `implementation_correction` must carry. It lives
    /// in the same versioned `change.yaml` as the classification (OpenSpec is the source of truth;
    /// the database only projects it), so a correction is described where a reader already looks.
    #[serde(default)]
    pub correction: Option<CorrectionArtifacts>,
}

/// The five fields a correction owes a reader who has to trust it: what happens now, what should
/// happen, how to see it happen, where the correction may reach, and how it will be verified.
/// Every one is required — a correction that cannot say how to reproduce or verify itself is a
/// wish, not an implementation correction.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CorrectionArtifacts {
    #[serde(default)]
    pub observed: Option<String>,
    #[serde(default)]
    pub expected: Option<String>,
    #[serde(default)]
    pub reproduction: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub verification: Option<String>,
}

impl CorrectionArtifacts {
    /// The fields this correction leaves blank, in the contract's own order.
    pub fn missing(&self) -> Vec<&'static str> {
        [
            ("observed", &self.observed),
            ("expected", &self.expected),
            ("reproduction", &self.reproduction),
            ("scope", &self.scope),
            ("verification", &self.verification),
        ]
        .into_iter()
        .filter(|(_, value)| value.as_deref().map(str::trim).unwrap_or_default().is_empty())
        .map(|(name, _)| name)
        .collect()
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangeRequirementRef {
    pub id: String,
    pub relation: String,
}

pub const CHANGE_CLASSES: &[&str] =
    &["functional", "implementation_correction", "technical_improvement", "operational"];
pub const CHANGE_REQUIREMENT_RELATIONS: &[&str] = &["implements", "corrects", "touches"];

/// Parses `change.yaml`. Refuses unknown keys and unknown class/relation
/// words: a classification the platform cannot name would silently weaken
/// the delta rules it is meant to trigger.
pub fn parse_change_class_file(content: &str) -> Result<ChangeClassFile, String> {
    let parsed: ChangeClassFile = serde_yaml::from_str(content).map_err(|error| error.to_string())?;
    if let Some(class) = &parsed.change_class
        && !CHANGE_CLASSES.contains(&class.as_str())
    {
        return Err(format!(
            "change.yaml declares unknown change_class {class:?}; use one of {CHANGE_CLASSES:?}"
        ));
    }
    for requirement in &parsed.requirements {
        if !CHANGE_REQUIREMENT_RELATIONS.contains(&requirement.relation.as_str()) {
            return Err(format!(
                "change.yaml declares unknown relation {:?} for {}; use implements, corrects or touches",
                requirement.relation, requirement.id
            ));
        }
    }
    Ok(parsed)
}

/// Renders the `change.yaml` a proposal writes for a declared class.
pub fn render_change_class_file(class: &str, requirements: &[ChangeRequirementRef]) -> String {
    let mut out = format!("change_class: {class}\n");
    if !requirements.is_empty() {
        out.push_str("requirements:\n");
        for requirement in requirements {
            out.push_str(&format!("  - id: {}\n    relation: {}\n", requirement.id, requirement.relation));
        }
    }
    out
}

/// One `openspec/changes/<slug>/specs/<capability_key>/spec.md` — the
/// delta file for one capability. Reuses [`parser::parse_document`] (this
/// module's own doc) and maps each `## ADDED/MODIFIED/REMOVED
/// Requirements` group onto a [`ChangeOperation`]. A requirement appearing
/// before any such heading, or under an unrecognised one, is a
/// [`ChangeParseError`] — there is no honest operation to project it
/// under. Returns the findings [`parser::parse_document`] collected too
/// (D5's degrade-don't-refuse machinery still applies to a delta's own
/// `<!-- id: -->` comments) so a caller can surface them even though this
/// slice does not yet persist them (no column exists for that on
/// `spec_change_delta` — see `tasks/phase-9-context.md`'s 9b-1 section).
pub fn parse_delta_file(capability_key: &str, content: &str) -> Result<(Vec<ChangeDelta>, Vec<Finding>), ChangeParseError> {
    let doc = parser::parse_document(capability_key, content)?;
    let mut deltas = Vec::new();
    for group in doc.groups {
        if group.requirements.is_empty() {
            // An empty group carries nothing to misattribute -- including
            // the implicit leading group when the file opens directly on
            // a recognised heading, which is the ordinary case.
            continue;
        }
        if group.heading.is_empty() {
            return Err(ChangeParseError::RequirementOutsideOperationSection { requirement: group.requirements[0].name.clone() });
        }
        let Some(operation) = ChangeOperation::from_heading(&group.heading) else {
            return Err(ChangeParseError::UnrecognizedOperationHeading { heading: group.heading });
        };
        for requirement in group.requirements {
            let text = render_delta_text(&requirement);
            deltas.push(ChangeDelta { capability_key: capability_key.to_string(), requirement_key: requirement.id.as_str().to_string(), operation, name: requirement.name, text });
        }
    }
    Ok((deltas, doc.findings))
}

/// The requirement's own body plus every scenario's heading and body,
/// joined into the one blob `spec_change_delta.text` stores — see
/// [`ChangeDelta::text`]'s own doc for why scenarios are folded in here
/// rather than kept as their own rows.
pub(crate) fn render_delta_text(requirement: &Requirement) -> String {
    let mut out = String::new();
    if !requirement.text.is_empty() {
        out.push_str(&requirement.text);
    }
    for scenario in &requirement.scenarios {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str("#### Scenario: ");
        out.push_str(&scenario.name);
        if !scenario.text.is_empty() {
            out.push('\n');
            out.push_str(&scenario.text);
        }
    }
    out
}

/// `tasks.md` — a flat checklist, not identity-sensitive the way
/// requirements are (no D4/D5 concerns), so parsing here is best-effort:
/// only `## ` headings and `- [ ]`/`- [x]` lines are recognised, and
/// anything else (blank lines, prose, a stray comment) is silently
/// ignored rather than rejected. A checkbox line with no text after it is
/// dropped too — there is nothing to project. An indented line directly
/// under a checkbox continues that item (joined with a space): the
/// `rules.tasks` convention wraps the long metadata group, and cutting the
/// text at the first physical line lost its dependencies and trap.
pub fn parse_tasks(content: &str) -> Result<Vec<ChangeTask>, ChangeParseError> {
    check_size(content, MAX_TASKS_BYTES)?;
    // (section, number, text, done) -- a task is only built once its end is known.
    type Pending = (Option<String>, Option<String>, String, bool, usize);
    fn flush(pending: &mut Option<Pending>, tasks: &mut Vec<ChangeTask>) -> Result<(), ChangeParseError> {
        let Some((section, number, text, done, line_number)) = pending.take() else { return Ok(()) };
        if tasks.len() >= MAX_TASKS {
            return Err(ChangeParseError::TooManyTasks { limit: MAX_TASKS, actual: tasks.len() + 1 });
        }
        tasks.push(ChangeTask::new_at_line(section, number, text, done, None, line_number));
        Ok(())
    }
    let mut tasks = Vec::new();
    let mut pending: Option<Pending> = None;
    let mut section: Option<String> = None;
    for (line_index, raw_line) in content.lines().enumerate() {
        let trimmed = raw_line.trim();
        if let Some(rest) = trimmed.strip_prefix("## ") {
            flush(&mut pending, &mut tasks)?;
            let text = rest.trim();
            section = (!text.is_empty()).then(|| text.to_string());
            continue;
        }
        let Some(caps) = TASK_LINE.captures(trimmed) else {
            match pending.as_mut() {
                Some(p) if raw_line.starts_with(char::is_whitespace) && !trimmed.is_empty() => {
                    p.2.push(' ');
                    p.2.push_str(trimmed);
                }
                _ => flush(&mut pending, &mut tasks)?,
            }
            continue;
        };
        flush(&mut pending, &mut tasks)?;
        let done = caps[1].eq_ignore_ascii_case("x");
        let rest = caps[2].trim();
        let (number, text) = match TASK_NUMBER_PREFIX.captures(rest) {
            Some(n) => (Some(n[1].to_string()), n[2].trim().to_string()),
            None => (None, rest.to_string()),
        };
        if text.is_empty() {
            continue;
        }
        pending = Some((section.clone(), number, text, done, line_index + 1));
    }
    flush(&mut pending, &mut tasks)?;
    Ok(tasks)
}
