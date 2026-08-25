//! Architecture Model & Conformance (Phase 8, `ARCHITECTURE.md` §4.14,
//! `tasks/phase-8-architecture-model.md`). Turns a C4 description from a
//! picture into a model: every element carries a real binding
//! (repository, path glob, deployment address), so the platform can
//! *compare* the declared architecture against real facts (SCIP
//! references, deployment inventory) instead of only rendering it.
//! `architecture.yaml` in a repository is the source of truth; this crate
//! owns the Postgres projection built from it on every push, the same
//! "domain-specific table, not routed through `metadata`" convention
//! `crates/secrets`/`crates/intelligence` already established — see
//! either of those crates' own `lib.rs` doc for the precedent this one
//! follows.
//!
//! **8a (model & diagram) only, for now** — the parser, the glob-match
//! primitives (§8a-3/§8a-4 of the task table), the projection tables, and
//! the diagram-rendering support each land here as their own commit;
//! `metadata`/`git` are added to this crate's dependencies only once a
//! later slice genuinely needs them (import-on-push needs `git` to read
//! `architecture.yaml`'s blob; nothing here does yet), not speculatively
//! — the same discipline `ARCHITECTURE.md` §4.1's forbidden-edges note
//! asks of every crate in this workspace.
//!
//! Full design: `tasks/architecture-model-plan.md` (§8 decisions, §10
//! security requirements, §11 architectural sweep). Decision log for this
//! phase specifically: `tasks/phase-8-context.md`.

mod address;
mod deployment_store;
mod diagram;
mod inventory;
mod overlap;
mod parser;
mod store;
mod yaml_errors;

pub use address::normalize_address;
pub use deployment_store::{StoredDeploymentUnit, VersionSource};
pub use diagram::{node_href, render as render_diagram, Diagram, DiagramNode};
pub use inventory::{parse_inventory, InventoryEntry, InventoryError};
pub use overlap::owning_element;
pub use parser::{Binding, Element, ElementKind, Environment, Model, ParseError, Relation, parse};
pub use store::{ArchitectureStore, StoredModel};
