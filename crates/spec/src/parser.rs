//! `openspec/specs/<capability>/spec.md` → [`Capability`] (task 9a-3).
//!
//! Line-driven rather than AST-driven, on purpose: the format *is*
//! headings, the real tool parses it the same tolerant way (its own
//! `show --json` hands back requirement bodies as raw text, not
//! structured markdown), and a full markdown parser would invent
//! structure the tool itself does not honour.
//!
//! # The ID association rule, and why it is this one
//!
//! **D4** carries a requirement's stable identity in the file as
//! `<!-- id: REQ-REL-001 -->`. The 9a-2 spike established by running
//! `@fission-ai/openspec@1.11.0` that the tool preserves such a comment
//! verbatim — through `validate --strict` *and* through `archive`, which
//! rewrites the whole spec file — but that it associates the comment
//! **positionally**, and does so silently:
//!
//! - a comment between `### Requirement: X` and that requirement's first
//!   `#### Scenario:` heading is part of **X's** body text;
//! - a comment after a `#### Scenario:` heading is part of **that
//!   scenario's** raw text — even when the author clearly meant it for
//!   the requirement heading that follows two lines later.
//!
//! This module uses the tool's real rule, not a stricter invented one:
//! an ID comment in requirement-body position **is** that requirement's
//! identity, anywhere else it is a [`FindingKind::MisplacedId`] and the
//! requirement it was probably meant for falls back to a provisional
//! key. Reporting rather than silently re-associating it is the whole
//! point — a misplaced ID that we quietly "fixed" would hand two
//! different requirements the same identity across two imports.
//!
//! # Degrade, don't refuse
//!
//! Git is the source of truth and the projection must stay useful when a
//! spec is imperfect, so authoring slips (**a missing ID**, a misplaced
//! one, a malformed one) are [`Finding`]s and the requirement is still
//! projected under a deterministic provisional key — visible, and
//! therefore fixable. Only genuine *ambiguity of identity* (the same ID
//! twice, or two IDs on one requirement) is a [`ParseError`], because
//! there is no honest way to project it (**D5**).

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;

// ---------------------------------------------------------------------
// Resource limits. Same reasoning as `crates/architecture`'s parser: a
// spec file is small and hand-authored (or agent-authored), so these are
// tripwires for a corrupt or hostile file, never a ceiling a real System
// is expected to approach.
// ---------------------------------------------------------------------

/// Checked before a single line is scanned.
pub const MAX_FILE_BYTES: usize = 1024 * 1024; // 1 MiB
/// Per capability file, not per System.
pub const MAX_REQUIREMENTS: usize = 2_000;
pub const MAX_SCENARIOS_PER_REQUIREMENT: usize = 200;

const REQUIREMENT_HEADING: &str = "### Requirement:";
const SCENARIO_HEADING: &str = "#### Scenario:";

/// `<!-- id: REQ-REL-001 -->`, as a whole line. Deliberately anchored:
/// a comment sharing a line with prose is prose, not identity.
static ID_COMMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^<!--\s*id:\s*([^\s>]+)\s*-->$").expect("static regex"));

/// `REQ-<SEGMENT>[-<SEGMENT>...]-<NNN>` — every alphabetic segment
/// upper-case, a numeric tail of at least three digits. Matches what
/// 9a-6's allocator will emit; anything else is a
/// [`FindingKind::MalformedId`], not an identity.
static STABLE_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^REQ-[A-Z][A-Z0-9]*(?:-[A-Z][A-Z0-9]*)*-[0-9]{3,}$").expect("static regex"));

/// A capability directory name: a lower-case slug, and emphatically not
/// anything that can escape its directory — it arrives from a path
/// inside a git tree, which is attacker-controlled content.
static CAPABILITY_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9._-]{0,63}$").expect("static regex"));

// ---------------------------------------------------------------------
// Model
// ---------------------------------------------------------------------

