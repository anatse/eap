//! What an `open` task waits for before an agent starts it (scheduled-task-start REQ-STS-005): its start time, or a place in the
//! queue of its profile with the reason. A task that waits for nothing has no entry, so a caller never sees "waiting" where
//! nothing waits.

use chrono::{DateTime, Utc};
use common::{Error, Result};
use sqlx::PgPool;
use std::collections::HashMap;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchWait {
    /// `scheduled` (the start time is ahead) or `queued` (the time has come, something else holds the task back).
    pub kind: &'static str,
    /// `start_time`, `profile_slot` (no free slot in the profile's queue), `deployment_paused` (the model's limit),
    /// `execution_paused`, `token_budget`.
    pub reason: &'static str,
    /// When the wait ends, when it is known.
    pub until: Option<DateTime<Utc>>,
}

type WaitRow = (Uuid, String, String, Option<DateTime<Utc>>);

/// The wait of each given task that is `open` and waits; the others have no entry.
pub async fn for_tasks(pool: &PgPool, task_ids: &[Uuid]) -> Result<HashMap<Uuid, DispatchWait>> {
    if task_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<WaitRow> = sqlx::query_as(
        "SELECT task.id,
                CASE WHEN task.start_not_before > now() THEN 'scheduled' ELSE 'queued' END,
                CASE WHEN task.start_not_before > now() THEN 'start_time'
                     WHEN intent.state = 'waiting_budget' THEN 'token_budget'
                     WHEN pause.paused_until IS NOT NULL THEN 'deployment_paused'
                     WHEN execution.status IS NOT NULL AND execution.status <> 'active' THEN 'execution_paused'
                     ELSE 'profile_slot' END,
                CASE WHEN task.start_not_before > now() THEN task.start_not_before
                     WHEN intent.state = 'waiting_budget' THEN intent.budget_retry_at
                     WHEN pause.paused_until IS NOT NULL THEN pause.paused_until END
           FROM agent_task task
           LEFT JOIN LATERAL (SELECT i.* FROM managed_job_intent i WHERE i.task_id = task.id ORDER BY i.updated_at DESC LIMIT 1) intent ON true
           LEFT JOIN model_deployment_pause pause
                  ON pause.deployment_catalog_entity_id = intent.deployment_catalog_entity_id
                 AND pause.paused_until > now() AND pause.lifted_at IS NULL
           LEFT JOIN product_process_execution execution ON execution.id = task.product_process_execution_id
          WHERE task.id = ANY($1) AND task.status = 'open'
            AND (task.start_not_before > now()
                 OR (intent.state IN ('pending', 'waiting_budget') AND (intent.lease_expires_at IS NULL OR intent.lease_expires_at <= now())))",
    )
    .bind(task_ids)
    .fetch_all(pool)
    .await
    .map_err(|error| Error::Other(format!("failed to read dispatch waits: {error}")))?;
    Ok(rows
        .into_iter()
        .map(|(task_id, kind, reason, until)| {
            let kind = if kind == "scheduled" { "scheduled" } else { "queued" };
            let reason = match reason.as_str() {
                "start_time" => "start_time",
                "token_budget" => "token_budget",
                "deployment_paused" => "deployment_paused",
                "execution_paused" => "execution_paused",
                _ => "profile_slot",
            };
            (task_id, DispatchWait { kind, reason, until })
        })
        .collect())
}
