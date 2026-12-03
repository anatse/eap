//! Folding one accepted change's delta into its capability's own
//! `openspec/specs/<capability>/spec.md` — the "sync" half of REQ-AIP-007's
//! `sync/archive`. Archiving without it only moves the change directory,
//! and the accepted requirements vanish from the specs a System is read
//! from (the loss `spec-driven-acceptance-execution` actually suffered).
//!
//! Semantics follow the real OpenSpec `archive` command: `REMOVED` first,
//! then `MODIFIED`, then `ADDED`; an added requirement must not exist yet,
//! a modified or removed one must. A capability without a spec file is
//! created from the delta, and then only `ADDED` is meaningful.
//!
//! **Identity is the stable `<!-- id: -->` first, the requirement name
//! second** (D4): a `MODIFIED` block carrying the same id under a new name
//! is a rename, not a miss. A name match whose base block carries a
//! *different* stable id is refused — the two texts disagree about which
//! requirement they are.
//!
//! **The base file is edited, not re-rendered.** Only the requirement
//! blocks an operation names change; every other byte (title, purpose,
//! untouched requirements, anything after the requirements section) stays
//! as it was. A requirement block written into the base is the delta's
//! own text verbatim, so the id comment and platform metadata (`<!--
//! verify: -->`, `<!-- acceptance: -->`) arrive exactly as authored.
//! Blocks are found by the same `### Requirement:` line rule
//! [`crate::parser`] uses, so the i-th block is the i-th parsed
//! requirement.

use crate::change::{parse_delta_file, ChangeOperation, ChangeParseError};
use crate::parser::{self, ParseError, RequirementId};

