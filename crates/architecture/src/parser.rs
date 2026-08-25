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
/// `inventory_path` is repo-relative, the same convention `path_glob`
/// already uses, read the same way `architecture.yaml` itself is (a git
/// blob at the pushed commit — `8c-5`'s own job, not this module's).
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEnvironment {
    name: String,
    inventory_path: String,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RawElement {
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Environment {
    pub name: String,
    pub inventory_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Element {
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

    #[error("environment {name:?} has an empty inventory_path")]
    EmptyInventoryPath { name: String },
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
    let line = err.location().map(|l| l.line());
    let message = err.to_string();
    // `Options::with_snippet` (on by default, kept on here for a message
    // worth showing a human) wraps every error in one `Error::WithSnippet`
    // layer, which the crate's own `without_snippet()` peels back — that
    // alone is enough for the direct, no-aliasing case.
    //
    // It is *not* enough for a bomb built out of aliases (the realistic
    // shape): each alias hop that carries a different reference/anchor
    // location re-wraps the true cause in its own `Error::AliasError`
    // (`events::attach_alias_locations_if_missing`), and that wrapper
    // flattens the inner error to `msg: err.to_string()` — the structured
    // `Error::Budget` variant is genuinely gone once an alias boundary is
    // crossed, not just nested deeper. Confirmed by tripping a real
    // depth-budget breach through an anchored/aliased document: the
    // top-level shape was `AliasError`, not `Budget`, even though the
    // rendered text read "budget breached: Depth { .. }" throughout. That
    // prefix (`message_formatters.rs`'s fixed rendering of every
    // `Error::Budget`) is the one signal that survives the flattening, so
    // it backs up the structural check rather than replacing it.
    let is_budget = matches!(err.without_snippet(), serde_saphyr::Error::Budget { .. }) || message.contains("budget breached: ");
    if is_budget {
        ParseError::ResourceLimit { line: line.unwrap_or(0) }
    } else {
        ParseError::Syntax { message, line }
    }
}

fn validate(raw: RawFile) -> Result<Model, ParseError> {
    let mut elements = Vec::new();
    flatten_elements(raw.elements, None, &mut elements)?;

    if elements.len() > MAX_ELEMENTS {
        return Err(ParseError::TooManyElements { limit: MAX_ELEMENTS, actual: elements.len() });
    }

    let mut seen_names: BTreeSet<&str> = BTreeSet::new();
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
        relations.push(Relation { from: r.from, to: r.to, kind: r.kind });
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
        if e.inventory_path.trim().is_empty() {
            return Err(ParseError::EmptyInventoryPath { name: e.name });
        }
        environments.push(Environment { name: e.name, inventory_path: e.inventory_path });
    }

    Ok(Model { elements, relations, environments })
}

/// Depth-first flatten of the `children:` nesting into `out`, stamping
/// each element's real parent name as it goes. Recursion depth here is
/// already bounded by `MAX_YAML_DEPTH` on the way in — the YAML parser
/// itself refused anything deeper before this function ever runs.
fn flatten_elements(raw: Vec<RawElement>, parent: Option<&str>, out: &mut Vec<Element>) -> Result<(), ParseError> {
    for e in raw {
        let bindings = e.bindings.into_iter().map(|b| Binding { repo: b.repo, path_glob: b.path_glob }).collect();
        let name = e.name.clone();
        out.push(Element { name: e.name, kind: e.kind, parent: parent.map(str::to_string), bindings });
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
        assert_eq!(model.relations, vec![Relation { from: "Billing".to_string(), to: "Ledger".to_string(), kind: Some("calls".to_string()) }]);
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
                Environment { name: "prod".to_string(), inventory_path: "deploy/prod.yaml".to_string() },
                Environment { name: "stage".to_string(), inventory_path: "deploy/stage.yaml".to_string() },
            ]
        );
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
        assert!(matches!(&err, ParseError::EmptyInventoryPath { name } if name == "prod"), "{err:?}");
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
