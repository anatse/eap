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
    /// `execution_paused`, `token_budget`, or `no_profile_for_stack: <tag>` (REQ-ARI-004: the organization has no image of the task's stack).
    pub reason: String,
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
                     WHEN stack.reason LIKE 'no_profile_for_stack:%' THEN stack.reason
                     WHEN intent.state = 'waiting_budget' THEN 'token_budget'
                     WHEN pause.paused_until IS NOT NULL THEN 'deployment_paused'
                     WHEN execution.status IS NOT NULL AND execution.status <> 'active' THEN 'execution_paused'
                     ELSE 'profile_slot' END,
                CASE WHEN task.start_not_before > now() THEN task.start_not_before
                     WHEN intent.state = 'waiting_budget' THEN intent.budget_retry_at
                     WHEN pause.paused_until IS NOT NULL THEN pause.paused_until END
           FROM agent_task task
           LEFT JOIN LATERAL (SELECT i.* FROM managed_job_intent i WHERE i.task_id = task.id ORDER BY i.updated_at DESC LIMIT 1) intent ON true
           LEFT JOIN LATERAL (SELECT ev.explanation->>'reason' AS reason FROM managed_dispatch_evaluation ev
                               WHERE ev.task_id = task.id AND ev.state = 'waiting' ORDER BY ev.updated_at DESC LIMIT 1) stack ON true
           LEFT JOIN model_deployment_pause pause
                  ON pause.deployment_catalog_entity_id = intent.deployment_catalog_entity_id
                 AND pause.paused_until > now() AND pause.lifted_at IS NULL
           LEFT JOIN product_process_execution execution ON execution.id = task.product_process_execution_id
          WHERE task.id = ANY($1) AND task.status = 'open'
            AND (task.start_not_before > now()
                 OR stack.reason LIKE 'no_profile_for_stack:%'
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
                "start_time" => "start_time".to_owned(),
                "token_budget" => "token_budget".to_owned(),
                "deployment_paused" => "deployment_paused".to_owned(),
                "execution_paused" => "execution_paused".to_owned(),
                named if named.starts_with("no_profile_for_stack:") => named.to_owned(),
                _ => "profile_slot".to_owned(),
            };
            (task_id, DispatchWait { kind, reason, until })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// agent-images-and-run-journal 1.6 (REQ-ARI-004): an open task the controller last evaluated as waiting for want of an image of its
    /// stack shows that, with the tag; once the controller selects a profile for it, or the task is no longer open, it shows nothing.
    #[tokio::test]
    async fn a_task_waiting_for_an_image_of_its_stack_says_which_stack() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo = Uuid::new_v4();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)").bind(repo).bind(format!("stack-wait-{repo}")).bind("/tmp/unused").execute(&pool).await.unwrap();
        let task = |title: &'static str| {
            let pool = pool.clone();
            async move {
                let id: Uuid = sqlx::query_scalar("INSERT INTO agent_task (repo_id, title, author_subject, skill_tags) VALUES ($1, $2, 'alice', '{kotlin}') RETURNING id").bind(repo).bind(title).fetch_one(&pool).await.unwrap();
                id
            }
        };
        let evaluate = |task: Uuid, state: &'static str, reason: Option<&'static str>| {
            let pool = pool.clone();
            async move {
                sqlx::query("INSERT INTO managed_dispatch_evaluation (repo_id, task_id, dedup_key, state, explanation) VALUES ($1, $2, 'managed:repo:task', $3, $4)
                             ON CONFLICT (repo_id, task_id, dedup_key) DO UPDATE SET state = EXCLUDED.state, explanation = EXCLUDED.explanation, updated_at = now()")
                    .bind(repo).bind(task).bind(state).bind(serde_json::json!({"reason": reason, "excluded_candidates": []})).execute(&pool).await.unwrap();
            }
        };
        let kotlin = task("kotlin task").await;
        let busy = task("waits for a slot, not for a stack").await;
        let selected = task("selected").await;
        evaluate(kotlin, "waiting", Some("no_profile_for_stack: kotlin")).await;
        evaluate(busy, "waiting", None).await;
        evaluate(selected, "waiting", Some("no_profile_for_stack: kotlin")).await;

        let waits = for_tasks(&pool, &[kotlin, busy, selected]).await.unwrap();
        let wait = waits.get(&kotlin).expect("the task waits");
        assert_eq!((wait.kind, wait.reason.as_str(), wait.until), ("queued", "no_profile_for_stack: kotlin", None));
        assert!(!waits.contains_key(&busy), "a waiting evaluation without a stack reason is not a wait of this kind: the task shows nothing here");
        assert!(waits.contains_key(&selected));

        // The controller later selects a profile for it: the line is gone. A task that is no longer open does not wait.
        evaluate(selected, "selected", None).await;
        sqlx::query("UPDATE agent_task SET status = 'in_progress', claimed_by = 'agent' WHERE id = $1").bind(kotlin).execute(&pool).await.unwrap();
        let waits = for_tasks(&pool, &[kotlin, busy, selected]).await.unwrap();
        assert!(waits.is_empty(), "{waits:?}");
    }
}
