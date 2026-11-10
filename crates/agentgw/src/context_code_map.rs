//! locate-economy 2.1 (REQ-CFB-006): the code map of a compiled pack.
//!
//! A model that has to write a test spends its rounds finding where the task lives. The map answers that before the
//! first round: the files that DEFINE the identifiers the task names, the existing test function that mentions most
//! of them (a template to copy the shape of), and the `pub fn` signatures of the helper files beside that test.
//!
//! The map is lexical and deterministic (LOC-D2): the same files at the same SHA and the same task text give the same
//! bytes. It is built from the files of one commit read through the git layer, never from a checkout (LOC-D1), and only
//! from paths the caller may read (REQ-CFB-004). The template is chosen by the identifiers of the TASK only (LOC-D4):
//! with none in common the map says so and carries no template.

use std::collections::{BTreeMap, BTreeSet};

use regex::Regex;

/// The size of a map when nothing else is configured (LOC-D3).
pub const DEFAULT_CODE_MAP_BYTES: usize = 8 * 1024;
/// The size of the map: `EGP_CODE_MAP_BYTES` when set (0 switches the map off), else the default (LOC-D3).
pub fn configured_code_map_bytes() -> usize {
    std::env::var("EGP_CODE_MAP_BYTES").ok().and_then(|value| value.trim().parse().ok()).unwrap_or(DEFAULT_CODE_MAP_BYTES)
}
/// A file larger than this is not read: it is generated or data, not a place to point a model at.
pub const MAX_MAP_FILE_BYTES: u64 = 256 * 1024;
/// The most files read for one map. A repository with more has the rest named in the reason, never silently skipped.
pub const MAX_MAP_FILES: usize = 4000;

const MAX_IDENTIFIERS: usize = 24;
const MAX_LISTED_FILES: usize = 12;
const DEFINITION_WEIGHT: usize = 25;
const MENTION_CAP: usize = 20;
const TEMPLATE_MAX_LINES: usize = 40;
const SUPPORT_SIGNATURES_PER_FILE: usize = 12;
const CODE_EXTENSIONS: [&str; 8] = ["rs", "ts", "tsx", "py", "go", "java", "kt", "sql"];
const SKIPPED_DIRECTORIES: [&str; 7] = ["vendor/", "target/", "node_modules/", "worktrees/", "openspec/changes/archive/", ".git/", "dist/"];

/// One file of the commit the map is built from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapFile {
    pub path: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeMap {
    /// The text a model reads. Empty when no file defines or mentions an identifier of the task.
    pub text: String,
    /// Why the map is what it is: the identifiers used, how many files were read, why there is no template.
    pub reason: String,
    /// Whether the map carries a test function as a template.
    pub has_template: bool,
}

/// True for a path the map may read: code in a known language, outside vendored, built and archived trees.
pub fn is_map_path(path: &str) -> bool {
    let wrapped = format!("/{path}");
    if SKIPPED_DIRECTORIES.iter().any(|dir| path.starts_with(dir) || wrapped.contains(&format!("/{dir}"))) {
        return false;
    }
    path.rsplit_once('.').is_some_and(|(_, extension)| CODE_EXTENSIONS.contains(&extension))
}

/// The identifiers of a task text: names written in snake_case or CamelCase, which are the ones that name code. A plain
/// word is not one. Sorted and without repeats, so that the same text gives the same list.
pub fn task_identifiers(text: &str) -> Vec<String> {
    let word = Regex::new(r"[A-Za-z_][A-Za-z0-9_]{3,}").expect("identifier pattern");
    let mut found: BTreeSet<String> = BTreeSet::new();
    for candidate in word.find_iter(text) {
        let name = candidate.as_str().trim_matches('_');
        let snake = name.contains('_') && name.chars().any(|c| c.is_ascii_lowercase());
        let camel = name.chars().next().is_some_and(|c| c.is_ascii_uppercase()) && name.chars().skip(1).any(|c| c.is_ascii_lowercase()) && name.chars().skip(1).any(|c| c.is_ascii_uppercase());
        let screaming = name.len() >= 5 && name.contains('_') && name.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
        if name.len() >= 4 && (snake || camel || screaming) {
            found.insert(name.to_owned());
        }
    }
    found.into_iter().take(MAX_IDENTIFIERS).collect()
}

