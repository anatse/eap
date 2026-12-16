//! Versioned verification result manifest (EE-1 slice A, REQ-UVE-001/002/009).
//! Schema v1: results collected by the trusted platform-side collector,
//! cross-checked against a platform-side `cargo test -- --list` enumeration.
//! Candidate-controlled stdout is never trusted on its own: identities that
//! the enumeration does not list are reported as issues, never as evidence.
#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const SCHEMA_VERSION: u32 = 1;
pub const PRODUCER: &str = "verification-collect";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Passed,
    Failed,
    Ignored,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestResult {
    /// Fully qualified test identity as enumerated by the harness.
    pub identity: String,
    pub package: String,
    /// Test target binary the identity was listed under.
    pub target: String,
    pub status: Status,
    pub duration_ms: Option<u64>,
    pub attempt: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counts {
    pub passed: u64,
    pub failed: u64,
    pub ignored: u64,
    /// passed + failed: identities with an actual observed outcome.
    pub executed: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub schema_version: u32,
    pub execution_id: String,
    pub candidate_sha: String,
    pub toolchain: String,
    pub target: String,
    pub features: Vec<String>,
    pub test_filters: Vec<String>,
    pub package: String,
    pub producer: String,
    pub attempt: u32,
    pub results: Vec<TestResult>,
    /// Platform-side enumeration (`cargo test -- --list`), the expected set.
    pub expected_identities: Vec<String>,
    pub counts: Counts,
    /// True when every expected identity has an observed result and the
    /// harness summary counts agree with the observed per-test outcomes.
    pub complete: bool,
    /// True when the run executed zero tests (the c06907bb shape: exit 0,
    /// `test result: ok`, nothing executed).
    pub zero_executed: bool,
    /// True only when the manifest is sufficient for trusted evidence.
    pub evidence_ok: bool,
    pub issues: Vec<String>,
}

/// One parsed section of a libtest classic-output run (one test binary).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunSection {
    pub results: Vec<(String, Status)>,
    pub passed: u64,
    pub failed: u64,
    pub ignored: u64,
    pub filtered_out: u64,
    /// "ok" | "FAILED" from the `test result:` line.
    pub summary: Option<String>,
}

/// Parse a libtest classic-output run into its sections (one per binary).
/// Per-test lines look like `test NAME ... ok|FAILED|ignored`; each section
/// ends with a `test result: SUMMARY. N passed; ...` line.
pub fn parse_run_output(output: &str) -> Vec<RunSection> {
    let mut sections = Vec::new();
    let mut current = RunSection {
        results: Vec::new(),
        passed: 0,
        failed: 0,
        ignored: 0,
        filtered_out: 0,
        summary: None,
    };
    for line in output.lines() {
        let line = line.trim_start();
        if let Some(rest) = line.strip_prefix("test ") {
            if let Some((name, status)) = parse_test_line(rest) {
                match status {
                    Status::Passed => current.passed += 1,
                    Status::Failed => current.failed += 1,
                    Status::Ignored => current.ignored += 1,
                }
                current.results.push((name.to_string(), status));
                continue;
            }
        }
        if let Some(rest) = line.strip_prefix("test result: ") {
            current.summary = rest.split('.').next().map(str::to_string);
            if let Some(counts) = parse_counts(rest) {
                current.passed = counts.0;
                current.failed = counts.1;
                current.ignored = counts.2;
                current.filtered_out = counts.3;
            }
            sections.push(std::mem::replace(
                &mut current,
                RunSection {
                    results: Vec::new(),
                    passed: 0,
                    failed: 0,
                    ignored: 0,
                    filtered_out: 0,
                    summary: None,
                },
            ));
        }
    }
    sections
}

/// `NAME ... ok|FAILED|ignored` -> (name, status); None for other `test …` lines.
fn parse_test_line(rest: &str) -> Option<(&str, Status)> {
    let (name, outcome) = rest.split_once(" ... ")?;
    let status = match outcome.trim() {
        "ok" => Status::Passed,
        "FAILED" => Status::Failed,
        "ignored" => Status::Ignored,
        _ => return None,
    };
    Some((name.trim(), status))
}

