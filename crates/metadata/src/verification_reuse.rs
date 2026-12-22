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
use verification_results::{Manifest, Status, TestResult};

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
    // EE-1 workload-scoped completeness (REQ-UVE-002, collection correction
    // iteration 2): the declared invocation's OWN workload must be provably
    // complete — its platform enumeration collected exactly once, non-empty,
    // and every expected identity with a collected passed result. Collection
    // gaps of other invocations (for example shell-script tasks that cannot
    // be enumerated) never poison this one; the global `completeness` column
    // of the whole suite log stays on record for audit but does not gate
    // another workload's evidence.
    let declared_invocations: Vec<&verification_results::InvocationExpectation> = parsed
        .invocations
        .iter()
        .filter(|invocation| {
            same_command(
                &invocation.command.split_whitespace().map(str::to_owned).collect::<Vec<_>>(),
                command,
            )
        })
        .collect();
    if declared_invocations.is_empty() {
        return false;
    }
    let mut workload_identities: Vec<&str> = Vec::new();
    for invocation in &declared_invocations {
        if !invocation.complete {
            return false;
        }
        for expected in &invocation.expected_identities {
            if !workload_identities.contains(&expected.as_str()) {
                workload_identities.push(expected.as_str());
            }
        }
    }
    if workload_identities.is_empty() {
        return false;
    }
    // REQ-UVE-009/010, scoped to the declared workload: every expected
    // identity needs its own collected passed result (exact match — a
    // passing substring sibling never covers an ignored or failed exact
    // one), and conflicting outcomes of one identity in one attempt are
    // fail-closed, never two independent successes.
    let identity_passed = |expected: &str| {
        parsed
            .results
            .iter()
            .any(|result| result.identity == expected && result.status == Status::Passed)
    };
    let workload_results: Vec<&TestResult> = parsed
        .results
        .iter()
        .filter(|result| workload_identities.contains(&result.identity.as_str()))
        .collect();
    let no_conflicts = workload_results.iter().all(|result| {
        workload_results
            .iter()
            .filter(|other| other.identity == result.identity && other.attempt == result.attempt)
            .all(|other| other.status == result.status)
    });
    integrity
        && manifest.provenance
        && parsed.candidate_sha == candidate_sha
        && workload_results.iter().all(|result| identity_passed(result.identity.as_str()))
        && no_conflicts
        && workload_identities.iter().all(|expected| identity_passed(expected))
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

#[cfg(test)]
mod reuse_tests {
    use super::*;
    use verification_results::{manifest_digest, SCHEMA_VERSION};

    fn supporting_execution(manifest: Value) -> TrustedExecution {
        TrustedExecution {
            id: Uuid::new_v4(),
            repository_change_id: None,
            context: "agent/validate".into(),
            commands: vec![vec![
                "cargo".into(), "test".into(), "--locked".into(), "-p".into(), "acc".into(), "--lib".into(),
                "acc::tests::the_one".into(),
            ]],
            manifest: Some(TrustedExecutionManifest {
                manifest_sha256: manifest_digest(&manifest),
                manifest_json: manifest,
                completeness: true,
                authenticity: false,
                provenance: true,
            }),
        }
    }

    fn manifest_with(results: Value) -> Value {
        serde_json::json!({
            "schema_version": SCHEMA_VERSION,
            "execution_id": "00000000-0000-0000-0000-000000000001",
            "candidate_sha": "a".repeat(40),
            "toolchain": "test",
            "target": "test",
            "features": [],
            "test_filters": ["acc::tests::the_one"],
            "package": "acc",
            "producer": "validation_runner",
            "attempt": 1,
            "results": results,
            "expected_identities": ["acc::tests::the_one"],
            "invocations": [
                {
                    "task_id": "acc-one", "seq": 0,
                    "command": DECLARED,
                    "list_command": format!("{DECLARED} -- --list"),
                    "expected_identities": ["acc::tests::the_one"],
                    "complete": true,
                }
            ],
            "counts": {"passed": 1, "failed": 0, "ignored": 0, "executed": 1},
            "complete": true,
            "zero_executed": false,
            "evidence_ok": true,
            "issues": []
        })
    }

    fn result(identity: &str, status: &str) -> Value {
        serde_json::json!({"identity": identity, "status": status, "attempt": 1, "package": "acc", "target": "lib", "duration_ms": 1})
    }

    const DECLARED: &str = "cargo test --locked -p acc --lib acc::tests::the_one";
    const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    /// REQ-UVE-009: an exact collected identity covers only itself — a passing
    /// substring sibling never covers a filter whose own result is ignored.
    #[test]
    fn exact_ignored_identity_is_never_covered_by_a_substring_sibling() {
        let manifest = manifest_with(serde_json::json!([
            result("acc::tests::the_one", "ignored"),
            result("acc::tests::the_one_extra", "passed"),
        ]));
        let execution = supporting_execution(manifest);
        assert!(
            !reused_evidence_supported(&execution, DECLARED, SHA),
            "an ignored exact result must not back reuse"
        );
    }

