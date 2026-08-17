//! CODEOWNERS-style reviewer routing (P2-5, `P2-T4`, `ARCHITECTURE.md`
//! §4.2a's Review & Collaboration Service). GitHub's own documented
//! `CODEOWNERS` syntax reuses `.gitignore` pattern syntax verbatim, so
//! this reuses `gix_glob::Pattern` — the same gitignore-pattern engine
//! `gix`'s own `.gitignore` handling is built on (`gix-ignore`'s
//! `search.rs` calls the identical `matches_repo_relative_path` with the
//! identical `NO_MATCH_SLASH_LITERAL` mode this module uses) — rather
//! than hand-rolling glob semantics, which is exactly the kind of subtle,
//! easy-to-get-wrong matching logic §6's "use gitoxide for git-shaped
//! operations" reasoning already argues for reusing rather than
//! reimplementing.
//!
//! **Precedence: the last matching line in the file wins** — GitHub's own
//! documented rule, and the same "later takes precedence" semantics
//! `.gitignore` itself uses. **Negation (`!pattern`) is not supported** —
//! GitHub's own CODEOWNERS spec doesn't document it as meaningful either;
//! parsed via `Pattern::from_bytes_without_negation` so a `!`-prefixed
//! pattern is matched literally rather than silently inverted.
//!
//! **Not built:** team-name resolution (`@org/team` → its member list) —
//! this module routes to whatever string a `CODEOWNERS` line names,
//! verbatim, the same way GitHub's own UI shows `@org/team` unresolved
//! until asked to expand it; resolving a team to individual subjects
//! would need an actual team/group concept this platform's role-binding
//! model doesn't have yet (`ARCHITECTURE.md` §4.4a's org tree grants
//! roles to individual subjects, not named teams).

use bstr::ByteSlice;
use gix_glob::{pattern::Case, wildmatch, Pattern};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeownersRule {
    pub pattern: String,
    pub owners: Vec<String>,
}

/// Parses `CODEOWNERS` file content into its rules, in file order. `#`
/// comments and blank lines are skipped; a line with a pattern but no
/// owners is also skipped (a typo'd line shouldn't break routing for
/// every other line) rather than treated as an error — matching how a
/// real `CODEOWNERS` file is never something this platform gets to
/// reject: it's committed content this API only ever reads.
pub fn parse(content: &str) -> Vec<CodeownersRule> {
    content
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let mut parts = line.split_whitespace();
            let pattern = parts.next()?.to_string();
            let owners: Vec<String> = parts.map(str::to_string).collect();
            if owners.is_empty() {
                return None;
            }
            Some(CodeownersRule { pattern, owners })
        })
        .collect()
}

/// Whether `pattern` covers `full_path` — either directly (`full_path`
/// itself matches, checked as a file), or via a `MUST_BE_DIR` pattern
/// (trailing `/`, e.g. `/docs/`) matching one of `full_path`'s ancestor
/// directories, checked as a directory. This second check is the part a
/// single [`Pattern::matches_repo_relative_path`] call doesn't give for
/// free: real `.gitignore`/`CODEOWNERS` directory patterns match
/// everything *underneath* the directory, not just the directory's own
/// literal path — `gix-ignore`'s own real matcher gets this by walking
/// the tree top-down and checking each directory as it's entered; this
/// module has no tree walk (`changed_paths` is a flat list from a diff),
/// so it recovers the same result by checking every ancestor directory
/// of each path explicitly instead.
fn pattern_covers_path(pattern: &Pattern, full_path: &str) -> bool {
    let matches_one = |candidate: &str, is_dir: bool| {
        let basename_start = candidate.rfind('/').map(|i| i + 1);
        pattern.matches_repo_relative_path(candidate.as_bytes().as_bstr(), basename_start, Some(is_dir), Case::Sensitive, wildmatch::Mode::NO_MATCH_SLASH_LITERAL)
    };
    if matches_one(full_path, false) {
        return true;
    }
    let mut end = full_path.len();
    while let Some(slash) = full_path[..end].rfind('/') {
        if matches_one(&full_path[..slash], true) {
            return true;
        }
        end = slash;
    }
    false
}

/// For each of `changed_paths` that matches at least one rule, the
/// owners of the **last** matching rule (file order) — GitHub's own
/// documented precedence. A path matched by no rule is absent from the
/// result entirely, never mapped to an empty owner list.
pub fn route(rules: &[CodeownersRule], changed_paths: &[String]) -> BTreeMap<String, Vec<String>> {
    let mut result = BTreeMap::new();
    for path in changed_paths {
        let matched = rules.iter().rev().find_map(|rule| {
            let pattern = Pattern::from_bytes_without_negation(rule.pattern.as_bytes())?;
            pattern_covers_path(&pattern, path).then_some(&rule.owners)
        });
        if let Some(owners) = matched {
            result.insert(path.clone(), owners.clone());
        }
    }
    result
}