/// `ok. 1 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; ...`
fn parse_counts(rest: &str) -> Option<(u64, u64, u64, u64)> {
    let mut passed = None;
    let mut failed = None;
    let mut ignored = None;
    let mut filtered = None;
    for part in rest.split(';') {
        let trimmed = part.trim();
        let digits_start = match trimmed.find(|c: char| c.is_ascii_digit()) {
            Some(i) => i,
            None => continue,
        };
        let digits_end = trimmed[digits_start..].find(|c: char| !c.is_ascii_digit()).map(|i| digits_start + i).unwrap_or(trimmed.len());
        let n: u64 = trimmed[digits_start..digits_end].parse().ok()?;
        let label: String = trimmed[digits_end..].trim().to_string();
        match label.as_str() {
            "passed" => passed = Some(n),
            "failed" => failed = Some(n),
            "ignored" => ignored = Some(n),
            "filtered out" => filtered = Some(n),
            _ => {}
        }
    }
    Some((passed?, failed?, ignored?, filtered?))
}

/// The libtest name filters one declared `cargo test` command names: the
/// positional arguments (after `test`, and after `--` when present). Flags are
/// skipped, including the value of flags that take one (`-p spec`,
/// `--manifest-path …`), so a package selector is never mistaken for a test
/// name. An empty result means the command names no specific expected test
/// identity — the run's own tally is then the only expectation.
// The iterator is consumed two tokens at a time (flag + value), which the
// `for`-loop lint cannot express.
#[allow(clippy::while_let_on_iterator)]
pub fn declared_test_filters(command: &str) -> Vec<String> {
    const VALUE_FLAGS: &[&str] = &[
        "-p", "--package", "--manifest-path", "--target", "--features",
        "--jobs", "-j", "--profile", "--target-dir", "--config", "--exclude",
        "--test", "--bench", "--example", "--bin",
    ];
    let mut tokens = command.split_whitespace().peekable();
    // Skip the driver (`cargo`, `sh -c '…'` remnants) up to the `test` verb.
    while let Some(token) = tokens.next() {
        if token == "test" {
            break;
        }
    }
    let mut filters: Vec<String> = Vec::new();
    let mut after_separator = false;
    while let Some(token) = tokens.next() {
        if token == "--" {
            after_separator = true;
            continue;
        }
        if !after_separator && token.starts_with('-') {
            if VALUE_FLAGS.contains(&token) {
                tokens.next(); // its value
            }
            continue;
        }
        filters.push(token.to_string());
    }
    filters
}

/// True when the declared command is a `cargo test` invocation - the
/// test-based verification scope REQ-UVE-009 applies to. A scenario bound to
/// a build/lint/other task keeps its own acceptance contract.
pub fn is_cargo_test_command(command: &str) -> bool {
    command.split_whitespace().any(|token| token == "test") && command.contains("cargo")
}

/// Integrity binding: the stored sha256 matches the manifest bytes exactly.
pub fn verify_manifest_binding(manifest_json: &serde_json::Value, manifest_sha256: &str) -> bool {
    manifest_digest(manifest_json) == manifest_sha256
}

/// Canonical sha256 of the manifest as stored (the integrity binding).
/// Postgres `jsonb` does not preserve key order — it reorders object keys by
/// length, then bytewise — so the digest is computed over that canonical
/// form: a manifest's sha256 is the same before storage and after a jsonb
/// round-trip.
pub fn manifest_digest(manifest_json: &serde_json::Value) -> String {
    use sha2::{Digest, Sha256};
    let mut canonical = String::new();
    write_canonical_json(manifest_json, &mut canonical);
    let mut hasher = Sha256::new();
    hasher.update(canonical.as_bytes());
    hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
}

