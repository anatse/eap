//! Specification parsing (Phase 9, `ARCHITECTURE.md` §4.15,
//! `tasks/phase-9-specification-traceability.md`). Turns OpenSpec's
//! `openspec/specs/<capability>/spec.md` from prose into a model with
//! **stable requirement identity**, so a requirement can be the top node
//! of the traceability chain `explain_commit` already walks (requirement
//! → change → task → commit → review → decision).
//!
//! Git is the source of truth; this crate is I/O-free and knows nothing
//! about Postgres — the projection tables and the import trigger are
//! 9a-4/9a-5's business, following the same "domain-specific tables, not
//! routed through `metadata`" convention `crates/architecture` and
//! `crates/secrets` established. The parser's job is to hand those
//! slices either a [`Capability`] or a [`ParseError`] worth recording in
//! `spec_source.parse_error`.
//!
//! # Compatibility with the real OpenSpec tool
//!
//! Everything this module assumes about the file format was obtained by
//! running `@fission-ai/openspec@1.11.0`, not by reading its docs — see
//! `tasks/phase-9-context.md`, section "9a-2". Two findings from that
//! spike are load-bearing here:
//!
//! - **`<!-- id: REQ-... -->` survives the real tool untouched**,
//!   including `openspec archive`, which rewrites the whole spec file.
//!   That is what makes decision **D4** (platform-allocated, immutable
//!   requirement IDs carried in the file itself) viable at all.
//! - **The tool associates that comment by position**, and gets it wrong
//!   silently when the comment is misplaced: an ID sitting after a
//!   `#### Scenario:` heading is parsed into *that scenario's* raw text,
//!   not the next requirement's. [`parse`] therefore uses the tool's own
//!   real association rule (see [`parser`]) and reports a misplaced ID as
//!   a [`Finding`] rather than silently binding it to the wrong
//!   requirement.

mod parser;
mod render;

pub use parser::{
    check_unique_ids, parse, Capability, DuplicateId, Finding, FindingKind, ParseError, Requirement, RequirementId, Scenario, MAX_FILE_BYTES, MAX_REQUIREMENTS,
    MAX_SCENARIOS_PER_REQUIREMENT,
};
pub use render::render;
