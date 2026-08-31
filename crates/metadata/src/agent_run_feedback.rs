//! Durable feedback facts for one Agent Run (Pilot Track PT-5).
//!
//! Kafka is the delivery mechanism, not the audit store. This repository is
//! the idempotent write/read boundary used by the feedback consumer and by
//! the Agent Run REST surface. `event_key` is derived from the original
//! topic and payload, so an at-least-once redelivery cannot create a second
//! fact or transition the run twice.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Error, Result};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq)]
pub struct AgentRunFeedbackEvent {
    pub id: Uuid,
    pub agent_run_id: Uuid,
    pub event_key: String,
    pub topic: String,
    pub merge_request_id: Option<Uuid>,
    pub repo_id: Option<Uuid>,
    pub sha: Option<String>,
    pub context: Option<String>,
    pub conclusion: Option<String>,
    pub payload: Value,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct NewAgentRunFeedbackEvent {
    pub agent_run_id: Uuid,
    pub event_key: String,
    pub topic: String,
    pub merge_request_id: Option<Uuid>,
    pub repo_id: Option<Uuid>,
    pub sha: Option<String>,
    pub context: Option<String>,
    pub conclusion: Option<String>,
    pub payload: Value,
}

#[async_trait]
pub trait AgentRunFeedbackRepository: Send + Sync {
    /// Returns `Some` only when this delivery inserted a new fact. A
    /// duplicate `(agent_run_id, event_key)` returns `None`.
    async fn record_if_new(
        &self,
        event: NewAgentRunFeedbackEvent,
    ) -> Result<Option<AgentRunFeedbackEvent>>;
    async fn list_for_run(&self, run_id: Uuid, limit: i64) -> Result<Vec<AgentRunFeedbackEvent>>;
}

pub struct PostgresAgentRunFeedbackRepository {
    pool: PgPool,
}

impl PostgresAgentRunFeedbackRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    agent_run_id: Uuid,
    event_key: String,
    topic: String,
    merge_request_id: Option<Uuid>,
    repo_id: Option<Uuid>,
    sha: Option<String>,
    context: Option<String>,
    conclusion: Option<String>,
    payload: Value,
    created_at: DateTime<Utc>,
}

fn row_to_event(row: Row) -> AgentRunFeedbackEvent {
    AgentRunFeedbackEvent {
        id: row.id,
        agent_run_id: row.agent_run_id,
        event_key: row.event_key,
        topic: row.topic,
        merge_request_id: row.merge_request_id,
        repo_id: row.repo_id,
        sha: row.sha,
        context: row.context,
        conclusion: row.conclusion,
        payload: row.payload,
        created_at: row.created_at,
    }
}

const COLUMNS: &str = "id, agent_run_id, event_key, topic, merge_request_id, repo_id, sha, context, conclusion, payload, created_at";

#[async_trait]
impl AgentRunFeedbackRepository for PostgresAgentRunFeedbackRepository {
    async fn record_if_new(
        &self,
        event: NewAgentRunFeedbackEvent,
    ) -> Result<Option<AgentRunFeedbackEvent>> {
        let query = format!(
            "INSERT INTO agent_run_feedback_event (agent_run_id, event_key, topic, merge_request_id, repo_id, sha, context, conclusion, payload) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) ON CONFLICT (agent_run_id, event_key) DO NOTHING RETURNING {COLUMNS}"
        );
        let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(event.agent_run_id)
            .bind(event.event_key)
            .bind(event.topic)
            .bind(event.merge_request_id)
            .bind(event.repo_id)
            .bind(event.sha)
            .bind(event.context)
            .bind(event.conclusion)
            .bind(event.payload)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| Error::Other(format!("failed to record agent run feedback event: {e}")))?;
        Ok(row.map(row_to_event))
    }

    async fn list_for_run(&self, run_id: Uuid, limit: i64) -> Result<Vec<AgentRunFeedbackEvent>> {
        let query = format!("SELECT {COLUMNS} FROM agent_run_feedback_event WHERE agent_run_id = $1 ORDER BY created_at ASC, id ASC LIMIT $2");
        let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(run_id)
            .bind(limit.clamp(1, 200))
            .fetch_all(&self.pool)
            .await
            .map_err(|e| Error::Other(format!("failed to list agent run feedback events: {e}")))?;
        Ok(rows.into_iter().map(row_to_event).collect())
    }
}
