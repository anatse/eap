//! agent-coding-iteration REQ-ACI-009: the edit scope of a coding attempt,
//! collected by the platform before any model call.
//!
//! This module is the deterministic half: which repository paths the task's
//! own requirements name. Reading the files and putting fragments into the
//! Context Pack is the caller's job (`build_multi_context_pack`).

/// Most paths one attempt's scope carries; a requirement citing more is a
/// sign the task is too large (REQ-ACI-012), not a reason to flood the pack.
pub const MAX_SCOPE_PATHS: usize = 8;

/// Paths named by `Источник: … file:<path>` lines of the requirements a task
/// cites. `task_text` is the checklist line (it names `REQ-…` ids);
/// `spec_texts` are the change's spec deltas. Only requirement blocks whose
/// `<!-- id: REQ-… -->` the task cites contribute, so a task is not given the
/// files of an unrelated requirement of the same change.
pub fn source_file_paths(task_text: &str, spec_texts: &[&str]) -> Vec<String> {
    let cited = requirement_ids(task_text);
    let mut paths: Vec<String> = Vec::new();
    for spec in spec_texts {
        for block in spec.split("### Requirement:").skip(1) {
            let Some(id) = requirement_ids(block.split("-->").next().unwrap_or("")).into_iter().next() else { continue };
            if !cited.contains(&id) {
                continue;
            }
            for line in block.lines() {
                let Some(sources) = line.trim().strip_prefix("Источник:").or_else(|| line.trim().strip_prefix("Source:")) else { continue };
                for path in sources.split(',').filter_map(|token| token.trim().strip_prefix("file:")).map(str::trim) {
                    if repository_relative(path) && !paths.iter().any(|known| known == path) {
                        paths.push(path.to_owned());
                    }
                }
            }
        }
    }
    paths.truncate(MAX_SCOPE_PATHS);
    paths
}

/// Repository paths the task's text puts in backticks -- the files it names. A token qualifies when it is a
/// repository-relative path of at least two parts whose last part has a file extension (`crates/a/src/lib.rs`); a bare
/// file name, a command, a phrase or an identifier does not, because it does not point to one place. A task without a
/// change has no requirement with `Источник:` lines, so this is the only way its text can name a file by path.
pub fn named_file_paths(task_text: &str) -> Vec<String> {
    let mut paths: Vec<String> = Vec::new();
    for (index, token) in task_text.split('`').enumerate() {
        // Odd segments are the ones between a pair of backticks.
        if index % 2 == 0 {
            continue;
        }
        let token = token.trim();
        let Some((_, last)) = token.rsplit_once('/') else { continue };
        let has_extension = last.rsplit_once('.').is_some_and(|(stem, extension)| {
            !stem.is_empty() && (1..=10).contains(&extension.len()) && extension.bytes().all(|b| b.is_ascii_alphanumeric())
        });
        let plain = token.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-'));
        if has_extension && plain && repository_relative(token) && !token.split('/').any(|part| part == ".") && !paths.iter().any(|known| known == token) {
            paths.push(token.to_owned());
        }
    }
    paths.truncate(MAX_SCOPE_PATHS);
    paths
}

/// Names the task's text puts in backticks that may be workspace members: no slash, no extension, 1..=64 ASCII
/// letters, digits, `-` or `_`. A crate is named by such a token (`model-core`) rather than by a path, so the caller
/// resolves it against the repository before the area grows.
pub fn workspace_member_names(task_text: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for (index, token) in task_text.split('`').enumerate() {
        if index % 2 == 0 {
            continue;
        }
        let token = token.trim();
        if token.is_empty() || token.len() > 64 || token.contains('/') || token.contains('.') {
            continue;
        }
        if !token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
            continue;
        }
        if !names.iter().any(|known| known == token) {
            names.push(token.to_owned());
        }
    }
    names
}

