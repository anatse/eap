//! `spec/traceability` — Phase 9f's first structural coverage check.
//!
//! This is deliberately a fact check, not an AI guess about whether a line
//! of code "means" a requirement. The platform currently owns a durable
//! chain of facts: a requirement delta is scoped to a repository, an agent
//! task may adopt that repository change, and an agent action may record a
//! commit or Merge Request. This module reports the coverage of that chain
//! and catches two structural drift cases: a completed change with no
//! artifact, and an artifact commit that is no longer reachable from the
//! commit being checked.
//!
//! The result is a normal check run, so the existing Merge Gate sees it with
//! no new gate protocol. It is advisory by default: findings are published
//! with a successful conclusion, matching the architecture conformance
//! check's safe default. A future policy slice can opt this context into
//! blocking without changing the facts or the check-run contract.

use common::{Oid, RepoId, Result};
use git::GitBackend;
use metadata::{CheckConclusion, CheckRun, CheckRunRepository, CheckStatus};
use serde::Serialize;
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

pub const TRACEABILITY_CHECK_CONTEXT: &str = "spec/traceability";

#[derive(Clone)]
pub struct TraceabilityDeps {
    pub db_pool: PgPool,
    pub git_backend: Arc<dyn GitBackend>,
    pub check_runs: Arc<dyn CheckRunRepository>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TraceabilityFinding {
    pub kind: String,
    pub requirement: Option<String>,
    pub repository_change_id: Uuid,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RequirementCoverage {
    pub requirement: String,
    pub operation: String,
    pub scoped: bool,
    pub task_adopted: bool,
    pub artifact_recorded: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ChangeFacts {
    repository_change_id: Uuid,
    spec_change_id: Uuid,
    slug: String,
    status: String,
    requirements: Vec<(String, String)>,
    task_adopted: bool,
    artifact_recorded: bool,
}

fn status_is_at_least(status: &str, threshold: &str) -> bool {
    const ORDER: [&str; 6] = [
        "PLANNED",
        "READY",
        "IN_PROGRESS",
        "COMPLETED",
        "VERIFIED",
        "MERGED",
    ];
    let Some(status_index) = ORDER.iter().position(|value| *value == status) else {
        return false;
    };
    let Some(threshold_index) = ORDER.iter().position(|value| *value == threshold) else {
        return false;
    };
    status_index >= threshold_index
}

/// Pure coverage projection pinned by unit tests. `task_adopted` and
/// `artifact_recorded` are facts for the repository change, so every delta
/// in that change receives the same change-level coverage state. The output
/// says that explicitly rather than inventing a delta-to-file relationship
/// that the schema does not own yet.
fn coverage_for_change(change: &ChangeFacts) -> Vec<RequirementCoverage> {
    change
        .requirements
        .iter()
        .map(|(requirement, operation)| RequirementCoverage {
            requirement: requirement.clone(),
            operation: operation.clone(),
            scoped: true,
            task_adopted: change.task_adopted,
            artifact_recorded: change.artifact_recorded,
        })
        .collect()
}

/// Runs the structural check for one repository commit and publishes it as
/// `(repo_id, sha, "spec/traceability")`. Artifact commits are validated by
/// git ancestry rather than by trusting a string in provenance.
pub async fn run_and_publish(
    deps: &TraceabilityDeps,
    repo_id: RepoId,
    sha: &Oid,
) -> Result<CheckRun> {
    type ChangeRow = (Uuid, Uuid, String, String);
    let rows: Vec<ChangeRow> = sqlx::query_as(
        "SELECT rc.id, rc.spec_change_id, sc.slug, rc.status \
         FROM repository_change rc \
         JOIN spec_change sc ON sc.id = rc.spec_change_id \
         WHERE rc.repo_id = $1 \
         ORDER BY sc.slug, rc.id",
    )
    .bind(repo_id.as_uuid())
    .fetch_all(&deps.db_pool)
    .await
    .map_err(|e| {
        common::Error::Other(format!(
            "failed to load repository changes for spec traceability: {e}"
        ))
    })?;

    let mut changes = Vec::with_capacity(rows.len());
    for (repository_change_id, spec_change_id, slug, status) in rows {
        let requirements: Vec<(String, String)> = sqlx::query_as(
            "SELECT requirement_key, operation FROM spec_change_delta \
             WHERE spec_change_id = $1 ORDER BY position",
        )
        .bind(spec_change_id)
        .fetch_all(&deps.db_pool)
        .await
        .map_err(|e| {
            common::Error::Other(format!(
                "failed to load requirement deltas for spec change {slug:?}: {e}"
            ))
        })?;

        let task_count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM agent_task WHERE repository_change_id = $1",
        )
        .bind(repository_change_id)
        .fetch_one(&deps.db_pool)
        .await
        .map_err(|e| {
            common::Error::Other(format!(
                "failed to load adopted tasks for repository change {repository_change_id}: {e}"
            ))
        })?;

        let artifact_rows: Vec<(Option<String>, Option<Uuid>)> = sqlx::query_as(
            "SELECT commit_sha, merge_request_id FROM agent_provenance \
             WHERE repository_change_id = $1 \
               AND (commit_sha IS NOT NULL OR merge_request_id IS NOT NULL)",
        )
        .bind(repository_change_id)
        .fetch_all(&deps.db_pool)
        .await
        .map_err(|e| {
            common::Error::Other(format!(
                "failed to load artifacts for repository change {repository_change_id}: {e}"
            ))
        })?;

        changes.push(ChangeFacts {
            repository_change_id,
            spec_change_id,
            slug,
            status,
            requirements,
            task_adopted: task_count > 0,
            artifact_recorded: !artifact_rows.is_empty(),
        });
    }

    let mut findings = Vec::new();
    let mut coverage = Vec::new();
    let mut artifact_commits = BTreeSet::new();
    for change in &changes {
        coverage.extend(coverage_for_change(change));
        if status_is_at_least(&change.status, "COMPLETED") && !change.artifact_recorded {
            findings.push(TraceabilityFinding {
                kind: "completed_change_without_artifact".to_string(),
                requirement: None,
                repository_change_id: change.repository_change_id,
                detail: format!(
                    "repository change {:?} is {} but has no recorded commit or Merge Request",
                    change.slug, change.status
                ),
            });
        }

        let commits: Vec<Option<String>> = sqlx::query_scalar(
            "SELECT commit_sha FROM agent_provenance \
             WHERE repository_change_id = $1 AND commit_sha IS NOT NULL",
        )
        .bind(change.repository_change_id)
        .fetch_all(&deps.db_pool)
        .await
        .map_err(|e| {
            common::Error::Other(format!(
                "failed to load artifact commits for repository change {}: {e}",
                change.repository_change_id
            ))
        })?;
        artifact_commits.extend(
            commits
                .into_iter()
                .flatten()
                .map(|commit| (commit, change.repository_change_id)),
        );
    }

    for (artifact_sha, repository_change_id) in artifact_commits {
        let artifact_oid = match Oid::new(artifact_sha.clone()) {
            Ok(oid) => oid,
            Err(_) => {
                findings.push(TraceabilityFinding {
                    kind: "invalid_artifact_commit".to_string(),
                    requirement: None,
                    repository_change_id,
                    detail: format!("provenance contains an invalid commit SHA {artifact_sha:?}"),
                });
                continue;
            }
        };
        match deps.git_backend.merge_base(repo_id, artifact_oid.clone(), sha.clone(), None).await {
            Ok(base) if base == artifact_oid => {}
            Ok(base) => findings.push(TraceabilityFinding {
                kind: "artifact_commit_not_reachable".to_string(),
                requirement: None,
                repository_change_id,
                detail: format!("artifact commit {artifact_sha} is not an ancestor of checked commit {}; common ancestor is {base}", sha),
            }),
            Err(error) => findings.push(TraceabilityFinding {
                kind: "artifact_commit_unresolvable".to_string(),
                requirement: None,
                repository_change_id,
                detail: format!("artifact commit {artifact_sha} cannot be resolved from checked commit {sha}: {error}"),
            }),
        }
    }

    let details = serde_json::json!({
        "check": "spec-traceability",
        "version": 1,
        "blocking": false,
        "scope": {
            "repository_changes": changes.len(),
            "requirements": coverage.len(),
        },
        "coverage": coverage,
        "findings": findings,
        "limitations": [
            "coverage is change-level because the current model does not yet map individual requirement deltas to source files or tests",
            "semantic implementation verification is intentionally not part of structural Phase 9f",
        ],
    });
    // Advisory by default: the existing Merge Gate sees a normal passing
    // check, while the factual findings remain visible to humans and agents.
    deps.check_runs
        .upsert_check_run(
            repo_id,
            sha,
            TRACEABILITY_CHECK_CONTEXT,
            CheckStatus::Completed,
            Some(CheckConclusion::Success),
            details,
            None,
            &[],
        )
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(status: &str, task_adopted: bool, artifact_recorded: bool) -> ChangeFacts {
        ChangeFacts {
            repository_change_id: Uuid::new_v4(),
            spec_change_id: Uuid::new_v4(),
            slug: "demo-change".to_string(),
            status: status.to_string(),
            requirements: vec![("REQ-DEMO-001".to_string(), "MODIFIED".to_string())],
            task_adopted,
            artifact_recorded,
        }
    }

    #[test]
    fn coverage_is_explicit_about_the_change_level() {
        let result = coverage_for_change(&change("IN_PROGRESS", true, false));
        assert_eq!(result.len(), 1);
        assert!(result[0].scoped);
        assert!(result[0].task_adopted);
        assert!(!result[0].artifact_recorded);
    }

    #[test]
    fn completed_change_threshold_is_ordered() {
        assert!(!status_is_at_least("IN_PROGRESS", "COMPLETED"));
        assert!(status_is_at_least("VERIFIED", "COMPLETED"));
        assert!(status_is_at_least("MERGED", "COMPLETED"));
    }
}