    /// EE-1 collection correction, iteration 2 (REQ-UVE-002, workload-scoped
    /// completeness): a manifest whose GLOBAL collection is incomplete — one
    /// shell-script task cannot be enumerated at all — must still back reuse
    /// of a declared invocation whose own workload collection is provably
    /// complete. RED on the previous whole-manifest predicate.
    #[test]
    fn a_complete_declared_invocation_is_not_poisoned_by_an_unenumerable_task() {
        let manifest = serde_json::json!({
            "schema_version": 3,
            "execution_id": "00000000-0000-0000-0000-000000000002",
            "candidate_sha": SHA,
            "toolchain": "test", "target": "test", "features": [], "test_filters": ["acc::tests::the_one"],
            "package": "acc", "producer": "validation_runner", "attempt": 1,
            "results": [
                {"identity": "acc::tests::the_one", "status": "passed", "attempt": 1, "package": "acc", "target": "lib"}
            ],
            "expected_identities": ["acc::tests::the_one"],
            "invocations": [
                {
                    "task_id": "acc-one", "seq": 0,
                    "command": DECLARED,
                    "list_command": "cargo test --locked -p acc --lib acc::tests::the_one -- --list",
                    "expected_identities": ["acc::tests::the_one"],
                    "complete": true
                }
            ],
            "counts": {"passed": 1, "failed": 0, "ignored": 0, "executed": 1},
            "complete": false,
            "zero_executed": false,
            "evidence_ok": false,
            "issues": [
                "missing expected-test enumeration segment for declared task \"scripts\" seq 0",
                "unverified identity: `agentgw::some_script_task_test` has an observed outcome but is not in the expected enumeration"
            ]
        });
        let execution = supporting_execution(manifest);
        assert!(
            reused_evidence_supported(&execution, DECLARED, SHA),
            "a provably complete declared invocation must not be poisoned by an unenumerable sibling task"
        );
    }

    /// And fail-closed stays: when the declared invocation's own collection
    /// is not provably complete, reuse is refused.
    #[test]
    fn an_incomplete_declared_invocation_still_never_backs_reuse() {
        let manifest = serde_json::json!({
            "schema_version": 3,
            "execution_id": "00000000-0000-0000-0000-000000000003",
            "candidate_sha": SHA,
            "toolchain": "test", "target": "test", "features": [], "test_filters": ["acc::tests::the_one"],
            "package": "acc", "producer": "validation_runner", "attempt": 1,
            "results": [
                {"identity": "acc::tests::the_one", "status": "passed", "attempt": 1, "package": "acc", "target": "lib"}
            ],
            "expected_identities": ["acc::tests::the_one"],
            "invocations": [
                {
                    "task_id": "acc-one", "seq": 0,
                    "command": DECLARED,
                    "list_command": "cargo test --locked -p acc --lib acc::tests::the_one -- --list",
                    "expected_identities": [],
                    "complete": false
                }
            ],
            "counts": {"passed": 1, "failed": 0, "ignored": 0, "executed": 1},
            "complete": true,
            "zero_executed": false,
            "evidence_ok": true,
            "issues": []
        });
        let execution = supporting_execution(manifest);
        assert!(
            !reused_evidence_supported(&execution, DECLARED, SHA),
            "an invocation whose own enumeration was empty must never back reuse"
        );
    }

    /// The exact passed result covers the filter; a genuine substring group
    /// (no exact identity collected) is covered when every member passed.
    #[test]
    fn exact_passed_identity_covers_and_so_does_an_all_passed_group() {
        let passed = supporting_execution(manifest_with(serde_json::json!([
            result("acc::tests::the_one", "passed"),
            result("acc::tests::the_one_extra", "passed"),
        ])));
        assert!(reused_evidence_supported(&passed, DECLARED, SHA));
        let group_manifest = manifest_with(serde_json::json!([
            result("acc::tests::group::a", "passed"),
            result("acc::tests::group::b", "passed"),
        ]));
        let group_manifest = serde_json::json!({
            "schema_version": SCHEMA_VERSION,
            "execution_id": group_manifest["execution_id"],
            "candidate_sha": group_manifest["candidate_sha"],
            "toolchain": "test", "target": "test", "features": [],
            "test_filters": ["acc::tests::group::a", "acc::tests::group::b"],
            "package": "acc", "producer": "validation_runner", "attempt": 1,
            "results": group_manifest["results"],
            "expected_identities": ["acc::tests::group::a", "acc::tests::group::b"],
            "invocations": [{
                "task_id": "acc-group", "seq": 0,
                "command": "cargo test --locked -p acc --lib acc::tests::group",
                "list_command": "cargo test --locked -p acc --lib acc::tests::group -- --list",
                "expected_identities": ["acc::tests::group::a", "acc::tests::group::b"],
                "complete": true,
            }],
            "counts": {"passed": 2, "failed": 0, "ignored": 0, "executed": 2},
            "complete": true, "zero_executed": false, "evidence_ok": true, "issues": [],
        });
        let group = supporting_execution(group_manifest);
        // The record declares the group command itself; its collected
        // identities are the enumerated full names of the group.
        let group = TrustedExecution {
            commands: vec![vec![
                "cargo".into(), "test".into(), "--locked".into(), "-p".into(), "acc".into(), "--lib".into(),
                "acc::tests::group".into(),
            ]],
            ..group
        };
        assert!(reused_evidence_supported(
            &group,
            "cargo test --locked -p acc --lib acc::tests::group",
            SHA
        ));
    }
}
