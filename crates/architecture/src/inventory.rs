//! The built-in inventory parser (task 8c-3, plan §2/§10.1). Reads one
//! environment's inventory file — this crate's own minimal YAML, the
//! same reasoning plan §8.11 already used for `architecture.yaml`
//! itself (no existing customer dialect's model fits "which element is
//! this service, what's its address, what version is deployed" without
//! stretching, and a real customer's own format is exactly what a WASM
//! adapter, task 8e, is for instead) — into normalized, storable facts.
//!
//! **§10.1's rule, enforced by construction:** [`parse_inventory`]'s
//! return type, [`InventoryEntry`], has no field for anything *but* the
//! normalized `address` (via [`crate::normalize_address`]) and the
//! optional `version` — the raw file content this function was handed
//! never appears anywhere in its own output, so a caller that only ever
//! stores what this function returns structurally cannot persist raw
//! inventory content by accident (`S-3`; a digest of the raw content, if
//! a caller wants provenance, is the caller's own job — hashing untouched
//! bytes needs no help from this module).
//!
//! Resource limits mirror `parser.rs`'s own discipline for
//! `architecture.yaml` (plan §10.7's reasoning, applied here even though
//! §10.2's own streaming-decompression limit is scoped to phase 3's SCIP
//! upload route specifically, not this git-blob-read path) — smaller
//! ceilings throughout, since one environment's service list is smaller
//! than a whole architecture model by construction.

use crate::yaml_errors::{classify_yaml_error, YamlErrorKind};
use std::collections::BTreeSet;

const MAX_INVENTORY_BYTES: usize = 256 * 1024;
const MAX_YAML_DEPTH: usize = 8;
const MAX_YAML_NODES: usize = 5_000;
const MAX_YAML_EVENTS: usize = 20_000;
const MAX_YAML_ANCHORS: usize = 64;
const MAX_YAML_ALIASES: usize = 64;
const MAX_SERVICES: usize = 500;
/// Matches `parser.rs`'s own `MAX_BINDINGS_PER_ELEMENT` reasoning — a
/// tripwire against a malicious/corrupted file, not a real ceiling any
/// legitimate service's own config is expected to approach.
const MAX_REFERENCES_PER_SERVICE: usize = 50;

#[derive(Debug, Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RawInventory {
    #[serde(default)]
    services: Vec<RawService>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RawService {
    element: String,
    address: String,
    #[serde(default)]
    version: Option<String>,
    /// Task 8d-4a: the addresses *this* service's own config points at
    /// (plan §4's own worked example — `LEDGER_URL` in `Billing`'s
    /// config) — the L2 sverka fact `8c-3`'s original inbound-only
    /// `address` field never captured. See this module's own doc.
    #[serde(default)]
    references: Vec<String>,
}

/// One service's normalized facts, ready to become a `deployment_unit`
/// row (`8c-4`) — `element` names the `architecture.yaml` element this
/// entry is for (matched by name at import time, `8c-5`'s own job, not
/// this parser's — an inventory entry naming an unknown element is not
/// this function's problem to solve).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InventoryEntry {
    pub element: String,
    /// `None` when the raw address had nothing left after normalization
    /// (empty, or credentials/query with no real host) — the entry is
    /// still kept (the element/version facts are real), just without an
    /// address a future L2 comparison could ever use.
    pub address: Option<String>,
    pub version: Option<String>,
    /// Already normalized (`crate::normalize_address`), same boundary
    /// `address` itself goes through — an entry that fails to normalize
    /// is dropped from this list rather than failing the whole service,
    /// the same "skip, don't reject" posture an unresolvable value
    /// already gets elsewhere in this crate (e.g. `git::glob`'s own
    /// unparseable-pattern handling).
    pub references: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum InventoryError {
    #[error("inventory file is {actual_bytes} bytes, over the {limit_bytes}-byte limit")]
    TooLarge { limit_bytes: usize, actual_bytes: usize },

    #[error("{message}")]
    Syntax { message: String, line: Option<u64> },

    #[error("a YAML resource limit was exceeded while parsing (line {line})")]
    ResourceLimit { line: u64 },

    #[error("inventory declares {actual} services, over the {limit} limit")]
    TooManyServices { limit: usize, actual: usize },

    #[error("two services in one inventory file both declare element {element:?}")]
    DuplicateElement { element: String },

    #[error("service {element:?} declares {actual} references, over the {limit} limit")]
    TooManyReferences { element: String, limit: usize, actual: usize },
}

