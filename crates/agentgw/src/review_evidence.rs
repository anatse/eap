use common::{Error, RepoId};
use serde_json::Value;
use uuid::Uuid;

pub const SERVER_VERIFIED_CONTEXT: &str = "cag-stage-b-live";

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
