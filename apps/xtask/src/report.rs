//! Shared plumbing behind `clippy-report` and `weblint-report`: both
//! subcommands parse a different tool's structured diagnostic output
//! into the same [`Finding`] shape, then hand it to the functions here
//! to become `build-summary.txt`/`build-annotations.json` — the two
//! generic, tool-agnostic artifacts `demo/jenkins/Jenkinsfile.example`
//! picks up for the PR's check-run.
//!
//! `build-summary.txt` is written as real Markdown (a bold header, a
//! bullet list with each finding's `` `file:line` `` backtick-quoted),
//! not plain text — `web/src/components/Markdown.tsx` renders
//! `details_json.summary` with `react-markdown` now, the same treatment
//! `apps/server::failure_summary`'s own auto-posted comment already got
//! (P2-10). Found live: a plain-text multi-line summary read as one
//! run-on paragraph in the old rendering; Markdown with an explicit
//! bullet list survives that.

use serde::Serialize;
use std::io::Write;

pub const MAX_ANNOTATIONS: usize = 50;
pub const SUMMARY_CHAR_BUDGET: usize = 4000;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Finding {
    pub file: String,
    pub line: i32,
    pub message: String,
}

/// `title` is the bold header line's own text, e.g. `"3 clippy
/// diagnostics"` -- callers supply the tool-specific noun, this owns the
/// shared "why this is a build error" tail and the bullet-list body.
pub fn write_summary(path: &str, title: &str, findings: &[Finding]) {
    let mut out = format!("**{title}** — the workspace must be warning-clean, any warning is a build error:\n\n");
    for f in findings {
        let line = if f.file.is_empty() { format!("- {}\n", f.message) } else { format!("- `{}:{}` — {}\n", f.file, f.line, f.message) };
        if out.len() + line.len() > SUMMARY_CHAR_BUDGET {
            out.push_str("- …(truncated)\n");
            break;
        }
        out.push_str(&line);
    }
    let mut file = std::fs::File::create(path).unwrap_or_else(|e| panic!("failed to create {path}: {e}"));
    file.write_all(out.as_bytes()).unwrap_or_else(|e| panic!("failed to write {path}: {e}"));
}

#[derive(Serialize)]
struct AnnotationOut<'a> {
    file: &'a str,
    line: i32,
    message: &'a str,
}

pub fn write_annotations(path: &str, findings: &[Finding]) {
    let annotations: Vec<AnnotationOut> =
        findings.iter().filter(|f| !f.file.is_empty()).take(MAX_ANNOTATIONS).map(|f| AnnotationOut { file: &f.file, line: f.line, message: &f.message }).collect();
    let json = serde_json::to_string(&annotations).unwrap_or_else(|e| panic!("failed to serialize {path}: {e}"));
    std::fs::write(path, json).unwrap_or_else(|e| panic!("failed to write {path}: {e}"));
}

/// A stale report from a previous failing run must not survive a now-
/// clean run (or a run that fails for an unrelated, findings-less
/// reason) -- the Jenkinsfile trusts these two files' mere presence.
pub fn clear(summary_path: &str, annotations_path: &str) {
    let _ = std::fs::remove_file(summary_path);
    let _ = std::fs::remove_file(annotations_path);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_is_a_bold_header_plus_a_backtick_quoted_bullet_list() {
        let findings = vec![
            Finding { file: "src/lib.rs".to_string(), line: 10, message: "unused variable: `x`".to_string() },
            Finding { file: String::new(), line: 0, message: "a whole-crate diagnostic with no location".to_string() },
        ];
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("build-summary.txt");
        write_summary(path.to_str().unwrap(), "2 clippy diagnostics", &findings);
        let content = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            content,
            "**2 clippy diagnostics** — the workspace must be warning-clean, any warning is a build error:\n\n\
             - `src/lib.rs:10` — unused variable: `x`\n\
             - a whole-crate diagnostic with no location\n"
        );
    }

    #[test]
    fn summary_truncates_past_the_char_budget_instead_of_growing_unbounded() {
        let findings: Vec<Finding> = (0..2000).map(|i| Finding { file: "src/lib.rs".to_string(), line: i, message: "x".repeat(50) }).collect();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("build-summary.txt");
        write_summary(path.to_str().unwrap(), "2000 diagnostics", &findings);
        let content = std::fs::read_to_string(&path).unwrap();
        assert!(content.len() < SUMMARY_CHAR_BUDGET + 200, "summary grew past its budget: {} bytes", content.len());
        assert!(content.contains("truncated"));
    }

    #[test]
    fn annotations_only_include_findings_with_a_real_location_capped_at_the_limit() {
        let mut findings: Vec<Finding> = (0..(MAX_ANNOTATIONS + 10)).map(|i| Finding { file: "src/lib.rs".to_string(), line: i as i32, message: "m".to_string() }).collect();
        findings.push(Finding { file: String::new(), line: 0, message: "no location".to_string() });

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("build-annotations.json");
        write_annotations(path.to_str().unwrap(), &findings);
        let content = std::fs::read_to_string(&path).unwrap();
        let parsed: Vec<serde_json::Value> = serde_json::from_str(&content).unwrap();
        assert_eq!(parsed.len(), MAX_ANNOTATIONS);
        assert!(parsed.iter().all(|a| a["file"] == "src/lib.rs"));
    }
}
