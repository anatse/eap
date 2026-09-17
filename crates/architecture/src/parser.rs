//! `architecture.yaml` parsing (task 8a-2). Two passes: (1) a resource-
//! bounded YAML deserialize into the `Raw*` shape below, guarding against
//! oversized input and YAML-bomb patterns (plan §10.7) *before* any
//! business rule runs; (2) semantic validation into [`Model`] — the
//! validated, in-memory shape every later slice (import, matcher,
//! renderer) actually works with.
//!
//! **Binding shape, decided here (not litigated in the plan's own §8):**
//! the plan's schema sketch (§2) lists `arch_binding`'s columns as
//! `kind: repo|path_glob|symbol|image · value` — a flat, kind-tagged
//! single value per row. Taken literally that leaves no row-level way to
//! say "*this* path glob scopes *this* repo," which is exactly the fact
//! `arch_binding`'s own prose calls "the whole focus" (an element bound
//! to several repos, each with its own glob). This module instead makes
//! a binding a `{repo, path_glob}` pair, one row per repo attachment,
//! `path_glob: None` meaning "the whole repo" — matching every worked
//! example in the plan's own prose (`repo: billing-api / path:
//! src/charge/**` as one fact, never two). `symbol`/`image` binding kinds
//! are out of 8a's scope entirely (no row in the task table asks for
//! them yet) and are not modeled here — added when a phase that actually
//! reads them exists, not speculatively.
//!
//! **Hierarchy is expressed as YAML nesting (`children:`), flattened to
//! `parent: Option<String>` on [`Element`] here** — closer to how a human
//! actually writes a C4 tree by hand than a flat list with explicit
//! `parent_id` back-references would be, and the flat, parent-linked
//! shape is what the overlap-resolution and rendering code (8a-4, 8a-6)
//! need to search over regardless.

use std::collections::{BTreeSet, HashSet};
use std::sync::LazyLock;

/// Stable architecture identifiers are written into `architecture.yaml` and
/// joined by Phase 9, so they must not depend on a database UUID or display
/// name. Colons support namespaced IDs (`platform:billing`); path separators
/// and whitespace are deliberately excluded.
static ELEMENT_ID: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"^[A-Za-z][A-Za-z0-9._:-]{0,127}$").expect("static regex"));

// ---------------------------------------------------------------------
// Resource limits (plan §10.7 / §10.9) — deliberately far tighter than
// serde_saphyr's own generous library defaults (`max_depth: 64`,
// `max_nodes: 250_000`, ...): `architecture.yaml` is a small,
// hand-authored file, not a data interchange payload. Exceeding any of
// these is not a real deployment's fault ever hitting the ceiling; it's
// the intended tripwire for a malicious or corrupted file.
// ---------------------------------------------------------------------

/// Checked before a single byte is handed to the YAML parser (plan
/// §10.7: "размер файла проверяется до разбора").
const MAX_FILE_BYTES: usize = 1024 * 1024; // 1 MiB
const MAX_YAML_DEPTH: usize = 16;
const MAX_YAML_NODES: usize = 20_000;
const MAX_YAML_EVENTS: usize = 100_000;
const MAX_YAML_ANCHORS: usize = 256;
const MAX_YAML_ALIASES: usize = 256;

/// Business-level limits (plan §10.9), enforced after a successful,
/// resource-bounded parse — independent of the YAML-level `Budget`
/// above, which guards the parser itself, not this crate's own concept
/// of "how big a model is reasonable."
const MAX_ELEMENTS: usize = 2_000;
const MAX_BINDINGS_PER_ELEMENT: usize = 50;
const MAX_RELATIONS: usize = 5_000;
/// A handful of stands (prod/stage/dev, maybe a canary or two) — nothing
/// about this phase's own design (plan §2's schema sketch) expects this
/// to scale anywhere near `MAX_ELEMENTS`; the limit exists for the same
/// "tripwire, not a real ceiling" reason the others do.
const MAX_ENVIRONMENTS: usize = 50;
/// Task 8e-2 (`tasks/architecture-model-8e-correction.md` §3/§6): a real
/// stand layers a handful of config sources (distribution defaults, a
/// per-subsystem stand repo, operator overrides, `common` globals, a
/// sector overlay) — nothing in the corrected design expects this to
/// scale past a dozen or so; same tripwire reasoning as the other limits
/// in this block.
const MAX_SOURCES_PER_ENVIRONMENT: usize = 20;

// ---------------------------------------------------------------------
// Wire shape — what `architecture.yaml` actually deserializes into.
// `deny_unknown_fields` so a typo'd key is a clear parse error, not a
// silently-ignored no-op.
// ---------------------------------------------------------------------

#[derive(Debug, Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    #[serde(default)]
    elements: Vec<RawElement>,
    #[serde(default)]
    relations: Vec<RawRelation>,
    #[serde(default)]
    environments: Vec<RawEnvironment>,
}