/// The distinct union of owners across every changed path's routed rule
/// — "who needs to review this MR at all", collapsing [`route`]'s
/// per-path detail into the actual reviewer set a caller needs. Sorted
/// (a `BTreeSet`), so the result is deterministic regardless of
/// `changed_paths`' own order.
pub fn required_reviewers(rules: &[CodeownersRule], changed_paths: &[String]) -> Vec<String> {
    let mut owners: BTreeSet<String> = BTreeSet::new();
    for path_owners in route(rules, changed_paths).into_values() {
        owners.extend(path_owners);
    }
    owners.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(strs: &[&str]) -> Vec<String> {
        strs.iter().map(|s| s.to_string()).collect()
    }

    // ------------------------------------------------------------------
    // P2-5's own DoD: "a CODEOWNERS fixture suite (sample files +
    // expected assignees) 100% match" -- each test below is one fixture:
    // a real CODEOWNERS file, a real changed-path set, an expected owner
    // set, checked exactly.
    // ------------------------------------------------------------------

    #[test]
    fn global_owner_catches_everything() {
        let rules = parse("* @global-owner\n");
        assert_eq!(required_reviewers(&rules, &paths(&["README.md", "src/main.rs", "docs/a/b/c.md"])), vec!["@global-owner"]);
    }

    #[test]
    fn a_later_more_specific_rule_overrides_an_earlier_global_one() {
        let rules = parse(
            "* @global-owner\n\
             /docs/ @doc-team\n",
        );
        let routed = route(&rules, &paths(&["src/main.rs", "docs/guide.md"]));
        assert_eq!(routed["src/main.rs"], vec!["@global-owner"]);
        assert_eq!(routed["docs/guide.md"], vec!["@doc-team"], "the later, more specific rule should win, not both");
    }

    #[test]
    fn later_line_wins_even_between_two_equally_specific_rules() {
        // GitHub's own documented rule is purely "last match in the
        // file", not "most specific pattern" -- this fixture proves this
        // module follows *that* rule, not a specificity heuristic that
        // would give the same answer for the fixture above but a
        // different one here.
        let rules = parse(
            "*.rs @rust-team\n\
             *.rs @rewrite-team\n",
        );
        assert_eq!(required_reviewers(&rules, &paths(&["src/main.rs"])), vec!["@rewrite-team"]);
    }

    #[test]
    fn multiple_owners_on_one_line_are_all_routed() {
        let rules = parse("/infra/ @sre-team @platform-team\n");
        assert_eq!(required_reviewers(&rules, &paths(&["infra/deploy.yaml"])), vec!["@platform-team", "@sre-team"]);
    }

    #[test]
    fn directory_anchored_pattern_does_not_match_a_same_named_file_elsewhere() {
        let rules = parse("/docs/ @doc-team\n");
        let routed = route(&rules, &paths(&["docs/a.md", "src/docs/b.md"]));
        assert_eq!(routed.get("docs/a.md"), Some(&vec!["@doc-team".to_string()]));
        assert_eq!(routed.get("src/docs/b.md"), None, "a leading-`/` pattern is anchored to the repo root, not any directory named docs");
    }

    #[test]
    fn double_star_matches_across_directories() {
        let rules = parse("/src/**/generated/* @codegen-team\n");
        let routed = route(&rules, &paths(&["src/a/b/generated/file.rs", "src/generated/file.rs", "src/a/other/file.rs"]));
        assert_eq!(routed.get("src/a/b/generated/file.rs"), Some(&vec!["@codegen-team".to_string()]));
        assert_eq!(routed.get("src/generated/file.rs"), Some(&vec!["@codegen-team".to_string()]));
        assert_eq!(routed.get("src/a/other/file.rs"), None);
    }

    #[test]
    fn a_path_matching_no_rule_is_absent_not_empty() {
        let rules = parse("/docs/ @doc-team\n");
        let routed = route(&rules, &paths(&["src/main.rs"]));
        assert!(!routed.contains_key("src/main.rs"));
        assert!(required_reviewers(&rules, &paths(&["src/main.rs"])).is_empty());
    }

    #[test]
    fn comments_and_blank_lines_and_malformed_lines_are_ignored() {
        let rules = parse(
            "# top-level comment\n\
             \n\
             * @global-owner\n\
             \n\
             # a pattern with no owners is skipped, not an error\n\
             /orphan/\n\
             /docs/ @doc-team\n",
        );
        assert_eq!(rules.len(), 2, "the comment, blank lines, and the owner-less line should all be skipped: {rules:?}");
    }

    #[test]
    fn required_reviewers_deduplicates_an_owner_named_by_several_matching_paths() {
        let rules = parse("* @global-owner\n");
        assert_eq!(required_reviewers(&rules, &paths(&["a.txt", "b.txt", "c.txt"])), vec!["@global-owner"], "one owner, however many paths route to them");
    }
}

#[allow(dead_code)]
fn deliberate_clippy_warning_for_live_ci_verification() -> String {
    std::iter::repeat('y').take(5).collect()
}