/// The source directory of the workspace member a repository path belongs to: `crates/model-core/src/usage.rs`
/// and `apps/server/src/lib.rs` yield `crates/model-core/src/` and `apps/server/src/`; a path outside a member's
/// `src/` yields nothing. A task's own symbol search already proved the member exists, so a plan may enter its
/// neighbours without the area listing every file of the crate.
pub fn workspace_member_source_dir(path: &str) -> Option<String> {
    let mut parts = path.split('/');
    let root = parts.next().filter(|root| *root == "crates" || *root == "apps")?;
    let member = parts.next().filter(|member| !member.is_empty())?;
    if parts.next()? != "src" {
        return None;
    }
    Some(format!("{root}/{member}/src/"))
}

/// Most symbols looked up in the code index for one attempt.
pub const MAX_SCOPE_SYMBOLS: usize = 8;

/// Identifiers the task's text puts in backticks -- the symbols it names. Only
/// plain identifiers qualify (ASCII letters, digits, `_`, 3..=64 long, not
/// starting with a digit): a backticked path, command or phrase is not a symbol.
pub fn symbol_names(task_text: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for (index, part) in task_text.split('`').enumerate() {
        // Odd segments are the ones between a pair of backticks.
        if index % 2 == 0 {
            continue;
        }
        let plain = (3..=64).contains(&part.len())
            && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            && !part.as_bytes()[0].is_ascii_digit();
        if plain && !names.iter().any(|known| known == part) {
            names.push(part.to_owned());
        }
    }
    names.truncate(MAX_SCOPE_SYMBOLS);
    names
}

/// A name the text search finds in more files than this points to none of them: it is a word, not a place (CF-D9).
pub const MAX_TEXT_SEARCH_FILES: usize = 5;

/// Whether a backticked name has the shape of an identifier: `_`, `::` or a capital after the first letter. A plain word
/// (`digest`, `truncated`) is in task prose far more often than it names code, so it is not searched as text (CF-D9).
pub fn looks_like_identifier(name: &str) -> bool {
    name.contains('_') || name.contains("::") || name.chars().skip(1).any(char::is_uppercase)
}

/// Whether a name is found in more than [`MAX_TEXT_SEARCH_FILES`] of the files `visible` lets the caller see. Files outside the
/// caller's path scope are not counted, so the answer does not tell how many of them there are.
pub fn is_crowded(hits: &[LineHit], visible: impl Fn(&str) -> bool) -> bool {
    let mut paths: Vec<&str> = hits.iter().map(|hit| hit.path.as_str()).filter(|path| visible(path)).collect();
    paths.sort_unstable();
    paths.dedup();
    paths.len() > MAX_TEXT_SEARCH_FILES
}

/// The lines of `hits` that define `name`, in files the caller may see. A name found in many files still leads to the
/// files that define it (CF-D12); a name nobody defines leads to none.
pub fn defining_hits(name: &str, hits: &[LineHit], visible: impl Fn(&str) -> bool) -> Vec<LineHit> {
    hits.iter().filter(|hit| visible(&hit.path) && line_score(name, &hit.text) == 3).cloned().collect()
}

/// Lines kept above and below an anchor (a symbol's definition line).
pub const WINDOW_LINES_BEFORE: usize = 10;
pub const WINDOW_LINES_AFTER: usize = 120;

/// The part of a file that goes into the Context Pack.
#[derive(Debug, Eq, PartialEq)]
pub struct FileExcerpt {
    pub content: String,
    /// 1-based inclusive `(first, last)` line ranges that `content` holds, in file order.
    pub line_ranges: Vec<(usize, usize)>,
    pub total_lines: usize,
    /// `content` is not the whole file.
    pub truncated: bool,
}