/// Task 8c-2's own entry-check decision (`tasks/phase-8-context.md`'s
/// 2026-08-25 entry): the plan never says how the platform learns which
/// file, in which repo, holds a given environment's inventory —
/// resolved the same way §8.11 resolved the identical problem for
/// `architecture.yaml` itself, a small declaration in the file the
/// platform already parses, not a second discovery mechanism.
///
/// **Task 8e-2's own correction** (`tasks/architecture-model-8e-correction.md`
/// §3/§6): a real stand is not one file — it's an ordered, layered stack
/// of config sources across possibly several repos and dialects. This is
/// modeled as `sources: [RawSource]`, precedence low-to-high (later
/// entries win on overlap — the actual merge/overlay policy is `8e-4`'s
/// job, this module only carries the ordered list through).
/// `inventory_path: X` is kept as sugar for the pre-8e shape (single
/// file, same repo, the built-in dialect `8c`'s own parser already
/// speaks) — see [`desugar_sources`] — so every `architecture.yaml`
/// written before this task keeps parsing byte-for-byte identically.
/// The two spellings are mutually exclusive: declaring both is a real
/// authoring mistake (which one wins?), not something to silently
/// prefer one of.
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEnvironment {
    name: String,
    #[serde(default)]
    inventory_path: Option<String>,
    #[serde(default)]
    sources: Vec<RawSource>,
    /// Path (repo-relative, same repo as `architecture.yaml`) to a
    /// declarative reconciliation-rules file — carried through
    /// unvalidated here; reading and interpreting it is `8e-5`'s job.
    #[serde(default)]
    rules: Option<String>,
    #[serde(default)]
    deployment: Option<DeploymentBinding>,
}

