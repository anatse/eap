//! Trusted ingestion of verification manifests into the validation runner
//! (EE-1 task 1.2, REQ-UVE-001/002). Platform-controlled step: the manifest is
//! built from the platform-collected Job log and a platform-authored
//! enumeration command, hashed, and bound to the durable execution record.
//! Individual results survive log truncation as first-class rows.
//!
//! Honest trust boundary (design.md Р3 threat model): the candidate shares an
//! in-process libtest harness with the events this collector reads, and the
//! enumeration command runs inside the candidate's container. Completeness
//! cross-checking proves coverage and composition; it does NOT attest outcome
//! authenticity. `authenticity` is therefore `false` in this slice and no
//! guarantee beyond the actual harness is claimed.

use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;
use verification_results::{build_manifest, parse_list_output, Manifest, PRODUCER};

/// Platform-authored markers wrapping the expected-test enumeration segment of
/// the validation script (`validation_commands_script`).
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
    /// All expected identities were executed and collected, the collector's
    /// expected set matches the platform enumeration, and no fabricated or
    /// tampered composition was detected. A failed outcome does not affect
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

/// The expected-test enumeration segments between the platform markers, in log
/// order. More than one segment means the expected set may have been injected
/// or substituted by candidate-controlled stdout; the caller must not trust
/// completeness then.
pub fn enumeration_segments(log: &str) -> Vec<String> {
    let mut segments = Vec::new();
    let mut current: Option<Vec<&str>> = None;
    for line in log.lines() {
        match line.trim() {
            VERIFICATION_LIST_BEGIN => current = Some(Vec::new()),
            VERIFICATION_LIST_END => {
                if let Some(segment) = current.take() {
                    segments.push(segment.join("\n"));
                }
            }
            other => {
                if let Some(segment) = current.as_mut() {
                    segment.push(other);
                }
            }
        }
    }
    segments
}

/// The expected-test enumeration the platform script produced; `None` when
/// there is no complete marker segment to ingest against.
pub fn extract_enumeration(log: &str) -> Option<String> {
    enumeration_segments(log).pop()
}

/// Ingest one execution's trusted verification manifest from the
/// platform-collected `validate` container log. `None` when there is no
/// enumeration to ingest against (the platform step never ran or never
/// terminated).
pub fn ingest(
    execution_id: Uuid,
    candidate_sha: &str,
    toolchain: &str,
    validate_log: &str,
) -> Option<VerificationIngestion> {
    let segments = enumeration_segments(validate_log);
    let enumeration = segments.last()?.clone();
    let marker_anomaly = segments.len() > 1;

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
        &enumeration,
    );
    let manifest_json = serde_json::to_value(&manifest).expect("manifest serialization");
    let manifest_sha256 = manifest_digest(&manifest_json);

    let mut issues = manifest.issues.clone();
    if marker_anomaly {
        issues.push(
            "multiple expected-test enumeration segments in the log; the expected set may have been injected by candidate-controlled stdout, completeness is not trusted"
                .to_string(),
        );
    }

    // Completeness: collection coverage and composition, checked against the
    // platform enumeration — independent of the pass/fail outcomes.
    let expected = parse_list_output(&enumeration);
    let composition_issues = |needle: &str| issues.iter().any(|i| i.contains(needle));
    let completeness = !marker_anomaly
        && !expected.is_empty()
        && manifest.results.len() == expected.len()
        && !composition_issues("unverified identity")
        && !composition_issues("missing expected test identity")
        && !composition_issues("count mismatch");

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

/// Canonical sha256 of the manifest as stored.
pub fn manifest_digest(manifest_json: &Value) -> String {
    let bytes = serde_json::to_vec(manifest_json).expect("manifest serialization");
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    hex(&hasher.finalize())
}

fn hex(digest: &[u8]) -> String {
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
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