/// jsonb-shaped canonical serialization: no whitespace, object keys sorted by
/// (length, bytes). Numbers in a verification manifest are integers, whose
/// jsonb text form equals their serde form.
fn write_canonical_json(value: &serde_json::Value, out: &mut String) {
    use serde_json::Value;
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&n.to_string()),
        Value::String(s) => out.push_str(&serde_json::to_string(s).expect("string serialization")),
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_canonical_json(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by(|(a, _), (b, _)| a.len().cmp(&b.len()).then(a.as_bytes().cmp(b.as_bytes())));
            out.push('{');
            for (index, (key, item)) in entries.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(key).expect("key serialization"));
                out.push(':');
                write_canonical_json(item, out);
            }
            out.push('}');
        }
    }
}

/// Parse `cargo test -- --list` output: `NAME: test` lines are identities.
pub fn parse_list_output(output: &str) -> Vec<String> {
    let mut ids = BTreeSet::new();
    for line in output.lines() {
        if let Some((name, kind)) = line.trim().split_once(": ") {
            if kind == "test" {
                ids.insert(name.to_string());
            }
        }
    }
    ids.into_iter().collect()
}

/// Build the manifest: cross-check observed results against the expected
/// enumeration; compute completeness, zero-executed and evidence_ok.
#[allow(clippy::too_many_arguments)]
pub fn build_manifest(
    execution_id: &str,
    candidate_sha: &str,
    toolchain: &str,
    target: &str,
    features: &[String],
    test_filters: &[String],
    package: &str,
    attempt: u32,
    run_output: &str,
    list_output: &str,
) -> Manifest {
    let sections = parse_run_output(run_output);
    let expected: Vec<String> = parse_list_output(list_output);
    let expected_set: BTreeSet<&str> = expected.iter().map(String::as_str).collect();

    let mut results: Vec<TestResult> = Vec::new();
    let mut issues: Vec<String> = Vec::new();
    let mut summary_passed = 0u64;
    let mut summary_failed = 0u64;
    let mut summary_ignored = 0u64;

    for (idx, section) in sections.iter().enumerate() {
        summary_passed += section.passed;
        summary_failed += section.failed;
        summary_ignored += section.ignored;
        let target_name = format!("binary#{idx}");
        for (identity, status) in &section.results {
            if !expected_set.contains(identity.as_str()) {
                issues.push(format!(
                    "unverified identity: `{identity}` has an observed outcome but is not in the expected enumeration; treated as fabricated, never as evidence"
                ));
                continue;
            }
            results.push(TestResult {
                identity: identity.clone(),
                package: package.to_string(),
                target: target_name.clone(),
                status: *status,
                duration_ms: None,
                attempt,
            });
        }
        // Summary counts must agree with the per-test lines of this section,
        // otherwise the collector cannot trust the pairing (tampered output).
        let observed = (
            section.results.iter().filter(|(_, s)| *s == Status::Passed).count() as u64,
            section.results.iter().filter(|(_, s)| *s == Status::Failed).count() as u64,
            section.results.iter().filter(|(_, s)| *s == Status::Ignored).count() as u64,
        );
        if (section.passed, section.failed, section.ignored) != observed {
            issues.push(format!(
                "count mismatch in section {idx}: summary passed/failed/ignored = {}/{}/{} but per-test lines = {}/{}/{}",
                section.passed, section.failed, section.ignored, observed.0, observed.1, observed.2
            ));
        }
        if section.summary.as_deref() == Some("ok") && section.failed > 0 {
            issues.push(format!("section {idx}: summary says ok but {0} test(s) failed", section.failed));
        }
    }

    // Every expected identity must have an observed result.
    let observed_set: BTreeSet<&str> = results.iter().map(|r| r.identity.as_str()).collect();
    for missing in expected.iter().filter(|e| !observed_set.contains(e.as_str())) {
        issues.push(format!("missing expected test identity: `{missing}`"));
    }

    let passed = results.iter().filter(|r| r.status == Status::Passed).count() as u64;
    let failed = results.iter().filter(|r| r.status == Status::Failed).count() as u64;
    let ignored = results.iter().filter(|r| r.status == Status::Ignored).count() as u64;
    let executed = passed + failed;
    let counts = Counts { passed, failed, ignored, executed };

    let complete = issues.is_empty()
        && observed_set.len() == expected.len()
        && !expected.is_empty()
        && (summary_passed, summary_failed, summary_ignored) == (passed, failed, ignored);
    if expected.is_empty() {
        issues.push("expected enumeration lists zero tests; nothing was verified".to_string());
    }
    if executed == 0 {
        issues.push(
            "zero tests executed: exit code 0 and `test result: ok` do not prove any expected test ran (c06907bb)".to_string(),
        );
    }
    if failed > 0 {
        issues.push(format!("{failed} test(s) failed; a failed outcome never produces evidence"));
    }
    let zero_executed = executed == 0;
    let evidence_ok = complete && !zero_executed && failed == 0;

    Manifest {
        schema_version: SCHEMA_VERSION,
        execution_id: execution_id.to_string(),
        candidate_sha: candidate_sha.to_string(),
        toolchain: toolchain.to_string(),
        target: target.to_string(),
        features: features.to_vec(),
        test_filters: test_filters.to_vec(),
        package: package.to_string(),
        producer: PRODUCER.to_string(),
        attempt,
        results,
        expected_identities: expected,
        counts,
        complete,
        zero_executed,
        evidence_ok,
        issues,
    }
}

