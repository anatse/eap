//! Task 9b-1's change-parser tests.
//!
//! `openspec-proposal.md`, `openspec-tasks.md` and `openspec-delta.md` are
//! the **verbatim output of `@fission-ai/openspec@1.11.0`** — a real change
//! authored, validated and then `archive`d with the real CLI during the
//! 9a-2 spike. So the format claims here are checked against what the tool
//! actually produced rather than against a transcription of it
//! (`IMPLEMENTATION_PRINCIPLES.md` §4b).

use spec::{is_valid_slug, parse_archived_dir_name, parse_delta_file, parse_proposal, parse_tasks, ChangeOperation, ChangeParseError};

const REAL_DELTA: &str = include_str!("fixtures/change/openspec-delta.md");
const REAL_PROPOSAL: &str = include_str!("fixtures/change/openspec-proposal.md");
const REAL_TASKS: &str = include_str!("fixtures/change/openspec-tasks.md");
const NO_ID_DELTA: &str = include_str!("fixtures/change/no-id-delta.md");
const THREE_OPERATIONS: &str = include_str!("fixtures/change/three-operations.md");
const REQUIREMENT_BEFORE_OPERATION: &str = include_str!("fixtures/change/requirement-before-operation.md");

#[test]
fn the_real_tools_own_change_delta_parses_with_its_operation_and_identity() {
    let (deltas, findings) = parse_delta_file("release-ids", REAL_DELTA).expect("the tool's own delta must parse");

    assert_eq!(deltas.len(), 1);
    let delta = &deltas[0];
    assert_eq!(delta.operation, ChangeOperation::Added);
    assert_eq!(delta.capability_key, "release-ids");
    assert_eq!(delta.requirement_key, "REQ-REL-003");
    assert_eq!(delta.name, "Release notes");
    // The body carries the requirement text and its scenario, but neither
    // the id comment (that is `requirement_key`) nor the heading (`name`).
    assert!(delta.text.contains("SHALL store markdown release notes"));
    assert!(delta.text.contains("Scenario: Maintainer writes notes"));
    assert!(!delta.text.contains("REQ-REL-003"), "the id is identity, not body text: {:?}", delta.text);
    assert!(findings.is_empty(), "a correctly-authored delta has nothing to report: {findings:?}");
}

/// The DoD of task 9b-1, stated in its own words: *a delta referencing a
/// not-yet-existing requirement (`ADDED`) is valid, not an error*. An
/// `ADDED` delta is by definition about a requirement the specs do not
/// have yet, and its author may not have allocated an id either — so it
/// gets a provisional key and projects normally (**D9**: the link is by
/// stable id, never by name, and it is never checked for existence).
#[test]
fn an_added_delta_whose_requirement_has_no_id_yet_is_valid() {
    let (deltas, findings) = parse_delta_file("release-ids", NO_ID_DELTA).expect("a delta for a brand-new requirement is normal, not an error");

    assert_eq!(deltas.len(), 1);
    assert_eq!(deltas[0].operation, ChangeOperation::Added);
    assert!(
        deltas[0].requirement_key.starts_with("PROV-"),
        "an un-allocated requirement must still get a deterministic key, got {:?}",
        deltas[0].requirement_key
    );
    // Visible, so it is fixable — the same "degrade, don't refuse" rule
    // the spec parser follows.
    assert!(!findings.is_empty(), "the missing id must be reported as a finding");
}

#[test]
fn all_three_operations_are_recognised_in_one_file() {
    let (deltas, _) = parse_delta_file("release", THREE_OPERATIONS).unwrap();

    let seen: Vec<(&str, ChangeOperation)> = deltas.iter().map(|d| (d.requirement_key.as_str(), d.operation)).collect();
    assert_eq!(
        seen,
        vec![("REQ-REL-010", ChangeOperation::Added), ("REQ-REL-011", ChangeOperation::Modified), ("REQ-REL-012", ChangeOperation::Removed)]
    );
}

#[test]
fn a_requirement_before_any_operation_heading_is_an_error() {
    let err = parse_delta_file("release", REQUIREMENT_BEFORE_OPERATION).expect_err("a delta requirement with no operation has no meaning");
    assert!(matches!(err, ChangeParseError::RequirementOutsideOperationSection { .. }), "{err:?}");
}

#[test]
fn an_unrecognised_operation_heading_is_an_error() {
    let err = parse_delta_file("release", "## RENAMED Requirements\n\n### Requirement: X\nText.\n").expect_err("only ADDED/MODIFIED/REMOVED exist");
    assert!(matches!(err, ChangeParseError::UnrecognizedOperationHeading { .. }), "{err:?}");
}

/// The archive directory carries a `<YYYY-MM-DD>-` prefix that is **not**
/// part of the change's identity. Taking the directory basename as the
/// slug would make an archived change look like a different change from
/// the one that was archived — established by running the real tool in
/// 9a-2, which is where this exact directory name came from.
#[test]
fn an_archived_directory_name_yields_the_slug_without_its_date_prefix() {
    let (date, slug) = parse_archived_dir_name("2026-08-27-add-release-notes").expect("the real tool's own archive directory name must parse");
    assert_eq!(slug, "add-release-notes");
    assert_eq!(date.to_string(), "2026-08-27");

    assert_eq!(parse_archived_dir_name("add-release-notes"), None, "a name with no date prefix is not an archived directory");
    assert_eq!(parse_archived_dir_name("not-a-date-add-notes"), None);
}

#[test]
fn the_archive_directory_itself_is_never_a_change_slug() {
    assert!(!is_valid_slug("archive"), "`archive` holds changes, it is not one");
    assert!(!is_valid_slug("../escape"), "a slug comes from a path inside a git tree — untrusted content");
    assert!(!is_valid_slug(""));
    assert!(is_valid_slug("add-release-notes"));
}

#[test]
fn the_real_tools_own_tasks_file_parses_with_its_checkbox_state() {
    let tasks = parse_tasks(REAL_TASKS).expect("the tool's own tasks.md must parse");

    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].section.as_deref(), Some("1. Implementation"));
    assert_eq!(tasks[0].number.as_deref(), Some("1.1"));
    assert_eq!(tasks[0].text, "Add notes field");
    assert!(tasks[0].done, "`- [x]` means done");
}

#[test]
fn an_unchecked_task_is_not_done_and_a_task_without_a_section_still_parses() {
    let tasks = parse_tasks("- [ ] Standalone item\n\n## 2. Review\n- [ ] 2.1 Look at it\n- [x] 2.2 Sign off\n").unwrap();

    assert_eq!(tasks.len(), 3);
    assert_eq!(tasks[0].section, None, "a checkbox above any heading has no section");
    assert!(!tasks[0].done);
    assert_eq!(tasks[1].section.as_deref(), Some("2. Review"));
    assert!(!tasks[1].done);
    assert!(tasks[2].done);
}

#[test]
fn a_proposal_is_kept_verbatim() {
    let parsed = parse_proposal(REAL_PROPOSAL).expect("the tool's own proposal.md must parse");
    assert_eq!(parsed.raw, REAL_PROPOSAL, "`spec_change.proposal` is documented as the raw file, byte for byte");
    // The real tool's template emits no `# Title` line — confirmed in 9a-2.
    assert_eq!(parsed.title, None);
}
