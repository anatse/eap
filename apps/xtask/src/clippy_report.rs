//! `xtask clippy-report` (2026-08-17): runs `cargo clippy --workspace
//! --all-targets --message-format=json -- -D warnings` (the same command
//! `make lint` gates on) and, on failure, turns the JSON diagnostic
//! stream into `build-summary.txt`/`build-annotations.json` via
//! `crate::report` -- see that module's own doc for the shared format
//! and why it's Markdown, not plain text.
//!
//! Its own subcommand rather than shell in the Makefile/Jenkinsfile: the
//! JSON parsing and the dedup policy below (`cargo clippy` re-emits the
//! same diagnostic once per compilation unit that hits it -- lib, lib
//! tests, bin, bin tests -- so a naive pass-through would show every
//! warning 2-4x) is real logic worth a real test.

use crate::report::{self, Finding};
use serde::Deserialize;
use std::collections::HashSet;
use std::io::{BufRead, BufReader};
use std::process::{Command, ExitCode, Stdio};

const SUMMARY_PATH: &str = "build-summary.txt";
const ANNOTATIONS_PATH: &str = "build-annotations.json";

#[derive(Debug, Deserialize)]
struct CargoMessage {
    reason: String,
    #[serde(default)]
    message: Option<Diagnostic>,
}

#[derive(Debug, Deserialize)]
struct Diagnostic {
    message: String,
    level: String,
    #[serde(default)]
    spans: Vec<Span>,
}

#[derive(Debug, Deserialize)]
struct Span {
    file_name: String,
    line_start: i32,
    is_primary: bool,
}

pub fn run(_args: &[String]) -> ExitCode {
    report::clear(SUMMARY_PATH, ANNOTATIONS_PATH);

    let mut child = Command::new("cargo")
        .args(["clippy", "--workspace", "--all-targets", "--message-format=json", "--", "-D", "warnings"])
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("failed to spawn cargo clippy");

    let stdout = child.stdout.take().expect("clippy child has no stdout");
    let findings = parse_findings(BufReader::new(stdout));

    let status = child.wait().expect("failed to wait on cargo clippy");

    if status.success() {
        println!("xtask clippy-report: OK — zero warnings.");
        return ExitCode::SUCCESS;
    }

    if !findings.is_empty() {
        let title = format!("{} clippy diagnostic{}", findings.len(), if findings.len() == 1 { "" } else { "s" });
        report::write_summary(SUMMARY_PATH, &title, &findings);
        report::write_annotations(ANNOTATIONS_PATH, &findings);
        eprintln!("xtask clippy-report: FAILED — {} diagnostic(s), see {SUMMARY_PATH}", findings.len());
    } else {
        eprintln!("xtask clippy-report: FAILED — cargo clippy exited non-zero with no parseable diagnostics (see output above)");
    }

    ExitCode::FAILURE
}

fn parse_findings(reader: impl BufRead) -> Vec<Finding> {
    let mut seen = HashSet::new();
    let mut findings = Vec::new();
    for line in reader.lines() {
        let Ok(line) = line else { continue };
        let Ok(msg) = serde_json::from_str::<CargoMessage>(&line) else { continue };
        if msg.reason != "compiler-message" {
            continue;
        }
        let Some(diag) = msg.message else { continue };
        if diag.level != "warning" && diag.level != "error" {
            continue;
        }
        let span = diag.spans.iter().find(|s| s.is_primary).or_else(|| diag.spans.first());
        let (file, line_no) = match span {
            Some(s) => (s.file_name.clone(), s.line_start),
            None => (String::new(), 0),
        };
        let finding = Finding { file, line: line_no, message: diag.message };
        if seen.insert(finding.clone()) {
            findings.push(finding);
        }
    }
    findings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_warnings_and_dedupes_repeats_across_compilation_units() {
        let input = concat!(
            r#"{"reason":"compiler-artifact","package_id":"x"}"#, "\n",
            r#"{"reason":"compiler-message","message":{"message":"unused variable: `x`","level":"warning","spans":[{"file_name":"src/lib.rs","line_start":10,"is_primary":true}]}}"#, "\n",
            r#"{"reason":"compiler-message","message":{"message":"unused variable: `x`","level":"warning","spans":[{"file_name":"src/lib.rs","line_start":10,"is_primary":true}]}}"#, "\n",
            r#"{"reason":"compiler-message","message":{"message":"this is a note, not a finding","level":"note","spans":[]}}"#, "\n",
            r#"{"reason":"compiler-message","message":{"message":"a second, distinct warning","level":"warning","spans":[{"file_name":"src/main.rs","line_start":3,"is_primary":true}]}}"#, "\n",
            r#"{"reason":"build-finished","success":false}"#, "\n",
        );
        let findings = parse_findings(input.as_bytes());
        assert_eq!(findings.len(), 2);
        assert_eq!(findings[0], Finding { file: "src/lib.rs".to_string(), line: 10, message: "unused variable: `x`".to_string() });
        assert_eq!(findings[1], Finding { file: "src/main.rs".to_string(), line: 3, message: "a second, distinct warning".to_string() });
    }

    #[test]
    fn a_diagnostic_with_no_span_keeps_its_message_but_gets_no_location() {
        let input = concat!(r#"{"reason":"compiler-message","message":{"message":"very complex type used","level":"warning","spans":[]}}"#, "\n");
        let findings = parse_findings(input.as_bytes());
        assert_eq!(findings, vec![Finding { file: String::new(), line: 0, message: "very complex type used".to_string() }]);
    }
}
