//! The history of a task (`agent-task-history`, REQ-ATH-001): what the platform and its agents did with it, in order.
//!
//! Events are written by database triggers (`0194-agent-task-event.sql`) at the places the platform changes a task, a run, a dispatch
//! evaluation or a retry, so no path has to remember to write one. This module reads them.

use chrono::{DateTime, Utc};
use common::{Error, Result};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, sqlx::FromRow)]
pub struct TaskEvent {
    pub seq: i32,
    pub kind: String,
    pub run_id: Option<Uuid>,
    pub actor: Option<String>,
    pub data: Value,
    pub recorded_at: DateTime<Utc>,
}

/// The events of a task after `after_seq`, oldest first, at most `limit` (1..=500).
pub async fn list(pool: &PgPool, task_id: Uuid, after_seq: i32, limit: i64) -> Result<Vec<TaskEvent>> {
    sqlx::query_as("SELECT seq, kind, run_id, actor, data, recorded_at FROM agent_task_event WHERE task_id = $1 AND seq > $2 ORDER BY seq LIMIT $3")
        .bind(task_id)
        .bind(after_seq.max(0))
        .bind(limit.clamp(1, 500))
        .fetch_all(pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))
}

/// An event with what its run says about the detailed journal -- the mark the task page needs to say "no journal was written" or to offer
/// the rounds. Never the journal itself: bodies are read through the run, with the rights to read the run.
#[derive(Clone, Debug, PartialEq, sqlx::FromRow)]
pub struct TaskHistoryEvent {
    pub seq: i32,
    pub kind: String,
    pub run_id: Option<Uuid>,
    pub actor: Option<String>,
    pub data: Value,
    pub recorded_at: DateTime<Utc>,
    pub journal_enabled: Option<bool>,
    pub journal_incomplete: Option<bool>,
    pub journal_entries: Option<i64>,
}

