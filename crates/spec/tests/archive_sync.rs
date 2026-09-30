//! REQ-AIP-007's `sync` half: an accepted change's delta lands in
//! `openspec/specs/<capability>/spec.md` before the change is archived.
//!
//! The two load-bearing cases run on real artifacts of this repository
//! (`IMPLEMENTATION_PRINCIPLES.md` §4b), not on transcriptions:
//!
//! - `fixtures/archive/agent-native-sdd-{before,after}.md` and
//!   `agent-writes-carry-their-trace-delta.md` are the spec before and
//!   after commit 877b912a6, where a human archived a change with one
//!   MODIFIED and four ADDED requirements, and that change's own delta.
//! - `spec-driven-acceptance-execution` is the change the platform
//!   archived without sync; its delta and the canonical spec restored by
//!   hand are read straight from `openspec/`.

use spec::{apply_change_delta, parse, ChangeOperation, SyncError};

const BEFORE: &str = include_str!("fixtures/archive/agent-native-sdd-before.md");
const AFTER: &str = include_str!("fixtures/archive/agent-native-sdd-after.md");
const TRACE_DELTA: &str = include_str!("fixtures/archive/agent-writes-carry-their-trace-delta.md");
const ASE_DELTA: &str =
    include_str!("../../../openspec/changes/archive/2026-09-30-spec-driven-acceptance-execution/specs/acceptance-scenario-execution/spec.md");
const ASE_SPEC: &str = include_str!("../../../openspec/specs/acceptance-scenario-execution/spec.md");

const BASE: &str = "# widgets Specification

## Purpose
Widgets exist.

## Requirements

### Requirement: Make widgets
<!-- id: REQ-WID-001 -->
The system SHALL make widgets.

#### Scenario: A widget is made
- **WHEN** asked
- **THEN** a widget exists

### Requirement: Paint widgets
<!-- id: REQ-WID-002 -->
The system SHALL paint widgets.

### Requirement: Unnamed legacy
The system SHALL keep legacy behaviour.
";

#[test]
fn a_new_capability_is_the_real_delta_under_a_spec_heading() {
    let synced = apply_change_delta("acceptance-scenario-execution", None, ASE_DELTA, "spec-driven-acceptance-execution").expect("a delta of ADDED requirements creates its capability");
    assert_eq!(synced, ASE_SPEC, "syncing the lost change must yield exactly the spec that had to be restored by hand");
}

#[test]
fn the_real_modified_and_added_delta_yields_the_spec_a_human_merged() {
    let synced = apply_change_delta("agent-native-sdd", Some(BEFORE), TRACE_DELTA, "agent-writes-carry-their-trace").expect("the real delta applies to the real spec it was written against");
    assert_eq!(synced, AFTER, "the platform's sync must reproduce the human merge byte for byte");
}

#[test]
fn re_applying_an_archived_delta_is_refused_not_duplicated() {
    let error = apply_change_delta("agent-native-sdd", Some(AFTER), TRACE_DELTA, "agent-writes-carry-their-trace").unwrap_err();
    assert!(matches!(error, SyncError::AlreadyPresent { .. }), "{error:?}");
}

#[test]
fn an_added_requirement_is_appended_and_every_other_byte_survives() {
    let delta = "## ADDED Requirements\n\n### Requirement: Ship widgets\n<!-- id: REQ-WID-003 -->\nThe system SHALL ship widgets.\n\n#### Scenario: Shipped\n<!-- acceptance: required -->\n<!-- verify: context=ci/wid/ship -->\n- **THEN** it ships\n";
    let synced = apply_change_delta("widgets", Some(BASE), delta, "ship").unwrap();
    assert_eq!(synced, format!("{BASE}\n{}", delta.trim_start_matches("## ADDED Requirements\n\n")));
}

#[test]
fn modified_matches_by_id_and_renames_in_place() {
    let delta = "## MODIFIED Requirements\n\n### Requirement: Make gadgets\n<!-- id: REQ-WID-001 -->\nThe system SHALL make gadgets.\n";
    let synced = apply_change_delta("widgets", Some(BASE), delta, "rename").unwrap();
    let names: Vec<_> = parse("widgets", &synced).unwrap().requirements.into_iter().map(|r| (r.id.as_str().to_string(), r.name)).collect();
    assert_eq!(names[0], ("REQ-WID-001".to_string(), "Make gadgets".to_string()), "the renamed requirement keeps its place and id");
    assert!(!synced.contains("A widget is made"), "a MODIFIED block replaces the whole old block, scenarios included");
    assert_eq!(names.len(), 3);
}

#[test]
fn modified_matches_an_unidentified_requirement_by_name() {
    let delta = "## MODIFIED Requirements\n\n### Requirement: Unnamed legacy\n<!-- id: REQ-WID-004 -->\nThe system SHALL drop legacy behaviour.\n";
    let synced = apply_change_delta("widgets", Some(BASE), delta, "legacy").unwrap();
    let last = parse("widgets", &synced).unwrap().requirements.pop().unwrap();
    assert_eq!(last.id.as_str(), "REQ-WID-004");
    assert_eq!(last.text, "The system SHALL drop legacy behaviour.");
}

#[test]
fn removed_leaves_no_gap_behind() {
    let delta = "## REMOVED Requirements\n\n### Requirement: Paint widgets\n<!-- id: REQ-WID-002 -->\n";
    let synced = apply_change_delta("widgets", Some(BASE), delta, "unpaint").unwrap();
    assert!(!synced.contains("Paint widgets"));
    assert!(!synced.contains("\n\n\n"), "{synced}");
    assert!(synced.contains("- **THEN** a widget exists\n\n### Requirement: Unnamed legacy\n"), "{synced}");
}

#[test]
fn a_missing_target_or_a_conflicting_identity_is_refused() {
    let missing = "## MODIFIED Requirements\n\n### Requirement: Fold widgets\n<!-- id: REQ-WID-009 -->\nText.\n";
    assert!(matches!(apply_change_delta("widgets", Some(BASE), missing, "x"), Err(SyncError::NotFound { operation: ChangeOperation::Modified, .. })));
    assert!(matches!(apply_change_delta("widgets", None, missing, "x"), Err(SyncError::NotFound { .. })), "a new capability has nothing to modify");

    let conflict = "## MODIFIED Requirements\n\n### Requirement: Paint widgets\n<!-- id: REQ-WID-007 -->\nText.\n";
    assert!(matches!(apply_change_delta("widgets", Some(BASE), conflict, "x"), Err(SyncError::IdentityConflict { .. })));

    let twice = "## MODIFIED Requirements\n\n### Requirement: Paint widgets\n<!-- id: REQ-WID-002 -->\nA.\n\n## REMOVED Requirements\n\n### Requirement: Paint widgets again\n<!-- id: REQ-WID-002 -->\n";
    assert!(apply_change_delta("widgets", Some(BASE), twice, "x").is_err(), "one requirement cannot be both modified and removed");

    let renamed = "## RENAMED Requirements\n\n### Requirement: Paint widgets\n";
    assert!(matches!(apply_change_delta("widgets", Some(BASE), renamed, "x"), Err(SyncError::Delta(_))), "an operation the platform cannot apply refuses the sync");
}