const REQUIREMENT_HEADING: &str = "### Requirement:";
const REQUIREMENTS_SECTION: &str = "## Requirements";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SyncError {
    #[error("the change's delta does not parse: {0}")]
    Delta(#[from] ChangeParseError),
    #[error("the current spec does not parse: {0}")]
    Base(ParseError),
    #[error("the synced spec would not parse: {0}")]
    Result(ParseError),
    #[error("the delta names no requirement")]
    EmptyDelta,
    #[error("requirement {requirement:?} is named more than once in the delta")]
    RepeatedInDelta { requirement: String },
    #[error("ADDED requirement {requirement:?} already exists in the spec")]
    AlreadyPresent { requirement: String },
    #[error("{operation:?} requirement {requirement:?} does not exist in the spec")]
    NotFound { operation: ChangeOperation, requirement: String },
    #[error("requirement {requirement:?} is {delta_id} in the delta but {base_id} in the spec")]
    IdentityConflict { requirement: String, delta_id: String, base_id: String },
}

/// `base` is the capability's current spec (`None` when the change
/// introduces the capability); `delta` is the change's own
/// `specs/<capability>/spec.md`. Returns the whole new spec file.
pub fn apply_change_delta(capability_key: &str, base: Option<&str>, delta: &str, slug: &str) -> Result<String, SyncError> {
    let (deltas, _) = parse_delta_file(capability_key, delta)?;
    if deltas.is_empty() {
        return Err(SyncError::EmptyDelta);
    }
    let delta_lines: Vec<&str> = delta.lines().collect();
    let delta_blocks = requirement_blocks(&delta_lines);
    debug_assert_eq!(delta_blocks.len(), deltas.len(), "block scan and parser disagree on the delta's requirements");

    let skeleton;
    let base = match base {
        Some(text) => text,
        None => {
            let purpose = parser::parse(capability_key, delta)
                .ok()
                .and_then(|c| c.purpose)
                .unwrap_or_else(|| format!("TBD - created by archiving change {slug}. Update Purpose after archive."));
            skeleton = format!("# {capability_key} Specification\n\n## Purpose\n\n{purpose}\n\n{REQUIREMENTS_SECTION}\n");
            skeleton.as_str()
        }
    };
    let base_requirements = parser::parse(capability_key, base).map_err(SyncError::Base)?.requirements;
    let base_lines: Vec<&str> = base.lines().collect();
    let base_blocks = requirement_blocks(&base_lines);
    debug_assert_eq!(base_blocks.len(), base_requirements.len(), "block scan and parser disagree on the spec's requirements");

    let mut named = std::collections::BTreeSet::new();
    for delta in &deltas {
        if !named.insert(delta.requirement_key.clone()) || !named.insert(format!("name:{}", delta.name.trim())) {
            return Err(SyncError::RepeatedInDelta { requirement: delta.name.clone() });
        }
    }

    // Per base block: `None` keeps it, `Some(None)` removes it,
    // `Some(Some(text))` replaces it.
    let mut edits: Vec<Option<Option<String>>> = vec![None; base_blocks.len()];
    let mut added = Vec::new();
    for operation in [ChangeOperation::Removed, ChangeOperation::Modified, ChangeOperation::Added] {
        for (index, delta) in deltas.iter().enumerate().filter(|(_, d)| d.operation == operation) {
            let found = find_in_base(&base_requirements, &delta.requirement_key, &delta.name)?;
            let text = delta_blocks[index].text(&delta_lines);
            match (operation, found) {
                (ChangeOperation::Added, Some(_)) => return Err(SyncError::AlreadyPresent { requirement: delta.name.clone() }),
                (ChangeOperation::Added, None) => added.push(text),
                (_, None) => return Err(SyncError::NotFound { operation, requirement: delta.name.clone() }),
                (_, Some(at)) if edits[at].is_some() => return Err(SyncError::RepeatedInDelta { requirement: delta.name.clone() }),
                (ChangeOperation::Removed, Some(at)) => edits[at] = Some(None),
                (ChangeOperation::Modified, Some(at)) => edits[at] = Some(Some(text)),
            }
        }
    }

    let mut out: Vec<String> = Vec::with_capacity(base_lines.len() + added.len() * 8);
    let mut line = 0;
    for (block, edit) in base_blocks.iter().zip(edits) {
        out.extend(base_lines[line..block.start].iter().map(|l| l.to_string()));
        line = block.end;
        match edit {
            None => out.extend(base_lines[block.start..block.end].iter().map(|l| l.to_string())),
            Some(Some(text)) => out.push(text),
            Some(None) => {
                // Take the blank lines that separated it from what follows,
                // so a removal leaves no double gap behind.
                while line < base_lines.len() && base_lines[line].trim().is_empty() {
                    line += 1;
                }
            }
        }
    }
    if !added.is_empty() {
        let has_section = base_lines.iter().any(|l| l.trim() == REQUIREMENTS_SECTION);
        let insert_at = match base_blocks.last() {
            Some(last) => last.end,
            None => match base_lines.iter().position(|l| l.trim() == REQUIREMENTS_SECTION) {
                Some(heading) => heading + 1,
                None => base_lines.len(),
            },
        }
        .max(line);
        out.extend(base_lines[line..insert_at].iter().map(|l| l.to_string()));
        line = insert_at;
        if base_blocks.is_empty() && !has_section {
            push_gap(&mut out);
            out.push(REQUIREMENTS_SECTION.to_string());
        }
        for text in added {
            push_gap(&mut out);
            out.push(text);
        }
        if line < base_lines.len() && !base_lines[line].trim().is_empty() {
            out.push(String::new());
        }
    }
    out.extend(base_lines[line..].iter().map(|l| l.to_string()));

    let mut synced = out.join("\n");
    while synced.ends_with('\n') {
        synced.pop();
    }
    synced.push('\n');
    parser::parse(capability_key, &synced).map_err(SyncError::Result)?;
    Ok(synced)
}

/// The base requirement `key`/`name` denote: by stable id first, by name
/// otherwise. A name match that carries a different stable id is a
/// conflict, not a match.
fn find_in_base(base: &[parser::Requirement], key: &str, name: &str) -> Result<Option<usize>, SyncError> {
    let delta_is_stable = key.starts_with("REQ-");
    if delta_is_stable
        && let Some(at) = base.iter().position(|r| r.id.is_stable() && r.id.as_str() == key)
    {
        return Ok(Some(at));
    }
    let Some(at) = base.iter().position(|r| r.name.trim() == name.trim()) else {
        return Ok(None);
    };
    if delta_is_stable
        && let RequirementId::Stable(base_id) = &base[at].id
    {
        return Err(SyncError::IdentityConflict { requirement: name.to_string(), delta_id: key.to_string(), base_id: base_id.clone() });
    }
    Ok(Some(at))
}

fn push_gap(out: &mut Vec<String>) {
    if out.last().is_some_and(|l| !l.trim().is_empty()) {
        out.push(String::new());
    }
}

/// Lines `start..end` of one `### Requirement:` block, without the blank
/// lines trailing it. A block ends at the next requirement heading or the
/// next `## ` section.
struct Block {
    start: usize,
    end: usize,
}

impl Block {
    fn text(&self, lines: &[&str]) -> String {
        lines[self.start..self.end].join("\n")
    }
}

fn requirement_blocks(lines: &[&str]) -> Vec<Block> {
    let is_heading = |l: &str| l.trim().starts_with(REQUIREMENT_HEADING);
    let is_section = |l: &str| l.trim().starts_with("## ");
    let mut blocks = Vec::new();
    let mut at = 0;
    while at < lines.len() {
        if !is_heading(lines[at]) {
            at += 1;
            continue;
        }
        let start = at;
        at += 1;
        while at < lines.len() && !is_heading(lines[at]) && !is_section(lines[at]) {
            at += 1;
        }
        let mut end = at;
        while end > start + 1 && lines[end - 1].trim().is_empty() {
            end -= 1;
        }
        blocks.push(Block { start, end });
    }
    blocks
}
