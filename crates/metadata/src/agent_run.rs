//! Durable lifecycle for one external agent execution (Pilot Track PT-1).
//!
//! An MCP session is a transport concern and can contain several independent
//! tasks. `AgentRun` is the product-level object that gives one execution a
//! stable identity and connects it to the change, task, actor and outcome.
//! Context packs and grants are nullable until their own Pilot Track slices
//! land; the run schema already has the link points so later work does not
//! need to reconstruct them from free-form provenance rows.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Error, RepoId, Result};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentRunStatus {
    Created,
    Running,
    WaitingFeedback,
    WaitingHuman,
    Completed,
    Failed,
    Cancelled,
    TimedOut,
}

impl AgentRunStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Running => "running",
            Self::WaitingFeedback => "waiting_feedback",
            Self::WaitingHuman => "waiting_human",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::TimedOut => "timed_out",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "created" => Ok(Self::Created),
            "running" => Ok(Self::Running),
            "waiting_feedback" => Ok(Self::WaitingFeedback),
            "waiting_human" => Ok(Self::WaitingHuman),
            "completed" => Ok(Self::Completed),
            "failed" => Ok(Self::Failed),
            "cancelled" => Ok(Self::Cancelled),
            "timed_out" => Ok(Self::TimedOut),
            other => Err(Error::InvalidInput(format!(
                "unknown agent_run.status {other:?}"
            ))),
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Cancelled | Self::TimedOut
        )
    }

    pub fn can_transition_to(self, next: Self) -> bool {
        match self {
            Self::Created => matches!(next, Self::Running | Self::Failed | Self::Cancelled),
            Self::Running => matches!(
                next,
                Self::WaitingFeedback
                    | Self::WaitingHuman
                    | Self::Completed
                    | Self::Failed
                    | Self::Cancelled
                    | Self::TimedOut
            ),
            Self::WaitingFeedback => matches!(
                next,
                Self::Running | Self::Failed | Self::Cancelled | Self::TimedOut
            ),
            Self::WaitingHuman => matches!(
                next,
                Self::Running | Self::Completed | Self::Failed | Self::Cancelled | Self::TimedOut
            ),
            Self::Completed | Self::Failed | Self::Cancelled | Self::TimedOut => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRun {
    pub id: Uuid,
    pub repo_id: RepoId,
    pub system_id: Option<Uuid>,
    pub spec_change_id: Option<Uuid>,
    pub agent_task_id: Option<Uuid>,
    pub repository_change_id: Option<Uuid>,
    pub parent_run_id: Option<Uuid>,
    pub subject: String,
    pub token_kind: String,
    pub harness: String,
    pub provider: Option<String>,
    pub model_id: Option<String>,
    pub status: AgentRunStatus,
    pub context_pack_id: Option<Uuid>,
    pub grant_id: Option<Uuid>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub reported_cost_micros: Option<i64>,
    pub usage_source: Option<String>,
    pub outcome: Option<String>,
    pub summary: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct NewAgentRun {
    pub id: Uuid,
    pub repo_id: RepoId,
    pub system_id: Option<Uuid>,
    pub spec_change_id: Option<Uuid>,
    pub agent_task_id: Option<Uuid>,
    pub repository_change_id: Option<Uuid>,
    pub parent_run_id: Option<Uuid>,
    pub subject: String,
    pub token_kind: String,
    pub harness: String,
    pub provider: Option<String>,
    pub model_id: Option<String>,
}

#[async_trait]
pub trait AgentRunRepository: Send + Sync {
    async fn create(&self, run: NewAgentRun) -> Result<AgentRun>;
    async fn set_grant_id(&self, id: Uuid, subject: &str, grant_id: Uuid) -> Result<AgentRun>;
    async fn set_context_pack_id(&self, id: Uuid, subject: &str, context_pack_id: Uuid) -> Result<AgentRun>;
    async fn get(&self, id: Uuid) -> Result<AgentRun>;
    async fn list_for_repo(&self, repo_id: RepoId, limit: i64) -> Result<Vec<AgentRun>>;
    async fn transition(
        &self,
        id: Uuid,
        subject: &str,
        next: AgentRunStatus,
        summary: Option<&str>,
        outcome: Option<&str>,
    ) -> Result<AgentRun>;
}

pub struct PostgresAgentRunRepository {
    pool: PgPool,
}

impl PostgresAgentRunRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    repo_id: Uuid,
    system_id: Option<Uuid>,
    spec_change_id: Option<Uuid>,
    agent_task_id: Option<Uuid>,
    repository_change_id: Option<Uuid>,
    parent_run_id: Option<Uuid>,
    subject: String,
    token_kind: String,
    harness: String,
    provider: Option<String>,
    model_id: Option<String>,
    status: String,
    context_pack_id: Option<Uuid>,
    grant_id: Option<Uuid>,
    started_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
    input_tokens: Option<i64>,
    output_tokens: Option<i64>,
    reported_cost_micros: Option<i64>,
    usage_source: Option<String>,
    outcome: Option<String>,
    summary: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

const RUN_COLUMNS: &str = "id, repo_id, system_id, spec_change_id, agent_task_id, repository_change_id, parent_run_id, subject, token_kind, harness, provider, model_id, status, context_pack_id, grant_id, started_at, finished_at, input_tokens, output_tokens, reported_cost_micros, usage_source, outcome, summary, created_at, updated_at";

fn row_to_run(row: Row) -> Result<AgentRun> {
    Ok(AgentRun {
        id: row.id,
        repo_id: RepoId::new(row.repo_id),
        system_id: row.system_id,
        spec_change_id: row.spec_change_id,
        agent_task_id: row.agent_task_id,
        repository_change_id: row.repository_change_id,
        parent_run_id: row.parent_run_id,
        subject: row.subject,
        token_kind: row.token_kind,
        harness: row.harness,
        provider: row.provider,
        model_id: row.model_id,
        status: AgentRunStatus::parse(&row.status)?,
        context_pack_id: row.context_pack_id,
        grant_id: row.grant_id,
        started_at: row.started_at,
        finished_at: row.finished_at,
        input_tokens: row.input_tokens,
        output_tokens: row.output_tokens,
        reported_cost_micros: row.reported_cost_micros,
        usage_source: row.usage_source,
        outcome: row.outcome,
        summary: row.summary,
        created_at: row.created_at,
        updated_at: row.updated_at,
    })
}

#[async_trait]
impl AgentRunRepository for PostgresAgentRunRepository {
    async fn create(&self, run: NewAgentRun) -> Result<AgentRun> {
        let query = format!(
            "INSERT INTO agent_run (id, repo_id, system_id, spec_change_id, agent_task_id, repository_change_id, parent_run_id, subject, token_kind, harness, provider, model_id) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12) RETURNING {RUN_COLUMNS}"
        );
        let row: Row = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(run.id)
            .bind(run.repo_id.as_uuid())
            .bind(run.system_id)
            .bind(run.spec_change_id)
            .bind(run.agent_task_id)
            .bind(run.repository_change_id)
            .bind(run.parent_run_id)
            .bind(run.subject)
            .bind(run.token_kind)
            .bind(run.harness)
            .bind(run.provider)
            .bind(run.model_id)
            .fetch_one(&self.pool)
            .await
            .map_err(|e| Error::Other(format!("failed to create agent run: {e}")))?;
        row_to_run(row)
    }

    async fn set_grant_id(&self, id: Uuid, subject: &str, grant_id: Uuid) -> Result<AgentRun> {
        let query = format!(
            "UPDATE agent_run SET grant_id = $3, updated_at = now() WHERE id = $1 AND subject = $2 RETURNING {RUN_COLUMNS}"
        );
        let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(id)
            .bind(subject)
            .bind(grant_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        row_to_run(row.ok_or_else(|| Error::NotFound(format!("agent run {id}")))?)
    }

    async fn set_context_pack_id(&self, id: Uuid, subject: &str, context_pack_id: Uuid) -> Result<AgentRun> {
        let query = format!("UPDATE agent_run SET context_pack_id = $3, updated_at = now() WHERE id = $1 AND subject = $2 RETURNING {RUN_COLUMNS}");
        let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query)).bind(id).bind(subject).bind(context_pack_id).fetch_optional(&self.pool).await
            .map_err(|e| Error::Other(e.to_string()))?;
        row_to_run(row.ok_or_else(|| Error::NotFound(format!("agent run {id}")))?)
    }

    async fn get(&self, id: Uuid) -> Result<AgentRun> {
        let query = format!("SELECT {RUN_COLUMNS} FROM agent_run WHERE id = $1");
        let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        row_to_run(row.ok_or_else(|| Error::NotFound(format!("agent run {id}")))?)
    }

    async fn list_for_repo(&self, repo_id: RepoId, limit: i64) -> Result<Vec<AgentRun>> {
        let query = format!("SELECT {RUN_COLUMNS} FROM agent_run WHERE repo_id = $1 ORDER BY created_at DESC, id DESC LIMIT $2");
        let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(repo_id.as_uuid())
            .bind(limit.clamp(1, 200))
            .fetch_all(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        rows.into_iter().map(row_to_run).collect()
    }

    async fn transition(
        &self,
        id: Uuid,
        subject: &str,
        next: AgentRunStatus,
        summary: Option<&str>,
        outcome: Option<&str>,
    ) -> Result<AgentRun> {
        let current = self.get(id).await?;
        if current.subject != subject {
            return Err(Error::Forbidden(format!(
                "agent run {id} belongs to another subject"
            )));
        }
        if !current.status.can_transition_to(next) {
            return Err(Error::Conflict(format!(
                "agent run {id} cannot transition from {} to {}",
                current.status.as_str(),
                next.as_str()
            )));
        }
        let query = format!(
            "UPDATE agent_run SET status = $3, summary = COALESCE($4, summary), outcome = COALESCE($5, outcome), started_at = CASE WHEN $3 = 'running' AND started_at IS NULL THEN now() ELSE started_at END, finished_at = CASE WHEN $3 IN ('completed', 'failed', 'cancelled', 'timed_out') THEN now() ELSE finished_at END, updated_at = now() WHERE id = $1 AND subject = $2 AND status = $6 RETURNING {RUN_COLUMNS}"
        );
        let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(id)
            .bind(subject)
            .bind(next.as_str())
            .bind(summary)
            .bind(outcome)
            .bind(current.status.as_str())
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        row_to_run(
            row.ok_or_else(|| Error::Conflict(format!("agent run {id} changed concurrently")))?,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{AgentRunRepository, AgentRunStatus, NewAgentRun, PostgresAgentRunRepository};
    use common::{Error, RepoId};
    use sqlx::PgPool;
    use uuid::Uuid;

    async fn make_repo(pool: &PgPool) -> RepoId {
        let id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(id.as_uuid())
            .bind(format!("agent-run-{id}"))
            .bind(format!("/tmp/agent-run-{id}"))
            .execute(pool)
            .await
            .unwrap();
        id
    }

    #[test]
    fn lifecycle_allows_feedback_loop_and_rejects_terminal_reopen() {
        assert!(AgentRunStatus::Created.can_transition_to(AgentRunStatus::Running));
        assert!(AgentRunStatus::Created.can_transition_to(AgentRunStatus::Failed));
        assert!(AgentRunStatus::Running.can_transition_to(AgentRunStatus::WaitingFeedback));
        assert!(AgentRunStatus::WaitingFeedback.can_transition_to(AgentRunStatus::Running));
        assert!(AgentRunStatus::Running.can_transition_to(AgentRunStatus::Completed));
        assert!(!AgentRunStatus::Completed.can_transition_to(AgentRunStatus::Running));
    }

    #[test]
    fn terminal_statuses_are_explicit() {
        assert!(AgentRunStatus::TimedOut.is_terminal());
        assert!(!AgentRunStatus::WaitingHuman.is_terminal());
        assert_eq!(
            AgentRunStatus::parse("waiting_feedback").unwrap().as_str(),
            "waiting_feedback"
        );
    }

    #[tokio::test]
    async fn postgres_run_lifecycle_round_trips_and_enforces_owner() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repository = PostgresAgentRunRepository::new(pool);
        let run_id = Uuid::new_v4();

        let created = repository
            .create(NewAgentRun {
                id: run_id,
                repo_id,
                system_id: None,
                spec_change_id: None,
                agent_task_id: None,
                repository_change_id: None,
                parent_run_id: None,
                subject: "agent-pilot".to_owned(),
                token_kind: "agent".to_owned(),
                harness: "codex".to_owned(),
                provider: Some("openai".to_owned()),
                model_id: Some("gpt-5".to_owned()),
            })
            .await
            .unwrap();
        assert_eq!(created.id, run_id);
        assert_eq!(created.status, AgentRunStatus::Created);
        assert_eq!(
            repository.list_for_repo(repo_id, 10).await.unwrap().len(),
            1
        );

        let running = repository
            .transition(
                run_id,
                "agent-pilot",
                AgentRunStatus::Running,
                Some("started"),
                None,
            )
            .await
            .unwrap();
        assert!(running.started_at.is_some());

        let wrong_owner = repository
            .transition(
                run_id,
                "another-agent",
                AgentRunStatus::WaitingFeedback,
                None,
                None,
            )
            .await
            .unwrap_err();
        assert!(
            matches!(wrong_owner, Error::Forbidden(_)),
            "got {wrong_owner:?}"
        );

        let waiting = repository
            .transition(
                run_id,
                "agent-pilot",
                AgentRunStatus::WaitingFeedback,
                Some("need review"),
                None,
            )
            .await
            .unwrap();
        assert_eq!(waiting.summary.as_deref(), Some("need review"));

        let resumed = repository
            .transition(run_id, "agent-pilot", AgentRunStatus::Running, None, None)
            .await
            .unwrap();
        assert_eq!(resumed.status, AgentRunStatus::Running);

        let completed = repository
            .transition(
                run_id,
                "agent-pilot",
                AgentRunStatus::Completed,
                None,
                Some("verified"),
            )
            .await
            .unwrap();
        assert!(completed.finished_at.is_some());
        assert_eq!(completed.outcome.as_deref(), Some("verified"));

        let reopen = repository
            .transition(run_id, "agent-pilot", AgentRunStatus::Running, None, None)
            .await
            .unwrap_err();
        assert!(matches!(reopen, Error::Conflict(_)), "got {reopen:?}");
        assert_eq!(
            repository.get(run_id).await.unwrap().status,
            AgentRunStatus::Completed
        );
    }
}