struct Scored<'a> {
    file: &'a MapFile,
    defined: BTreeMap<String, usize>,
    score: usize,
}

/// Builds the map of `files` for the task `task_text`, in at most `max_bytes` bytes. `skipped` is the number of files the
/// caller could not read for want of room; it only goes into the reason.
pub fn build_code_map(files: &[MapFile], task_text: &str, max_bytes: usize, skipped: usize) -> CodeMap {
    let identifiers = task_identifiers(task_text);
    let skipped_note = if skipped > 0 { format!("; {skipped} files were not read (limit {MAX_MAP_FILES})") } else { String::new() };
    if max_bytes == 0 || identifiers.is_empty() {
        let why = if max_bytes == 0 { "the code map is switched off".to_owned() } else { "the task names no identifier of code (snake_case or CamelCase)".to_owned() };
        return CodeMap { text: String::new(), reason: format!("no code map: {why}{skipped_note}"), has_template: false };
    }
    let definition = Regex::new(r"\b(?:fn|struct|enum|const|static|mod|trait|type)\s+([A-Za-z_][A-Za-z0-9_]*)").expect("definition pattern");
    let wanted: BTreeSet<&str> = identifiers.iter().map(String::as_str).collect();

    let mut scored: Vec<Scored> = files.iter().filter_map(|file| {
        let mut defined = BTreeMap::new();
        for (index, line) in file.text.lines().enumerate() {
            for captured in definition.captures_iter(line) {
                let name = captured.get(1).map(|m| m.as_str()).unwrap_or_default();
                if wanted.contains(name) {
                    defined.entry(name.to_owned()).or_insert(index + 1);
                }
            }
        }
        let mentions: usize = identifiers.iter().map(|id| file.text.matches(id.as_str()).count()).sum::<usize>().min(MENTION_CAP);
        let score = DEFINITION_WEIGHT * defined.len() + mentions;
        (score > 0).then_some(Scored { file, defined, score })
    }).collect();
    scored.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.file.path.cmp(&b.file.path)));
    scored.truncate(MAX_LISTED_FILES);
    // Files that only mention an identifier point nowhere (found on the stand: a product name in a Russian task gave twelve
    // such files and an unrelated template). A map needs at least one file that defines one of the identifiers.
    if scored.iter().all(|entry| entry.defined.is_empty()) {
        let why = if scored.is_empty() { format!("no file defines or mentions {}", identifiers.join(", ")) } else { format!("no file defines an identifier of the task ({}); {} files only mention them", identifiers.join(", "), scored.len()) };
        return CodeMap { text: String::new(), reason: format!("no code map: {why}{skipped_note}"), has_template: false };
    }

    let mut sections: Vec<String> = Vec::new();
    let mut listing = format!("Files for the identifiers of this task ({}):\n", identifiers.join(", "));
    for entry in &scored {
        if entry.defined.is_empty() {
            listing.push_str(&format!("- {} (mentions them)\n", entry.file.path));
        } else {
            let defs = entry.defined.iter().map(|(name, line)| format!("{name} L{line}")).collect::<Vec<_>>().join(", ");
            listing.push_str(&format!("- {} defines {defs}\n", entry.file.path));
        }
    }
    sections.push(listing);

    let template = best_template(&scored, &identifiers);
    let (template_note, has_template) = match &template {
        Some(found) => {
            sections.push(format!("Closest existing test ({} L{}, mentions {} of the identifiers):\n{}\n", found.path, found.line, found.hits, found.body));
            let dir = found.path.rsplit_once('/').map(|(dir, _)| dir).unwrap_or("");
            let mut support = String::new();
            for helper in files.iter().filter(|f| f.path.rsplit_once('/').map(|(d, _)| d).unwrap_or("") == dir && (f.path.ends_with("/support.rs") || f.path.ends_with("/mod.rs") || f.path == "support.rs" || f.path == "mod.rs") && f.path != found.path) {
                let signatures: Vec<&str> = helper.text.lines().map(str::trim).filter(|l| l.starts_with("pub fn ") || l.starts_with("pub async fn ") || l.starts_with("pub(crate) fn ") || l.starts_with("pub(crate) async fn ")).take(SUPPORT_SIGNATURES_PER_FILE).collect();
                if !signatures.is_empty() {
                    support.push_str(&format!("{}:\n", helper.path));
                    for signature in signatures {
                        support.push_str(&format!("  {}\n", signature.trim_end_matches('{').trim_end()));
                    }
                }
            }
            if !support.is_empty() {
                sections.push(format!("Helpers beside that test:\n{support}"));
            }
            (format!("template {} L{}", found.path, found.line), true)
        }
        None => ("template not chosen: no test function mentions an identifier of the task".to_owned(), false),
    };
    let text = fit_sections(sections, max_bytes);
    let reason = format!("code map for {} ({} files listed, {template_note}){skipped_note}", identifiers.join(", "), scored.len());
    CodeMap { text, reason, has_template }
}

