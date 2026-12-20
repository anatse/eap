//! Trusted verification results of one candidate SHA and the one predicate
//! that decides whether such a result may back test-based evidence (EE-1
//! correction task 1.1, REQ-UVE-004/006/009).
//!
//! The Merge Gate (`spec_traceability`) and the acceptance-reuse path
//! (`VerificationPlanner::covered_by_trusted_results`) both call these
//! functions: there is one reuse predicate, never a second mirror of it.

#![forbid(unsafe_code)]

use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;
use verification_results::{Manifest, Status};

/// The one acceptance context only the platform may produce (CAG Stage B,
/// design D4). A repository task declaring the same context runs
/// candidate-controlled code, so its execution must never satisfy this
/// obligation.
pub const SERVER_VERIFIED_CONTEXT: &str = "cag-stage-b-live";

/// The manifest task 1.2's trusted ingestion stored for one execution (EE-1
/// migration 0272), as the gate reads it: first-class structured results
/// that survive log truncation, integrity-bound to the execution record.
#[derive(Clone, Debug)]
pub struct TrustedExecutionManifest {
    pub manifest_json: Value,
    pub manifest_sha256: String,
    pub completeness: bool,
    /// Recorded honestly; the trust policy (owner 2026-12-16 §2) accepts
    /// in-process harness results under the declared verification policy
    /// without demanding independent attestation.
    #[allow(dead_code)]
    pub authenticity: bool,
    pub provenance: bool,
}

/// One succeeded validation execution the gate trusts, with whatever
/// structured verification results were ingested for it and the argv of each
/// command its execution record declares.
#[derive(Clone, Debug)]
pub struct TrustedExecution {
    pub id: Uuid,
    /// The repository change of the Agent Run behind the execution; the gate
    /// binds evidence to one change by it (`None` for a run-less execution).
    pub repository_change_id: Option<Uuid>,
    pub context: String,
    /// Argv of every command the execution record declares.
    pub commands: Vec<Vec<String>>,
    pub manifest: Option<TrustedExecutionManifest>,
}

type TrustedRow = (Uuid, Option<Uuid>, String, Option<String>, Option<Value>, Option<TrustedExecutionManifest>);

/// Filters the succeeded executions of one SHA down to the ones whose producer is allowed to
/// speak for the context they claim: a repository validation may attest a repository
/// verification, while `SERVER_VERIFIED_CONTEXT` is reserved for the registered server
/// verifier's own execution.
fn trusted_executions_for(rows: Vec<TrustedRow>) -> Vec<TrustedExecution> {
    rows.into_iter()
        .filter(|(_, _, context, producer, _, _)| {
            let reserved = context.ends_with(&format!("/{SERVER_VERIFIED_CONTEXT}"));
            !reserved || producer.as_deref() == Some("platform_server_verifier")
        })
        .map(|(id, repository_change_id, context, _, commands, manifest)| TrustedExecution {
            id,
            repository_change_id,
            context,
            commands: commands
                .and_then(|commands| serde_json::from_value::<Vec<Value>>(commands).ok())
                .unwrap_or_default()
                .iter()
                .filter_map(|command| serde_json::from_value::<Vec<String>>(command["command"].clone()).ok())
                .collect(),
            manifest,
        })
        .collect()
}

/// Every succeeded validation execution of one repository on one exact SHA
/// that is allowed to speak for the context it claims, with its ingested
/// manifest. The server-internal record a forged check run cannot fake.
pub async fn trusted_executions_for_sha(pool: &PgPool, repo_id: Uuid, candidate_sha: &str) -> Result<Vec<TrustedExecution>, sqlx::Error> {
    let rows = sqlx::query_as::<_, (
        Uuid,
        Option<Uuid>,
        String,
        Option<String>,
        Option<Value>,
        Option<Value>,
        Option<String>,
        Option<bool>,
        Option<bool>,
        Option<bool>,
    )>(
        "SELECT ve.id, ar.repository_change_id, ve.manifest->>'check_context', ve.manifest->'producer'->>'kind', ve.manifest->'commands', \
         vm.manifest, vm.manifest_sha256, vm.completeness, vm.authenticity, vm.provenance \
         FROM validation_execution ve \
         LEFT JOIN agent_run ar ON ar.id = ve.agent_run_id \
         LEFT JOIN verification_manifest vm ON vm.execution_id = ve.id \
         WHERE ve.repo_id = $1 AND ve.implementation_sha = $2 AND ve.status = 'succeeded'",
    )
    .bind(repo_id)
    .bind(candidate_sha)
    .fetch_all(pool)
    .await?;
    Ok(trusted_executions_for(
        rows.into_iter()
            .map(|(id, repository_change_id, context, producer, commands, manifest, manifest_sha256, completeness, authenticity, provenance)| {
                (
                    id,
                    repository_change_id,
                    context,
                    producer,
                    commands,
                    manifest
                        .zip(manifest_sha256)
                        .zip(completeness)
                        .zip(authenticity)
                        .zip(provenance)
                        .map(|((((manifest_json, manifest_sha256), completeness), authenticity), provenance)| {
                            TrustedExecutionManifest { manifest_json, manifest_sha256, completeness, authenticity, provenance }
                        }),
                )
            })
            .collect(),
    ))
}

