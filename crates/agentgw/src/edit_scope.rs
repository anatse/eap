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

/// `REQ-<PREFIX>-<NNN>` tokens of `text`, in order of appearance.
fn requirement_ids(text: &str) -> Vec<String> {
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

    #[test]
    fn the_scope_is_capped() {
        let files = (0..20).map(|n| format!("file:f{n}.rs")).collect::<Vec<_>>().join(", ");
        let spec = format!("### Requirement: R\n<!-- id: REQ-Z-001 -->\nMUST.\nИсточник: {files}\n");
        assert_eq!(source_file_paths("REQ-Z-001", &[&spec]).len(), MAX_SCOPE_PATHS);
    }
}
