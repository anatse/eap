use common::{Error, RepoId};
use serde_json::Value;
use uuid::Uuid;

pub use metadata::verification_reuse::SERVER_VERIFIED_CONTEXT;

#[derive(Debug, serde::Serialize)]
pub struct ScenarioFailure {
    pub execution_id: Uuid,
    pub requirement_id: String,
    pub scenario_key: String,
    pub verification_context: String,
    pub task_id: String,
}

pub async fn scenario_failures<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    repo_id: RepoId,
    head_sha: &str,
) -> Result<Vec<ScenarioFailure>, Error> {
    let executions: Vec<(Uuid, String, Value, String)> = sqlx::query_as(
        "SELECT id, status, manifest, COALESCE(diagnostics, '')
         FROM validation_execution
         WHERE repo_id = $1 AND implementation_sha = $2
           AND status IN ('succeeded', 'failed')
           AND manifest->'acceptance' IS NOT NULL
         ORDER BY finished_at DESC, id DESC",
    )
    .bind(repo_id.as_uuid())
    .bind(head_sha)
    .fetch_all(executor)
    .await
    .map_err(|error| Error::Other(format!("failed to read review scenario evidence: {error}")))?;

    let mut seen = std::collections::HashSet::new();
    let mut failures = Vec::new();
    for (execution_id, status, manifest, diagnostics) in executions {
        let evidence = &manifest["acceptance"];
        let (Some(requirement_id), Some(scenario_key), Some(verification_context), Some(task_id)) = (
            evidence["requirement_id"].as_str(),
            evidence["scenario_key"].as_str(),
            evidence["verification_context"].as_str(),
            evidence["task_id"].as_str(),
        ) else {
            continue;
        };
        let context = format!("acceptance/{scenario_key}/{verification_context}");
        if manifest["check_context"].as_str() != Some(context.as_str())
            || verification_context == SERVER_VERIFIED_CONTEXT
        {
            continue;
        }
        let failed = status == "failed" && crate::validation_task_failed(&diagnostics, task_id);
        if (failed || status == "succeeded") && seen.insert(context) && failed {
            failures.push(ScenarioFailure {
                execution_id,
                requirement_id: requirement_id.to_owned(),
                scenario_key: scenario_key.to_owned(),
                verification_context: verification_context.to_owned(),
                task_id: task_id.to_owned(),
            });
        }
    }
    Ok(failures)
}

/// A failed task from the repository's own test registry is proof for a finding only when the
/// exact command declared at the reviewed commit ran and its declared path covers the finding.
pub async fn declared_check_failures<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    repo_id: RepoId,
    head_sha: &str,
    task_graph: &[u8],
    finding_path: &str,
) -> Result<Vec<Uuid>, Error> {
    let graph = spec::parse_repository_task_graph(task_graph)
        .map_err(|error| Error::Other(format!("failed to parse the repository task registry: {error}")))?;
    let executions: Vec<(Uuid, String, Value, String)> = sqlx::query_as(
        "SELECT id, status, manifest, COALESCE(diagnostics, '')
         FROM validation_execution
         WHERE repo_id = $1 AND implementation_sha = $2 AND status IN ('succeeded', 'failed')
         ORDER BY finished_at DESC, id DESC",
    )
    .bind(repo_id.as_uuid())
    .bind(head_sha)
    .fetch_all(executor)
    .await
    .map_err(|error| Error::Other(format!("failed to read declared-check evidence: {error}")))?;

    let mut seen = std::collections::HashSet::new();
    let mut failures = Vec::new();
    for (execution_id, status, manifest, diagnostics) in executions {
        for command in manifest["commands"].as_array().into_iter().flatten() {
            let Some(task_id) = command["id"].as_str() else { continue };
            let Some(task) = graph.tasks.iter().find(|task| task.id == task_id) else { continue };
            if task.task_type != "test"
                || !task.paths.iter().any(|glob| git::glob::glob_covers_path(glob, finding_path))
                || command["task_type"] != "test"
                || command["command"] != serde_json::json!(task.command)
                || !seen.insert(task_id.to_owned())
            {
                continue;
            }
            if status == "failed" && crate::validation_task_failed(&diagnostics, task_id) {
                failures.push(execution_id);
            }
        }
    }
    Ok(failures)
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_declared_shell_check_failure_is_evidence_without_a_libtest_summary() {
        let logs = "TASK_RESULT id=status-messages type=test status=started ts=1\nTASK_RESULT id=status-messages type=test status=failure exit_code=1 ts=2\n";
        assert!(crate::validation_task_failed(logs, "status-messages"));
        assert!(!crate::validation_task_failed(logs, "other"));
        assert!(!crate::validation_task_failed(
            "TASK_RESULT id=status-messages type=test status=started ts=1\nTASK_RESULT id=status-messages type=test status=failure exit_code=0 ts=2\n",
            "status-messages",
        ));
    }
}
