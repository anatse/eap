//! `arch_binding` overlap resolution (task 8a-4, plan §8.18). When two
//! elements' bindings both claim a path in the same repository — a
//! broad element and a narrower one nested inside its own claim, e.g.
//! `Billing` bound to `billing-api` as a whole and `ChargeHandler`
//! bound to `billing-api:src/charge/**` — the **longest `path_glob`
//! string wins**, mirroring `metadata::branch_protection::matching_rule`
//! exactly (`tasks/phase-8-context.md`'s 2026-08-25 entry on why this is
//! modeled on `branch_protection`, not extracted from
//! `codeowners.rs::route()`, which resolves overlaps by a completely
//! different policy — last line in the file wins).
//!
//! A binding with `path_glob: None` claims the whole repository; it
//! matches every path in that repo but, being the least specific
//! possible claim, always loses to any real glob on the same repo — its
//! effective length for the `max_by_key` comparison is the empty
//! string's, `0`, the same way an unset pattern can never out-rank a
//! real one.

use crate::{Binding, Element};
use git::glob::glob_covers_path;

fn binding_covers(binding: &Binding, repo: &str, path: &str) -> bool {
    if binding.repo != repo {
        return false;
    }
    match &binding.path_glob {
        None => true,
        Some(glob) => glob_covers_path(glob, path),
    }
}

/// The element that owns `path` within `repo` — the element whose
/// matching binding has the longest `path_glob` among every element
/// with a binding that covers this exact `(repo, path)`. `None` if no
/// element's bindings cover it at all.
pub fn owning_element<'a>(elements: &'a [Element], repo: &str, path: &str) -> Option<&'a Element> {
    elements
        .iter()
        .flat_map(|element| element.bindings.iter().map(move |binding| (element, binding)))
        .filter(|(_, binding)| binding_covers(binding, repo, path))
        .max_by_key(|(_, binding)| binding.path_glob.as_deref().unwrap_or("").len())
        .map(|(element, _)| element)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ElementKind;

    fn element(name: &str, repo: &str, path_glob: Option<&str>) -> Element {
        Element {
            stable_id: None,
            name: name.to_string(),
            kind: ElementKind::Component,
            parent: None,
            bindings: vec![Binding { repo: repo.to_string(), path_glob: path_glob.map(str::to_string) }],
        }
    }

    // Mirrors `branch_protection::matching_rule_prefers_the_more_specific_pattern`
    // exactly, per this module's own doc comment and task 8a-4's DoD
    // (`1a-I8`, "zerkalo" of that test).
    #[test]
    fn the_longest_matching_path_glob_wins_when_two_elements_overlap() {
        let billing = element("Billing", "billing-api", Some("src/**"));
        let charge_handler = element("ChargeHandler", "billing-api", Some("src/charge/**"));
        let elements = vec![billing, charge_handler];

        let found = owning_element(&elements, "billing-api", "src/charge/handler.rs").unwrap();
        assert_eq!(found.name, "ChargeHandler", "the longer, narrower glob should win over the broader one");

        let found_other = owning_element(&elements, "billing-api", "src/ledger.rs").unwrap();
        assert_eq!(found_other.name, "Billing", "only the broader glob covers a path outside the narrow one");
    }

    #[test]
    fn a_whole_repo_binding_loses_to_any_real_glob_on_the_same_repo() {
        let billing = element("Billing", "billing-api", None);
        let charge_handler = element("ChargeHandler", "billing-api", Some("src/charge/**"));
        let elements = vec![billing, charge_handler];

        let found = owning_element(&elements, "billing-api", "src/charge/handler.rs").unwrap();
        assert_eq!(found.name, "ChargeHandler", "a real glob is more specific than the whole-repo claim, however the two are ordered in the input");
    }

    #[test]
    fn a_whole_repo_binding_still_wins_when_nothing_else_covers_the_path() {
        let billing = element("Billing", "billing-api", None);
        let elements = vec![billing];

        let found = owning_element(&elements, "billing-api", "src/anything.rs").unwrap();
        assert_eq!(found.name, "Billing");
    }

    #[test]
    fn a_binding_on_a_different_repo_never_matches() {
        let billing = element("Billing", "billing-api", None);
        let elements = vec![billing];
        assert!(owning_element(&elements, "other-repo", "src/anything.rs").is_none());
    }

    #[test]
    fn no_element_covering_the_path_is_none_not_a_panic() {
        let billing = element("Billing", "billing-api", Some("src/charge/**"));
        let elements = vec![billing];
        assert!(owning_element(&elements, "billing-api", "docs/readme.md").is_none());
    }
}