/// Parses `content` (one environment's inventory file) into its
/// normalized service entries. An empty file is a valid "no services
/// declared for this stand yet" state, the same "absence, not an error"
/// posture `architecture.yaml`'s own [`crate::parse`] takes.
pub fn parse_inventory(content: &str) -> Result<Vec<InventoryEntry>, InventoryError> {
    if content.trim().is_empty() {
        return Ok(Vec::new());
    }
    if content.len() > MAX_INVENTORY_BYTES {
        return Err(InventoryError::TooLarge { limit_bytes: MAX_INVENTORY_BYTES, actual_bytes: content.len() });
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
    let raw: RawInventory = serde_saphyr::from_str_with_options(content, options).map_err(|err| match classify_yaml_error(err) {
        YamlErrorKind::Syntax { message, line } => InventoryError::Syntax { message, line },
        YamlErrorKind::ResourceLimit { line } => InventoryError::ResourceLimit { line },
    })?;

    if raw.services.len() > MAX_SERVICES {
        return Err(InventoryError::TooManyServices { limit: MAX_SERVICES, actual: raw.services.len() });
    }

    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut entries = Vec::with_capacity(raw.services.len());
    for service in raw.services {
        if !seen.insert(service.element.clone()) {
            return Err(InventoryError::DuplicateElement { element: service.element });
        }
        if service.references.len() > MAX_REFERENCES_PER_SERVICE {
            return Err(InventoryError::TooManyReferences {
                element: service.element,
                limit: MAX_REFERENCES_PER_SERVICE,
                actual: service.references.len(),
            });
        }
        let references = service.references.iter().filter_map(|r| crate::normalize_address(r)).collect();
        entries.push(InventoryEntry {
            element: service.element,
            address: crate::normalize_address(&service.address),
            version: service.version,
            references,
        });
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_inventory_parses_to_no_services_not_an_error() {
        assert_eq!(parse_inventory("").unwrap(), vec![]);
        assert_eq!(parse_inventory("   \n").unwrap(), vec![]);
    }

    #[test]
    fn a_minimal_inventory_parses_its_services_with_normalized_addresses() {
        let yaml = "services:\n  - element: Billing\n    address: \"postgres://svc:pass@billing-db:5432\"\n    version: \"1.4.2\"\n  - element: Ledger\n    address: \"https://ledger.internal:8443\"\n";
        let entries = parse_inventory(yaml).unwrap();
        assert_eq!(
            entries,
            vec![
                InventoryEntry { element: "Billing".to_string(), address: Some("postgres://billing-db:5432".to_string()), version: Some("1.4.2".to_string()), references: vec![] },
                InventoryEntry { element: "Ledger".to_string(), address: Some("https://ledger.internal:8443".to_string()), version: None, references: vec![] },
            ]
        );
    }

    #[test]
    fn a_services_own_references_are_normalized_the_same_way_its_own_address_is() {
        let yaml = "services:\n  - element: Billing\n    address: \"https://billing.internal:8443\"\n    references:\n      - \"postgres://svc:pass@ledger-db:5432\"\n      - \"redis://cache.internal:6379/0\"\n";
        let entries = parse_inventory(yaml).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].references, vec!["postgres://ledger-db:5432".to_string(), "redis://cache.internal:6379".to_string()]);
    }

    #[test]
    fn an_unnormalizable_reference_is_dropped_not_kept_as_garbage() {
        let yaml = "services:\n  - element: Billing\n    address: \"a:1\"\n    references:\n      - \"\"\n      - \"real:2\"\n";
        let entries = parse_inventory(yaml).unwrap();
        assert_eq!(entries[0].references, vec!["real:2".to_string()]);
    }

    #[test]
    fn a_service_exceeding_the_reference_limit_is_refused() {
        let mut yaml = String::from("services:\n  - element: Billing\n    address: \"a:1\"\n    references:\n");
        for i in 0..(MAX_REFERENCES_PER_SERVICE + 1) {
            yaml.push_str(&format!("      - \"host{i}:80\"\n"));
        }
        let err = parse_inventory(&yaml).unwrap_err();
        assert!(matches!(&err, InventoryError::TooManyReferences { element, .. } if element == "Billing"), "{err:?}");
    }

    #[test]
    fn two_services_declaring_the_same_element_are_rejected() {
        let yaml = "services:\n  - {element: Billing, address: \"a:1\"}\n  - {element: Billing, address: \"b:2\"}\n";
        let err = parse_inventory(yaml).unwrap_err();
        assert!(matches!(&err, InventoryError::DuplicateElement { element } if element == "Billing"), "{err:?}");
    }

    #[test]
    fn an_unparseable_address_keeps_the_entry_with_no_address_rather_than_failing_the_whole_file() {
        let yaml = "services:\n  - {element: Billing, address: \"\"}\n";
        let entries = parse_inventory(yaml).unwrap();
        assert_eq!(entries, vec![InventoryEntry { element: "Billing".to_string(), address: None, version: None, references: vec![] }]);
    }

    #[test]
    fn an_oversized_inventory_is_refused_before_parsing_begins() {
        let huge = "x".repeat(MAX_INVENTORY_BYTES + 1);
        let err = parse_inventory(&huge).unwrap_err();
        assert!(matches!(err, InventoryError::TooLarge { .. }), "{err:?}");
    }

    #[test]
    fn an_inventory_exceeding_the_service_limit_is_refused() {
        let mut yaml = String::from("services:\n");
        for i in 0..(MAX_SERVICES + 1) {
            yaml.push_str(&format!("  - {{element: E{i}, address: \"host{i}:80\"}}\n"));
        }
        let err = parse_inventory(&yaml).unwrap_err();
        assert!(matches!(err, InventoryError::TooManyServices { .. }), "{err:?}");
    }

    #[test]
    fn an_unknown_field_is_a_parse_error() {
        let yaml = "services:\n  - {element: Billing, address: \"a:1\", region: us-east-1}\n";
        let err = parse_inventory(yaml).unwrap_err();
        assert!(matches!(err, InventoryError::Syntax { .. }), "{err:?}");
    }

    #[test]
    fn an_inventory_exceeding_the_alias_budget_is_refused() {
        // `RawService` is flat (no recursive field), so the exponential
        // "billion laughs" shape `parser.rs`'s own equivalent test uses
        // (which needs a nested field to alias into) doesn't apply here
        // -- proving the alias *count* budget itself (`MAX_YAML_ALIASES:
        // 64`) doesn't need exponential blowup, just enough real alias
        // references to one shared anchor to cross the ceiling, well
        // under `MAX_SERVICES` so that limit isn't what actually fires.
        let mut yaml = String::from("services:\n  - {element: E0, address: &shared \"a:1\"}\n");
        for i in 1..70 {
            yaml.push_str(&format!("  - {{element: E{i}, address: *shared}}\n"));
        }
        let err = parse_inventory(&yaml).unwrap_err();
        assert!(matches!(err, InventoryError::ResourceLimit { .. }), "expected the alias budget to fire, got {err:?}");
    }
}
