//! L2 conformance — services between each other (task 8d-2, plan
//! §4/§8.17/§11.6). A pure function, no I/O, the same `merge_gate::
//! evaluate` precedent `l3.rs`'s own doc already explains — independent
//! of L3 entirely (`3-L2-7`: this module's own signature has no SCIP
//! concept anywhere in it to *be* dependent on).
//!
//! **The mechanism (plan §8.17): matched by address, not variable
//! name.** A config value from one element's own inventory entry (the
//! plan's own worked example: `LEDGER_URL` in `Billing`'s config) is a
//! real edge to whichever *other* element's own [`deployment_unit`]
//! address it equals, on the *same* environment — never by matching a
//! variable's name, which every real config names differently. Both
//! sides of the comparison arrive here already run through [`crate::
//! normalize_address`] (`S-30`'s own property: apply the one boundary
//! function to both sides, not just the stored one) — this module
//! itself does no normalizing of its own; that would risk a second,
//! silently-diverging copy of the exact thing `8c-1` exists to be the
//! only one of.
//!
//! [deployment_unit]: crate::StoredDeploymentUnit
//!
//! **An unmatched address is ignored, never guessed at (`3-L2-4`).** A
//! config value pointing at a real external system (a managed database,
//! a third-party SaaS) — or, just as real, at a target that exists but
//! on a *different* environment (`3-L2-5`: a prod config must never
//! resolve against a stage address) — simply has no entry in `targets`
//! for this call, and produces no edge. This function is given facts
//! for exactly one environment at a time; keeping two environments'
//! facts from ever mixing is the caller's own job (the real "stand
//! isolation" this test proves), not a filter this function applies
//! itself.
//!
//! **Where `references` actually comes from in production is `8d-4`'s
//! job, not this one's** — the same "mechanism now, wiring later"
//! precedent `8a-7`'s `any_repo_readable` and `8c-4`'s
//! `report_cd_version` already set. `8c-3`'s inventory format has no
//! concept yet of "the other addresses this service's config
//! mentions," only its own; extending it (and storing what it finds) is
//! real, separate work for whichever row actually needs it end to end.

use crate::parser::Model;
use std::collections::{BTreeSet, HashMap, HashSet};

/// One element's own address on one environment — already normalized,
/// the same shape [`crate::StoredDeploymentUnit::address`] carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub element: String,
    pub address: String,
}

/// One address a config value referenced, from one element's own
/// inventory entry, on the same environment as `targets` — already
/// normalized.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigReference {
    pub from_element: String,
    pub address: String,
}

/// Task 8d-4c: same `Serialize` reasoning as `l3::FindingKind`'s own doc
/// — the coordinator drops these straight into a check run's `details`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum L2FindingKind {
    UndeclaredRelation { from: String, to: String, environment: String },
    DeadRelation { from: String, to: String, environment: String },
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct L2Finding {
    #[serde(flatten)]
    pub kind: L2FindingKind,
}

/// Task 8e-1 (a real, live bug found while reviewing the phase-8
/// inventory model, independent of that redesign): `L3Report`'s own
/// `IndexMissing`/`Findings` split, mirrored here. `evaluate` used to
/// return a bare `Vec<L2Finding>`, which could not distinguish "no
/// deployment data was ever imported for this stand" from "data exists
/// and every declared relation is genuinely dead" — so a repo that
/// declared an environment but hadn't pushed its inventory file yet
/// produced one false `DeadRelation` per declared relation, on every
/// single check run. The same §8.20 "an unconfigured/not-yet-populated
/// signal must never read as 'nonconformant'" reasoning `L3Report`
/// already applies to a missing SCIP index applies here to a stand with
/// no deployment data at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum L2Report {
    /// Neither inbound targets nor outbound references exist for this
    /// environment — nothing was ever imported (`targets` and
    /// `references` both empty). Distinguished from `Findings(vec![])`,
    /// which means data *was* imported and every relation happens to be
    /// backed by a real edge.
    SourcesMissing,
    Findings(Vec<L2Finding>),
}

