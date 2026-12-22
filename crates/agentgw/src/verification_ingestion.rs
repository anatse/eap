//! Trusted ingestion of verification manifests into the validation runner
//! (EE-1 task 1.2, REQ-UVE-001/002). Platform-controlled step: the manifest is
//! built from the platform-collected Job log and platform-authored
//! enumeration commands — one per declared cargo-test invocation, derived
//! from the declared workloads and never from outcomes — hashed, and bound to
//! the durable execution record. Individual results survive log truncation as
//! first-class rows.
//!
//! Honest trust boundary (design.md Р3 threat model): the candidate shares an
//! in-process libtest harness with the events this collector reads, and the
//! enumeration commands run inside the candidate's container. Completeness
//! cross-checking proves coverage and composition; it does NOT attest outcome
//! authenticity. `authenticity` is therefore `false` in this slice and no
//! guarantee beyond the actual harness is claimed.

use serde_json::Value;
use uuid::Uuid;
use verification_results::{
    build_manifest, parse_list_output, InvocationExpectation, Manifest, PRODUCER,
};

use crate::ValidationCommand;

/// Platform-authored markers wrapping the expected-test enumeration segments
/// of the validation script (`validation_commands_script`). Each segment is
/// bound to one declared invocation: `VERIFICATION_LIST_BEGIN task=<id> seq=<n>`
/// … `VERIFICATION_LIST_END task=<id> seq=<n>`.
pub const VERIFICATION_LIST_BEGIN: &str = "VERIFICATION_LIST_BEGIN";
pub const VERIFICATION_LIST_END: &str = "VERIFICATION_LIST_END";

/// The recorded residual independence risk of this slice: the candidate is not
/// isolated from the harness producing the events, so outcomes are not
/// independently attested.
pub const INDEPENDENCE_RESIDUAL: &str =
    "in-process harness: the candidate shares the process with the libtest event stream and a custom harness can influence outcomes; completeness is attested, outcome authenticity is not";

/// One ingested manifest with its four, separately-truthed properties.
#[derive(Debug, Clone, PartialEq)]
pub struct VerificationIngestion {
    pub manifest: Manifest,
    pub manifest_json: Value,
    pub manifest_sha256: String,
    /// Every declared invocation's expected identities were derived from its
    /// own enumeration, were executed and collected, the collector's expected
    /// set matches the platform enumerations, and no fabricated or tampered
    /// composition was detected. A failed outcome does not affect
    /// completeness: the failure itself is a collected result.
    pub completeness: bool,
    /// Outcomes are attested by a producer independent of the candidate. Always
    /// `false` in this slice (in-process harness residual risk) — recorded
    /// honestly rather than claimed.
    pub authenticity: bool,
    /// The manifest traces to this execution record: execution id, candidate
    /// SHA and trusted producer identity agree.
    pub provenance: bool,
    /// Recorded residual independence risk; non-empty means the candidate is
    /// not fully isolated from the evidence producer.
    pub independence_residual: String,
    pub issues: Vec<String>,
}

/// One marker-bounded enumeration segment from the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumerationSegment {
    /// `task=` attribute of the markers; `None` is a malformed legacy marker
    /// and fails closed.
    pub task_id: Option<String>,
    /// `seq=` attribute of the markers.
    pub seq: Option<u32>,
    pub text: String,
    /// `true` when the END marker never arrived (truncated or injected log).
    pub unterminated: bool,
}

fn marker_attributes(line: &str) -> Option<(bool, Option<(String, u32)>)> {
    let (is_begin, rest) = match line.strip_prefix(VERIFICATION_LIST_BEGIN) {
        Some(rest) => (true, rest),
        None => (false, line.strip_prefix(VERIFICATION_LIST_END)?),
    };
    let mut binding = None;
    let mut task_id = None;
    let mut seq = None;
    for token in rest.split_whitespace() {
        if let Some((key, value)) = token.split_once('=') {
            match key {
                "task" => task_id = Some(value.to_string()),
                "seq" => seq = value.parse().ok(),
                _ => {}
            }
        }
    }
    if let (Some(task_id), Some(seq)) = (task_id, seq) {
        binding = Some((task_id, seq));
    }
    Some((is_begin, binding))
}