/// The history of a task after `after_seq`, oldest first, at most `limit` (1..=500); events of a run carry the state of its journal.
pub async fn history(pool: &PgPool, task_id: Uuid, after_seq: i32, limit: i64) -> Result<Vec<TaskHistoryEvent>> {
    sqlx::query_as(
        "SELECT e.seq, e.kind, e.run_id, e.actor, e.data, e.recorded_at,
                r.journal_enabled, (r.journal_first_missing_seq IS NOT NULL) AS journal_incomplete,
                (SELECT count(*) FROM agent_run_journal_entry j WHERE j.run_id = e.run_id) AS journal_entries
           FROM agent_task_event e LEFT JOIN agent_run r ON r.id = e.run_id
          WHERE e.task_id = $1 AND e.seq > $2 ORDER BY e.seq LIMIT $3",
    )
    .bind(task_id)
    .bind(after_seq.max(0))
    .bind(limit.clamp(1, 500))
    .fetch_all(pool)
    .await
    .map_err(|e| Error::Other(e.to_string()))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::agent_task::{AgentTaskPriority, AgentTaskRepository, PostgresAgentTaskRepository};
    use common::RepoId;
    use serde_json::json;

    /// agent-task-history 2.6 (REQ-ATH-001): a task that is created, waits for an image of its stack, is dispatched, claimed, run, failed,
    /// retried and escalated, released, cancelled, reopened and completed has its history, in the order it happened, written by the platform
    /// whichever path changed it; a hundred polls of the same wait are one event; and the history does not depend on the journal setting.
    #[tokio::test]
    async fn a_task_has_its_history_whichever_path_changed_it() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)").bind(repo_id.as_uuid()).bind(format!("task-history-{repo_id}")).bind("/tmp/unused").execute(&pool).await.unwrap();
        let tasks = PostgresAgentTaskRepository::new(pool.clone());
        let task = tasks.create(Uuid::new_v4(), repo_id, "kotlin task", "", AgentTaskPriority::Normal, "alice", None, None, &["kotlin".to_owned()]).await.unwrap();
        let events = |after: i32| {
            let pool = pool.clone();
            let id = task.id;
            async move { list(&pool, id, after, 500).await.unwrap() }
        };
        let kinds = |events: &[TaskEvent]| events.iter().map(|e| e.kind.clone()).collect::<Vec<_>>();
        let evaluate = |state: &'static str, explanation: Value| {
            let pool = pool.clone();
            let (repo, id) = (repo_id.as_uuid(), task.id);
            async move {
                sqlx::query("INSERT INTO managed_dispatch_evaluation (repo_id, task_id, dedup_key, state, explanation) VALUES ($1, $2, 'managed:repo:task', $3, $4)
                             ON CONFLICT (repo_id, task_id, dedup_key) DO UPDATE SET state = EXCLUDED.state, explanation = EXCLUDED.explanation, updated_at = now()")
                    .bind(repo).bind(id).bind(state).bind(explanation).execute(&pool).await.unwrap();
            }
        };

        // No profile has the stack: a hundred polls say the same thing, and the history says it once.
        let waiting = json!({"role": "coding", "reason": "no_profile_for_stack: kotlin", "excluded_candidates": ["java-worker@1:missing_capability:stack:kotlin"]});
        for _ in 0..100 {
            evaluate("waiting", waiting.clone()).await;
        }
        let so_far = events(0).await;
        assert_eq!(kinds(&so_far), ["created", "waiting"], "{so_far:#?}");
        assert_eq!(so_far[1].data["reason"], "no_profile_for_stack: kotlin");
        assert_eq!(so_far[0].actor.as_deref(), Some("alice"));

        // The same wait with other candidates is a different fact; a selection is a dispatch, and polled again it is one.
        evaluate("waiting", json!({"role": "coding", "reason": "no_profile_for_stack: kotlin", "excluded_candidates": []})).await;
        let selected = json!({"role": "coding", "selected": {"profile_id": "kotlin-worker", "profile_version": 1, "deployment_id": "d", "deployment_version": 1, "model_id": "m"}});
        for _ in 0..3 {
            evaluate("selected", selected.clone()).await;
        }
        let claimed = tasks.claim(task.id, "agent-1").await.unwrap();
        assert_eq!(claimed.status.as_str(), "in_progress");

        // A run: it starts, fails with a class, and the chain retries it on a stronger profile.
        let run_id = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_run (id, repo_id, subject, token_kind, harness, agent_task_id, profile_id, profile_version) VALUES ($1, $2, 'agent-1', 'agent', 'managed', $3, 'kotlin-worker', 1)")
            .bind(run_id).bind(repo_id.as_uuid()).bind(task.id).execute(&pool).await.unwrap();
        sqlx::query("UPDATE agent_run SET status = 'running', started_at = now() WHERE id = $1").bind(run_id).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO agent_run_failure (run_id, class, data) VALUES ($1, 'test_failed', '{}')").bind(run_id).execute(&pool).await.unwrap();
        sqlx::query("UPDATE agent_run SET status = 'failed', outcome = 'failed', finished_at = now() WHERE id = $1").bind(run_id).execute(&pool).await.unwrap();
        // Setting a terminal status again changes nothing in the history.
        sqlx::query("UPDATE agent_run SET status = 'failed', summary = 'again' WHERE id = $1").bind(run_id).execute(&pool).await.unwrap();
        let intent_id: Uuid = sqlx::query_scalar(
            "INSERT INTO managed_job_intent (repo_id, task_id, dedup_key, operation_key, profile_id, profile_version, run_id, state)
             VALUES ($1, $2, 'k', 'o', 'kotlin-worker', 1, $3, 'job_created') RETURNING id").bind(repo_id.as_uuid()).bind(task.id).bind(run_id).fetch_one(&pool).await.unwrap_or_else(|e| panic!("intent: {e}"));
        let child = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_run (id, repo_id, subject, token_kind, harness, agent_task_id) VALUES ($1, $2, 'agent-1', 'agent', 'managed', $3)").bind(child).bind(repo_id.as_uuid()).bind(task.id).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO managed_job_retry (intent_id, repo_id, task_id, attempt, parent_run_id, child_run_id, operation_key, profile_id, profile_version, escalation_level, root_profile_id, root_profile_version, profile_attempt)
                     VALUES ($1, $2, $3, 2, $4, $5, 'retry-op', 'strong-worker', 1, 1, 'kotlin-worker', 1, 1)")
            .bind(intent_id).bind(repo_id.as_uuid()).bind(task.id).bind(run_id).bind(child).execute(&pool).await.unwrap();

        // The task goes back, is cancelled, returns, is claimed again and completed -- by the repository, as every caller does.
        tasks.release(task.id, "agent-1").await.unwrap();
        tasks.cancel(task.id).await.unwrap();
        tasks.reopen_cancelled(task.id).await.unwrap();
        tasks.claim(task.id, "agent-2").await.unwrap();
        tasks.complete(task.id, "agent-2").await.unwrap();

        let all = events(0).await;
        assert_eq!(
            kinds(&all),
            ["created", "waiting", "waiting", "dispatched", "claimed", "run_started", "run_finished", "retry_scheduled", "escalated", "released", "cancelled", "run_finished", "reopened", "claimed", "completed"],
            "{all:#?}"
        );
        assert_eq!(all.iter().map(|e| e.seq).collect::<Vec<_>>(), (1..=15).collect::<Vec<_>>(), "numbered without gaps, in the order things happened");
        let by_kind = |kind: &str| all.iter().filter(|e| e.kind == kind).collect::<Vec<_>>();
        assert_eq!(by_kind("dispatched")[0].data["profile_id"], "kotlin-worker");
        assert_eq!(by_kind("claimed")[0].actor.as_deref(), Some("agent-1"));
        assert_eq!(by_kind("claimed")[1].actor.as_deref(), Some("agent-2"));
        let finished = by_kind("run_finished")[0];
        assert_eq!((finished.run_id, finished.data["status"].as_str(), finished.data["failure_class"].as_str()), (Some(run_id), Some("failed"), Some("test_failed")));
        assert_eq!(by_kind("retry_scheduled")[0].data["failure_class"], "test_failed");
        let escalated = by_kind("escalated")[0];
        assert_eq!((escalated.data["from_profile_id"].as_str(), escalated.data["profile_id"].as_str()), (Some("kotlin-worker"), Some("strong-worker")));
        assert_eq!(by_kind("reopened")[0].data["from"], "cancelled");
        // Cancelling the task cancelled the run reserved for the retry, and that is in the history too, as the run it was.
        let cancelled_run = by_kind("run_finished")[1];
        assert_eq!((cancelled_run.run_id, cancelled_run.data["status"].as_str()), (Some(child), Some("cancelled")));

        // Paging by seq.
        assert_eq!(events(13).await.iter().map(|e| e.seq).collect::<Vec<_>>(), [14, 15]);
        // The history is not the detailed journal: nothing in it depends on the organization's setting.
        let columns: Vec<String> = sqlx::query_scalar("SELECT column_name FROM information_schema.columns WHERE table_name = 'agent_task_event'").fetch_all(&pool).await.unwrap();
        assert!(!columns.iter().any(|c| c.contains("journal")), "{columns:?}");
    }
}