/// One `openspec/specs/<id>/spec.md`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Capability {
    /// The directory name — the capability's stable identity. The file's
    /// own `# Heading` is a display title and is *not* identity (the
    /// real tool reports the directory name as `id` regardless of what
    /// the heading says).
    pub id: String,
    pub title: Option<String>,
    pub purpose: Option<String>,
    pub requirements: Vec<Requirement>,
    /// Non-fatal authoring problems. An empty vec means a clean file.
    pub findings: Vec<Finding>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Requirement {
    pub id: RequirementId,
    /// The text after `### Requirement:`.
    pub name: String,
    /// The body, verbatim, **minus** the ID comment that became
    /// [`Requirement::id`] — so that [`crate::render`] can put the ID
    /// back at its canonical position without duplicating it.
    pub text: String,
    pub scenarios: Vec<Scenario>,
}

/// Identity is either carried by the file (**D4**) or synthesised so the
/// requirement is still visible until someone allocates a real one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum RequirementId {
    Stable(String),
    /// `PROV-<CAPABILITY>-<NAME>`, derived deterministically from the
    /// capability id and the requirement's own heading, so the same
    /// unnamed requirement keeps the same key across imports and does
    /// not churn the projection on every push.
    Provisional(String),
}

impl RequirementId {
    pub fn as_str(&self) -> &str {
        match self {
            RequirementId::Stable(s) | RequirementId::Provisional(s) => s,
        }
    }