#[cfg(test)]
mod filters {
    use super::*;

    /// `-p spec` is a package selector, never a test-name filter.
    #[test]
    fn a_package_selector_is_not_a_filter() {
        assert_eq!(declared_test_filters("cargo test --locked -p spec"), Vec::<String>::new());
    }

    #[test]
    fn positionals_are_filters_and_flags_keep_their_values() {
        assert_eq!(
            declared_test_filters("cargo test --locked -p spec evidence_verdict --nocapture"),
            vec!["evidence_verdict".to_string()]
        );
        assert_eq!(
            declared_test_filters("cargo test -p spec --test lib filters::a_thing"),
            vec!["filters::a_thing".to_string()]
        );
    }

    #[test]
    fn everything_after_the_separator_is_a_filter() {
        assert_eq!(
            declared_test_filters("cargo test -p spec -- --exact my_test"),
            vec!["--exact".to_string(), "my_test".to_string()]
        );
    }

    #[test]
    fn the_scope_test_only_names_cargo_test_commands() {
        assert!(is_cargo_test_command("cargo test --locked -p spec"));
        assert!(is_cargo_test_command("sh -c 'cargo test a_thing'"));
        assert!(!is_cargo_test_command("cargo build --locked"));
        assert!(!is_cargo_test_command("cargo clippy --all-targets"));
    }

    /// Postgres `jsonb` reorders object keys (shorter first, then bytewise):
    /// the digest must not depend on the key order a serialization happens to
    /// have. Found live: a manifest stored through jsonb failed its own
    /// integrity binding when the gate read it back.
    #[test]
    fn the_digest_survives_a_jsonb_key_reorder() {
        let manifest = serde_json::json!({
            "schema_version": 1,
            "zero_executed": false,
            "evidence_ok": true,
            "counts": { "executed": 2, "failed": 0, "passed": 2, "ignored": 0 },
            "results": [
                { "identity": "b", "status": "passed", "attempt": 1 },
                { "identity": "aaa", "status": "passed", "attempt": 1 }
            ],
        });
        let reordered = serde_json::json!({
            "results": [
                { "attempt": 1, "status": "passed", "identity": "b" },
                { "attempt": 1, "status": "passed", "identity": "aaa" }
            ],
            "counts": { "ignored": 0, "failed": 0, "passed": 2, "executed": 2 },
            "evidence_ok": true,
            "schema_version": 1,
            "zero_executed": false,
        });
        assert_eq!(manifest_digest(&manifest), manifest_digest(&reordered));
        // And a genuinely different manifest still digests differently.
        let mut different = manifest.clone();
        different["counts"]["executed"] = serde_json::json!(3);
        assert_ne!(manifest_digest(&manifest), manifest_digest(&different));
    }
}