/// Cuts `text` down to `budget` bytes. A file that fits is returned whole. A larger one
/// is cut to windows around the 0-based `anchor_lines` (where the task's symbols are
/// defined) so the model gets the code the task is about; with no anchor, or when no
/// window fits, it is the head of the file. Windows never cross `budget`.
pub fn excerpt(text: &str, anchor_lines: &[usize], budget: usize) -> FileExcerpt {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let total_lines = lines.len();
    if text.len() <= budget {
        return FileExcerpt { content: text.to_owned(), line_ranges: vec![(1, total_lines)], total_lines, truncated: false };
    }
    // 0-based inclusive windows around anchors that exist, merged when they touch.
    let mut windows: Vec<(usize, usize)> = anchor_lines
        .iter()
        .filter(|&&anchor| anchor < total_lines)
        .map(|&anchor| (anchor.saturating_sub(WINDOW_LINES_BEFORE), (anchor + WINDOW_LINES_AFTER).min(total_lines - 1)))
        .collect();
    windows.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (first, last) in windows {
        match merged.last_mut() {
            Some(previous) if first <= previous.1 + 1 => previous.1 = previous.1.max(last),
            _ => merged.push((first, last)),
        }
    }
    if merged.is_empty() {
        merged.push((0, total_lines - 1));
    }
    const GAP: &str = "\u{2026}\n";
    let mut content = String::new();
    let mut line_ranges = Vec::new();
    for (first, last) in merged {
        if !content.is_empty() {
            if content.len() + GAP.len() >= budget {
                break;
            }
            content.push_str(GAP);
        }
        let mut taken = 0;
        for line in &lines[first..=last] {
            if content.len() + line.len() > budget {
                break;
            }
            content.push_str(line);
            taken += 1;
        }
        if taken > 0 {
            line_ranges.push((first + 1, first + taken));
        }
    }
    FileExcerpt { content, line_ranges, total_lines, truncated: true }
}

/// Most files one symbol contributes from a text search, and most lines per file.
pub const MAX_SEARCH_FILES_PER_SYMBOL: usize = 3;
pub const MAX_SEARCH_LINES_PER_FILE: usize = 3;

/// A line of the repository that contains the searched name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineHit {
    pub path: String,
    /// 0-based.
    pub line: usize,
    pub text: String,
}

/// Where a text search puts a symbol: a file and the lines worth showing in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Located {
    pub path: String,
    pub lines: Vec<usize>,
}

/// Turns raw substring hits for `name` into the few files the task most likely means.
/// A line that defines the name (`fn name`, `struct name`, `class name` …) beats a line that
/// uses it as a whole word, which beats a line that merely contains it inside a longer
/// identifier. Ties break by path, so the same hits always give the same answer.
pub fn locate(name: &str, hits: &[LineHit], pinned: &[String]) -> Vec<Located> {
    use std::collections::BTreeMap;
    // Per file: its lines with a score each. BTreeMap keeps paths sorted -- the last tie-break.
    let mut files: BTreeMap<&str, Vec<(u8, usize)>> = BTreeMap::new();
    for hit in hits {
        files.entry(hit.path.as_str()).or_default().push((line_score(name, &hit.text), hit.line));
    }
    let best_lines = |mut lines: Vec<(u8, usize)>| -> (u8, Vec<usize>) {
        // Best score first, then the earlier line.
        lines.sort_unstable_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        let score = lines[0].0;
        let mut kept: Vec<usize> = lines.into_iter().take(MAX_SEARCH_LINES_PER_FILE).map(|(_, line)| line).collect();
        kept.sort_unstable();
        (score, kept)
    };
    // The files the task's own requirements name lead, whatever the search scored in them, and
    // they do not use up one of the places for other files.
    let mut located: Vec<Located> = Vec::new();
    for path in pinned {
        if let Some(lines) = files.remove(path.as_str()) {
            located.push(Located { path: path.clone(), lines: best_lines(lines).1 });
        }
    }
    let mut ranked: Vec<(u8, &str, Vec<usize>)> = files.into_iter().map(|(path, lines)| { let (score, kept) = best_lines(lines); (score, path, kept) }).collect();
    // Score, then code before documentation, then path.
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then(is_documentation(a.1).cmp(&is_documentation(b.1))).then(a.1.cmp(b.1)));
    // A name inside longer identifiers only counts when the name appears nowhere on its own.
    if ranked.first().is_some_and(|best| best.0 >= 2) {
        ranked.retain(|entry| entry.0 >= 2);
    }
    located.extend(ranked.into_iter().take(MAX_SEARCH_FILES_PER_SYMBOL).map(|(_, path, lines)| Located { path: path.to_owned(), lines }));
    located
}

/// Prose and configuration mention a name far more often than they define anything worth editing.
fn is_documentation(path: &str) -> bool {
    matches!(path.rsplit('.').next(), Some("md" | "txt" | "rst" | "adoc" | "yaml" | "yml" | "json" | "toml" | "lock" | "csv"))
}

