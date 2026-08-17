//! `xtask clippy-report` (2026-08-17): runs `cargo clippy --workspace
//! --all-targets --message-format=json -- -D warnings` (the same command
//! `make lint` gates on) and, when it fails, turns the JSON diagnostic
//! stream into two artifacts a CI job can surface without a Jenkins
//! click-through:
//!
//! - `build-summary.txt` — a short, human-readable list of every
//!   warning/error (`file:line: message`), meant to become a check-run's
//!   `details_json.summary` (already rendered directly on the MR page —
//!   see `apps/server::failure_summary` and
//!   `web/src/pages/MergeRequestDetailPage.tsx`).
//! - `build-annotations.json` — the same findings as a JSON array of
//!   `{file, line, message}`, the exact shape `POST .../check-runs`'s
//!   `annotations` field expects (`apps/server::check_runs::
//!   AnnotationRequest`), so any that land on a line the diff actually
//!   touches render inline, GitHub-style.
//!
//! Both file names are deliberately generic, not clippy-specific —
//! `demo/jenkins/Jenkinsfile.example` picks them up as "if build.sh (or
//! whatever it ran) dropped one of these, use it," independent of the
//! specific tool that produced them.
//!
//! Its own subcommand rather than shell in the Makefile/Jenkinsfile: the
//! JSON parsing and the dedup/truncation policy below (`cargo clippy`
//! re-emits the same diagnostic once per compilation unit that hits it —
//! lib, lib tests, bin, bin tests — so a naive pass-through would show
//! every warning 2-4x) is real logic worth a real test.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, ExitCode, Stdio};

const MAX_ANNOTATIONS: usize = 50;
const SUMMARY_CHAR_BUDGET: usize = 4000;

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

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Finding {
    file: String,
    line: i32,
    message: String,
}

pub fn run(_args: &[String]) -> ExitCode {
    let summary_path = "build-summary.txt";
    let annotations_path = "build-annotations.json";
    // A stale report from a previous failing run must not survive a
    // now-clean run (or a run that fails for an unrelated, findings-less
    // reason) -- the Jenkinsfile trusts these files' mere presence.
    let _ = std::fs::remove_file(summary_path);
    let _ = std::fs::remove_file(annotations_path);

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
        write_summary(summary_path, &findings);
        write_annotations(annotations_path, &findings);
        eprintln!("xtask clippy-report: FAILED — {} diagnostic(s), see {summary_path}", findings.len());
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

fn write_summary(path: &str, findings: &[Finding]) {
    let mut out = format!(
        "{} clippy diagnostic(s) — the workspace must be clippy-clean, any warning is a build error:\n",
        findings.len()
    );
    for f in findings {
        let line = if f.file.is_empty() { format!("- {}\n", f.message) } else { format!("- {}:{}: {}\n", f.file, f.line, f.message) };
        if out.len() + line.len() > SUMMARY_CHAR_BUDGET {
            out.push_str("- ...(truncated)\n");
            break;
        }
        out.push_str(&line);
    }
    let mut file = std::fs::File::create(path).expect("failed to create build-summary.txt");
    file.write_all(out.as_bytes()).expect("failed to write build-summary.txt");
}

#[derive(Serialize)]
struct AnnotationOut<'a> {
    file: &'a str,
    line: i32,
    message: &'a str,
}

fn write_annotations(path: &str, findings: &[Finding]) {
    let annotations: Vec<AnnotationOut> =
        findings.iter().filter(|f| !f.file.is_empty()).take(MAX_ANNOTATIONS).map(|f| AnnotationOut { file: &f.file, line: f.line, message: &f.message }).collect();
    let json = serde_json::to_string(&annotations).expect("failed to serialize annotations");
    std::fs::write(path, json).expect("failed to write build-annotations.json");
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

    #[test]
    fn summary_truncates_past_the_char_budget_instead_of_growing_unbounded() {
        let findings: Vec<Finding> = (0..2000).map(|i| Finding { file: "src/lib.rs".to_string(), line: i, message: "x".repeat(50) }).collect();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("build-summary.txt");
        write_summary(path.to_str().unwrap(), &findings);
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
