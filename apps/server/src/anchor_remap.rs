//! `review-work-items` task 2.2 (design.md R1): where a diff-anchored
//! comment's line sits after the diff moved on. Pure display computation --
//! it never touches a comment's stored anchor or any resolve state, so a
//! line that vanished is shown as `outdated` at its original position, never
//! treated as fixed ("исчезнувшая строка не означает устранение замечания").

use git::{ChangeKind, DiffLineKind, FileChange};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "state", content = "line", rename_all = "snake_case")]
pub enum Remap {
    /// Same line number in the current version.
    Same(u32),
    /// The same line, now at another number.
    Moved(u32),
    /// Deleted, rewritten, file gone, or too ambiguous to place.
    Outdated,
}

/// The change touching `path` (as the recorded version's path) in a
/// recorded->current diff, matching a rename by its old path too.
pub fn find_change<'a>(files: &'a [FileChange], path: &str) -> Option<&'a FileChange> {
    files.iter().find(|f| f.path == path || matches!(&f.kind, ChangeKind::Renamed { from, .. } if from == path))
}

/// `line` is a line number in the recorded version of the file; `change` is
/// that file's entry in the recorded->current diff (`None` = unchanged).
pub fn remap_line(change: Option<&FileChange>, line: u32) -> Remap {
    let Some(change) = change else {
        return Remap::Same(line);
    };
    if matches!(change.kind, ChangeKind::Deleted) || change.is_binary || change.truncated {
        return Remap::Outdated;
    }
    let mut offset: i64 = 0;
    for hunk in &change.hunks {
        if hunk.old_lines == 0 {
            // pure insertion after old line `old_start`
            if line <= hunk.old_start {
                break;
            }
            offset += i64::from(hunk.new_lines);
            continue;
        }
        if line < hunk.old_start {
            break;
        }
        if line < hunk.old_start + hunk.old_lines {
            let (mut old_n, mut new_n) = (hunk.old_start, hunk.new_start);
            for l in &hunk.lines {
                match l.kind {
                    DiffLineKind::Context => {
                        if old_n == line {
                            return moved(line, new_n);
                        }
                        old_n += 1;
                        new_n += 1;
                    }
                    DiffLineKind::Removed => {
                        if old_n == line {
                            return Remap::Outdated;
                        }
                        old_n += 1;
                    }
                    DiffLineKind::Added => new_n += 1,
                }
            }
            return Remap::Outdated;
        }
        offset += i64::from(hunk.new_lines) - i64::from(hunk.old_lines);
    }
    match u32::try_from(i64::from(line) + offset) {
        Ok(n) => moved(line, n),
        Err(_) => Remap::Outdated,
    }
}

fn moved(old: u32, new: u32) -> Remap {
    if old == new { Remap::Same(new) } else { Remap::Moved(new) }
}

/// A range stays placed only if both ends do.
pub fn remap_range(change: Option<&FileChange>, line: u32, line_end: Option<u32>) -> Remap {
    let start = remap_line(change, line);
    match (start, line_end) {
        (Remap::Outdated, _) | (_, None) => start,
        (s, Some(end)) => match remap_line(change, end) {
            Remap::Outdated => Remap::Outdated,
            e if e == s => s,
            _ => start,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use git::{DiffHunk, DiffLine};

    fn l(kind: DiffLineKind) -> DiffLine {
        DiffLine { kind, content: String::new() }
    }
    fn change(kind: ChangeKind, hunks: Vec<DiffHunk>) -> FileChange {
        FileChange { path: "a.rs".into(), kind, old_oid: None, new_oid: None, is_binary: false, hunks, truncated: false }
    }
    // old 10..=12: context, removed, context -> new 10..=13: context, added, added, context
    fn edit_hunk() -> DiffHunk {
        use DiffLineKind::*;
        DiffHunk { old_start: 10, old_lines: 3, new_start: 10, new_lines: 4, lines: vec![l(Context), l(Removed), l(Added), l(Added), l(Context)] }
    }

    #[test]
    fn unchanged_file_keeps_the_line() {
        assert_eq!(remap_line(None, 7), Remap::Same(7));
    }

    #[test]
    fn insertion_above_shifts_and_below_does_not() {
        let c = change(ChangeKind::Modified, vec![DiffHunk { old_start: 5, old_lines: 0, new_start: 6, new_lines: 3, lines: vec![] }]);
        assert_eq!(remap_line(Some(&c), 5), Remap::Same(5));
        assert_eq!(remap_line(Some(&c), 6), Remap::Moved(9));
    }

    #[test]
    fn context_line_inside_a_hunk_moves_but_removed_line_is_outdated() {
        let c = change(ChangeKind::Modified, vec![edit_hunk()]);
        assert_eq!(remap_line(Some(&c), 10), Remap::Same(10));
        assert_eq!(remap_line(Some(&c), 11), Remap::Outdated);
        assert_eq!(remap_line(Some(&c), 12), Remap::Moved(13));
        assert_eq!(remap_line(Some(&c), 20), Remap::Moved(21));
        assert_eq!(remap_line(Some(&c), 3), Remap::Same(3));
    }

    #[test]
    fn deleted_binary_and_truncated_files_are_outdated() {
        assert_eq!(remap_line(Some(&change(ChangeKind::Deleted, vec![])), 1), Remap::Outdated);
        let mut b = change(ChangeKind::Modified, vec![]);
        b.is_binary = true;
        assert_eq!(remap_line(Some(&b), 1), Remap::Outdated);
        let mut t = change(ChangeKind::Modified, vec![]);
        t.truncated = true;
        assert_eq!(remap_line(Some(&t), 1), Remap::Outdated);
    }

    #[test]
    fn a_rename_is_found_by_its_old_path_and_lines_follow_it() {
        let c = FileChange { path: "b.rs".into(), ..change(ChangeKind::Renamed { from: "a.rs".into(), similarity_percent: 90 }, vec![]) };
        let files = vec![c];
        assert!(find_change(&files, "a.rs").is_some());
        assert_eq!(remap_line(find_change(&files, "a.rs"), 4), Remap::Same(4));
        assert!(find_change(&files, "zzz.rs").is_none());
    }

    #[test]
    fn a_range_is_outdated_if_either_end_is() {
        let c = change(ChangeKind::Modified, vec![edit_hunk()]);
        assert_eq!(remap_range(Some(&c), 10, Some(11)), Remap::Outdated);
        assert_eq!(remap_range(Some(&c), 3, Some(4)), Remap::Same(3));
    }
}