/// Evaluates L2 conformance for one environment: `references` (every
/// element's own outbound config addresses on this stand) against
/// `targets` (every element's own inbound address on the *same* stand)
/// and `model.relations`.
pub fn evaluate(model: &Model, environment: &str, targets: &[Target], references: &[ConfigReference]) -> L2Report {
    if targets.is_empty() && references.is_empty() {
        return L2Report::SourcesMissing;
    }

    let target_by_address: HashMap<&str, &str> = targets.iter().map(|t| (t.address.as_str(), t.element.as_str())).collect();

    let mut actual_edges: BTreeSet<(String, String)> = BTreeSet::new();
    for reference in references {
        let Some(&to_element) = target_by_address.get(reference.address.as_str()) else {
            continue; // 3-L2-4/3-L2-5: unmatched (external, or a different environment's own address) -- ignored, not guessed at
        };
        if to_element == reference.from_element {
            continue; // a service's own config naming its own address is not a cross-element edge
        }
        actual_edges.insert((reference.from_element.clone(), to_element.to_string()));
    }

    let declared: HashSet<(&str, &str)> = model.relations.iter().map(|r| (r.from.as_str(), r.to.as_str())).collect();

    let mut findings = Vec::new();
    for (from, to) in &actual_edges {
        if !declared.contains(&(from.as_str(), to.as_str())) {
            findings.push(L2Finding { kind: L2FindingKind::UndeclaredRelation { from: from.clone(), to: to.clone(), environment: environment.to_string() } });
        }
    }
    for relation in &model.relations {
        if !actual_edges.contains(&(relation.from.clone(), relation.to.clone())) {
            findings.push(L2Finding { kind: L2FindingKind::DeadRelation { from: relation.from.clone(), to: relation.to.clone(), environment: environment.to_string() } });
        }
    }
    L2Report::Findings(findings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ElementKind, Relation};

    fn element(name: &str) -> crate::Element {
        crate::Element { stable_id: None, name: name.to_string(), kind: ElementKind::Container, parent: None, bindings: vec![] }
    }

    fn model(elements: Vec<crate::Element>, relations: Vec<Relation>) -> Model {
        Model { elements, relations, environments: vec![] }
    }

    fn target(element: &str, address: &str) -> Target {
        Target { element: element.to_string(), address: address.to_string() }
    }

    fn reference(from: &str, address: &str) -> ConfigReference {
        ConfigReference { from_element: from.to_string(), address: address.to_string() }
    }

    /// Same "unwrap and panic on the wrong variant" shape `l3.rs`'s own
    /// `findings` test helper uses for `L3Report` — every existing test
    /// below is about the `Findings` branch specifically; the
    /// `SourcesMissing` branch gets its own dedicated tests further down.
    fn findings(report: L2Report) -> Vec<L2Finding> {
        match report {
            L2Report::SourcesMissing => panic!("expected Findings, got SourcesMissing"),
            L2Report::Findings(f) => f,
        }
    }

    #[test]
    fn a_config_url_matching_a_targets_address_on_the_same_environment_resolves_to_that_element() {
        let m = model(vec![element("Billing"), element("Ledger")], vec![]);
        let targets = vec![target("Ledger", "postgres://ledger-db:5432")];
        let refs = vec![reference("Billing", "postgres://ledger-db:5432")];
        let findings = findings(evaluate(&m, "prod", &targets, &refs));
        assert_eq!(findings, vec![L2Finding { kind: L2FindingKind::UndeclaredRelation { from: "Billing".to_string(), to: "Ledger".to_string(), environment: "prod".to_string() } }]);
    }

    #[test]
    fn a_resolved_l2_edge_that_is_declared_in_the_model_produces_no_finding() {
        let m = model(vec![element("Billing"), element("Ledger")], vec![Relation { from: "Billing".to_string(), to: "Ledger".to_string(), kind: None, protocol: None, port: None, data: None }]);
        let targets = vec![target("Ledger", "postgres://ledger-db:5432")];
        let refs = vec![reference("Billing", "postgres://ledger-db:5432")];
        assert_eq!(findings(evaluate(&m, "prod", &targets, &refs)), vec![]);
    }

    #[test]
    fn a_resolved_l2_edge_with_no_declared_relation_is_an_undeclared_relation_finding() {
        let m = model(vec![element("Billing"), element("Ledger")], vec![]);
        let targets = vec![target("Ledger", "postgres://ledger-db:5432")];
        let refs = vec![reference("Billing", "postgres://ledger-db:5432")];
        let findings = findings(evaluate(&m, "prod", &targets, &refs));
        assert!(matches!(&findings[..], [L2Finding { kind: L2FindingKind::UndeclaredRelation { .. } }]));
    }

    #[test]
    fn a_config_url_matching_no_known_address_is_ignored_rather_than_guessed_at() {
        let m = model(vec![element("Billing")], vec![]);
        let targets = vec![target("Billing", "https://billing.internal:8443")];
        // Points at a real external system (a managed Postgres, a
        // third-party SaaS) -- nothing in `targets` matches it.
        let refs = vec![reference("Billing", "postgres://external-vendor.example:5432")];
        assert_eq!(findings(evaluate(&m, "prod", &targets, &refs)), vec![], "an unmatched address must produce no finding, not a guessed-at one");
    }

    #[test]
    fn an_address_that_matches_a_target_on_a_different_environment_does_not_resolve() {
        let m = model(vec![element("Billing"), element("Ledger")], vec![]);
        // Simulates the caller correctly scoping `targets` to `prod`
        // alone -- `Ledger`'s *stage* address never appears here at all,
        // so a prod config that happens to reference it can't resolve.
        let targets = vec![target("Ledger", "postgres://ledger-db-prod:5432")];
        let refs = vec![reference("Billing", "postgres://ledger-db-stage:5432")];
        assert_eq!(findings(evaluate(&m, "prod", &targets, &refs)), vec![], "a prod config referencing a stage-only address must not resolve to that element");
    }

    #[test]
    fn an_l2_finding_names_the_environment_it_was_found_on() {
        let m = model(vec![element("Billing"), element("Ledger")], vec![]);
        let targets = vec![target("Ledger", "postgres://ledger-db:5432")];
        let refs = vec![reference("Billing", "postgres://ledger-db:5432")];
        let findings = findings(evaluate(&m, "stage", &targets, &refs));
        let L2FindingKind::UndeclaredRelation { environment, .. } = &findings[0].kind else { panic!("expected UndeclaredRelation, got {:?}", findings[0]) };
        assert_eq!(environment, "stage", "an L2 finding is only useful if it says which stand it was found on");
    }

    /// `3-L2-7`: this module's own signature carries no SCIP concept at
    /// all -- L2 has nothing to depend on, structurally, not just by
    /// convention.
    #[test]
    fn an_l2_check_runs_even_when_no_scip_index_exists() {
        let m = model(vec![element("Billing"), element("Ledger")], vec![]);
        let targets = vec![target("Ledger", "postgres://ledger-db:5432")];
        let refs = vec![reference("Billing", "postgres://ledger-db:5432")];
        assert_eq!(findings(evaluate(&m, "prod", &targets, &refs)).len(), 1);
    }

    /// Task 8e-1, the actual bug fix: a stand with *no* deployment data
    /// imported at all (neither targets nor references) must report
    /// `SourcesMissing`, not manufacture a `DeadRelation` for every
    /// declared relation -- the exact false-positive `run_and_publish`
    /// was producing on every check run for a declared-but-not-yet-
    /// imported environment.
    #[test]
    fn a_stand_with_no_deployment_data_at_all_reports_sources_missing_not_dead_relations() {
        let m = model(
            vec![element("Billing"), element("Ledger")],
            vec![Relation { from: "Billing".to_string(), to: "Ledger".to_string(), kind: None, protocol: None, port: None, data: None }],
        );
        assert_eq!(evaluate(&m, "prod", &[], &[]), L2Report::SourcesMissing);
    }

    /// The other half: *some* real data exists (a target was imported),
    /// but nothing references it -- this is a genuine `DeadRelation`,
    /// not a missing-sources case, and must still be reported. Proves
    /// the `SourcesMissing` guard doesn't overreach into "any conclusion
    /// with zero references."
    #[test]
    fn a_stand_with_targets_but_no_references_still_reports_a_real_dead_relation() {
        let m = model(vec![element("Billing"), element("Ledger")], vec![Relation { from: "Billing".to_string(), to: "Ledger".to_string(), kind: None, protocol: None, port: None, data: None }]);
        let targets = vec![target("Ledger", "postgres://ledger-db:5432")];
        assert_eq!(
            findings(evaluate(&m, "prod", &targets, &[])),
            vec![L2Finding { kind: L2FindingKind::DeadRelation { from: "Billing".to_string(), to: "Ledger".to_string(), environment: "prod".to_string() } }]
        );
    }

}