/// The expected-test enumeration segments between the platform markers, in
/// log order, each with its declared-invocation binding.
pub fn enumeration_segments(log: &str) -> Vec<EnumerationSegment> {
    let mut segments = Vec::new();
    let mut current: Option<EnumerationSegment> = None;
    for line in log.lines() {
        let trimmed = line.trim();
        if let Some((is_begin, binding)) = marker_attributes(trimmed) {
            if is_begin {
                if let Some(open) = current.take() {
                    // A second BEGIN before any END: the first segment is
                    // unterminated and fails closed.
                    segments.push(EnumerationSegment { unterminated: true, ..open });
                }
                current = Some(EnumerationSegment {
                    task_id: binding.as_ref().map(|(task, _)| task.clone()),
                    seq: binding.as_ref().map(|(_, seq)| *seq),
                    text: String::new(),
                    unterminated: false,
                });
            } else if let Some(mut open) = current.take() {
                // The END marker must repeat the same binding.
                if open.task_id != binding.as_ref().map(|(task, _)| task.clone())
                    || open.seq != binding.as_ref().map(|(_, seq)| *seq)
                {
                    open.unterminated = true;
                }
                segments.push(open);
            }
            continue;
        }
        if let Some(open) = current.as_mut() {
            open.text.push_str(trimmed);
            open.text.push('\n');
        }
    }
    if let Some(open) = current.take() {
        segments.push(EnumerationSegment { unterminated: true, ..open });
    }
    segments
}

/// The workload-scoped expectations: one entry per declared cargo-test
/// invocation, in declaration order, with the enumeration command the script
/// runs for it. Derived from the declared commands alone — never from the
/// log or its outcomes.
pub fn declared_invocation_expectations(commands: &[ValidationCommand]) -> Vec<(String, u32, String, String)> {
    let mut expectations = Vec::new();
    for command in commands {
        for (seq, invocation) in verification_results::enumeration_invocations(&command.command)
            .into_iter()
            .enumerate()
        {
            expectations.push((
                command.id.clone(),
                seq as u32,
                invocation.clone(),
                verification_results::list_invocation(&invocation),
            ));
        }
    }
    expectations
}

