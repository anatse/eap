//! Repository-scoped Agent Run action-budget overrides. `None` inherits the
//! deployment limit; zero is a meaningful configured value (enforcement is
//! handled by the agent gateway).

use async_trait::async_trait;
use common::{Error, RepoId, Result};
use sqlx::PgPool;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AgentRunActionBudgetOverrides {
    pub low_actions: Option<i64>,
    pub medium_actions: Option<i64>,
    pub high_actions: Option<i64>,
}

impl AgentRunActionBudgetOverrides {
    pub fn validate(self) -> Result<Self> {
        if [self.low_actions, self.medium_actions, self.high_actions]
            .into_iter()
            .flatten()
            .any(|value| value < 0)
        {
            return Err(Error::InvalidInput(
                "Agent Run action-budget overrides must be non-negative".to_string(),
            ));
        }
        Ok(self)
    }
}

#[async_trait]
pub trait AgentRunActionBudgetRepository: Send + Sync {
    async fn get_repo(&self, repo_id: RepoId) -> Result<AgentRunActionBudgetOverrides>;
    async fn set_repo(
        &self,
        repo_id: RepoId,
        overrides: AgentRunActionBudgetOverrides,
        updated_by: &str,
    ) -> Result<()>;
    async fn clear_repo(&self, repo_id: RepoId) -> Result<()>;
}

pub struct PostgresAgentRunActionBudgetRepository {
    pool: PgPool,
}

impl PostgresAgentRunActionBudgetRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl AgentRunActionBudgetRepository for PostgresAgentRunActionBudgetRepository {
    async fn get_repo(&self, repo_id: RepoId) -> Result<AgentRunActionBudgetOverrides> {
        let row = sqlx::query_as::<_, (Option<i64>, Option<i64>, Option<i64>)>(
            "SELECT low_actions, medium_actions, high_actions FROM agent_run_action_budget_override WHERE repo_id = $1",
        )
        .bind(repo_id.as_uuid())
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;
        Ok(row.map_or(
            AgentRunActionBudgetOverrides::default(),
            |(low_actions, medium_actions, high_actions)| AgentRunActionBudgetOverrides {
                low_actions,
                medium_actions,
                high_actions,
            },
        ))
    }

    async fn set_repo(
        &self,
        repo_id: RepoId,
        overrides: AgentRunActionBudgetOverrides,
        updated_by: &str,
    ) -> Result<()> {
        let overrides = overrides.validate()?;
        sqlx::query(
            "INSERT INTO agent_run_action_budget_override (repo_id, low_actions, medium_actions, high_actions, updated_by) \
             VALUES ($1, $2, $3, $4, $5) ON CONFLICT (repo_id) DO UPDATE SET \
             low_actions = EXCLUDED.low_actions, medium_actions = EXCLUDED.medium_actions, \
             high_actions = EXCLUDED.high_actions, updated_by = EXCLUDED.updated_by, updated_at = now()",
        )
        .bind(repo_id.as_uuid())
        .bind(overrides.low_actions)
        .bind(overrides.medium_actions)
        .bind(overrides.high_actions)
        .bind(updated_by)
        .execute(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;
        Ok(())
    }

    async fn clear_repo(&self, repo_id: RepoId) -> Result<()> {
        sqlx::query("DELETE FROM agent_run_action_budget_override WHERE repo_id = $1")
            .bind(repo_id.as_uuid())
            .execute(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        Ok(())
    }
}