/// 3: the line defines `name`; 2: `name` stands as a whole word; 1: only inside a longer identifier.
fn line_score(name: &str, text: &str) -> u8 {
    const DEFINERS: &[&str] = &["fn", "struct", "enum", "trait", "type", "const", "static", "mod", "class", "function", "def", "interface", "let", "macro_rules!"];
    let is_word_char = |c: char| c.is_alphanumeric() || c == '_';
    let mut best = 0;
    for (at, _) in text.match_indices(name) {
        let before = &text[..at];
        let after = &text[at + name.len()..];
        let whole = !before.chars().next_back().is_some_and(is_word_char) && !after.chars().next().is_some_and(is_word_char);
        if !whole {
            best = best.max(1);
            continue;
        }
        let defining = before.split_whitespace().next_back().is_some_and(|word| DEFINERS.contains(&word)) && before.trim_end() != before;
        // `let` only binds a name, it does not define a symbol worth opening a file for.
        let is_let = before.split_whitespace().next_back() == Some("let");
        best = best.max(if defining && !is_let { 3 } else { 2 });
    }
    best
}

/// `REQ-<PREFIX>-<NNN>` tokens of `text`, in order of appearance.
pub(crate) fn requirement_ids(text: &str) -> Vec<String> {
    let mut ids = Vec::new();
    for (at, _) in text.match_indices("REQ-") {
        let token: String = text[at..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
        let mut parts = token.split('-');
        let well_formed = parts.next() == Some("REQ")
            && parts.next().is_some_and(|prefix| !prefix.is_empty())
            && parts.next().is_some_and(|number| !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()));
        if well_formed && !ids.contains(&token) {
            ids.push(token);
        }
    }
    ids
}

