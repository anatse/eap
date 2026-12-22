//! Versioned verification result manifest (EE-1 slice A, REQ-UVE-001/002/009).
//! Schema v2: results collected by the trusted platform-side collector,
//! cross-checked against a workload-scoped expected set derived independently
//! of outcomes — one enumeration per declared cargo-test invocation, each
//! preserving the invocation's package/target/features/filters. Completeness
//! is a multiset comparison: results of one invocation cannot mask missing
//! expected results of another, and the same test name in different
//! packages/targets never collides. Candidate-controlled stdout is never
//! trusted on its own: identities that the enumeration does not list are
//! reported as issues, never as evidence.
//!
//! Historical v1 manifests stay stored as they are; they deserialize with
//! `invocations` empty and keep their recorded completeness verdicts.
#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const SCHEMA_VERSION: u32 = 3;
pub const PRODUCER: &str = "verification-collect";

/// One declared cargo-test invocation's independent expected set (EE-1
/// completeness correction): the workload identity the enumeration was
/// derived from, and the identities it expects — never derived from outcomes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvocationExpectation {
    /// The declared task the invocation belongs to.
    pub task_id: String,
    /// The invocation's index among this task's declared cargo-test
    /// invocations (a compound `sh -lc 'cargo test … && cargo test …'`
    /// declares several).
    pub seq: u32,
    /// The declared cargo-test invocation as declared.
    pub command: String,
    /// The enumeration invocation actually executed for it: the declared one
    /// with `--no-run` reset (listing needs no `--no-run`) and `-- --list`
    /// added; package/target/features/filters are preserved unchanged.
    pub list_command: String,
    /// The expected identities this invocation's own enumeration lists.
    pub expected_identities: Vec<String>,
    /// EE-1 workload-scoped completeness (REQ-UVE-002): this invocation's own
    /// platform enumeration was collected exactly once and terminated with a
    /// non-empty expected set, and every expected identity has a collected
    /// passed result. `false` (and the serde default for historical
    /// manifests) never backs reuse — fail-closed.
    #[serde(default)]
    pub complete: bool,
}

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
    /// Platform-side expected set: the multiset union over every declared
    /// invocation's enumeration (duplicates kept, so two invocations that
    /// both expect one identity expect two executions). Per-invocation
    /// provenance lives in `invocations`.
    pub expected_identities: Vec<String>,
    /// Per declared cargo-test invocation: its workload identity and its own
    /// expected set, derived independently of outcomes.
    #[serde(default)]
    pub invocations: Vec<InvocationExpectation>,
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
/// A libtest outcome may carry a message suffix (`test NAME ... ignored, only
/// runs on linux`, `FAILED, panic captured`): EE-1 collection fidelity
/// requires the identity to be attributed, so the keyword prefix decides and
/// the suffix is ignored — an unknown keyword still fails closed.
fn parse_test_line(rest: &str) -> Option<(&str, Status)> {
    let (name, outcome) = rest.split_once(" ... ")?;
    let outcome = outcome.trim();
    let status = if outcome == "ok" {
        Status::Passed
    } else if outcome == "FAILED" || outcome.starts_with("FAILED ") || outcome.starts_with("FAILED,") {
        Status::Failed
    } else if outcome == "ignored" || outcome.starts_with("ignored,") || outcome.starts_with("ignored ") {
        Status::Ignored
    } else {
        // Unknown outcome text (including any suffix after `ok`) never
        // upgrades to a pass: the collector fails closed on it.
        return None;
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

/// The declared cargo-test invocations of one declared task command, in
/// declaration order, as shell command strings. A direct `cargo test …` argv
/// is one invocation; an `sh -lc '…'` wrapper contributes every `&&`-joined
/// part that is itself a cargo-test invocation (this repo's compound-task
/// convention). Other wrappers contribute none: an invocation that cannot be
/// named exactly cannot be enumerated, and the ingestion fails closed on the
/// missing segment instead of guessing an expected set.
/// shortcut: only `&&` chains are decomposed; a declared script using `;`/`||`
/// for its cargo tests yields no invocations and fails closed — upgrade when a
/// real declared workload needs it.
pub fn enumeration_invocations(command_argv: &[String]) -> Vec<String> {
    match command_argv.first().map(String::as_str) {
        Some("cargo") if command_argv.get(1).map(String::as_str) == Some("test") => {
            // Argv elements are repository-declared selectors; a plain join is
            // how the same argv reaches the shell elsewhere.
            vec![command_argv.join(" ")]
        }
        Some(shell) if shell == "sh" || shell == "bash" => command_argv
            .last()
            .map(String::as_str)
            .map(split_conjunctions)
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn split_conjunctions(script: &str) -> Vec<String> {
    let parts: Vec<&str> = script.split("&&").map(str::trim).collect();
    let cargo_parts: Vec<&str> = parts.iter().filter(|part| is_cargo_test_command(part)).copied().collect();
    if cargo_parts.is_empty() {
        return Vec::new();
    }
    // A chain that mixes cargo-test parts with anything else (a `cd` would be
    // lost on the extracted invocation) cannot be enumerated exactly, so it
    // declares nothing and the ingestion fails closed on the missing segment.
    if cargo_parts.len() != parts.len() {
        return Vec::new();
    }
    cargo_parts.into_iter().map(str::to_string).collect()
}

/// The enumeration invocation for one declared cargo-test invocation: the
/// declared one itself, with `--no-run` reset (listing does not need it, and
/// the declared command still means what it means at run time) and
/// `-- --list` added. Every other token — package, target, features, filters,
/// `--locked`, existing post-`--` libtest args — is preserved unchanged, so
/// the expected set is scoped to exactly the workload that runs.
pub fn list_invocation(invocation: &str) -> String {
    let mut tokens: Vec<String> = invocation
        .split_whitespace()
        .filter(|token| *token != "--no-run")
        .map(str::to_string)
        .collect();
    match tokens.iter().position(|token| token == "--") {
        Some(index) => tokens.insert(index + 1, "--list".to_string()),
        None => {
            tokens.push("--".to_string());
            tokens.push("--list".to_string());
        }
    }
    tokens.join(" ")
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
///
/// `expected` is the workload-scoped multiset union over the declared
/// invocations' enumerations (duplicates kept): every observed executed
/// result covers exactly one expected occurrence, so one invocation's results
/// cannot mask another invocation's missing expectations, and a name shared
/// by two packages/targets is two expectations, not one colliding entry.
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
    expected: &[String],
    invocations: Vec<InvocationExpectation>,
) -> Manifest {
    let sections = parse_run_output(run_output);
    let expected_set: BTreeSet<&str> = expected.iter().map(String::as_str).collect();
    // Multiset of expectations still uncovered, consumed one per observed result.
    let mut uncovered: Vec<&str> = expected.iter().map(String::as_str).collect();
    uncovered.sort_unstable();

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
            if let Some(slot) = uncovered.iter().position(|expected| *expected == identity.as_str()) {
                uncovered.swap_remove(slot);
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

    // Every expected occurrence must have an observed result covering it.
    for missing in &uncovered {
        issues.push(format!("missing expected test identity: `{missing}`"));
    }

    let passed = results.iter().filter(|r| r.status == Status::Passed).count() as u64;
    let failed = results.iter().filter(|r| r.status == Status::Failed).count() as u64;
    let ignored = results.iter().filter(|r| r.status == Status::Ignored).count() as u64;
    let executed = passed + failed;
    let counts = Counts { passed, failed, ignored, executed };

    let complete = issues.is_empty()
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

    // EE-1 workload-scoped completeness (REQ-UVE-002): each invocation's own
    // collection is judged independently — its platform enumeration must have
    // produced a non-empty expected set and every expected identity must have
    // a collected passed result. Failures and enumeration gaps of OTHER
    // invocations (for example shell-script tasks that cannot be enumerated
    // at all) never poison this one; a gap in THIS one never produces
    // evidence.
    let mut invocations = invocations;
    for invocation in invocations.iter_mut() {
        let expected_all_passed = !invocation.expected_identities.is_empty()
            && invocation
                .expected_identities
                .iter()
                .all(|expected| results.iter().any(|r| r.identity == *expected && r.status == Status::Passed));
        let conflicted = invocation.expected_identities.iter().any(|expected| {
            let matching: Vec<&TestResult> = results.iter().filter(|r| r.identity == *expected).collect();
            matching.len() > 1 && matching.iter().any(|r| r.status != matching[0].status)
        });
        invocation.complete = expected_all_passed && !conflicted;
    }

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
        expected_identities: expected.to_vec(),
        invocations,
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

#[cfg(test)]
mod workload_scope {
    use super::*;

    fn manifest(run: &str, expected: &[&str]) -> Manifest {
        build_manifest(
            "22222222-2222-2222-2222-222222222222",
            "7aaa683abcaa2331335c66d6f54ba62f32fda527",
            "rustc",
            "",
            &[],
            &[],
            "",
            1,
            run,
            &expected.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            Vec::new(),
        )
    }

    /// The declared argv is the workload; a direct cargo-test argv is one
    /// invocation, a compound `sh -lc` script is one per `&&`-joined cargo
    /// test part, and anything else declares nothing (the ingestion then
    /// fails closed rather than guessing).
    #[test]
    fn the_declared_invocations_come_from_the_command_itself() {
        assert_eq!(
            enumeration_invocations(&["cargo".into(), "test".into(), "--locked".into(), "-p".into(), "spec".into()]),
            vec!["cargo test --locked -p spec".to_string()]
        );
        assert_eq!(
            enumeration_invocations(&[
                "sh".into(), "-lc".into(),
                "cargo test --locked -p spec a && cargo test --locked -p spec b".into(),
            ]),
            vec![
                "cargo test --locked -p spec a".to_string(),
                "cargo test --locked -p spec b".to_string(),
            ]
        );
        assert!(enumeration_invocations(&["sh".into(), "scripts/verify.sh".into()]).is_empty());
        assert!(enumeration_invocations(&["npm".into(), "test".into()]).is_empty());
    }

    /// The enumeration invocation preserves every selector and resets only
    /// `--no-run`; `--list` lands inside the libtest argument section.
    #[test]
    fn the_list_invocation_preserves_the_declared_configuration() {
        assert_eq!(
            list_invocation("cargo test --locked -p spec --lib filters::a_thing -- --exact x"),
            "cargo test --locked -p spec --lib filters::a_thing -- --list --exact x"
        );
        assert_eq!(
            list_invocation("cargo test --locked -p metadata --no-run"),
            "cargo test --locked -p metadata -- --list"
        );
        assert_eq!(
            list_invocation("cargo test -p server spec_export -- --nocapture"),
            "cargo test -p server spec_export -- --list --nocapture"
        );
    }

    /// The completeness correction's own defect shape: a filtered workload
    /// (one declared test) that passes while other workspace tests exist must
    /// be complete — the expected set is the invocation's own, not the whole
    /// workspace.
    #[test]
    fn a_filtered_workload_is_complete_over_its_own_expected_set() {
        let run = "test tests::the_one ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 7 filtered out; finished in 0.00s\n";
        let m = manifest(run, &["tests::the_one"]);
        assert!(m.complete, "{:?}", m.issues);
        assert!(m.evidence_ok);
    }

    /// The same test name in two packages is two expectations: one observed
    /// result covers one occurrence, the second stays missing (multiset, no
    /// name collision), and the observed duplicate of an unexecuted identity
    /// cannot fabricate the missing coverage.
    #[test]
    fn a_shared_name_is_two_expectations_and_one_result_covers_only_one() {
        let run = "test pkg_a::shared ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n";
        let m = manifest(run, &["pkg_a::shared", "pkg_b::shared"]);
        assert!(!m.complete);
        assert!(m.issues.iter().any(|i| i.contains("pkg_b::shared") && i.contains("missing")), "{:?}", m.issues);
        // Two genuine executions cover both occurrences.
        let m = manifest("test pkg_a::shared ... ok\ntest pkg_b::shared ... ok\ntest result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n", &["pkg_a::shared", "pkg_b::shared"]);
        assert!(m.complete, "{:?}", m.issues);
    }

    /// One invocation's results never mask another invocation's missing
    /// expectations: the union is a multiset, not a set.
    #[test]
    fn one_invocations_results_do_not_mask_another_invocations_missing_tests() {
        let run = "test shared ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n";
        let m = manifest(run, &["shared", "shared"]);
        assert!(!m.complete, "one execution cannot cover two expectations: {:?}", m.issues);
    }

    /// A build-only declared invocation (`--no-run`) keeps its meaning: the
    /// enumeration may drop `--no-run` for listing, but the run produces no
    /// observed outcomes for it, so its expectations stay uncovered and no
    /// successful evidence exists.
    #[test]
    fn a_build_only_invocation_is_not_successful_test_evidence() {
        let m = manifest("test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n", &["metadata::some_test"]);
        assert!(!m.complete);
        assert!(m.zero_executed);
        assert!(!m.evidence_ok);
        assert!(m.issues.iter().any(|i| i.contains("missing expected test identity")));
    }

    /// A historical v1 manifest (no `invocations` field) still deserializes:
    /// stored records are never rewritten by the schema change.
    #[test]
    fn a_historical_v1_manifest_still_deserializes() {
        let v1: Manifest = serde_json::from_value(serde_json::json!({
            "schema_version": 1,
            "execution_id": "e",
            "candidate_sha": "s",
            "toolchain": "t",
            "target": "",
            "features": [],
            "test_filters": [],
            "package": "",
            "producer": "verification-collect",
            "attempt": 1,
            "results": [],
            "expected_identities": ["x"],
            "counts": { "passed": 0, "failed": 0, "ignored": 0, "executed": 0 },
            "complete": false,
            "zero_executed": true,
            "evidence_ok": false,
            "issues": ["missing expected test identity: `x`"]
        })).expect("v1 manifest");
        assert!(v1.invocations.is_empty());
        assert!(v1.zero_executed);
    }
}

#[cfg(test)]
mod collection_fidelity_tests {
    use super::*;

    fn manifest(run: &str, expected: &[&str]) -> Manifest {
        let expected: Vec<String> = expected.iter().map(|s| s.to_string()).collect();
        build_manifest(
            "00000000-0000-0000-0000-000000000001",
            &"a".repeat(40),
            "test",
            "",
            &[],
            &[],
            "acc",
            1,
            run,
            &expected,
            Vec::new(),
        )
    }

    /// EE-1 collection fidelity (task 1.4 correction, REQ-UVE-009): libtest
    /// prints an ignore reason after the outcome (`test NAME ... ignored,
    /// reason`); the collector must attribute such a line to its identity.
    /// Before the fix the line was unparsed, the summary said `4 ignored`,
    /// and the whole manifest failed completeness.
    #[test]
    fn ignored_lines_with_reasons_are_collected() {
        let run = "test tests::a ... ok\ntest tests::b ... ignored, this test is a placeholder\ntest tests::c ... ignored, skipped on this platform\ntest result: ok. 1 passed; 0 failed; 2 ignored; 0 measured; 0 filtered out; finished in 0.00s\n";
        let m = manifest(run, &["tests::a", "tests::b", "tests::c"]);
        assert!(
            m.issues.iter().all(|issue| !issue.contains("count mismatch")),
            "ignored-with-reason lines must pair with the summary: {:?}",
            m.issues
        );
        let ignored: Vec<_> = m.results.iter().filter(|r| r.status == Status::Ignored).collect();
        assert_eq!(ignored.len(), 2, "{:?}", m.issues);
        assert!(m.complete, "{:?}", m.issues);
    }

    /// A FAILed line with a message suffix (custom failure output) keeps the
    /// section failed — the collector never upgrades an outcome it cannot
    /// fully parse.
    #[test]
    fn failed_lines_with_suffixes_stay_failed() {
        let run = "test tests::a ... FAILED, panic captured\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n";
        let m = manifest(run, &["tests::a"]);
        assert!(
            m.results.iter().any(|r| r.identity == "tests::a" && r.status == Status::Failed),
            "the FAILed identity must be attributed: {:?}",
            m.results
        );
        assert_eq!(m.counts.failed, 1);
        assert!(!m.evidence_ok || m.issues.iter().any(|issue| issue.contains("failed")), "{:?}", m.issues);
    }
}
