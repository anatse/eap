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
//! **8a (model & diagram) and 8c (deployment view) are `DONE`** — the
//! parser, glob-match primitives, projection tables, diagram rendering,
//! address normalization, and the inventory parser + `deployment_unit`
//! projection all live here. `8d` (L2/L3 conformance) is the current
//! phase — `l3.rs` is its first, I/O-free half.
//!
//! Full design: `tasks/architecture-model-plan.md` (§8 decisions, §10
//! security requirements, §11 architectural sweep). Decision log for this
//! phase specifically: `tasks/phase-8-context.md`.

mod address;
mod conformance_setting;
mod config_projection;
mod deployment_store;
mod dialect;
mod diagram;
mod identity;
mod inventory;
mod l2;
mod l3;
mod layers;
mod overlap;
mod parser;
mod resolve;
mod rules;
mod store;
mod yaml_errors;

pub use address::normalize_address;
pub use config_projection::{NewConfigKey, NewDeploymentEndpoint, NewEnvironmentSource, StoredDeploymentEndpoint, StoredEnvironmentSource};
pub use deployment_store::{StoredDeploymentBinding, StoredDeploymentUnit, VersionSource};
pub use dialect::{decode as decode_dialect, decode_wasm_adapter_output, ConfigDocument, DecodeNote, DocumentFormat};
pub use diagram::{node_href, render as render_diagram, Diagram, DiagramNode};
pub use identity::{compare_layers, IdentityFinding, IdentityFindingKind, LayerKeys};
pub use layers::{overlay, EffectiveValue, ListStrategy, OverlayPolicy};
pub use resolve::{resolve, Unresolved};
pub use rules::{
    extract as extract_rules, parse as parse_rules, EndpointRule, ExtractedEndpoint, ExtractedReference, ExtractedVersion, Extracted, ReferenceRule, ResolveSettings, Rule, RulesError,
    RulesFile, VersionRule,
};
pub use inventory::{parse_inventory, InventoryEntry, InventoryError};
pub use l2::{evaluate as evaluate_l2, ConfigReference, L2Finding, L2FindingKind, L2Report, Target as L2Target};
pub use l3::{evaluate as evaluate_l3, Finding, FindingKind, L3Report, SymbolOccurrence};
pub use overlap::owning_element;
pub use parser::{Binding, DeploymentBinding, DeploymentParameter, DeploymentResultPolicy, Element, ElementKind, Environment, EnvironmentSource, Model, ParseError, Relation, parse};
pub use store::{ArchitectureStore, StoredModel};
