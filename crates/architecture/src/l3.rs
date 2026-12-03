//! L3 conformance — components inside one repository (task 8d-1, plan
//! §4/§11.6). A pure function, no I/O, matching `merge_gate::evaluate`'s
//! own precedent for exactly the reason plan §11.6 gives: sverka has to
//! be coverable by an exhaustive case matrix the way `merge_gate` is,
//! which a function that also does its own DB/git calls could never be.
//!
//! **The mechanism (plan §4): SCIP's own def↔ref self-join.** SCIP
//! occurrences carry no explicit call-graph edge — a reference occurrence
//! of a symbol *is* the call site. For every reference of a symbol, this
//! looks up that same symbol's own definition site(s) (a plain in-memory
//! join by `symbol`, mirroring `code_symbol_occurrence`'s own "self-join
//! def↔ref by symbol" description). When the reference's file and the
//! definition's file belong to *different* elements, that pair is a real
//! edge; compared against `model.relations`, it becomes an
//! [`FindingKind::UndeclaredRelation`] finding if undeclared, and a
//! declared relation with no such edge left in the code becomes
//! [`FindingKind::DeadRelation`].
//!
//! **File → element attribution reuses [`crate::owning_element`] (8a-4)
//! directly — not a second copy of the longest-glob-wins rule.** `3-L3-8`
//! (`8.18` applied at the sverka level) is true by construction: there is
//! only one function in this crate that ever decides which element a
//! path belongs to, and this module calls it exactly the same way the
//! diagram renderer or a future read route would.
//!
//! **Two more `mелкие правила` (plan §8's own "small rules block"),
//! enforced here, not left implicit:**
//! - References within one element are never an edge (`3-L3-4`) — a
//!   component built from several files would otherwise find an edge to
//!   *itself* on every internal call.
//! - One finding per fact (`3-L3-7`): a reference whose own file isn't
//!   covered by any element becomes an [`FindingKind::OrphanedPath`]
//!   finding and nothing else — it's skipped when deriving edges, never
//!   also reported as some kind of edge to nowhere.
//!
//! **`3-L3-6`'s own contract lives in the return type, not a caller
//! convention.** "No SCIP index for this commit" and "a real index with
//! zero occurrences" must never collapse into the same empty findings
//! list — plan §8.20's own words, "an unconfigured index must never read
//! as 'no violations'." [`evaluate`] takes `Option<&[SymbolOccurrence]>`
//! and returns [`L3Report::IndexMissing`] for `None` before it ever
//! looks at a single occurrence, so a caller that forgets to check
//! "does an index exist" separately still can't produce a false green.

use crate::owning_element;
use crate::parser::{Element, Model};
use std::collections::{BTreeSet, HashMap, HashSet};

/// One fact from a SCIP index — a definition or a reference to `symbol`
/// at `path` (`is_definition` distinguishes them, matching SCIP's own
/// data model, the same convention `code_symbol_occurrence`/
/// `intelligence::Occurrence` already use). Deliberately not
/// `intelligence::Occurrence` itself — this crate takes plain,
/// self-describing facts rather than depending on a sibling domain
/// crate's own types, the same "facts + model → findings" shape plan
/// §11.6 asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolOccurrence {
    pub symbol: String,
    pub is_definition: bool,
    pub path: String,
}

