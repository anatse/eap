//! Durable evaluation records for managed AI review runs (task 4.3 / REQ-CR-022).
//!
//! These rows are intentionally independent of merge-request reviewer jobs: eval output must not
//! enter MR discussions or Merge Gate state.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Error, RepoId, Result};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq)]
pub struct AiReviewEvalRun {
    pub id: Uuid,
    pub repo_id: RepoId,
    pub dataset_version: String,
    pub expected_cases: i32,
    pub status: String,
    pub profile_versions: Value,
    pub report: Option<Value>,
    pub created_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AiReviewEvalCase {
    pub eval_run_id: Uuid,
    pub case_id: String,
    pub profile_role: String,
    pub profile_id: Uuid,
    pub profile_version: i32,
    pub agent_task_id: Uuid,
    pub agent_run_id: Option<Uuid>,
    pub status: String,
    pub result: Option<Value>,
    pub usage_receipts: Option<Value>,
    pub cost_micros: Option<i64>,
    pub latency_ms: Option<i64>,
    pub created_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
pub struct NewAiReviewEvalRun {
    pub id: Uuid,
    pub repo_id: RepoId,
    pub dataset_version: String,
    pub expected_cases: i32,
    pub profile_versions: Value,
}

#[derive(Debug, Clone)]
pub struct NewAiReviewEvalCase {
    pub eval_run_id: Uuid,
    pub case_id: String,
    pub profile_role: String,
    pub profile_id: Uuid,
    pub profile_version: i32,
    pub agent_task_id: Uuid,
}

#[async_trait]
pub trait AiReviewEvalRepository: Send + Sync {
    async fn create_run_with_cases(
        &self,
        run: &NewAiReviewEvalRun,
        cases: &[NewAiReviewEvalCase],
    ) -> Result<AiReviewEvalRun>;
    async fn case_for_task(&self, task_id: Uuid) -> Result<Option<AiReviewEvalCase>>;
    async fn bind_agent_run(&self, task_id: Uuid, run_id: Uuid) -> Result<AiReviewEvalCase>;
    async fn record_case_result(
        &self,
        task_id: Uuid,
        status: &str,
        result: Option<&Value>,
        usage_receipts: Option<&Value>,
        cost_micros: Option<i64>,
        latency_ms: Option<i64>,
    ) -> Result<AiReviewEvalCase>;
    async fn finish_run(&self, eval_run_id: Uuid, status: &str, report: &Value)
    -> Result<AiReviewEvalRun>;
    async fn get_run(&self, eval_run_id: Uuid) -> Result<AiReviewEvalRun>;
    async fn list_cases(&self, eval_run_id: Uuid) -> Result<Vec<AiReviewEvalCase>>;
}

pub struct PostgresAiReviewEvalRepository {
    pool: PgPool,
}

impl PostgresAiReviewEvalRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

const RUN_COLUMNS: &str = "id, repo_id, dataset_version, expected_cases, status, profile_versions, report, created_at, finished_at";
const CASE_COLUMNS: &str = "eval_run_id, case_id, profile_role, profile_id, profile_version, agent_task_id, agent_run_id, status, result, usage_receipts, cost_micros, latency_ms, created_at, completed_at";
type EvalRunRow = (
    Uuid,
    Uuid,
    String,
    i32,
    String,
    Value,
    Option<Value>,
    DateTime<Utc>,
    Option<DateTime<Utc>>,
);
type EvalCaseRow = (
    Uuid,
    String,
    String,
    Uuid,
    i32,
    Uuid,
    Option<Uuid>,
    String,
    Option<Value>,
    Option<Value>,
    Option<i64>,
    Option<i64>,
    DateTime<Utc>,
    Option<DateTime<Utc>>,
);

fn run_from_row(row: EvalRunRow) -> AiReviewEvalRun {
    let (id, repo_id, dataset_version, expected_cases, status, profile_versions, report, created_at, finished_at) = row;
    AiReviewEvalRun {
        id,
        repo_id: RepoId::new(repo_id),
        dataset_version,
        expected_cases,
        status,
        profile_versions,
        report,
        created_at,
        finished_at,
    }
}

fn case_from_row(row: EvalCaseRow) -> AiReviewEvalCase {
    let (eval_run_id, case_id, profile_role, profile_id, profile_version, agent_task_id, agent_run_id, status, result, usage_receipts, cost_micros, latency_ms, created_at, completed_at) = row;
    AiReviewEvalCase {
        eval_run_id,
        case_id,
        profile_role,
        profile_id,
        profile_version,
        agent_task_id,
        agent_run_id,
        status,
        result,
        usage_receipts,
        cost_micros,
        latency_ms,
        created_at,
        completed_at,
    }
}

#[async_trait]
impl AiReviewEvalRepository for PostgresAiReviewEvalRepository {
    async fn create_run_with_cases(
        &self,
        run: &NewAiReviewEvalRun,
        cases: &[NewAiReviewEvalCase],
    ) -> Result<AiReviewEvalRun> {
        if cases.is_empty() || cases.len() != run.expected_cases as usize {
            return Err(Error::InvalidInput(
                "eval run case count must match expected_cases".to_owned(),
            ));
        }
        if cases.iter().any(|case| case.eval_run_id != run.id) {
            return Err(Error::InvalidInput(
                "eval cases must belong to their run".to_owned(),
            ));
        }
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|error| Error::Other(format!("failed to begin AI review eval transaction: {error}")))?;
        let query = format!("INSERT INTO ai_review_eval_run (id, repo_id, dataset_version, expected_cases, status, profile_versions) VALUES ($1, $2, $3, $4, 'running', $5) ON CONFLICT (id) DO NOTHING RETURNING {RUN_COLUMNS}");
        let created = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(run.id)
            .bind(run.repo_id.as_uuid())
            .bind(&run.dataset_version)
            .bind(run.expected_cases)
            .bind(&run.profile_versions)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|error| Error::Other(format!("failed to create AI review eval run: {error}")))?;
        let (row, terminal_replay) = if let Some(created) = created {
            (created, false)
        } else {
            let query = format!("SELECT {RUN_COLUMNS} FROM ai_review_eval_run WHERE id = $1 FOR UPDATE");
            let existing: EvalRunRow = sqlx::query_as(sqlx::AssertSqlSafe(query))
                .bind(run.id)
                .fetch_one(&mut *tx)
                .await
                .map_err(|error| Error::Other(format!("failed to read existing AI review eval run: {error}")))?;
            let existing_model = run_from_row(existing.clone());
            if existing_model.repo_id != run.repo_id
                || existing_model.dataset_version != run.dataset_version
                || existing_model.expected_cases != run.expected_cases
                || existing_model.profile_versions != run.profile_versions
            {
                return Err(Error::Conflict("eval run id was already used with different inputs".to_owned()));
            }
            (existing, existing_model.status != "running")
        };
        let query = "INSERT INTO ai_review_eval_case (eval_run_id, case_id, profile_role, profile_id, profile_version, agent_task_id, status) VALUES ($1, $2, $3, $4, $5, $6, 'queued') ON CONFLICT (eval_run_id, case_id, profile_id, profile_version) DO NOTHING".to_owned();
        for case in cases {
            if !terminal_replay {
                sqlx::query(sqlx::AssertSqlSafe(query.clone()))
                    .bind(run.id)
                    .bind(&case.case_id)
                    .bind(&case.profile_role)
                    .bind(case.profile_id)
                    .bind(case.profile_version)
                    .bind(case.agent_task_id)
                    .execute(&mut *tx)
                    .await
                    .map_err(|error| Error::Other(format!("failed to create AI review eval case: {error}")))?;
            }
            let existing_case: (Uuid, String) = sqlx::query_as(
                "SELECT agent_task_id, profile_role FROM ai_review_eval_case WHERE eval_run_id = $1 AND case_id = $2 AND profile_id = $3 AND profile_version = $4",
            )
            .bind(run.id)
            .bind(&case.case_id)
            .bind(case.profile_id)
            .bind(case.profile_version)
            .fetch_one(&mut *tx)
            .await
            .map_err(|error| Error::Other(format!("failed to verify AI review eval case: {error}")))?;
            if existing_case != (case.agent_task_id, case.profile_role.clone()) {
                return Err(Error::Conflict("eval run id was already used with a different task".to_owned()));
            }
        }
        let case_count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM ai_review_eval_case WHERE eval_run_id = $1",
        )
        .bind(run.id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|error| Error::Other(format!("failed to count AI review eval cases: {error}")))?;
        if case_count != i64::from(run.expected_cases) {
            return Err(Error::Conflict("eval run id was already used with a different case set".to_owned()));
        }
        tx.commit()
            .await
            .map_err(|error| Error::Other(format!("failed to commit AI review eval transaction: {error}")))?;
        Ok(run_from_row(row))
    }

    async fn case_for_task(&self, task_id: Uuid) -> Result<Option<AiReviewEvalCase>> {
        let query = format!("SELECT {CASE_COLUMNS} FROM ai_review_eval_case WHERE agent_task_id = $1");
        let row = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(task_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|error| Error::Other(format!("failed to read AI review eval case: {error}")))?;
        Ok(row.map(case_from_row))
    }

    async fn bind_agent_run(&self, task_id: Uuid, run_id: Uuid) -> Result<AiReviewEvalCase> {
        let query = format!("UPDATE ai_review_eval_case SET agent_run_id = $2, status = 'running' WHERE agent_task_id = $1 AND (agent_run_id IS NULL OR agent_run_id = $2) AND status IN ('queued', 'running') RETURNING {CASE_COLUMNS}");
        let row = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(task_id)
            .bind(run_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|error| Error::Other(format!("failed to bind Agent Run to eval case: {error}")))?
            .ok_or_else(|| Error::Conflict("AI review eval case is not queued".to_owned()))?;
        Ok(case_from_row(row))
    }

    async fn record_case_result(&self, task_id: Uuid, status: &str, result: Option<&Value>, usage_receipts: Option<&Value>, cost_micros: Option<i64>, latency_ms: Option<i64>) -> Result<AiReviewEvalCase> {
        if !matches!(status, "completed" | "incomplete" | "unavailable") {
            return Err(Error::InvalidInput("eval case status must be terminal".to_owned()));
        }
        let query = format!("UPDATE ai_review_eval_case SET status = $2, result = $3, usage_receipts = $4, cost_micros = $5, latency_ms = $6, completed_at = now() WHERE agent_task_id = $1 AND status IN ('queued', 'running') RETURNING {CASE_COLUMNS}");
        let row = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(task_id)
            .bind(status)
            .bind(result)
            .bind(usage_receipts)
            .bind(cost_micros)
            .bind(latency_ms)
            .fetch_optional(&self.pool)
            .await
            .map_err(|error| Error::Other(format!("failed to store AI review eval result: {error}")))?;
        let Some(row) = row else {
            let query = format!("SELECT {CASE_COLUMNS} FROM ai_review_eval_case WHERE agent_task_id = $1");
            let existing = sqlx::query_as(sqlx::AssertSqlSafe(query))
                .bind(task_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(|error| Error::Other(format!("failed to read existing AI review eval result: {error}")))?
                .map(case_from_row)
                .ok_or_else(|| Error::NotFound(format!("AI review eval case for task {task_id}")))?;
            if existing.status == status && existing.result.as_ref() == result {
                return Ok(existing);
            }
            return Err(Error::Conflict("AI review eval case already has a different terminal result".to_owned()));
        };
        Ok(case_from_row(row))
    }

    async fn finish_run(&self, eval_run_id: Uuid, status: &str, report: &Value) -> Result<AiReviewEvalRun> {
        if !matches!(status, "completed" | "incomplete" | "failed") {
            return Err(Error::InvalidInput("eval run status must be terminal".to_owned()));
        }
        let query = format!("UPDATE ai_review_eval_run SET status = $2, report = $3, finished_at = now() WHERE id = $1 AND status = 'running' AND ($2 <> 'completed' OR ((SELECT count(*) FROM ai_review_eval_case WHERE eval_run_id = $1) = expected_cases AND NOT EXISTS (SELECT 1 FROM ai_review_eval_case WHERE eval_run_id = $1 AND status <> 'completed'))) RETURNING {RUN_COLUMNS}");
        let row = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(eval_run_id)
            .bind(status)
            .bind(report)
            .fetch_optional(&self.pool)
            .await
            .map_err(|error| Error::Other(format!("failed to finish AI review eval run: {error}")))?
            .ok_or_else(|| Error::Conflict("AI review eval run is already terminal or missing".to_owned()))?;
        Ok(run_from_row(row))
    }

    async fn get_run(&self, eval_run_id: Uuid) -> Result<AiReviewEvalRun> {
        let query = format!("SELECT {RUN_COLUMNS} FROM ai_review_eval_run WHERE id = $1");
        let row = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(eval_run_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|error| Error::Other(format!("failed to read AI review eval run: {error}")))?
            .ok_or_else(|| Error::NotFound(format!("AI review eval run {eval_run_id}")))?;
        Ok(run_from_row(row))
    }

    async fn list_cases(&self, eval_run_id: Uuid) -> Result<Vec<AiReviewEvalCase>> {
        let query = format!("SELECT {CASE_COLUMNS} FROM ai_review_eval_case WHERE eval_run_id = $1 ORDER BY case_id, profile_id, profile_version");
        sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(eval_run_id)
            .fetch_all(&self.pool)
            .await
            .map(|rows| rows.into_iter().map(case_from_row).collect())
            .map_err(|error| Error::Other(format!("failed to list AI review eval cases: {error}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_task::{AgentTaskPriority, AgentTaskRepository, PostgresAgentTaskRepository};

    #[tokio::test]
    async fn eval_records_are_idempotent_and_independent_of_merge_requests() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id.as_uuid())
            .bind(format!("eval-{}", Uuid::new_v4().simple()))
            .bind(format!("/tmp/eval-{}", Uuid::new_v4().simple()))
            .execute(&pool)
            .await
            .expect("repository fixture is inserted");

        let profile_id = Uuid::new_v4();
        let profile_version = 3;
        let task_id = Uuid::new_v4();
        let tags = vec![
            "reviewer".to_owned(),
            format!("product-process-profile:{profile_id}@{profile_version}"),
        ];
        PostgresAgentTaskRepository::new(pool.clone())
            .create(
                task_id,
                repo_id,
                "eval case",
                "synthetic fixture",
                AgentTaskPriority::Normal,
                "alice",
                None,
                None,
                &tags,
            )
            .await
            .expect("review task is inserted");

        let evals = PostgresAiReviewEvalRepository::new(pool.clone());
        let eval_run_id = Uuid::new_v4();
        let run = NewAiReviewEvalRun {
            id: eval_run_id,
            repo_id,
            dataset_version: "v1".to_owned(),
            expected_cases: 1,
            profile_versions: serde_json::json!([{
                "role": "reviewer",
                "profile_id": profile_id,
                "profile_version": profile_version,
            }]),
        };
        let case = NewAiReviewEvalCase {
            eval_run_id,
            case_id: "case-one".to_owned(),
            profile_role: "reviewer".to_owned(),
            profile_id,
            profile_version,
            agent_task_id: task_id,
        };
        evals.create_run_with_cases(&run, std::slice::from_ref(&case)).await.unwrap();
        evals.create_run_with_cases(&run, std::slice::from_ref(&case)).await.unwrap();
        let agent_run_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO agent_run (id, repo_id, agent_task_id, subject, token_kind, harness, status, profile_id, profile_version) \
             VALUES ($1, $2, $3, 'alice', 'human', 'test', 'running', $4, $5)",
        )
        .bind(agent_run_id)
        .bind(repo_id.as_uuid())
        .bind(task_id)
        .bind(profile_id.to_string())
        .bind(profile_version)
        .execute(&pool)
        .await
        .expect("managed Agent Run fixture is inserted");
        let bound = evals.bind_agent_run(task_id, agent_run_id).await.unwrap();
        assert_eq!(bound.agent_run_id, Some(agent_run_id));
        let result = serde_json::json!({"outcome": "findings", "findings": []});
        let receipts = serde_json::json!([{"is_unknown": true, "provider_usage": null}]);
        evals
            .record_case_result(task_id, "completed", Some(&result), Some(&receipts), None, Some(8))
            .await
            .expect("the eval result and original receipts are stored");
        evals
            .record_case_result(task_id, "completed", Some(&result), None, None, None)
            .await
            .expect("a retried identical result is idempotent");
        assert!(evals
            .record_case_result(task_id, "completed", Some(&serde_json::json!({"outcome": "passed"})), None, None, None)
            .await
            .is_err());
        let report = serde_json::json!({"precision": 1.0, "recall": 1.0});
        evals.finish_run(eval_run_id, "completed", &report).await.unwrap();

        let stored = evals.list_cases(eval_run_id).await.unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].agent_run_id, Some(agent_run_id));
        assert_eq!(stored[0].usage_receipts, Some(receipts));
        assert_eq!(stored[0].result, Some(result));
        assert!(evals.finish_run(eval_run_id, "completed", &report).await.is_err());
    }
}