struct Template {
    path: String,
    line: usize,
    hits: usize,
    body: String,
}

/// The test function of the listed files with the most distinct identifiers of the task; at least one. Equal counts go
/// to the earlier path, then the earlier line.
fn best_template(scored: &[Scored], identifiers: &[String]) -> Option<Template> {
    let mut best: Option<Template> = None;
    for entry in scored {
        let lines: Vec<&str> = entry.file.text.lines().collect();
        let mut index = 0;
        while index < lines.len() {
            let is_test_attribute = {
                let line = lines[index].trim();
                line == "#[test]" || line.starts_with("#[tokio::test") || line.starts_with("#[sqlx::test")
            };
            if !is_test_attribute {
                index += 1;
                continue;
            }
            let Some(start) = (index + 1..lines.len().min(index + 5)).find(|&i| lines[i].contains("fn ")) else {
                index += 1;
                continue;
            };
            let mut depth: i64 = 0;
            let mut opened = false;
            let mut end = start;
            for (offset, line) in lines[start..].iter().enumerate() {
                depth += line.matches('{').count() as i64 - line.matches('}').count() as i64;
                opened |= line.contains('{');
                end = start + offset;
                if opened && depth <= 0 {
                    break;
                }
            }
            let body_lines = &lines[start..=end];
            let text = body_lines.join("\n");
            let hits = identifiers.iter().filter(|id| text.contains(id.as_str())).count();
            let better = hits > 0 && best.as_ref().is_none_or(|current| hits > current.hits);
            if better {
                let shown: Vec<&str> = body_lines.iter().take(TEMPLATE_MAX_LINES).copied().collect();
                let mut body = shown.join("\n");
                if body_lines.len() > TEMPLATE_MAX_LINES {
                    body.push_str("\n    // ... cut");
                }
                best = Some(Template { path: entry.file.path.clone(), line: start + 1, hits, body });
            }
            index = end + 1;
        }
    }
    best
}

/// The sections in order, each whole while it fits; the first that does not is cut at a line and ends the map. The result
/// is never longer than `max_bytes`.
fn fit_sections(sections: Vec<String>, max_bytes: usize) -> String {
    let mut out = String::new();
    for section in sections {
        if out.len() + section.len() + 1 <= max_bytes {
            out.push_str(&section);
            out.push('\n');
            continue;
        }
        for line in section.lines() {
            if out.len() + line.len() + 1 > max_bytes {
                break;
            }
            out.push_str(line);
            out.push('\n');
        }
        break;
    }
    out
}

