//! `xtask weblint-report` (2026-08-17): runs `web/`'s own `oxlint
//! --format=json --deny-warnings` (the same command `make web-lint`
//! gates on -- any oxlint warning fails the build now, matching the
//! Rust side's `-D warnings` policy, `IMPLEMENTATION_PRINCIPLES.md`
//! §4a) and, on failure, turns oxlint's JSON diagnostics into
//! `build-summary.txt`/`build-annotations.json` via `crate::report` --
//! the exact same generic artifacts `clippy-report` produces, so
//! `demo/jenkins/Jenkinsfile.example` needs no tool-specific branching
//! to pick either one up.
//!
//! Paths in oxlint's own JSON output are relative to `web/` (its own
//! cwd); annotations need repo-relative paths (`AnnotationRequest`'s
//! `file` is matched against a diff's own repo-relative `path`), so
//! every finding gets a `web/` prefix here before it's handed to
//! `crate::report`.

use crate::report::{self, Finding};
use serde::Deserialize;
use std::process::{Command, ExitCode};

const SUMMARY_PATH: &str = "build-summary.txt";
const ANNOTATIONS_PATH: &str = "build-annotations.json";

#[derive(Debug, Deserialize)]
struct OxlintReport {
    diagnostics: Vec<OxlintDiagnostic>,
}

#[derive(Debug, Deserialize)]
struct OxlintDiagnostic {
    message: String,
    filename: String,
    #[serde(default)]
    labels: Vec<OxlintLabel>,
}

#[derive(Debug, Deserialize)]
struct OxlintLabel {
    span: OxlintSpan,
}

#[derive(Debug, Deserialize)]
struct OxlintSpan {
    line: i32,
}

pub fn run(_args: &[String]) -> ExitCode {
    report::clear(SUMMARY_PATH, ANNOTATIONS_PATH);

    let output = Command::new("npx")
        .args(["oxlint", "--format=json", "--deny-warnings"])
        .current_dir("web")
        .output()
        .expect("failed to spawn npx oxlint (is web/node_modules installed? see `make web-install`)");

    // oxlint always prints its JSON report to stdout, pass or fail --
    // print it through for a human reading the raw console log too, the
    // same visibility a plain `npm run lint` would give.
    print!("{}", String::from_utf8_lossy(&output.stdout));
    eprint!("{}", String::from_utf8_lossy(&output.stderr));

    if output.status.success() {
        println!("xtask weblint-report: OK — zero warnings.");
        return ExitCode::SUCCESS;
    }

    let findings = parse_findings(&output.stdout);
    if !findings.is_empty() {
        let title = format!("{} web-lint diagnostic{}", findings.len(), if findings.len() == 1 { "" } else { "s" });
        report::write_summary(SUMMARY_PATH, &title, &findings);
        report::write_annotations(ANNOTATIONS_PATH, &findings);
        eprintln!("xtask weblint-report: FAILED — {} diagnostic(s), see {SUMMARY_PATH}", findings.len());
    } else {
        eprintln!("xtask weblint-report: FAILED — oxlint exited non-zero with no parseable diagnostics (see output above)");
    }

    ExitCode::FAILURE
}

fn parse_findings(stdout: &[u8]) -> Vec<Finding> {
    let Ok(report) = serde_json::from_slice::<OxlintReport>(stdout) else { return Vec::new() };
    report
        .diagnostics
        .into_iter()
        .map(|d| {
            let line = d.labels.first().map(|l| l.span.line).unwrap_or(0);
            Finding { file: format!("web/{}", d.filename), line, message: d.message }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_oxlints_own_json_report_shape_with_a_web_relative_path_prefix() {
        let input = br#"{"diagnostics":[{"message":"Fast refresh only works when a file only exports components.","code":"react(only-export-components)","severity":"warning","filename":"src/components/ui/badge.tsx","labels":[{"span":{"offset":1849,"length":13,"line":49,"column":17}}]}],"number_of_files":56}"#;
        let findings = parse_findings(input);
        assert_eq!(
            findings,
            vec![Finding {
                file: "web/src/components/ui/badge.tsx".to_string(),
                line: 49,
                message: "Fast refresh only works when a file only exports components.".to_string(),
            }]
        );
    }

    #[test]
    fn a_diagnostic_with_no_label_keeps_its_message_with_line_zero() {
        let input = br#"{"diagnostics":[{"message":"whole-file issue","code":"x","severity":"warning","filename":"src/main.tsx","labels":[]}]}"#;
        let findings = parse_findings(input);
        assert_eq!(findings, vec![Finding { file: "web/src/main.tsx".to_string(), line: 0, message: "whole-file issue".to_string() }]);
    }

    #[test]
    fn unparseable_stdout_yields_no_findings_rather_than_panicking() {
        assert_eq!(parse_findings(b"not json"), Vec::new());
    }
}
