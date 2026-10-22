//! What a task that waits for its model provider's limit shows (model-limit-continuation REQ-ACI-029): the deployment, where
//! the reset time came from, when the chain continues, and how much of its allowed waiting it has spent.

use chrono::{DateTime, Utc};
use common::{Error, Result};
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

/// The limit a chain falls back to for a waiting retry written before `wait_limit_seconds` existed (the profile default).
const DEFAULT_LIMIT_SECONDS: i64 = 172_800;

#[derive(Debug, Clone, PartialEq)]
pub struct ModelLimitWait {
    /// The catalog slug of the deployment the chain waits on, when the catalog still has it.
    pub deployment: Option<String>,
    pub deployment_id: Option<Uuid>,
    /// `provider_header`, `provider_body`, `deployment_budget`, `circuit_breaker` or `unknown` (a failure that named no reset time).
    pub limit_source: String,
    /// When the next attempt starts.
    pub resumes_at: DateTime<Utc>,
    /// The chain's whole wait so far, this one included (a wait cut short by a person counts as it was).
    pub waited_seconds: i64,
    /// What the chain may wait in all.
    pub limit_seconds: i64,
}

type WaitRow = (Uuid, Uuid, DateTime<Utc>, Option<i32>, Option<Uuid>, Option<String>, Option<String>);

/// The waiting of each given task that is waiting; a task that is not waiting has no entry. A task waits while it is
/// `in_progress` and holds a retry, reserved or with a run but no Job yet, whose parent failed because the provider could
/// not answer and whose `not_before` is still ahead.
pub async fn for_tasks(pool: &PgPool, task_ids: &[Uuid]) -> Result<HashMap<Uuid, ModelLimitWait>> {
    if task_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<WaitRow> = sqlx::query_as(
        "SELECT DISTINCT ON (retry.task_id)
                retry.task_id, retry.intent_id, retry.not_before, retry.wait_limit_seconds,
                intent.deployment_catalog_entity_id, entity.slug, failure.data->>'limit_source'
           FROM managed_job_retry retry
           JOIN agent_task task ON task.id = retry.task_id AND task.status = 'in_progress'
           JOIN managed_job_intent intent ON intent.id = retry.intent_id
           JOIN agent_run_failure failure ON failure.run_id = retry.parent_run_id AND failure.class = 'provider_unavailable'
           LEFT JOIN catalog_entity entity ON entity.id = intent.deployment_catalog_entity_id
          WHERE retry.task_id = ANY($1)
            AND retry.state IN ('reserved', 'run_created')
            AND retry.not_before > now()
          ORDER BY retry.task_id, retry.attempt DESC",
    )
    .bind(task_ids)
    .fetch_all(pool)
    .await
    .map_err(|error| Error::Other(format!("failed to read model limit waits: {error}")))?;
    if rows.is_empty() {
        return Ok(HashMap::new());
    }
    let intents: Vec<Uuid> = rows.iter().map(|row| row.1).collect();
    // The same sum the reservation limits against: each reservation's own pause, `not_before - created_at`.
    let waited: HashMap<Uuid, f64> = sqlx::query_as::<_, (Uuid, f64)>(
        "SELECT intent_id, COALESCE(SUM(EXTRACT(EPOCH FROM (not_before - created_at)))::float8, 0)
           FROM managed_job_retry WHERE intent_id = ANY($1) AND not_before IS NOT NULL GROUP BY intent_id",
    )
    .bind(&intents)
    .fetch_all(pool)
    .await
    .map_err(|error| Error::Other(format!("failed to read the waited time of model limit waits: {error}")))?
    .into_iter()
    .collect();
    Ok(rows
        .into_iter()
        .map(|(task_id, intent_id, resumes_at, limit, deployment_id, deployment, source)| {
            let source = source.filter(|source| matches!(source.as_str(), "provider_header" | "provider_body" | "deployment_budget" | "circuit_breaker")).unwrap_or_else(|| "unknown".to_owned());
            (
                task_id,
                ModelLimitWait {
                    deployment,
                    deployment_id,
                    limit_source: source,
                    resumes_at,
                    waited_seconds: waited.get(&intent_id).copied().unwrap_or(0.0).round() as i64,
                    limit_seconds: limit.map_or(DEFAULT_LIMIT_SECONDS, i64::from),
                },
            )
        })
        .collect())
}