/// One layer of a stand's config stack (plan correction §3: `{repo?,
/// ref?, path, overlay?, dialect}`). `repo`/`ref` default to
/// "this repo, this commit" when absent — cross-repo source resolution
/// is `8e-8`'s job (it needs `org_id`, which this pure parser doesn't
/// have). `overlay` is an opaque provenance label (e.g. a sector name);
/// nothing in this module interprets it. `dialect` names which decoder
/// (`8e-3`'s `dialect.rs`) reads this file — required, not defaulted:
/// unlike the legacy single-file shape, an explicit source with no
/// stated dialect is an authoring mistake, not an inferable default.
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSource {
    #[serde(default)]
    repo: Option<String>,
    #[serde(rename = "ref", default)]
    git_ref: Option<String>,
    path: String,
    #[serde(default)]
    overlay: Option<String>,
    dialect: String,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RawElement {
    /// Optional for backwards compatibility. Legacy elements remain
    /// importable but are not joinable by a stable external identity until
    /// an ID is added.
    #[serde(default)]
    id: Option<String>,
    name: String,
    kind: ElementKind,
    #[serde(default)]
    bindings: Vec<RawBinding>,
    #[serde(default)]
    children: Vec<RawElement>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBinding {
    repo: String,
    #[serde(default)]
    path_glob: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRelation {
    from: String,
    to: String,
    #[serde(default)]
    kind: Option<String>,
    /// Hand-authored connection metadata (real user feedback: a
    /// structural `from -> to` relation alone doesn't say what the
    /// connection actually *is*) -- free text, same "any string, no
    /// restriction" posture `kind` already has, never derived from real
    /// inventory (nothing in a config file says what a connection is
    /// *for*; that's an architect's own documentation intent).
    #[serde(default)]
    protocol: Option<String>,
    #[serde(default)]
    port: Option<String>,
    #[serde(default)]
    data: Option<String>,
}

/// `ARCHITECTURE.md` §4.14 / plan §2: `system | container | component`
/// are the ordinary C4 nesting levels; `external_system` (plan §8.2) is
/// an unbound, unowned placeholder that exists only so a diagram can
/// reference a system outside this model without inventing a second
/// model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ElementKind {
    System,
    Container,
    Component,
    ExternalSystem,
}

// ---------------------------------------------------------------------
// Validated model — what every later slice in this crate works with.
// ---------------------------------------------------------------------

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Model {
    pub elements: Vec<Element>,
    pub relations: Vec<Relation>,
    pub environments: Vec<Environment>,
}

/// A declared stand (plan §2: "prod|stage|dev" as the worked examples,
/// not a closed set this module enforces — a real deployment's own
/// naming, e.g. "canary"/"qa", is not this parser's business to
/// restrict; `8c-4`'s schema doesn't need a fixed enum to be useful, and
/// no test in this phase's own suite asks for one).
///
/// `sources` is never empty after a successful parse — every
/// [`RawEnvironment`] desugars to at least one [`EnvironmentSource`]
/// (task 8e-2; see [`desugar_sources`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Environment {
    pub name: String,
    pub sources: Vec<EnvironmentSource>,
    pub rules: Option<String>,
    pub deployment: Option<DeploymentBinding>,
}

/// Versioned permission boundary for an external Dev deployment action.
/// Secret values never enter this model; `secret_refs` contains only names
/// resolved by the selected adapter at execution time.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct DeploymentBinding {
    pub adapter: String,
    #[serde(default)]
    pub integration_ref: Option<String>,
    #[serde(default)]
    pub job: Option<String>,
    #[serde(default)]
    pub secret_refs: Vec<String>,
    #[serde(default)]
    pub parameters: Vec<DeploymentParameter>,
    #[serde(default)]
    pub status_endpoint: Option<String>,
    #[serde(default)]
    pub logs_endpoint: Option<String>,
    #[serde(default)]
    pub result_policy: Option<DeploymentResultPolicy>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct DeploymentParameter {
    pub name: String,
    #[serde(rename = "type")]
    pub parameter_type: String,
    #[serde(default)]
    pub required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct DeploymentResultPolicy {
    #[serde(default)]
    pub required_checks: Vec<String>,
}

/// One layer of a stand's config stack — see [`RawSource`] for what
/// each field means; this is its validated, always-non-empty-`path`
/// counterpart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvironmentSource {
    pub repo: Option<String>,
    pub git_ref: Option<String>,
    pub path: String,
    pub overlay: Option<String>,
    pub dialect: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Element {
    /// Author-controlled identity used for links from OpenSpec and future
    /// impact analysis. `None` means this is a legacy name-only element.
    pub stable_id: Option<String>,
    pub name: String,
    pub kind: ElementKind,
    pub parent: Option<String>,
    pub bindings: Vec<Binding>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    pub repo: String,
    /// `None` means the whole repository is this element (no narrower
    /// claim on any particular path within it).
    pub path_glob: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relation {
    pub from: String,
    pub to: String,
    pub kind: Option<String>,
    pub protocol: Option<String>,
    pub port: Option<String>,
    pub data: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum ParseError {
    #[error("architecture.yaml is {actual_bytes} bytes, over the {limit_bytes}-byte limit")]
    TooLarge { limit_bytes: usize, actual_bytes: usize },

    #[error("{message}")]
    Syntax {
        message: String,
        /// 1-indexed, when the underlying parser could attribute the
        /// error to a location — absent for whole-document failures
        /// (e.g. "more than one YAML document").
        line: Option<u64>,
    },

    #[error("a YAML resource limit was exceeded while parsing (line {line})")]
    ResourceLimit { line: u64 },

    #[error("model declares {actual} elements, over the {limit} limit")]
    TooManyElements { limit: usize, actual: usize },

    #[error("element {element:?} declares {actual} bindings, over the {limit} limit")]
    TooManyBindings { element: String, limit: usize, actual: usize },

    #[error("model declares {actual} relations, over the {limit} limit")]
    TooManyRelations { limit: usize, actual: usize },

    #[error("two elements share the name {name:?} — names must be unique across the whole model")]
    DuplicateElementName { name: String },

    #[error("element {name:?} has invalid stable id {id:?} — use 1-128 chars: letters, digits, '.', '_', ':', '-' (starting with a letter)")]
    InvalidElementId { name: String, id: String },

    #[error("two elements share the stable id {id:?} — stable IDs must be unique across the whole model")]
    DuplicateElementId { id: String },

    #[error("relation {from:?} -> {to:?} references unknown element {unknown:?}")]
    UnknownElementInRelation { from: String, to: String, unknown: String },

    #[error("relation {name:?} -> itself is not allowed")]
    SelfRelation { name: String },

    #[error("external_system element {name:?} must not declare bindings (plan §8.2)")]
    ExternalSystemWithBinding { name: String },

    #[error("model declares {actual} environments, over the {limit} limit")]
    TooManyEnvironments { limit: usize, actual: usize },

    #[error("two environments share the name {name:?} — names must be unique")]
    DuplicateEnvironmentName { name: String },

    #[error("environment {name:?} declares neither inventory_path nor sources — a stand needs at least one config source")]
    EnvironmentMissingSources { name: String },

    #[error("environment {name:?} declares both inventory_path and sources — pick one spelling")]
    EnvironmentHasBothInventoryPathAndSources { name: String },

    #[error("environment {name:?} declares {actual} sources, over the {limit} limit")]
    TooManySources { name: String, limit: usize, actual: usize },

    #[error("environment {name:?} has a source with an empty path")]
    EmptySourcePath { name: String },

    #[error("environment {name:?} has a source with an empty dialect")]
    EmptySourceDialect { name: String },
}

/// Parses and validates `content` as `architecture.yaml`. An empty (or
/// all-whitespace) file is a valid, deliberate "no model declared yet"
/// state (plan §8's own "мелкие правила" block) — returned as
/// `Ok(Model::default())`, never an error; checked before the parser
/// ever sees the input so an empty document's own null/absent-mapping
/// shape never has to be reconciled with `RawFile`'s `Deserialize` impl.
pub fn parse(content: &str) -> Result<Model, ParseError> {
    if content.trim().is_empty() {
        return Ok(Model::default());
    }
    if content.len() > MAX_FILE_BYTES {
        return Err(ParseError::TooLarge { limit_bytes: MAX_FILE_BYTES, actual_bytes: content.len() });
    }

    let options = serde_saphyr::options! {
        budget: serde_saphyr::budget! {
            max_depth: MAX_YAML_DEPTH,
            max_nodes: MAX_YAML_NODES,
            max_events: MAX_YAML_EVENTS,
            max_anchors: MAX_YAML_ANCHORS,
            max_aliases: MAX_YAML_ALIASES,
        },
    };
    let raw: RawFile = serde_saphyr::from_str_with_options(content, options).map_err(map_yaml_error)?;

    validate(raw)
}

fn map_yaml_error(err: serde_saphyr::Error) -> ParseError {
    match crate::yaml_errors::classify_yaml_error(err) {
        crate::yaml_errors::YamlErrorKind::Syntax { message, line } => ParseError::Syntax { message, line },
        crate::yaml_errors::YamlErrorKind::ResourceLimit { line } => ParseError::ResourceLimit { line },
    }
}

fn validate(raw: RawFile) -> Result<Model, ParseError> {
    let mut elements = Vec::new();
    flatten_elements(raw.elements, None, &mut elements)?;

    if elements.len() > MAX_ELEMENTS {
        return Err(ParseError::TooManyElements { limit: MAX_ELEMENTS, actual: elements.len() });
    }

    let mut seen_names: BTreeSet<&str> = BTreeSet::new();
    let mut seen_ids: BTreeSet<&str> = BTreeSet::new();
    for element in &elements {
        if !seen_names.insert(element.name.as_str()) {
            return Err(ParseError::DuplicateElementName { name: element.name.clone() });
        }
        if element.bindings.len() > MAX_BINDINGS_PER_ELEMENT {
            return Err(ParseError::TooManyBindings {
                element: element.name.clone(),
                limit: MAX_BINDINGS_PER_ELEMENT,
                actual: element.bindings.len(),
            });
        }
        if element.kind == ElementKind::ExternalSystem && !element.bindings.is_empty() {
            return Err(ParseError::ExternalSystemWithBinding { name: element.name.clone() });
        }
        if let Some(id) = element.stable_id.as_deref() {
            if !ELEMENT_ID.is_match(id) {
                return Err(ParseError::InvalidElementId { name: element.name.clone(), id: id.to_string() });
            }
            if !seen_ids.insert(id) {
                return Err(ParseError::DuplicateElementId { id: id.to_string() });
            }
        }
    }

    if raw.relations.len() > MAX_RELATIONS {
        return Err(ParseError::TooManyRelations { limit: MAX_RELATIONS, actual: raw.relations.len() });
    }

    let known_names: HashSet<&str> = elements.iter().map(|e| e.name.as_str()).collect();
    let mut relations = Vec::with_capacity(raw.relations.len());
    for r in raw.relations {
        if r.from == r.to {
            return Err(ParseError::SelfRelation { name: r.from });
        }
        if !known_names.contains(r.from.as_str()) {
            return Err(ParseError::UnknownElementInRelation { from: r.from.clone(), to: r.to.clone(), unknown: r.from });
        }
        if !known_names.contains(r.to.as_str()) {
            return Err(ParseError::UnknownElementInRelation { from: r.from.clone(), to: r.to.clone(), unknown: r.to });
        }
        relations.push(Relation { from: r.from, to: r.to, kind: r.kind, protocol: r.protocol, port: r.port, data: r.data });
    }

    if raw.environments.len() > MAX_ENVIRONMENTS {
        return Err(ParseError::TooManyEnvironments { limit: MAX_ENVIRONMENTS, actual: raw.environments.len() });
    }
    let mut seen_env_names: BTreeSet<String> = BTreeSet::new();
    let mut environments = Vec::with_capacity(raw.environments.len());
    for e in raw.environments {
        if !seen_env_names.insert(e.name.clone()) {
            return Err(ParseError::DuplicateEnvironmentName { name: e.name });
        }
        let sources = desugar_sources(&e.name, e.inventory_path, e.sources)?;
        if sources.len() > MAX_SOURCES_PER_ENVIRONMENT {
            return Err(ParseError::TooManySources { name: e.name, limit: MAX_SOURCES_PER_ENVIRONMENT, actual: sources.len() });
        }
        for s in &sources {
            if s.path.trim().is_empty() {
                return Err(ParseError::EmptySourcePath { name: e.name });
            }
            if s.dialect.trim().is_empty() {
                return Err(ParseError::EmptySourceDialect { name: e.name });
            }
        }
        environments.push(Environment { name: e.name, sources, rules: e.rules, deployment: e.deployment });
    }

    Ok(Model { elements, relations, environments })
}

/// Task 8e-2's own compatibility bridge: `inventory_path: X` (pre-8e,
/// still the common case) desugars to a one-element `sources` list —
/// same repo, same commit, the built-in dialect `8c`'s own inventory
/// parser already speaks — so every `architecture.yaml` written before
/// this task keeps parsing into the identical `Model` it always did.
/// Declaring both spellings on the same environment is refused rather
/// than silently preferring one; declaring neither is refused too, not
/// treated as "no sources" (an environment with no source is not a
/// meaningful stand declaration).
fn desugar_sources(name: &str, inventory_path: Option<String>, raw_sources: Vec<RawSource>) -> Result<Vec<EnvironmentSource>, ParseError> {
    match (inventory_path, raw_sources.is_empty()) {
        (Some(_), false) => Err(ParseError::EnvironmentHasBothInventoryPathAndSources { name: name.to_string() }),
        (Some(path), true) => Ok(vec![EnvironmentSource { repo: None, git_ref: None, path, overlay: None, dialect: "builtin".to_string() }]),
        (None, false) => Ok(raw_sources
            .into_iter()
            .map(|s| EnvironmentSource { repo: s.repo, git_ref: s.git_ref, path: s.path, overlay: s.overlay, dialect: s.dialect })
            .collect()),
        (None, true) => Err(ParseError::EnvironmentMissingSources { name: name.to_string() }),
    }
}

/// Depth-first flatten of the `children:` nesting into `out`, stamping
/// each element's real parent name as it goes. Recursion depth here is
/// already bounded by `MAX_YAML_DEPTH` on the way in — the YAML parser
/// itself refused anything deeper before this function ever runs.
fn flatten_elements(raw: Vec<RawElement>, parent: Option<&str>, out: &mut Vec<Element>) -> Result<(), ParseError> {
    for e in raw {
        let bindings = e.bindings.into_iter().map(|b| Binding { repo: b.repo, path_glob: b.path_glob }).collect();
        let name = e.name.clone();
        out.push(Element { stable_id: e.id, name: e.name, kind: e.kind, parent: parent.map(str::to_string), bindings });
        flatten_elements(e.children, Some(&name), out)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // ------------------------------------------------------------------
    // 1a-P1..P7 (tasks/architecture-model-test-plan.md)
    // ------------------------------------------------------------------

    #[test]
    fn a_minimal_valid_model_parses_into_its_elements_and_relations() {
        let yaml = r#"
elements:
  - name: Billing
    kind: container
    bindings:
      - repo: billing-api
        path_glob: "src/charge/**"
    children:
      - name: ChargeHandler
        kind: component
  - name: Ledger
    kind: container
    bindings:
      - repo: ledger-svc
relations:
  - from: Billing
    to: Ledger
    kind: calls
"#;
        let model = parse(yaml).unwrap();
        assert_eq!(model.elements.len(), 3, "{model:?}");
        let billing = model.elements.iter().find(|e| e.name == "Billing").unwrap();
        assert_eq!(billing.kind, ElementKind::Container);
        assert_eq!(billing.parent, None);
        assert_eq!(billing.bindings, vec![Binding { repo: "billing-api".to_string(), path_glob: Some("src/charge/**".to_string()) }]);
        let handler = model.elements.iter().find(|e| e.name == "ChargeHandler").unwrap();
        assert_eq!(handler.parent.as_deref(), Some("Billing"), "nesting must flatten into a real parent link");
        assert_eq!(
            model.relations,
            vec![Relation { from: "Billing".to_string(), to: "Ledger".to_string(), kind: Some("calls".to_string()), protocol: None, port: None, data: None }]
        );
    }

    #[test]
    fn an_element_can_carry_a_rename_safe_stable_id() {
        let yaml = "elements:\n  - id: ARCH-BILLING\n    name: Billing API\n    kind: container\n";
        let model = parse(yaml).unwrap();
        assert_eq!(model.elements[0].stable_id.as_deref(), Some("ARCH-BILLING"));
        assert_eq!(model.elements[0].name, "Billing API");
    }

    #[test]
    fn stable_element_ids_must_be_unique_and_well_formed() {
        let duplicate = "elements:\n  - {id: ARCH-BILLING, name: Billing, kind: container}\n  - {id: ARCH-BILLING, name: Ledger, kind: container}\n";
        assert!(matches!(parse(duplicate), Err(ParseError::DuplicateElementId { id }) if id == "ARCH-BILLING"));

        let invalid = "elements:\n  - {id: ../billing, name: Billing, kind: container}\n";
        assert!(matches!(parse(invalid), Err(ParseError::InvalidElementId { id, .. }) if id == "../billing"));
    }

    #[test]
    fn legacy_elements_without_stable_ids_remain_compatible() {
        let model = parse("elements:\n  - {name: Billing, kind: container}\n").unwrap();
        assert_eq!(model.elements[0].stable_id, None);
    }

    /// Real user feedback on the live architecture UI: a relation needs
    /// to say what protocol/port/data flow over it, not just `from ->
    /// to`. Hand-authored, free text, same posture `kind` already has --
    /// proven here the same way `kind` itself is (round-trips through
    /// `parse` unchanged).
    #[test]
    fn a_relation_carries_optional_protocol_port_and_data_metadata() {
        let yaml = "elements:\n  - {name: Billing, kind: container}\n  - {name: Postgres, kind: external_system}\nrelations:\n  - from: Billing\n    to: Postgres\n    kind: connects_to\n    protocol: postgresql\n    port: \"5432\"\n    data: billing records\n";
        let model = parse(yaml).unwrap();
        assert_eq!(
            model.relations,
            vec![Relation {
                from: "Billing".to_string(),
                to: "Postgres".to_string(),
                kind: Some("connects_to".to_string()),
                protocol: Some("postgresql".to_string()),
                port: Some("5432".to_string()),
                data: Some("billing records".to_string()),
            }]
        );
    }

    #[test]
    fn a_relation_with_no_protocol_port_or_data_leaves_them_none() {
        let yaml = "elements:\n  - {name: Billing, kind: container}\n  - {name: Ledger, kind: container}\nrelations:\n  - {from: Billing, to: Ledger}\n";
        let model = parse(yaml).unwrap();
        assert_eq!(model.relations, vec![Relation { from: "Billing".to_string(), to: "Ledger".to_string(), kind: None, protocol: None, port: None, data: None }]);
    }

    // ------------------------------------------------------------------
    // 8c-2: `environments:` -- task 8c's own entry-check decision
    // (`tasks/phase-8-context.md`'s 2026-08-25 entry).
    // ------------------------------------------------------------------

    #[test]
    fn environments_declare_a_name_and_an_inventory_path() {
        let yaml = "environments:\n  - name: prod\n    inventory_path: deploy/prod.yaml\n  - name: stage\n    inventory_path: deploy/stage.yaml\n";
        let model = parse(yaml).unwrap();
        assert_eq!(
            model.environments,
            vec![
                Environment {
                    name: "prod".to_string(),
                    sources: vec![EnvironmentSource {
                        repo: None,
                        git_ref: None,
                        path: "deploy/prod.yaml".to_string(),
                        overlay: None,
                        dialect: "builtin".to_string()
                    }],
                    rules: None,
                    deployment: None,
                },
                Environment {
                    name: "stage".to_string(),
                    sources: vec![EnvironmentSource {
                        repo: None,
                        git_ref: None,
                        path: "deploy/stage.yaml".to_string(),
                        overlay: None,
                        dialect: "builtin".to_string()
                    }],
                    rules: None,
                    deployment: None,
                },
            ]
        );
    }

    #[test]
    fn an_environment_carries_the_declared_deployment_binding_without_secret_values() {
        let yaml = "environments:\n  - name: dev\n    sources:\n      - path: deploy/dev.yaml\n        dialect: builtin\n    deployment:\n      adapter: jenkins\n      integration_ref: dev-jenkins\n      job: platform-dev-deploy\n      secret_refs: [jenkins/platform-dev]\n      parameters:\n        - name: image_tag\n          type: string\n          required: true\n      status_endpoint: /job/platform-dev-deploy\n      logs_endpoint: /job/platform-dev-deploy/console\n      result_policy:\n        required_checks: [ci/build]\n";
        let binding = parse(yaml).unwrap().environments[0].deployment.clone().unwrap();
        assert_eq!(binding.adapter, "jenkins");
        assert_eq!(binding.integration_ref.as_deref(), Some("dev-jenkins"));
        assert_eq!(binding.secret_refs, vec!["jenkins/platform-dev"]);
        assert_eq!(binding.parameters[0].parameter_type, "string");
        assert_eq!(binding.result_policy.unwrap().required_checks, vec!["ci/build"]);
    }

    // ------------------------------------------------------------------
    // 8e-2: `environments[].sources[]` + `rules`
    // (`tasks/architecture-model-8e-correction.md` §3/§6)
    // ------------------------------------------------------------------

    #[test]
    fn inventory_path_and_an_equivalent_hand_written_sources_list_produce_the_identical_model() {
        let legacy = "environments:\n  - name: prod\n    inventory_path: deploy/prod.yaml\n";
        let spelled_out = "environments:\n  - name: prod\n    sources:\n      - path: deploy/prod.yaml\n        dialect: builtin\n";
        assert_eq!(parse(legacy).unwrap(), parse(spelled_out).unwrap(), "the two spellings must desugar to the identical Model");
    }

    #[test]
    fn a_layered_stand_declares_an_ordered_multi_repo_multi_dialect_source_stack_plus_a_rules_file() {
        let yaml = "environments:\n  - name: prod\n    rules: deploy/prod-rules.yaml\n    sources:\n      - path: defaults/component.yml\n        dialect: yaml\n      - repo: stand-prod\n        ref: main\n        path: prod/prod.conf\n        dialect: properties\n      - repo: common\n        path: global.yml\n        overlay: eu-sector\n        dialect: yaml\n";
        let model = parse(yaml).unwrap();
        let env = &model.environments[0];
        assert_eq!(env.rules.as_deref(), Some("deploy/prod-rules.yaml"));
        assert_eq!(
            env.sources,
            vec![
                EnvironmentSource { repo: None, git_ref: None, path: "defaults/component.yml".to_string(), overlay: None, dialect: "yaml".to_string() },
                EnvironmentSource {
                    repo: Some("stand-prod".to_string()),
                    git_ref: Some("main".to_string()),
                    path: "prod/prod.conf".to_string(),
                    overlay: None,
                    dialect: "properties".to_string()
                },
                EnvironmentSource {
                    repo: Some("common".to_string()),
                    git_ref: None,
                    path: "global.yml".to_string(),
                    overlay: Some("eu-sector".to_string()),
                    dialect: "yaml".to_string()
                },
            ],
            "source order is precedence order (plan correction §3) and must survive parsing untouched"
        );
    }

    #[test]
    fn an_environment_declaring_neither_inventory_path_nor_sources_is_rejected() {
        let yaml = "environments:\n  - name: prod\n";
        let err = parse(yaml).unwrap_err();
        assert!(matches!(&err, ParseError::EnvironmentMissingSources { name } if name == "prod"), "{err:?}");
    }

    #[test]
    fn an_environment_declaring_both_inventory_path_and_sources_is_rejected() {
        let yaml = "environments:\n  - name: prod\n    inventory_path: a.yaml\n    sources:\n      - path: b.yaml\n        dialect: yaml\n";
        let err = parse(yaml).unwrap_err();
        assert!(matches!(&err, ParseError::EnvironmentHasBothInventoryPathAndSources { name } if name == "prod"), "{err:?}");
    }

    #[test]
    fn a_source_with_an_empty_path_is_rejected() {
        let yaml = "environments:\n  - name: prod\n    sources:\n      - path: \"\"\n        dialect: yaml\n";
        let err = parse(yaml).unwrap_err();
        assert!(matches!(&err, ParseError::EmptySourcePath { name } if name == "prod"), "{err:?}");
    }

    #[test]
    fn a_source_with_an_empty_dialect_is_rejected() {
        let yaml = "environments:\n  - name: prod\n    sources:\n      - path: a.yaml\n        dialect: \"\"\n";
        let err = parse(yaml).unwrap_err();
        assert!(matches!(&err, ParseError::EmptySourceDialect { name } if name == "prod"), "{err:?}");
    }

    #[test]
    fn an_environment_with_more_sources_than_the_limit_is_rejected() {
        let mut yaml = "environments:\n  - name: prod\n    sources:\n".to_string();
        for i in 0..(MAX_SOURCES_PER_ENVIRONMENT + 1) {
            yaml.push_str(&format!("      - path: s{i}.yaml\n        dialect: yaml\n"));
        }
        let err = parse(&yaml).unwrap_err();
        assert!(matches!(&err, ParseError::TooManySources { name, .. } if name == "prod"), "{err:?}");
    }

    #[test]
    fn an_architecture_file_with_no_environments_section_parses_with_an_empty_list() {
        let model = parse("elements:\n  - {name: Billing, kind: container}\n").unwrap();
        assert!(model.environments.is_empty());
    }

    #[test]
    fn two_environments_sharing_a_name_are_rejected() {
        let yaml = "environments:\n  - name: prod\n    inventory_path: a.yaml\n  - name: prod\n    inventory_path: b.yaml\n";
        let err = parse(yaml).unwrap_err();
        assert!(matches!(&err, ParseError::DuplicateEnvironmentName { name } if name == "prod"), "{err:?}");
    }

    #[test]
    fn an_environment_with_an_empty_inventory_path_is_rejected() {
        let yaml = "environments:\n  - name: prod\n    inventory_path: \"\"\n";
        let err = parse(yaml).unwrap_err();
        assert!(matches!(&err, ParseError::EmptySourcePath { name } if name == "prod"), "{err:?}");
    }

    #[test]
    fn an_environment_with_an_unknown_field_is_a_parse_error() {
        // `deny_unknown_fields` -- the same discipline every other wire
        // shape in this file already has, proven for this one too rather
        // than assumed from the others.
        let yaml = "environments:\n  - name: prod\n    inventory_path: a.yaml\n    region: us-east-1\n";
        let err = parse(yaml).unwrap_err();
        assert!(matches!(err, ParseError::Syntax { .. }), "{err:?}");
    }

    #[test]
    fn an_element_referencing_an_unknown_element_in_a_relation_is_rejected() {
        let yaml = "elements:\n  - {name: Billing, kind: container}\nrelations:\n  - {from: Billing, to: Nonexistent}\n";
        let err = parse(yaml).unwrap_err();
        assert!(matches!(&err, ParseError::UnknownElementInRelation { unknown, .. } if unknown == "Nonexistent"), "{err:?}");
    }

    #[test]
    fn two_elements_with_the_same_name_are_rejected() {
        let yaml = "elements:\n  - {name: Billing, kind: container}\n  - {name: Billing, kind: component}\n";
        let err = parse(yaml).unwrap_err();
        assert!(matches!(&err, ParseError::DuplicateElementName { name } if name == "Billing"), "{err:?}");
    }

    #[test]
    fn a_relation_pointing_at_itself_is_rejected() {
        let yaml = "elements:\n  - {name: Billing, kind: container}\nrelations:\n  - {from: Billing, to: Billing}\n";
        let err = parse(yaml).unwrap_err();
        assert!(matches!(&err, ParseError::SelfRelation { name } if name == "Billing"), "{err:?}");
    }

    #[test]
    fn an_external_system_with_a_binding_is_rejected() {
        let yaml = "elements:\n  - {name: Stripe, kind: external_system, bindings: [{repo: whatever}]}\n";
        let err = parse(yaml).unwrap_err();
        assert!(matches!(&err, ParseError::ExternalSystemWithBinding { name } if name == "Stripe"), "{err:?}");
    }

    #[test]
    fn malformed_yaml_is_a_clear_parse_error_with_a_line_number() {
        let yaml = "elements:\n  - name: Billing\n    kind: [this is not a scalar\n";
        let err = parse(yaml).unwrap_err();
        match err {
            ParseError::Syntax { line: Some(line), .. } => assert!(line >= 1, "expected a real 1-indexed line, got {line}"),
            other => panic!("expected ParseError::Syntax with a line number, got {other:?}"),
        }
    }

    #[test]
    fn an_empty_model_file_parses_to_an_empty_model_not_an_error() {
        assert_eq!(parse("").unwrap(), Model::default());
        assert_eq!(parse("   \n\n  ").unwrap(), Model::default());
    }

    // ------------------------------------------------------------------
    // S-16..S-19 (tasks/architecture-model-test-plan.md part D) — the
    // parser's own resource limits are part of its DoD, not a follow-up.
    // ------------------------------------------------------------------

    #[test]
    fn a_yaml_anchor_expansion_bomb_is_refused_without_exhausting_memory() {
        // The classic "billion laughs" shape: each anchor aliases the
        // previous one twice, so N anchors expand to 2^N nodes. Each item
        // of a flat `elements:` sequence is independently anchored, and
        // its `children:` field aliases the previous item twice -- this
        // stays schema-valid (`children: Vec<RawElement>` genuinely
        // accepts an aliased `RawElement`) at every generation, unlike an
        // earlier version of this test that aliased mismatched shapes and
        // was actually failing on "expected mapping start", not on the
        // resource budget it claimed to test -- caught by literally
        // running the failing input standalone and reading the real
        // error, per self-ident.md's "never trust a green test I haven't
        // seen red." 25 levels is already ~16 million expansions if the
        // budget doesn't stop it first.
        let mut yaml = String::from("elements:\n- &e0 {name: E0, kind: component}\n");
        for i in 1..25 {
            let prev = i - 1;
            yaml.push_str(&format!("- &e{i} {{name: E{i}, kind: component, children: [*e{prev}, *e{prev}]}}\n"));
        }
        let err = parse(&yaml).unwrap_err();
        assert!(matches!(err, ParseError::ResourceLimit { .. }), "expected the bomb to be refused specifically by the resource budget, got {err:?}");
    }

    #[test]
    fn a_deeply_nested_document_is_refused_rather_than_overflowing_the_stack() {
        let mut yaml = String::new();
        for _ in 0..(MAX_YAML_DEPTH + 50) {
            yaml.push_str("elements:\n- children:\n  ");
        }
        yaml.push_str("- {name: Deep, kind: component}\n");
        let err = parse(&yaml);
        assert!(err.is_err(), "a document nested past the depth budget must be refused, not accepted or panic");
    }

    #[test]
    fn an_oversized_model_file_is_refused_before_parsing_begins() {
        let huge = "x".repeat(MAX_FILE_BYTES + 1);
        let err = parse(&huge).unwrap_err();
        assert!(matches!(err, ParseError::TooLarge { .. }), "{err:?}");
    }

    #[test]
    fn a_model_exceeding_the_element_limit_is_refused_and_keeps_no_partial_state() {
        let mut yaml = String::from("elements:\n");
        for i in 0..(MAX_ELEMENTS + 1) {
            yaml.push_str(&format!("  - {{name: E{i}, kind: component}}\n"));
        }
        let err = parse(&yaml).unwrap_err();
        assert!(matches!(err, ParseError::TooManyElements { .. }), "{err:?}");
    }

    #[test]
    fn a_model_exceeding_the_environment_limit_is_refused() {
        let mut yaml = String::from("environments:\n");
        for i in 0..(MAX_ENVIRONMENTS + 1) {
            yaml.push_str(&format!("  - {{name: env{i}, inventory_path: deploy/env{i}.yaml}}\n"));
        }
        let err = parse(&yaml).unwrap_err();
        assert!(matches!(err, ParseError::TooManyEnvironments { .. }), "{err:?}");
    }

    #[test]
    fn a_model_exceeding_the_binding_limit_on_one_element_is_refused() {
        let mut yaml = String::from("elements:\n  - name: Billing\n    kind: container\n    bindings:\n");
        for i in 0..(MAX_BINDINGS_PER_ELEMENT + 1) {
            yaml.push_str(&format!("      - {{repo: repo-{i}}}\n"));
        }
        let err = parse(&yaml).unwrap_err();
        assert!(matches!(err, ParseError::TooManyBindings { .. }), "{err:?}");
    }
}