/// REQ-UVE-009/010 (EE-1 task 1.3, the c06907bb correction): a test-based
/// scenario's trusted execution must carry collected structured results that
/// actually executed the expected tests — a green execution with zero tests,
/// an incomplete manifest, conflicting outcomes of one identity or an invalid
/// provenance never backs successful evidence. `authenticity` is honestly
/// `false` for the in-process harness and accepted under the declared
/// verification policy (owner trust policy 2026-12-16 §2); specialized
/// non-test contracts keep their own rules and are not touched here.
pub fn execution_supports_test_based_evidence(
    trusted: &TrustedExecution,
    declared_command: Option<&str>,
    candidate_sha: &str,
) -> bool {
    let Some(command) = declared_command else {
        return true;
    };
    if !verification_results::is_cargo_test_command(command) {
        return true;
    }
    let Some(manifest) = &trusted.manifest else {
        return false;
    };
    let integrity = verification_results::verify_manifest_binding(
        &manifest.manifest_json,
        &manifest.manifest_sha256,
    );
    let Ok(parsed) = serde_json::from_value::<Manifest>(manifest.manifest_json.clone()) else {
        return false;
    };
    let filters = verification_results::declared_test_filters(command);
    let identity_passed = |filter: &str| {
        parsed.results.iter().any(|result| {
            result.identity.contains(filter) && result.status == Status::Passed
        })
    };
    // REQ-UVE-010: conflicting outcomes of one identity in one attempt are
    // fail-closed, never two independent successes.
    let no_conflicts = parsed.results.iter().all(|result| {
        parsed
            .results
            .iter()
            .filter(|other| other.identity == result.identity && other.attempt == result.attempt)
            .all(|other| other.status == result.status)
    });
    integrity
        && manifest.completeness
        && manifest.provenance
        && parsed.candidate_sha == candidate_sha
        && parsed.counts.executed > 0
        && parsed.counts.failed == 0
        && no_conflicts
        && filters.iter().all(|filter| identity_passed(filter))
}

fn same_command(argv: &[String], declared: &str) -> bool {
    let declared: Vec<&str> = declared.split_whitespace().collect();
    argv.iter().map(String::as_str).eq(declared.iter().copied())
}

/// One declared cargo-test invocation of the execution record matches the
/// declared command — either the record's argv is that very command or it is a
/// shell compound task whose platform-enumerated invocations include it.
fn execution_declares_command(trusted: &TrustedExecution, declared: &str) -> bool {
    trusted.commands.iter().any(|argv| {
        same_command(argv, declared)
            || verification_results::enumeration_invocations(argv)
                .iter()
                .any(|invocation| same_command(&invocation.split_whitespace().map(str::to_owned).collect::<Vec<_>>(), declared))
    })
}

/// REQ-UVE-006: may this succeeded execution's result stand in for a fresh
/// execution of `declared_command` on `candidate_sha`? Stricter than
/// [`execution_supports_test_based_evidence`], because reuse skips the run
/// altogether: only a declared `cargo test` qualifies, the execution record
/// itself must declare the very same command (execution compatibility —
/// another invocation's flags, package or filters never stand in), and its
/// ingested results must pass the test-based predicate.
pub fn reused_evidence_supported(
    trusted: &TrustedExecution,
    declared_command: &str,
    candidate_sha: &str,
) -> bool {
    verification_results::is_cargo_test_command(declared_command)
        && execution_declares_command(trusted, declared_command)
        && execution_supports_test_based_evidence(trusted, Some(declared_command), candidate_sha)
}

/// Whether an acceptance Check Run's claimed executions exist as succeeded,
/// server-internal records for this exact SHA (REQ-CAG-005, design D6). A
/// run that ran its own Job names one execution of its own context; a run
/// marked `reused` names the source executions of the general suite instead,
/// and each of them must support reuse for the declared command.
pub fn check_run_cites_trusted_execution(
    details: &Value,
    context: &str,
    declared_command: Option<&str>,
    candidate_sha: &str,
    trusted: &[TrustedExecution],
) -> bool {
    if details.get("reused").and_then(Value::as_bool) == Some(true) {
        let Some(command) = declared_command else {
            return false;
        };
        let cited: Vec<Uuid> = details
            .get("source_execution_ids")
            .and_then(Value::as_array)
            .map(|ids| ids.iter().filter_map(|id| id.as_str().and_then(|id| Uuid::parse_str(id).ok())).collect())
            .unwrap_or_default();
        return !cited.is_empty()
            && cited.iter().all(|id| trusted.iter().any(|t| t.id == *id && reused_evidence_supported(t, command, candidate_sha)));
    }
    details
        .get("execution_id")
        .and_then(Value::as_str)
        .and_then(|value| Uuid::parse_str(value).ok())
        .is_some_and(|id| trusted.iter().any(|t| t.id == id && t.context == context))
}