/// Ingest one execution's trusted verification manifest from the
/// platform-collected `validate` container log against the declared
/// cargo-test invocations. `None` when the declared workload names no cargo
/// test invocation at all (nothing test-based to ingest).
pub fn ingest(
    execution_id: Uuid,
    candidate_sha: &str,
    toolchain: &str,
    validate_log: &str,
    commands: &[ValidationCommand],
) -> Option<VerificationIngestion> {
    let expectations = declared_invocation_expectations(commands);
    if expectations.is_empty() {
        return None;
    }
    let segments = enumeration_segments(validate_log);

    let mut issues: Vec<String> = Vec::new();
    let mut expected: Vec<String> = Vec::new();
    let mut invocations: Vec<InvocationExpectation> = Vec::new();
    // Fail-closed facts: the expected set could not be derived exactly.
    let mut scope_fail_closed = false;

    for (task_id, seq, command, list_command) in &expectations {
        let matched: Vec<&EnumerationSegment> = segments
            .iter()
            .filter(|segment| segment.task_id.as_deref() == Some(task_id.as_str()) && segment.seq == Some(*seq))
            .collect();
        match matched.as_slice() {
            [segment] if !segment.unterminated => {
                let identities = parse_list_output(&segment.text);
                if identities.is_empty() {
                    // An enumeration that failed (the script tolerates the
                    // command's own failure) or listed nothing must never
                    // become an empty complete expected set.
                    issues.push(format!(
                        "expected enumeration for task {task_id:?} seq {seq} lists zero tests; an enumeration failure is never an empty complete expected set (fail-closed)"
                    ));
                    scope_fail_closed = true;
                }
                expected.extend(identities.iter().cloned());
                invocations.push(InvocationExpectation {
                    task_id: task_id.clone(),
                    seq: *seq,
                    command: command.clone(),
                    list_command: list_command.clone(),
                    expected_identities: identities,
                    // Workload-scoped completeness is computed by
                    // `build_manifest` against the collected results.
                    complete: false,
                });
            }
            [segment] => {
                issues.push(format!(
                    "expected-test enumeration segment for task {task_id:?} seq {seq} is unterminated or has mismatched markers; fail-closed"
                ));
                scope_fail_closed = true;
                let _ = segment;
            }
            [] => {
                issues.push(format!(
                    "missing expected-test enumeration segment for declared task {task_id:?} seq {seq}; the expected set cannot be derived from outcomes (fail-closed)"
                ));
                scope_fail_closed = true;
            }
            _ => {
                issues.push(format!(
                    "duplicate expected-test enumeration segments for task {task_id:?} seq {seq}; the expected set may have been injected (fail-closed)"
                ));
                scope_fail_closed = true;
            }
        }
    }

    // Any segment that does not bind exactly to a declared invocation
    // (legacy attribute-less markers, wrong task/seq, extra segments) means
    // the expected set may have been injected or substituted.
    for segment in &segments {
        let bound = segment
            .task_id
            .as_ref()
            .zip(segment.seq)
            .is_some_and(|(task_id, seq)| {
                expectations
                    .iter()
                    .any(|(declared_task, declared_seq, _, _)| declared_task == task_id && *declared_seq == seq)
            });
        if !bound || segment.unterminated {
            issues.push(
                "unexpected or malformed expected-test enumeration segment in the log; the expected set may have been injected by candidate-controlled stdout, completeness is not trusted".to_string(),
            );
            scope_fail_closed = true;
        }
    }

    let manifest = build_manifest(
        &execution_id.to_string(),
        candidate_sha,
        toolchain,
        "",
        &[],
        &[],
        "",
        1,
        validate_log,
        &expected,
        invocations,
    );
    let manifest_json = serde_json::to_value(&manifest).expect("manifest serialization");
    let manifest_sha256 = manifest_digest(&manifest_json);

    issues.extend(manifest.issues.iter().cloned());

    // Completeness: workload-scoped collection coverage and composition,
    // checked against the platform enumerations — independent of the
    // pass/fail outcomes. The manifest's own issues carry the composition
    // facts (fabricated identities, uncovered expectations, count mismatches,
    // zero execution); `scope_fail_closed` carries the marker/enumeration
    // facts. Both are outcome-independent by construction.
    let completeness = !scope_fail_closed
        && manifest.complete
        && !manifest.expected_identities.is_empty();

    // Provenance: the manifest traces to this execution record and to the
    // trusted producer identity — not to candidate-controlled output alone.
    let provenance = manifest.execution_id == execution_id.to_string()
        && manifest.candidate_sha == candidate_sha
        && manifest.producer == PRODUCER;

    Some(VerificationIngestion {
        manifest,
        manifest_json,
        manifest_sha256,
        completeness,
        // Honest limit: outcome authenticity is not attested in this slice.
        authenticity: false,
        provenance,
        independence_residual: INDEPENDENCE_RESIDUAL.to_string(),
        issues,
    })
}

/// Canonical sha256 of the manifest as stored — the shared schema-level
/// binding (`verification_results::manifest_digest`), never a second copy.
pub fn manifest_digest(manifest_json: &Value) -> String {
    verification_results::manifest_digest(manifest_json)
}

/// Integrity binding: the stored sha256 matches the manifest bytes exactly.
pub fn verify_manifest_binding(manifest_json: &Value, manifest_sha256: &str) -> bool {
    manifest_digest(manifest_json) == manifest_sha256
}

/// Conflicting results of one attempt: same (execution, identity, attempt) key,
/// a different observed outcome. The stored attempt is never overwritten.
pub fn attempt_conflict(existing_status: &str, new_status: &str) -> bool {
    existing_status != new_status
}
