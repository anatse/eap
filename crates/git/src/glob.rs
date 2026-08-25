//! Gitignore-style glob matching, shared across every caller that needs
//! "does this one pattern cover this one path" — `apps/server`'s
//! `codeowners.rs` (CODEOWNERS routing) and `architecture`'s
//! `arch_binding` overlap resolution (`ARCHITECTURE.md` §4.14, task
//! 8a-4) both need exactly this primitive and nothing more: no
//! precedence policy attached, since the two callers resolve overlaps
//! completely differently (last-line-in-file for CODEOWNERS,
//! longest-pattern for `arch_binding` — see `tasks/phase-8-context.md`'s
//! 2026-08-25 entry for why those were never the same policy despite an
//! earlier draft plan conflating them).
//!
//! Reuses `gix::glob::Pattern` (`gix_glob` under the hood) rather than
//! hand-rolling glob semantics — the same "use gitoxide for git-shaped
//! operations" reasoning `ARCHITECTURE.md` §6 already argues for, and
//! this *is* a git-shaped operation: CODEOWNERS/`.gitignore` share one
//! documented pattern syntax.

use bstr::ByteSlice;
use gix::glob::{pattern::Case, wildmatch, Pattern};

/// Whether `pattern` covers `full_path` — either directly (`full_path`
/// itself matches, checked as a file), or via a `MUST_BE_DIR` pattern
/// (trailing `/`, e.g. `/docs/`) matching one of `full_path`'s ancestor
/// directories, checked as a directory. This second check is the part a
/// single [`Pattern::matches_repo_relative_path`] call doesn't give for
/// free: real `.gitignore`/CODEOWNERS-style directory patterns match
/// everything *underneath* the directory, not just the directory's own
/// literal path — `gix-ignore`'s own real matcher gets this by walking
/// the tree top-down and checking each directory as it's entered; a flat
/// path list (a diff's changed paths, or an `arch_binding`'s configured
/// path) has no tree walk to piggyback on, so this recovers the same
/// result by checking every ancestor directory of the path explicitly.
pub fn pattern_covers_path(pattern: &Pattern, full_path: &str) -> bool {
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

/// Convenience wrapper around [`pattern_covers_path`] for a caller that
/// only has the glob as a plain string (e.g. `arch_binding.path_glob`)
/// and would otherwise need to depend on `gix`'s own pattern type just
/// to construct one. An unparseable glob covers nothing rather than
/// panicking or propagating a parse error — the same "skip, don't
/// reject" posture `codeowners.rs::route()` already takes for a pattern
/// it can't parse.
pub fn glob_covers_path(glob: &str, full_path: &str) -> bool {
    match Pattern::from_bytes_without_negation(glob.as_bytes()) {
        Some(pattern) => pattern_covers_path(&pattern, full_path),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pattern(s: &str) -> Pattern {
        Pattern::from_bytes_without_negation(s.as_bytes()).expect("valid test pattern")
    }

    // Reproduces `apps/server/src/codeowners.rs`'s own fixture suite at
    // the per-pattern level — corrected `1a-M1` scope per
    // `tasks/phase-8-context.md`'s 2026-08-25 entry: this proves the
    // extracted primitive reproduces per-pattern match/no-match results,
    // not `route()`'s file-order precedence (this module carries no
    // precedence policy at all, so there is nothing to reproduce there).

    #[test]
    fn a_global_star_pattern_covers_any_path() {
        assert!(pattern_covers_path(&pattern("*"), "README.md"));
        assert!(pattern_covers_path(&pattern("*"), "src/main.rs"));
        assert!(pattern_covers_path(&pattern("*"), "docs/a/b/c.md"));
    }

    #[test]
    fn a_root_anchored_directory_pattern_covers_files_underneath_it() {
        let p = pattern("/docs/");
        assert!(pattern_covers_path(&p, "docs/guide.md"));
        assert!(pattern_covers_path(&p, "docs/a/b/c.md"));
        assert!(!pattern_covers_path(&p, "src/main.rs"));
    }

    #[test]
    fn a_root_anchored_pattern_does_not_match_a_same_named_directory_elsewhere() {
        let p = pattern("/docs/");
        assert!(!pattern_covers_path(&p, "src/docs/b.md"), "a leading-`/` pattern is anchored to the repo root, not any directory named docs");
    }

    #[test]
    fn a_double_star_pattern_matches_across_directories() {
        let p = pattern("/src/**/generated/*");
        assert!(pattern_covers_path(&p, "src/a/b/generated/file.rs"));
        assert!(pattern_covers_path(&p, "src/generated/file.rs"));
        assert!(!pattern_covers_path(&p, "src/a/other/file.rs"));
    }

    #[test]
    fn an_extension_pattern_matches_only_that_extension() {
        let p = pattern("*.rs");
        assert!(pattern_covers_path(&p, "src/main.rs"));
        assert!(!pattern_covers_path(&p, "src/main.py"));
    }

    #[test]
    fn a_leading_bang_is_matched_literally_not_as_negation() {
        // `Pattern::from_bytes_without_negation` (used by every caller of
        // this module) is the deliberate choice that makes `!` mean
        // nothing special -- GitHub's own CODEOWNERS spec doesn't
        // document negation as meaningful, so a `!`-prefixed line is
        // routed as a literal pattern rather than silently inverted.
        let p = pattern("!*.rs");
        assert!(!pattern_covers_path(&p, "src/main.rs"), "a `!`-prefixed pattern must not act as negation and match every non-.rs file");
        assert!(pattern_covers_path(&p, "!weird.rs"), "treated literally, `!*.rs` covers a path that genuinely starts with `!`");
    }

    #[test]
    fn glob_covers_path_matches_a_string_glob_and_refuses_an_unparseable_one() {
        assert!(glob_covers_path("src/**/generated/*", "src/a/generated/file.rs"));
        assert!(!glob_covers_path("src/**/generated/*", "src/other.rs"));
        assert!(!glob_covers_path("", "anything"), "an empty glob matches nothing rather than panicking");
    }
}