/// Task 8d-4c: `Serialize` (tagged, flattened into the parent `Finding`)
/// is what lets `apps/server::architecture_conformance` drop a `Vec<Finding>`
/// straight into a check run's own `details: serde_json::Value` with no
/// hand-built JSON shadowing this enum's real shape — the same reasoning
/// `ElementKind`'s own `Serialize` derive already established for this
/// crate's REST responses.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FindingKind {
    /// A real edge exists in the code between two elements that the
    /// model never declared a relation between.
    UndeclaredRelation { from: String, to: String },
    /// The model declares a relation between two elements, but no real
    /// edge between them is left in the code.
    DeadRelation { from: String, to: String },
    /// A file SCIP indexed isn't covered by any element's own bindings.
    OrphanedPath { path: String },
    /// An element bound to this repo whose `path_glob` matches none of
    /// the files SCIP actually indexed — its own code moved or was
    /// deleted without the model following.
    OrphanedElement { element: String },
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Finding {
    #[serde(flatten)]
    pub kind: FindingKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum L3Report {
    /// No SCIP index exists for the commit being checked — plan §8.20:
    /// reported distinctly, never silently folded into an empty findings
    /// list.
    IndexMissing,
    Findings(Vec<Finding>),
}

/// Evaluates L3 conformance for one repository: `model`'s elements as
/// bound to `repo` (the same string a `Binding.repo` field would carry)
/// against `occurrences`, `None` meaning no SCIP index exists for the
/// commit under check.
pub fn evaluate(model: &Model, repo: &str, occurrences: Option<&[SymbolOccurrence]>) -> L3Report {
    let Some(occurrences) = occurrences else {
        return L3Report::IndexMissing;
    };

    let mut defs_by_symbol: HashMap<&str, Vec<&str>> = HashMap::new();
    for occ in occurrences {
        if occ.is_definition {
            defs_by_symbol.entry(occ.symbol.as_str()).or_default().push(occ.path.as_str());
        }
    }

    let all_paths: HashSet<&str> = occurrences.iter().map(|o| o.path.as_str()).collect();
    let mut orphaned_paths: BTreeSet<&str> = BTreeSet::new();
    let mut owner_of: HashMap<&str, &Element> = HashMap::new();
    for &path in &all_paths {
        match owning_element(&model.elements, repo, path) {
            Some(element) => {
                owner_of.insert(path, element);
            }
            None => {
                orphaned_paths.insert(path);
            }
        }
    }

    let mut actual_edges: BTreeSet<(String, String)> = BTreeSet::new();
    for occ in occurrences {
        if occ.is_definition {
            continue;
        }
        let Some(&from_element) = owner_of.get(occ.path.as_str()) else {
            continue; // already recorded as an orphaned path -- 3-L3-7, one finding per fact
        };
        let Some(def_paths) = defs_by_symbol.get(occ.symbol.as_str()) else {
            continue; // no known definition (external crate, stdlib, ...) -- not this sverka's concern
        };
        for &def_path in def_paths {
            if def_path == occ.path {
                continue; // same file: trivially the same element
            }
            let Some(&to_element) = owner_of.get(def_path) else {
                continue;
            };
            if from_element.name == to_element.name {
                continue; // 3-L3-4: within one element is never an edge
            }
            actual_edges.insert((from_element.name.clone(), to_element.name.clone()));
        }
    }

    let declared: HashSet<(&str, &str)> = model.relations.iter().map(|r| (r.from.as_str(), r.to.as_str())).collect();

    let mut findings = Vec::new();
    for (from, to) in &actual_edges {
        if !declared.contains(&(from.as_str(), to.as_str())) {
            findings.push(Finding { kind: FindingKind::UndeclaredRelation { from: from.clone(), to: to.clone() } });
        }
    }
    for relation in &model.relations {
        if !actual_edges.contains(&(relation.from.clone(), relation.to.clone())) {
            findings.push(Finding { kind: FindingKind::DeadRelation { from: relation.from.clone(), to: relation.to.clone() } });
        }
    }
    for &path in &orphaned_paths {
        findings.push(Finding { kind: FindingKind::OrphanedPath { path: path.to_string() } });
    }

    for element in &model.elements {
        if !element.bindings.iter().any(|b| b.repo == repo) {
            continue;
        }
        let owns_any_file = all_paths.iter().any(|&path| owner_of.get(path).map(|e| e.name.as_str()) == Some(element.name.as_str()));
        if !owns_any_file {
            findings.push(Finding { kind: FindingKind::OrphanedElement { element: element.name.clone() } });
        }
    }

    L3Report::Findings(findings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::{Binding, ElementKind};

    const REPO: &str = "billing-api";

    fn element(name: &str, glob: &str) -> Element {
        Element { stable_id: None, name: name.to_string(), kind: ElementKind::Component, parent: None, bindings: vec![Binding { repo: REPO.to_string(), path_glob: Some(glob.to_string()) }] }
    }

    fn model(elements: Vec<Element>, relations: Vec<crate::Relation>) -> Model {
        Model { elements, relations, environments: vec![] }
    }

    fn occ(symbol: &str, is_definition: bool, path: &str) -> SymbolOccurrence {
        SymbolOccurrence { symbol: symbol.to_string(), is_definition, path: path.to_string() }
    }

    fn findings(report: L3Report) -> Vec<FindingKind> {
        match report {
            L3Report::IndexMissing => panic!("expected Findings, got IndexMissing"),
            L3Report::Findings(f) => f.into_iter().map(|f| f.kind).collect(),
        }
    }

    #[test]
    fn a_reference_between_two_components_declared_as_a_relation_produces_no_finding() {
        let a = element("A", "src/a/**");
        let b = element("B", "src/b/**");
        let m = model(vec![a, b], vec![crate::Relation { from: "A".to_string(), to: "B".to_string(), kind: None, protocol: None, port: None, data: None }]);
        let occs = vec![occ("sym1", true, "src/b/lib.rs"), occ("sym1", false, "src/a/main.rs")];
        assert_eq!(findings(evaluate(&m, REPO, Some(&occs))), vec![]);
    }

    #[test]
    fn a_reference_between_two_components_with_no_declared_relation_is_an_undeclared_relation_finding() {
        let a = element("A", "src/a/**");
        let b = element("B", "src/b/**");
        let m = model(vec![a, b], vec![]);
        let occs = vec![occ("sym1", true, "src/b/lib.rs"), occ("sym1", false, "src/a/main.rs")];
        assert_eq!(findings(evaluate(&m, REPO, Some(&occs))), vec![FindingKind::UndeclaredRelation { from: "A".to_string(), to: "B".to_string() }]);
    }

    #[test]
    fn a_declared_relation_with_no_reference_left_in_code_is_a_dead_relation_finding() {
        let a = element("A", "src/a/**");
        let b = element("B", "src/b/**");
        let m = model(vec![a, b], vec![crate::Relation { from: "A".to_string(), to: "B".to_string(), kind: None, protocol: None, port: None, data: None }]);
        // `sym2` in A's own file keeps A from *also* being flagged
        // orphaned (it has no files in this occurrence set otherwise) --
        // isolates this test to the one property it's named for: no
        // reference from A to B is left anywhere.
        let occs = vec![occ("sym1", true, "src/b/lib.rs"), occ("sym2", true, "src/a/lib.rs")];
        assert_eq!(findings(evaluate(&m, REPO, Some(&occs))), vec![FindingKind::DeadRelation { from: "A".to_string(), to: "B".to_string() }]);
    }

    #[test]
    fn references_between_files_of_the_same_component_never_produce_a_finding() {
        let a = element("A", "src/a/**");
        let m = model(vec![a], vec![]);
        let occs = vec![occ("sym1", true, "src/a/lib.rs"), occ("sym1", false, "src/a/main.rs")];
        assert_eq!(findings(evaluate(&m, REPO, Some(&occs))), vec![], "two files of the same element referencing each other must not find an edge to itself");
    }

    #[test]
    fn a_component_whose_path_glob_matches_nothing_is_an_orphaned_element_finding() {
        let a = element("A", "src/a/**");
        let ghost = element("Ghost", "src/moved-away/**");
        let m = model(vec![a, ghost], vec![]);
        let occs = vec![occ("sym1", true, "src/a/lib.rs")];
        assert_eq!(findings(evaluate(&m, REPO, Some(&occs))), vec![FindingKind::OrphanedElement { element: "Ghost".to_string() }]);
    }

    #[test]
    fn a_repository_with_no_scip_index_reports_index_missing_not_an_empty_finding_list() {
        let m = model(vec![], vec![]);
        assert_eq!(evaluate(&m, REPO, None), L3Report::IndexMissing);
    }

    #[test]
    fn a_reference_to_an_uncovered_file_produces_only_an_orphaned_path_finding_not_a_second_relation_finding() {
        let a = element("A", "src/a/**");
        let m = model(vec![a], vec![]);
        // "src/unowned/main.rs" matches no element's own glob.
        let occs = vec![occ("sym1", true, "src/a/lib.rs"), occ("sym1", false, "src/unowned/main.rs")];
        assert_eq!(findings(evaluate(&m, REPO, Some(&occs))), vec![FindingKind::OrphanedPath { path: "src/unowned/main.rs".to_string() }]);
    }

    #[test]
    fn a_file_matched_by_two_overlapping_elements_is_attributed_only_to_the_longer_glob() {
        let broad = element("Broad", "src/**");
        let narrow = element("Narrow", "src/charge/**");
        let m = model(vec![broad, narrow], vec![]);
        // The definition lives under the narrower glob; a naive
        // "first match wins" attribution (rather than 8a-4's own
        // longest-glob-wins `owning_element`) would attribute it to
        // "Broad" instead and misreport this edge's own endpoint.
        let occs = vec![occ("sym1", true, "src/charge/handler.rs"), occ("sym1", false, "src/other.rs")];
        assert_eq!(findings(evaluate(&m, REPO, Some(&occs))), vec![FindingKind::UndeclaredRelation { from: "Broad".to_string(), to: "Narrow".to_string() }]);
    }
}