    pub fn is_stable(&self) -> bool {
        matches!(self, RequirementId::Stable(_))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Scenario {
    pub name: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub kind: FindingKind,
    /// The requirement this concerns, by heading name, when one is
    /// identifiable — `None` for a stray comment before any requirement.
    pub requirement: Option<String>,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingKind {
    /// No `<!-- id: -->` at all — the normal state of a spec written by
    /// hand before the platform allocates IDs for it (9a-6).
    MissingId,
    /// An ID comment the real tool would attach to a scenario, or one
    /// sitting before any requirement at all.
    MisplacedId,
    /// An ID comment in the right place whose value is not a well-formed
    /// requirement ID.
    MalformedId,
}

/// One requirement ID claimed by more than one place in a System.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DuplicateId {
    pub id: String,
    /// `(capability id, requirement name)` for each claimant, in the
    /// order the capabilities were given.
    pub claimants: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ParseError {
    #[error("spec.md is {actual_bytes} bytes, over the {limit_bytes}-byte limit")]
    TooLarge { limit_bytes: usize, actual_bytes: usize },

    #[error("{id:?} is not a usable capability directory name")]
    InvalidCapabilityId { id: String },

    #[error("capability declares {actual} requirements, over the {limit} limit")]
    TooManyRequirements { limit: usize, actual: usize },

    #[error("requirement {requirement:?} declares {actual} scenarios, over the {limit} limit")]
    TooManyScenarios { requirement: String, limit: usize, actual: usize },

    #[error("a `### Requirement:` heading on line {line} has no name")]
    EmptyRequirementName { line: usize },

    #[error("a `#### Scenario:` heading on line {line} has no name")]
    EmptyScenarioName { line: usize },

    #[error("`#### Scenario: {name}` on line {line} does not belong to any requirement")]
    ScenarioOutsideRequirement { name: String, line: usize },

    #[error("requirement {requirement:?} carries more than one id ({first} and {second}) — its identity is ambiguous")]
    AmbiguousRequirementId { requirement: String, first: String, second: String },

    #[error("requirement id {id} is claimed by both {first:?} and {second:?} in the same file")]
    DuplicateRequirementId { id: String, first: String, second: String },
}

// ---------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------

/// Where subsequent non-heading lines accumulate.
enum Sink {
    /// Before any recognised section — kept only so a stray ID comment
    /// there can still be reported.
    Preamble,
    Purpose,
    /// Body of the requirement at `requirements.last_mut()`.
    RequirementBody,
    /// Body of the last scenario of the last requirement.
    ScenarioBody,
}

/// Parse one capability file. `capability_id` is the *directory* name,
/// which is the capability's identity — see [`Capability::id`].
pub fn parse(capability_id: &str, content: &str) -> Result<Capability, ParseError> {
    if content.len() > MAX_FILE_BYTES {
        return Err(ParseError::TooLarge { limit_bytes: MAX_FILE_BYTES, actual_bytes: content.len() });
    }
    if !CAPABILITY_ID.is_match(capability_id) {
        return Err(ParseError::InvalidCapabilityId { id: capability_id.to_string() });
    }

    let mut cap = Capability { id: capability_id.to_string(), title: None, purpose: None, requirements: Vec::new(), findings: Vec::new() };
    // Bodies are collected as line vectors and only joined once, so that
    // trailing blank lines can be trimmed without re-splitting.
    let mut purpose: Vec<&str> = Vec::new();
    let mut req_bodies: Vec<Vec<String>> = Vec::new();
    let mut scenario_bodies: Vec<Vec<Vec<String>>> = Vec::new();
    // The raw id found in each requirement's body position, if any.
    let mut req_ids: Vec<Option<String>> = Vec::new();
    let mut sink = Sink::Preamble;

    for (idx, raw_line) in content.lines().enumerate() {
        let line = raw_line.trim_end();
        let line_no = idx + 1;
        let trimmed = line.trim();

        if let Some(rest) = trimmed.strip_prefix(SCENARIO_HEADING) {
            let name = rest.trim();
            if name.is_empty() {
                return Err(ParseError::EmptyScenarioName { line: line_no });
            }
            let Some(req) = cap.requirements.last_mut() else {
                return Err(ParseError::ScenarioOutsideRequirement { name: name.to_string(), line: line_no });
            };
            if req.scenarios.len() >= MAX_SCENARIOS_PER_REQUIREMENT {
                return Err(ParseError::TooManyScenarios { requirement: req.name.clone(), limit: MAX_SCENARIOS_PER_REQUIREMENT, actual: req.scenarios.len() + 1 });
            }
            req.scenarios.push(Scenario { name: name.to_string(), text: String::new() });
            scenario_bodies.last_mut().expect("a requirement exists, so its scenario bucket does").push(Vec::new());
            sink = Sink::ScenarioBody;
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix(REQUIREMENT_HEADING) {
            let name = rest.trim();
            if name.is_empty() {
                return Err(ParseError::EmptyRequirementName { line: line_no });
            }
            if cap.requirements.len() >= MAX_REQUIREMENTS {
                return Err(ParseError::TooManyRequirements { limit: MAX_REQUIREMENTS, actual: cap.requirements.len() + 1 });
            }
            // Identity is resolved in a second pass, once the whole body
            // has been seen; a placeholder keeps the vectors aligned.
            cap.requirements.push(Requirement { id: RequirementId::Provisional(String::new()), name: name.to_string(), text: String::new(), scenarios: Vec::new() });
            req_bodies.push(Vec::new());
            scenario_bodies.push(Vec::new());
            req_ids.push(None);
            sink = Sink::RequirementBody;
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("## ") {
            sink = if rest.trim().eq_ignore_ascii_case("purpose") { Sink::Purpose } else { Sink::Preamble };
            continue;
        }

        if cap.title.is_none() {
            if let Some(rest) = trimmed.strip_prefix("# ") {
                cap.title = Some(rest.trim().to_string());
                continue;
            }
        }

        // A whole-line ID comment: identity when it sits in requirement
        // body position, a reported misplacement everywhere else.
        if let Some(caps) = ID_COMMENT.captures(trimmed) {
            let value = caps[1].to_string();
            match sink {
                Sink::RequirementBody => {
                    let req_index = cap.requirements.len() - 1;
                    let name = cap.requirements[req_index].name.clone();
                    if let Some(first) = &req_ids[req_index] {
                        return Err(ParseError::AmbiguousRequirementId { requirement: name, first: first.clone(), second: value });
                    }
                    if !STABLE_ID.is_match(&value) {
                        cap.findings.push(Finding {
                            kind: FindingKind::MalformedId,
                            requirement: Some(name),
                            detail: format!("{value:?} is not a well-formed requirement id (expected e.g. REQ-REL-001); a provisional key is used instead"),
                        });
                        // Kept in the body so `render` round-trips it and
                        // the author still sees what they wrote.
                        req_bodies[req_index].push(line.to_string());
                        continue;
                    }
                    req_ids[req_index] = Some(value);
                    // Deliberately *not* pushed into the body: it is
                    // identity now, and `render` re-emits it canonically.
                    continue;
                }
                _ => {
                    let requirement = cap.requirements.last().map(|r| r.name.clone());
                    let detail = match sink {
                        Sink::ScenarioBody => format!(
                            "id {value} sits after a `#### Scenario:` heading, so OpenSpec reads it as part of that scenario's text, not as a requirement id"
                        ),
                        _ => format!("id {value} does not sit inside any requirement's body"),
                    };
                    cap.findings.push(Finding { kind: FindingKind::MisplacedId, requirement, detail });
                    // Falls through to the sink so the bytes survive a
                    // round-trip rather than being silently dropped.
                }
            }
        }

        match sink {
            Sink::Preamble => {}
            Sink::Purpose => purpose.push(line),
            Sink::RequirementBody => {
                let last = req_bodies.len() - 1;
                req_bodies[last].push(line.to_string());
            }
            Sink::ScenarioBody => {
                let req = scenario_bodies.last_mut().expect("scenario sink implies a requirement");
                let last = req.len() - 1;
                req[last].push(line.to_string());
            }
        }
    }

    // Second pass: settle identity and collapse the collected bodies.
    let purpose_text = join_block(purpose.iter().map(|s| s.to_string()));
    cap.purpose = (!purpose_text.is_empty()).then_some(purpose_text);

    let mut by_id: BTreeMap<String, String> = BTreeMap::new();
    for (i, req) in cap.requirements.iter_mut().enumerate() {
        req.text = join_block(req_bodies[i].iter().cloned());
        for (j, scenario) in req.scenarios.iter_mut().enumerate() {
            scenario.text = join_block(scenario_bodies[i][j].iter().cloned());
        }
        match req_ids[i].take() {
            Some(id) => {
                if let Some(first) = by_id.get(&id) {
                    return Err(ParseError::DuplicateRequirementId { id, first: first.clone(), second: req.name.clone() });
                }
                by_id.insert(id.clone(), req.name.clone());
                req.id = RequirementId::Stable(id);
            }
            None => {
                req.id = RequirementId::Provisional(provisional_id(capability_id, &req.name));
                cap.findings.push(Finding {
                    kind: FindingKind::MissingId,
                    requirement: Some(req.name.clone()),
                    detail: format!("no `<!-- id: -->` comment; projected under the provisional key {}", req.id.as_str()),
                });
            }
        }
    }

    Ok(cap)
}

/// **D5**: a requirement ID is unique across the whole System, not just
/// within one file. Two capabilities claiming the same ID is an error,
/// not a finding — there is no honest projection of it.
///
/// Provisional keys are checked too: they are derived from the
/// capability id, so a collision between them means two capabilities
/// share a directory name, which is equally unprojectable.
pub fn check_unique_ids(capabilities: &[Capability]) -> Result<(), Vec<DuplicateId>> {
    let mut seen: BTreeMap<&str, Vec<(String, String)>> = BTreeMap::new();
    for cap in capabilities {
        for req in &cap.requirements {
            seen.entry(req.id.as_str()).or_default().push((cap.id.clone(), req.name.clone()));
        }
    }
    let duplicates: Vec<DuplicateId> =
        seen.into_iter().filter(|(_, claimants)| claimants.len() > 1).map(|(id, claimants)| DuplicateId { id: id.to_string(), claimants }).collect();
    if duplicates.is_empty() {
        Ok(())
    } else {
        Err(duplicates)
    }
}

/// `PROV-<CAPABILITY>-<REQUIREMENT NAME>`, upper-cased and slugged.
/// Deterministic on purpose: an un-ID'd requirement must keep the same
/// key across imports, or every push would churn the projection.
fn provisional_id(capability_id: &str, name: &str) -> String {
    format!("PROV-{}-{}", slug(capability_id), slug(name))
}

fn slug(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut pending_dash = false;
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() {
            if pending_dash && !out.is_empty() {
                out.push('-');
            }
            pending_dash = false;
            out.push(ch.to_ascii_uppercase());
        } else {
            pending_dash = true;
        }
    }
    out
}

/// Join collected lines and trim the blank lines that markdown spacing
/// leaves at either end, without touching the block's interior.
fn join_block(lines: impl Iterator<Item = String>) -> String {
    let collected: Vec<String> = lines.collect();
    let start = collected.iter().position(|l| !l.trim().is_empty());
    let Some(start) = start else { return String::new() };
    let end = collected.iter().rposition(|l| !l.trim().is_empty()).expect("a non-blank line exists");
    collected[start..=end].join("\n")
}