/// A path the platform may read from the repository: relative, forward
/// slashes, no `..` -- a requirement's `Источник:` is data, not authority.
pub fn repository_relative(path: &str) -> bool {
    !path.is_empty() && !path.starts_with('/') && !path.contains('\\') && path.split('/').all(|part| !part.is_empty() && part != "..")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// context-fabric 4.6: a path in backticks names a file; a command, a phrase, a bare name or an identifier does not.
    #[test]
    fn a_path_with_an_extension_in_backticks_is_a_named_file_and_other_tokens_are_not() {
        let text = "Change `apps/agent-controller/src/worker_context.rs` and `crates/agentgw/src/edit_scope.rs`, again `crates/agentgw/src/edit_scope.rs`.\n\
Not files: `cargo test -p agentgw`, `lib.rs`, `quote`, `crates/agentgw`, `/etc/passwd.conf`, `../up/file.rs`, `./here/file.rs`, `a b/c.rs`, `https://example.org/x.html`, `4d3d8484`, `src//x.rs`, `docs/x.`";
        assert_eq!(named_file_paths(text), ["apps/agent-controller/src/worker_context.rs", "crates/agentgw/src/edit_scope.rs"]);
        assert!(named_file_paths("no backticks: crates/a/b.rs").is_empty());
    }

    #[test]
    fn the_named_files_of_a_text_are_limited_like_the_rest_of_the_scope() {
        let text: String = (0..MAX_SCOPE_PATHS + 4).map(|n| format!("`crates/c{n}/lib.rs` ")).collect();
        assert_eq!(named_file_paths(&text).len(), MAX_SCOPE_PATHS);
    }

    const SPEC: &str = "## ADDED Requirements\n\n\
### Requirement: Место правки\n<!-- id: REQ-X-009 -->\nПлатформа MUST найти место.\n\
Источник: message:1, file:crates/agentgw/src/lib.rs, file:apps/server/src/main.rs\n\n\
#### Scenario: s\n- **WHEN** a\n- **THEN** b\n\n\
### Requirement: Чужое\n<!-- id: REQ-X-010 -->\nMUST other.\nИсточник: file:other/unrelated.rs\n";

    #[test]
    fn only_requirements_the_task_cites_contribute_their_file_sources() {
        let paths = source_file_paths("Find the place (REQ-X-009; proof: p)", &[SPEC]);
        assert_eq!(paths, vec!["crates/agentgw/src/lib.rs", "apps/server/src/main.rs"]);
    }

    #[test]
    fn a_task_citing_no_requirement_gets_no_paths() {
        assert!(source_file_paths("No ids here", &[SPEC]).is_empty());
    }

    #[test]
    fn paths_leaving_the_repository_are_dropped_and_duplicates_collapse() {
        let spec = "### Requirement: R\n<!-- id: REQ-Y-001 -->\nMUST.\n\
Источник: file:../etc/passwd, file:/abs/path, file:a/b.rs, file:a/b.rs, file:a\\b.rs, file:\n";
        assert_eq!(source_file_paths("REQ-Y-001", &[spec]), vec!["a/b.rs"]);
    }

    #[test]
    fn backticked_identifiers_are_the_symbols_a_task_names() {
        let text = "Use `render_task_context` and `Worker::run`, see `crates/x/lib.rs` and `cargo test`; `ab`, `9lives`, `render_task_context`, `edit_file`.";
        assert_eq!(symbol_names(text), vec!["render_task_context", "edit_file"]);
    }

    #[test]
    fn the_symbol_list_is_capped_and_non_ascii_names_are_not_symbols() {
        let many = (0..20).map(|n| format!("`sym_{n}`")).collect::<Vec<_>>().join(" ");
        assert_eq!(symbol_names(&many).len(), MAX_SCOPE_SYMBOLS);
        assert!(symbol_names("`Источник`").is_empty());
    }

    fn numbered(lines: usize) -> String {
        (1..=lines).map(|n| format!("line {n:05}\n")).collect()
    }

    #[test]
    fn a_file_within_the_budget_is_returned_whole() {
        let text = numbered(10);
        let excerpt = excerpt(&text, &[3], 10_000);
        assert_eq!((excerpt.content.as_str(), excerpt.truncated, excerpt.total_lines), (text.as_str(), false, 10));
        assert_eq!(excerpt.line_ranges, vec![(1, 10)]);
    }

    /// The trap of 4.1: the task is about code far from the top and the platform hands
    /// over the top of a large file.
    #[test]
    fn a_large_file_is_cut_to_a_window_around_the_symbol_not_its_head() {
        let text = numbered(5_000);
        let excerpt = excerpt(&text, &[3_000], 4_000);
        assert!(excerpt.truncated);
        assert!(excerpt.content.contains("line 03001"), "the definition line (0-based 3000 = line 3001) must be inside");
        assert!(!excerpt.content.contains("line 00001"), "the head must not come along");
        assert_eq!(excerpt.line_ranges, vec![(3_001 - WINDOW_LINES_BEFORE, 3_001 + WINDOW_LINES_AFTER)]);
        assert_eq!(excerpt.total_lines, 5_000);
        assert!(excerpt.content.len() <= 4_000);
    }

    #[test]
    fn overlapping_windows_merge_and_distant_ones_stay_separate() {
        let text = numbered(5_000);
        let merged = excerpt(&text, &[1_000, 1_050], 40_000);
        assert_eq!(merged.line_ranges.len(), 1, "{:?}", merged.line_ranges);
        let apart = excerpt(&text, &[1_000, 4_000], 40_000);
        assert_eq!(apart.line_ranges.len(), 2, "{:?}", apart.line_ranges);
        assert!(apart.content.contains("line 01001") && apart.content.contains("line 04001"));
    }

    #[test]
    fn a_large_file_without_an_anchor_is_its_head_and_says_so() {
        let text = numbered(5_000);
        let excerpt = excerpt(&text, &[], 1_000);
        assert!(excerpt.truncated && excerpt.content.starts_with("line 00001\n"));
        assert_eq!(excerpt.line_ranges.len(), 1);
        assert_eq!(excerpt.line_ranges[0].0, 1);
        assert!(excerpt.content.len() <= 1_000);
    }

    #[test]
    fn an_anchor_past_the_end_falls_back_to_the_head() {
        let text = numbered(500);
        let excerpt = excerpt(&text, &[9_999], 1_000);
        assert!(excerpt.truncated && excerpt.content.starts_with("line 00001\n"));
    }

    fn hit(path: &str, line: usize, text: &str) -> LineHit {
        LineHit { path: path.into(), line, text: text.into() }
    }

    #[test]
    fn a_defining_line_beats_a_use_and_a_use_beats_a_longer_identifier() {
        let hits = [
            hit("a/uses.rs", 5, "let r = publish_explore_result(x);"),
            hit("b/longer.rs", 1, "fn publish_explore_result_v2() {}"),
            hit("c/defines.rs", 40, "    pub async fn publish_explore_result(&self) {"),
        ];
        let located = locate("publish_explore_result", &hits, &[]);
        assert_eq!(located.iter().map(|l| l.path.as_str()).collect::<Vec<_>>(), ["c/defines.rs", "a/uses.rs"]);
        assert_eq!(located[0].lines, vec![40]);
    }

    #[test]
    fn when_nothing_is_a_whole_word_the_substring_hits_are_all_there_is() {
        let hits = [hit("x.rs", 2, "fn model_id_of() {}"), hit("y.rs", 0, "let a_model_id_b = 1;")];
        let located = locate("model_id", &hits, &[]);
        assert_eq!(located.iter().map(|l| l.path.as_str()).collect::<Vec<_>>(), ["x.rs", "y.rs"]);
    }

    #[test]
    fn the_definition_kinds_of_the_languages_in_the_repository_are_recognised() {
        for line in ["struct Foo {", "pub(crate) enum Foo", "trait Foo:", "const Foo: u8 = 1;", "export const Foo = () =>", "export function Foo(", "class Foo:", "def Foo(", "interface Foo {", "type Foo = u8;", "macro_rules! Foo {"] {
            let located = locate("Foo", &[hit("other.rs", 9, "let x = Foo;"), hit("def.rs", 3, line)], &[]);
            assert_eq!(located[0].path, "def.rs", "{line} must count as a definition");
        }
    }

    #[test]
    fn files_and_lines_are_capped_and_the_best_lines_of_a_file_come_first() {
        let mut hits: Vec<LineHit> = (0..10).map(|n| hit(&format!("f{n}.rs"), n, "call(name);")).collect();
        hits.push(hit("f9.rs", 99, "fn name() {}"));
        for extra in 0..6 {
            hits.push(hit("f0.rs", 100 + extra, "name();"));
        }
        let located = locate("name", &hits, &[]);
        assert_eq!(located.len(), MAX_SEARCH_FILES_PER_SYMBOL);
        assert_eq!(located[0].path, "f9.rs", "the file with the definition leads");
        let f0 = located.iter().find(|l| l.path == "f0.rs").expect("f0 is the next by path among equal uses");
        assert_eq!(f0.lines.len(), MAX_SEARCH_LINES_PER_FILE);
    }

    #[test]
    fn at_equal_score_code_comes_before_documentation() {
        let hits = [hit("ARCHITECTURE.md", 4, "the model_id is stored"), hit("docs/x.yaml", 1, "model_id: a"), hit("src/a.rs", 9, "let m = model_id;")];
        let located = locate("model_id", &hits, &[]);
        assert_eq!(located.iter().map(|l| l.path.as_str()).collect::<Vec<_>>(), ["src/a.rs", "ARCHITECTURE.md", "docs/x.yaml"]);
    }

    /// A file the task's own requirement names is the file being edited: what the search finds inside
    /// it is shown even when the search finds better-scored lines elsewhere, and it does not use up one
    /// of the places for other files.
    #[test]
    fn a_pinned_file_is_always_located_and_does_not_count_against_the_cap() {
        let mut hits: Vec<LineHit> = (0..5).map(|n| hit(&format!("a{n}.rs"), 1, "fn name() {}")).collect();
        hits.push(hit("crates/z/pinned.rs", 700, "let v = name;"));
        let located = locate("name", &hits, &["crates/z/pinned.rs".to_owned()]);
        assert_eq!(located[0].path, "crates/z/pinned.rs", "pinned files lead");
        assert_eq!(located[0].lines, vec![700]);
        assert_eq!(located.len(), 1 + MAX_SEARCH_FILES_PER_SYMBOL, "the cap counts the other files only");
    }

    #[test]
    fn a_pinned_file_the_search_did_not_hit_is_not_invented() {
        let located = locate("name", &[hit("a.rs", 1, "fn name() {}")], &["never/hit.rs".to_owned()]);
        assert_eq!(located.iter().map(|l| l.path.as_str()).collect::<Vec<_>>(), ["a.rs"]);
    }

    #[test]
    fn no_hits_locate_nothing() {
        assert!(locate("x", &[], &[]).is_empty());
    }

    #[test]
    fn the_scope_is_capped() {
        let files = (0..20).map(|n| format!("file:f{n}.rs")).collect::<Vec<_>>().join(", ");
        let spec = format!("### Requirement: R\n<!-- id: REQ-Z-001 -->\nMUST.\nИсточник: {files}\n");
        assert_eq!(source_file_paths("REQ-Z-001", &[&spec]).len(), MAX_SCOPE_PATHS);
    }

    #[test]
    fn a_workspace_member_source_dir_is_derived_from_a_file_under_src() {
        for (path, expected) in [
            ("crates/model-core/src/usage.rs", Some("crates/model-core/src/")),
            ("apps/server/src/lib.rs", Some("apps/server/src/")),
            ("crates/model-core/tests/x.rs", None),
            ("openspec/specs/x/spec.md", None),
            ("crates/src/src/x.rs", Some("crates/src/src/")),
            ("vendor/x/src/y.rs", None),
        ] {
            assert_eq!(workspace_member_source_dir(path).as_deref(), expected, "{path}");
        }
    }

    #[test]
    fn a_bare_backticked_name_is_a_workspace_member_candidate_and_paths_are_not() {
        let text = "Одна нормализация usage в `model-core` для gateway и worker; `agent-controller`, `prompt_cache_hit_tokens`, \
                    `crates/model-core/src/usage.rs`, `model.json`, `credit`, `a b`.";
        assert_eq!(workspace_member_names(text), vec!["model-core".to_owned(), "agent-controller".to_owned(), "prompt_cache_hit_tokens".to_owned(), "credit".to_owned()]);
    }

    #[test]
    fn only_a_name_with_the_shape_of_an_identifier_is_searched_as_text() {
        for name in ["full_tokens", "SelectionInput", "worker_context", "a::b", "fooBar"] {
            assert!(looks_like_identifier(name), "{name}");
        }
        for name in ["digest", "truncated", "Makefile", "search", "Digest"] {
            assert!(!looks_like_identifier(name), "{name}");
        }
    }

    #[test]
    fn only_the_lines_that_define_the_name_in_visible_files_are_kept() {
        let hits = [
            hit("src/a.rs", 1, "pub fn merge_parent() {}"),
            hit("src/b.rs", 4, "struct merge_parent;"),
            hit("src/c.rs", 2, "let x = merge_parent();"),
            hit("src/d.rs", 3, "let merge_parent = 1;"),
            hit("src/e.rs", 5, "fn merge_parent_sha() {}"),
            hit("hidden/f.rs", 1, "fn merge_parent() {}"),
        ];
        let kept = defining_hits("merge_parent", &hits, |path| !path.starts_with("hidden/"));
        assert_eq!(kept.iter().map(|hit| hit.path.as_str()).collect::<Vec<_>>(), ["src/a.rs", "src/b.rs"]);
        assert!(defining_hits("merge_parent", &hits[2..5], |_| true).is_empty(), "a use, a binding and a longer name define nothing");
    }

    #[test]
    fn a_name_in_more_than_five_visible_files_is_crowded() {
        let hits = |n: usize| (0..n).map(|i| hit(&format!("src/f{i}.rs"), 1, "")).collect::<Vec<_>>();
        assert!(!is_crowded(&hits(5), |_| true));
        assert!(is_crowded(&hits(6), |_| true));
        // Several lines of one file are one file.
        let mut many_lines = hits(5);
        many_lines.extend(hits(5));
        assert!(!is_crowded(&many_lines, |_| true));
        // Files the caller cannot see are not counted: the answer must not tell how many there are.
        assert!(!is_crowded(&hits(9), |path| path.ends_with("f0.rs") || path.ends_with("f1.rs")));
    }
}