/// Puts the map of a pack among its linked items: right after the task, before the files of the edit scope (LOC-D7). Those
/// files are cut to a fixed size and fill a small budget on their own (stand check 2026-11-10: 5738 of 6000 tokens, the map
/// was left out and the model never saw it), while the map points at the files worth reading in full.
pub fn place_code_map(items: &mut Vec<crate::context_select::SelectedItem>, map: crate::context_select::SelectedItem) {
    let at = items.iter().position(|item| item.kind != crate::context_select::ItemKind::Task).unwrap_or(items.len());
    items.insert(at, map);
}

/// Reads the files of `tip` the caller may see and builds the map of them. Nothing is read from a checkout: `tip` is the
/// commit the pack records as its source, so the same pack is the same map (LOC-D1). A path outside `path_globs` is never
/// opened (REQ-CFB-004), so it can neither be listed nor lend an identifier.
pub async fn read_code_map(
    backend: &dyn git::GitBackend,
    repo_id: common::RepoId,
    tip: &common::Oid,
    path_globs: Option<&[String]>,
    task_text: &str,
    max_bytes: usize,
) -> Result<CodeMap, String> {
    if max_bytes == 0 || task_identifiers(task_text).is_empty() {
        return Ok(build_code_map(&[], task_text, max_bytes, 0));
    }
    let listed = backend.list_files_with_sizes(repo_id, tip.clone()).await.map_err(|e| format!("failed to list the files of {tip}: {e}"))?;
    let mut paths: Vec<String> = listed.into_iter()
        .filter(|(path, size)| *size <= MAX_MAP_FILE_BYTES && is_map_path(path) && path_globs.is_none_or(|globs| globs.iter().any(|glob| crate::path_glob_matches(path, glob))))
        .map(|(path, _)| path).collect();
    paths.sort();
    let skipped = paths.len().saturating_sub(MAX_MAP_FILES);
    paths.truncate(MAX_MAP_FILES);
    let mut files = Vec::with_capacity(paths.len());
    for path in paths {
        let Some(bytes) = backend.read_blob_at_path(repo_id, tip.clone(), &path).await.map_err(|e| format!("failed to read {path}: {e}"))? else { continue };
        if let Ok(text) = String::from_utf8(bytes) {
            files.push(MapFile { path, text });
        }
    }
    Ok(build_code_map(&files, task_text, max_bytes, skipped))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, text: &str) -> MapFile {
        MapFile { path: path.to_owned(), text: text.to_owned() }
    }

    fn fixture() -> Vec<MapFile> {
        vec![
            file("crates/billing/src/invoice.rs", "pub struct InvoiceTotal;\n\npub fn apply_discount_rate(total: u64) -> u64 {\n    total\n}\n"),
            file("crates/billing/src/tests/mod.rs", "pub fn invoice_fixture() -> u64 {\n    1\n}\n"),
            file("crates/billing/src/tests/invoice_tests.rs", "use super::*;\n\n#[test]\nfn discount_rate_is_applied_to_the_total() {\n    let total = invoice_fixture();\n    assert_eq!(apply_discount_rate(total), 1);\n}\n\n#[test]\nfn unrelated_thing() {\n    assert!(true);\n}\n"),
            file("crates/other/src/lib.rs", "pub fn nothing() {}\n"),
            file("vendor/dep/src/lib.rs", "pub fn apply_discount_rate() {}\n"),
        ]
    }

    const TASK: &str = "Add apply_discount_rate to the InvoiceTotal flow; the rate must be applied once.";

    #[test]
    fn the_map_names_the_files_that_define_the_identifiers_and_a_test_to_copy() {
        let map = build_code_map(&fixture(), TASK, DEFAULT_CODE_MAP_BYTES, 0);
        assert!(map.text.contains("crates/billing/src/invoice.rs defines"), "{}", map.text);
        assert!(map.text.contains("apply_discount_rate L3") && map.text.contains("InvoiceTotal L1"), "{}", map.text);
        assert!(map.has_template && map.text.contains("fn discount_rate_is_applied_to_the_total"), "{}", map.text);
        assert!(!map.text.contains("unrelated_thing"), "the template is the test with the most identifiers");
        assert!(map.text.contains("pub fn invoice_fixture() -> u64"), "the helpers beside the template: {}", map.text);
        assert!(map.reason.contains("template crates/billing/src/tests/invoice_tests.rs"), "{}", map.reason);
    }

    #[test]
    fn two_builds_of_the_same_input_are_the_same_bytes_whatever_the_order_of_files() {
        let mut reversed = fixture();
        reversed.reverse();
        let first = build_code_map(&fixture(), TASK, DEFAULT_CODE_MAP_BYTES, 0);
        assert_eq!(first, build_code_map(&fixture(), TASK, DEFAULT_CODE_MAP_BYTES, 0));
        assert_eq!(first, build_code_map(&reversed, TASK, DEFAULT_CODE_MAP_BYTES, 0), "the order the git layer lists files in does not matter");
    }

    #[test]
    fn a_switched_off_map_is_empty_and_says_so() {
        let map = build_code_map(&fixture(), TASK, 0, 0);
        assert!(map.text.is_empty() && map.reason.contains("switched off"), "{map:?}");
    }

    /// LOC-D4: a test that shares no identifier with the task is a wrong template, and a wrong one is worse than none.
    #[test]
    fn no_test_with_a_common_identifier_means_no_template_and_the_reason_says_so() {
        let files = vec![file("src/invoice.rs", "pub fn apply_discount_rate() {}\n"), file("src/tests.rs", "use crate::apply_discount_rate;\n\n#[test]\nfn something_else() {\n    assert!(true);\n}\n")];
        let map = build_code_map(&files, TASK, DEFAULT_CODE_MAP_BYTES, 0);
        assert!(!map.has_template && !map.text.contains("Closest existing test"), "{}", map.text);
        assert!(map.text.contains("src/invoice.rs defines"), "the files are still listed");
        assert!(map.reason.contains("template not chosen: no test function mentions an identifier of the task"), "{}", map.reason);
    }

    /// Found on the stand: a task whose only identifier is a product name got twelve files that merely mention it. A map in
    /// which no file defines an identifier of the task points nowhere, so there is none.
    #[test]
    fn files_that_only_mention_an_identifier_make_no_map() {
        let files = vec![file("src/a.rs", "// see OpenSpec here\n"), file("src/b.rs", "let name = \"OpenSpec\";\n#[test]\nfn t() {\n    assert!(\"OpenSpec\".len() > 0);\n}\n")];
        let map = build_code_map(&files, "Parse OpenSpec text with ParseOpenSpec", DEFAULT_CODE_MAP_BYTES, 0);
        assert!(map.text.is_empty() && !map.has_template, "{map:?}");
        assert!(map.reason.contains("no file defines an identifier of the task"), "{}", map.reason);
    }

    /// The words of a requirement do not choose the template: only the identifiers of the task do.
    #[test]
    fn plain_words_of_the_task_are_not_identifiers() {
        assert_eq!(task_identifiers("Show the model name in the answer of the explorer"), Vec::<String>::new());
        assert_eq!(task_identifiers("call `apply_discount_rate` on InvoiceTotal, see MAX_LINES"), ["InvoiceTotal", "MAX_LINES", "apply_discount_rate"]);
        let map = build_code_map(&fixture(), "Show the model name in the answer", DEFAULT_CODE_MAP_BYTES, 0);
        assert!(map.text.is_empty() && map.reason.contains("names no identifier"), "{map:?}");
    }

    #[test]
    fn a_map_never_exceeds_its_budget_and_keeps_the_listing_before_the_template() {
        let mut files = fixture();
        files.push(file("src/big_tests.rs", &format!("#[test]\nfn big_apply_discount_rate_InvoiceTotal() {{\n{}\n}}\n", "    let apply_discount_rate = InvoiceTotal;\n".repeat(60))));
        for budget in [60, 200, 400, 1000, DEFAULT_CODE_MAP_BYTES] {
            let map = build_code_map(&files, TASK, budget, 0);
            assert!(map.text.len() <= budget, "budget {budget}: {} bytes", map.text.len());
        }
        let small = build_code_map(&files, TASK, 200, 0);
        assert!(small.text.starts_with("Files for the identifiers"), "{}", small.text);
    }

    #[test]
    fn vendored_built_and_archived_trees_are_not_map_paths() {
        for path in ["vendor/x/src/lib.rs", "crates/a/vendor/x.rs", "target/debug/a.rs", "openspec/changes/archive/old/x.rs", "web/node_modules/a.ts", "README.md", "data/model.onnx"] {
            assert!(!is_map_path(path), "{path}");
        }
        for path in ["crates/a/src/lib.rs", "apps/web/src/App.tsx", "db/migrations/001.sql"] {
            assert!(is_map_path(path), "{path}");
        }
    }

    #[test]
    fn files_not_read_are_named_in_the_reason() {
        let map = build_code_map(&fixture(), TASK, DEFAULT_CODE_MAP_BYTES, 17);
        assert!(map.reason.contains("17 files were not read"), "{}", map.reason);
    }

    fn item(kind: crate::context_select::ItemKind, key: &str, chars: usize) -> crate::context_select::SelectedItem {
        let content = "x".repeat(chars);
        crate::context_select::SelectedItem {
            kind,
            key: key.to_owned(),
            reason: "r".to_owned(),
            source: crate::context_select::ItemSource { repository_id: uuid::Uuid::from_u128(1), version: None, locator: key.to_owned() },
            digest: crate::context_select::digest(&content),
            content,
            full_tokens: None,
        }
    }

    /// LOC-D7: scope files that fill the budget must not push the map out; one of them is the item named as left out.
    #[test]
    fn the_map_takes_its_place_before_the_scope_files_and_a_full_budget_leaves_a_file_out() {
        use crate::context_select::{ItemKind, Selection};
        let mut items = vec![
            item(ItemKind::Task, "task:t", 400),
            item(ItemKind::ScopeFile, "scope_file:a.rs", 4000),
            item(ItemKind::ScopeFile, "scope_file:b.rs", 4000),
            item(ItemKind::ScopeFile, "scope_file:c.rs", 4000),
        ];
        place_code_map(&mut items, item(ItemKind::CodeMap, "code_map", 2000));
        assert_eq!(items.iter().map(|i| i.key.as_str()).collect::<Vec<_>>(), ["task:t", "code_map", "scope_file:a.rs", "scope_file:b.rs", "scope_file:c.rs"]);
        let linked = Selection { items, unavailable: vec![] };
        // Budget in tokens (chars/4): task 100 + map 500 + two files of 1000 = 2600; the third file does not fit.
        let (fitted, _) = crate::context_search_lane::compile(&linked, crate::context_search_lane::SearchLane::default(), 2600);
        assert_eq!(fitted.included.iter().map(|p| p.item.key.as_str()).collect::<Vec<_>>(), ["task:t", "code_map", "scope_file:a.rs", "scope_file:b.rs"]);
        assert_eq!(fitted.left_out.iter().map(|p| p.item.key.as_str()).collect::<Vec<_>>(), ["scope_file:c.rs"], "a file of the scope, not the map, is the one left out");
    }

    #[test]
    fn a_pack_with_no_task_item_or_no_other_item_still_gets_the_map() {
        use crate::context_select::ItemKind;
        let mut alone = vec![item(ItemKind::Task, "task:t", 4)];
        place_code_map(&mut alone, item(ItemKind::CodeMap, "code_map", 4));
        assert_eq!(alone.iter().map(|i| i.key.as_str()).collect::<Vec<_>>(), ["task:t", "code_map"]);
        let mut empty = Vec::new();
        place_code_map(&mut empty, item(ItemKind::CodeMap, "code_map", 4));
        assert_eq!(empty.len(), 1);
    }

    async fn git(args: &[&str], dir: &std::path::Path) -> String {
        let out = tokio::process::Command::new("git").args(args).current_dir(dir).output().await.unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    /// The map of a real repository: read from the commit it names, within the caller's paths, and the same twice.
    #[tokio::test]
    async fn the_map_is_read_from_the_commit_and_the_callers_paths_through_the_git_layer() {
        use git::GitBackend;
        let root = tempfile::tempdir().unwrap();
        use storage::RepositoryStorage;
        let storage = storage::LocalFilesystemRepositoryStorage::new(root.path());
        let bare = storage.repo_dir(common::RepoId::new(uuid::Uuid::from_u128(9)));
        let backend = git::GitBinaryBackend::new(storage::LocalFilesystemRepositoryStorage::new(root.path()));
        let repo_id = common::RepoId::new(uuid::Uuid::from_u128(9));
        backend.create_repo(repo_id).await.unwrap();

        let work = tempfile::tempdir().unwrap();
        git(&["init", "--initial-branch=main"], work.path()).await;
        git(&["config", "user.email", "t@example.com"], work.path()).await;
        git(&["config", "user.name", "T"], work.path()).await;
        for file in fixture() {
            let full = work.path().join(&file.path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, file.text).unwrap();
        }
        git(&["add", "."], work.path()).await;
        git(&["commit", "-m", "first"], work.path()).await;
        let first = git(&["rev-parse", "HEAD"], work.path()).await;
        // A later commit renames the function: a map of the first commit must still show the old name.
        let invoice = work.path().join("crates/billing/src/invoice.rs");
        std::fs::write(&invoice, std::fs::read_to_string(&invoice).unwrap().replace("apply_discount_rate", "apply_rebate")).unwrap();
        git(&["commit", "-am", "second"], work.path()).await;
        git(&["push", bare.to_str().unwrap(), "main"], work.path()).await;
        let second = git(&["rev-parse", "HEAD"], work.path()).await;
        // The checkout of this test dir is at `second`; a map built from it would not show the old name.
        let first = common::Oid::new(first).unwrap();
        let second = common::Oid::new(second).unwrap();

        let all = read_code_map(&backend, repo_id, &first, None, TASK, DEFAULT_CODE_MAP_BYTES).await.unwrap();
        assert!(all.text.contains("crates/billing/src/invoice.rs defines InvoiceTotal L1, apply_discount_rate L3"), "{}", all.text);
        assert!(all.has_template && all.text.contains("pub fn invoice_fixture"), "{}", all.text);
        assert!(!all.text.contains("vendor/"), "a vendored tree is not mapped: {}", all.text);
        assert_eq!(all, read_code_map(&backend, repo_id, &first, None, TASK, DEFAULT_CODE_MAP_BYTES).await.unwrap(), "two builds are the same");

        let later = read_code_map(&backend, repo_id, &second, None, TASK, DEFAULT_CODE_MAP_BYTES).await.unwrap();
        assert!(!later.text.contains("apply_discount_rate L"), "the map follows the commit it was asked for: {}", later.text);

        let scoped = read_code_map(&backend, repo_id, &first, Some(&["crates/other/**".to_owned()]), TASK, DEFAULT_CODE_MAP_BYTES).await.unwrap();
        assert!(scoped.text.is_empty() && !scoped.reason.contains("billing"), "no file outside the caller's paths is listed or opened: {scoped:?}");

        let off = read_code_map(&backend, repo_id, &first, None, TASK, 0).await.unwrap();
        assert!(off.text.is_empty(), "a switched-off map reads nothing");
    }
}
