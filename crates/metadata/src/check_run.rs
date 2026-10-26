//! Check Run API storage (P2-8, `P2-T6, part 1`, `ARCHITECTURE.md`
//! §3.3/§4.2a). This crate owns `mr_status_check`/`check_annotation` rows;
//! `apps/server::check_runs` owns authorization and the inbound REST
//! surface — the same split every other metadata submodule uses for
//! policy/data versus enforcement/API.
//!
//! **Keyed by `(repo_id, sha, context)`, not by MR.** `ARCHITECTURE.md`'s
//! own ER design: the same SHA can be the head of several MRs or none —
//! a check result belongs to the commit. `upsert_check_run` is the whole
//! write path (no separate create/update split at this layer) — a
//! re-report for the same `(repo_id, sha, context)` (a CI job
//! transitioning `queued` → `completed`, or a retried webhook delivery
//! resending the same payload) replaces the row's state and its
//! annotation set wholesale, not accumulates a history.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Error, Oid, RepoId, Result};
use sqlx::PgPool;
use uuid::Uuid;

use crate::evidence;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckStatus {
    Queued,
    InProgress,
    Completed,
}

impl CheckStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            CheckStatus::Queued => "queued",
            CheckStatus::InProgress => "in_progress",
            CheckStatus::Completed => "completed",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "queued" => Ok(CheckStatus::Queued),
            "in_progress" => Ok(CheckStatus::InProgress),
            "completed" => Ok(CheckStatus::Completed),
            other => Err(Error::Other(format!("unknown mr_status_check.status {other:?} in a stored row"))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckConclusion {
    Success,
    Failure,
    Neutral,
    Cancelled,
    TimedOut,
    ActionRequired,
    Stale,
}

impl CheckConclusion {
    pub fn as_str(&self) -> &'static str {
        match self {
            CheckConclusion::Success => "success",
            CheckConclusion::Failure => "failure",
            CheckConclusion::Neutral => "neutral",
            CheckConclusion::Cancelled => "cancelled",
            CheckConclusion::TimedOut => "timed_out",
            CheckConclusion::ActionRequired => "action_required",
            CheckConclusion::Stale => "stale",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "success" => Ok(CheckConclusion::Success),
            "failure" => Ok(CheckConclusion::Failure),
            "neutral" => Ok(CheckConclusion::Neutral),
            "cancelled" => Ok(CheckConclusion::Cancelled),
            "timed_out" => Ok(CheckConclusion::TimedOut),
            "action_required" => Ok(CheckConclusion::ActionRequired),
            "stale" => Ok(CheckConclusion::Stale),
            other => Err(Error::Other(format!("unknown mr_status_check.conclusion {other:?} in a stored row"))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAnnotation {
    pub file_path: String,
    pub line: i32,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Annotation {
    pub file_path: String,
    pub line: i32,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CheckRun {
    pub id: Uuid,
    pub repo_id: RepoId,
    pub sha: Oid,
    pub context: String,
    pub status: CheckStatus,
    pub conclusion: Option<CheckConclusion>,
    pub details: serde_json::Value,
    pub target_url: Option<String>,
    pub annotations: Vec<Annotation>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[async_trait]
pub trait CheckRunRepository: Send + Sync {
    /// The entire write path — see this module's own doc for why
    /// `POST`/`PATCH` at the API layer both call this one method rather
    /// than a separate create/update split.
    #[allow(clippy::too_many_arguments)]
    async fn upsert_check_run(
        &self,
        repo_id: RepoId,
        sha: &Oid,
        context: &str,
        status: CheckStatus,
        conclusion: Option<CheckConclusion>,
        details: serde_json::Value,
        target_url: Option<&str>,
        annotations: &[NewAnnotation],
    ) -> Result<CheckRun>;

    /// Every check run reported against `sha`, most recently updated
    /// first — what a Merge Gate (P2-9) or an MR detail view reads.
    async fn list_check_runs(&self, repo_id: RepoId, sha: &Oid) -> Result<Vec<CheckRun>>;

    /// Check runs under a stable context prefix, across revisions. Used to
    /// distinguish missing evidence from evidence that only exists on an old SHA.
    async fn list_check_runs_by_context_prefix(&self, repo_id: RepoId, prefix: &str) -> Result<Vec<CheckRun>>;
}

pub struct PostgresCheckRunRepository {
    pool: PgPool,
}

impl PostgresCheckRunRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

type CheckRow = (Uuid, Uuid, String, String, String, Option<String>, serde_json::Value, Option<String>, DateTime<Utc>, DateTime<Utc>);
type AnnotationRow = (String, i32, String);

async fn load_annotations(pool: &PgPool, check_id: Uuid) -> Result<Vec<Annotation>> {
    let rows: Vec<AnnotationRow> = sqlx::query_as("SELECT file_path, line, message FROM check_annotation WHERE check_id = $1 ORDER BY file_path, line")
        .bind(check_id)
        .fetch_all(pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;
    Ok(rows.into_iter().map(|(file_path, line, message)| Annotation { file_path, line, message }).collect())
}

fn row_to_check_run(row: CheckRow, annotations: Vec<Annotation>) -> Result<CheckRun> {
    Ok(CheckRun {
        id: row.0,
        repo_id: RepoId::new(row.1),
        sha: Oid::new(row.2)?,
        context: row.3,
        status: CheckStatus::parse(&row.4)?,
        conclusion: row.5.as_deref().map(CheckConclusion::parse).transpose()?,
        details: row.6,
        target_url: row.7,
        annotations,
        created_at: row.8,
        updated_at: row.9,
    })
}

#[async_trait]
impl CheckRunRepository for PostgresCheckRunRepository {
    async fn upsert_check_run(
        &self,
        repo_id: RepoId,
        sha: &Oid,
        context: &str,
        status: CheckStatus,
        conclusion: Option<CheckConclusion>,
        details: serde_json::Value,
        target_url: Option<&str>,
        annotations: &[NewAnnotation],
    ) -> Result<CheckRun> {
        let mut tx = self.pool.begin().await.map_err(|e| Error::Other(e.to_string()))?;

        let row: CheckRow = sqlx::query_as(
            "INSERT INTO mr_status_check (repo_id, sha, context, status, conclusion, details_json, target_url) \
             VALUES ($1, $2, $3, $4, $5, $6, $7) \
             ON CONFLICT (repo_id, sha, context) DO UPDATE SET \
                 status = EXCLUDED.status, conclusion = EXCLUDED.conclusion, details_json = EXCLUDED.details_json, \
                 target_url = EXCLUDED.target_url, updated_at = now() \
             RETURNING id, repo_id, sha, context, status, conclusion, details_json, target_url, created_at, updated_at",
        )
        .bind(repo_id.as_uuid())
        .bind(sha.as_str())
        .bind(context)
        .bind(status.as_str())
        .bind(conclusion.map(|c| c.as_str()))
        .bind(&details)
        .bind(target_url)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;
        let check_id = row.0;

        // A fresh, complete snapshot of this check's findings -- replace,
        // not append (this module's own doc explains why).
        sqlx::query("DELETE FROM check_annotation WHERE check_id = $1").bind(check_id).execute(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        for a in annotations {
            sqlx::query("INSERT INTO check_annotation (check_id, file_path, line, message) VALUES ($1, $2, $3, $4)")
                .bind(check_id)
                .bind(&a.file_path)
                .bind(a.line)
                .bind(&a.message)
                .execute(&mut *tx)
                .await
                .map_err(|e| Error::Other(e.to_string()))?;
        }

        // evidence-graph REQ-EVG-002: a check that reaches `completed` is also a statement that stays. It is written in this transaction, so
        // the row and its evidence stand or fall together; `queued` and `in_progress` say nothing yet. Every caller of the platform's check
        // writing ends here (the REST route, the agent tools, the validators), so this is the one place that produces it. A second
        // completion is a second row: the first verdict is not touched.
        if status == CheckStatus::Completed {
            let (repository_change_id, agent_task_id) = evidence::links_of_commit(&mut *tx, repo_id, sha.as_str()).await?;
            evidence::record(
                &mut *tx,
                &evidence::NewEvidence {
                    repo_id,
                    subject_kind: evidence::SubjectKind::Commit,
                    subject_ref: sha.as_str().to_string(),
                    predicate_type: "check.completed".to_string(),
                    predicate: serde_json::json!({ "context": context, "conclusion": conclusion.map(|c| c.as_str()) }),
                    // The writing path does not say who posted the check, so the source is named by the table it enters through.
                    produced_by_kind: evidence::ProducerKind::ExternalSystem,
                    produced_by_id: "mr_status_check".to_string(),
                    repository_change_id,
                    agent_task_id,
                },
            )
            .await?;
        }

        tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;

        // Read back from the database rather than echoing the `annotations`
        // parameter -- the returned value must reflect what was actually
        // persisted (caught a real gap here: an earlier cut built this
        // from the input directly, which meant a broken DELETE above
        // would have gone unnoticed by any caller checking this method's
        // own return value, only surfacing on a *separate* `list_check_runs`
        // call).
        let stored_annotations = load_annotations(&self.pool, check_id).await?;
        row_to_check_run(row, stored_annotations)
    }

    async fn list_check_runs(&self, repo_id: RepoId, sha: &Oid) -> Result<Vec<CheckRun>> {
        let rows: Vec<CheckRow> = sqlx::query_as(
            "SELECT id, repo_id, sha, context, status, conclusion, details_json, target_url, created_at, updated_at \
             FROM mr_status_check WHERE repo_id = $1 AND sha = $2 ORDER BY updated_at DESC",
        )
        .bind(repo_id.as_uuid())
        .bind(sha.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;

        let mut result = Vec::with_capacity(rows.len());
        for row in rows {
            let annotations = load_annotations(&self.pool, row.0).await?;
            result.push(row_to_check_run(row, annotations)?);
        }
        Ok(result)
    }

    async fn list_check_runs_by_context_prefix(&self, repo_id: RepoId, prefix: &str) -> Result<Vec<CheckRun>> {
        let rows: Vec<CheckRow> = sqlx::query_as(
            "SELECT DISTINCT ON (context) id, repo_id, sha, context, status, conclusion, details_json, target_url, created_at, updated_at \
             FROM mr_status_check WHERE repo_id = $1 AND context LIKE $2 ORDER BY context, updated_at DESC, created_at DESC",
        )
        .bind(repo_id.as_uuid())
        .bind(format!("{prefix}%"))
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;
        let mut result = Vec::with_capacity(rows.len());
        for row in rows {
            let annotations = load_annotations(&self.pool, row.0).await?;
            result.push(row_to_check_run(row, annotations)?);
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn make_repo(pool: &PgPool) -> RepoId {
        let repo_id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id.as_uuid())
            .bind(format!("repo-{repo_id}"))
            .bind(format!("/tmp/repo-{repo_id}"))
            .execute(pool)
            .await
            .unwrap();
        repo_id
    }

    fn a_sha() -> Oid {
        Oid::new("a".repeat(40)).unwrap()
    }

    /// What the evidence index holds about a commit, oldest first: the type, the body, and the change it is linked to.
    async fn evidence_of(pool: &PgPool, repo_id: RepoId, sha: &Oid) -> Vec<(String, serde_json::Value, Option<Uuid>)> {
        sqlx::query_as("SELECT predicate_type, predicate, repository_change_id FROM evidence WHERE repo_id = $1 AND subject_ref = $2 ORDER BY produced_at, id")
            .bind(repo_id.as_uuid())
            .bind(sha.as_str())
            .fetch_all(pool)
            .await
            .unwrap()
    }

    async fn report(repo: &PostgresCheckRunRepository, repo_id: RepoId, sha: &Oid, status: CheckStatus, conclusion: Option<CheckConclusion>) {
        repo.upsert_check_run(repo_id, sha, "ci/test", status, conclusion, serde_json::json!({}), None, &[]).await.unwrap();
    }

    /// evidence-graph REQ-EVG-002: only a completed check says something; a second completion is a second row and leaves the first alone.
    #[tokio::test]
    async fn a_completed_check_leaves_evidence_and_an_unfinished_one_does_not() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repo = PostgresCheckRunRepository::new(pool.clone());
        let sha = a_sha();

        report(&repo, repo_id, &sha, CheckStatus::Queued, None).await;
        report(&repo, repo_id, &sha, CheckStatus::InProgress, None).await;
        assert!(evidence_of(&pool, repo_id, &sha).await.is_empty(), "queued and in_progress produce nothing");

        report(&repo, repo_id, &sha, CheckStatus::Completed, Some(CheckConclusion::Failure)).await;
        let first = evidence_of(&pool, repo_id, &sha).await;
        assert_eq!(first, vec![("check.completed".to_string(), serde_json::json!({ "context": "ci/test", "conclusion": "failure" }), None)]);

        // The same check runs again and finishes with another verdict.
        report(&repo, repo_id, &sha, CheckStatus::Queued, None).await;
        report(&repo, repo_id, &sha, CheckStatus::Completed, Some(CheckConclusion::Success)).await;
        let both = evidence_of(&pool, repo_id, &sha).await;
        assert_eq!(both.len(), 2, "the second completion is a new row, and the rerun's `queued` added none");
        assert_eq!(both[0], first[0], "the first verdict is as it was");
        assert_eq!(both[1].1, serde_json::json!({ "context": "ci/test", "conclusion": "success" }));
        // The source table works as before: one row, holding the latest state.
        let rows = repo.list_check_runs(repo_id, &sha).await.unwrap();
        assert_eq!((rows.len(), rows[0].conclusion), (1, Some(CheckConclusion::Success)));
    }

    /// The evidence is written on the connection of the check's own transaction. A pool of one connection cannot serve a second writer
    /// while that transaction is open, so a write made outside the transaction fails here instead of passing by luck.
    #[tokio::test]
    async fn the_evidence_is_written_in_the_transaction_of_the_check() {
        let shared = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&shared).await;
        let single = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .acquire_timeout(std::time::Duration::from_secs(3))
            .connect_with((*shared.connect_options()).clone())
            .await
            .unwrap();
        let repo = PostgresCheckRunRepository::new(single);
        let sha = a_sha();
        report(&repo, repo_id, &sha, CheckStatus::Completed, Some(CheckConclusion::Success)).await;
        assert_eq!(evidence_of(&shared, repo_id, &sha).await.len(), 1);
    }

    /// EVG-D8: the evidence of a commit that the platform recorded for a change carries the change and the task; a commit nobody recorded
    /// still gets its evidence, with no link.
    #[tokio::test]
    async fn the_evidence_of_a_recorded_commit_carries_its_change_and_task() {
        use crate::agent_task::{AgentTaskRepository, PostgresAgentTaskRepository};
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let spec_repo = make_repo(&pool).await;
        let (system_id, spec_change_id, repository_change_id, spec_task_id) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')").bind(system_id).bind(format!("evidence-system-{system_id}")).bind(format!("ev_{}", &system_id.simple().to_string()[..16])).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)").bind(spec_repo.as_uuid()).bind(system_id).bind("a".repeat(40)).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'evidence-links', $4)").bind(spec_change_id).bind(system_id).bind(spec_repo.as_uuid()).bind("a".repeat(40)).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_change_task (id, spec_change_id, section, number, text, done, position) VALUES ($1, $2, 'Plan', '1.1', 'Do it (Sonnet; REQ-X-001)', false, 0)").bind(spec_task_id).bind(spec_change_id).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'PLANNED')").bind(repository_change_id).bind(spec_change_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        let task = PostgresAgentTaskRepository::new(pool.clone()).adopt(spec_change_id, repository_change_id, repo_id, "evidence-links", "adopter", &[spec_task_id]).await.unwrap().remove(0);
        let recorded = Oid::new("c".repeat(40)).unwrap();
        sqlx::query("INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, repository_change_id, agent_task_id, commit_sha) VALUES ($1, 'agent', 'agent', 'propose_file_change', 'branch', $2, $3, $4)")
            .bind(repo_id.as_uuid())
            .bind(repository_change_id)
            .bind(task.id)
            .bind(recorded.as_str())
            .execute(&pool)
            .await
            .unwrap();
        let repo = PostgresCheckRunRepository::new(pool.clone());
        let unrecorded = a_sha();
        report(&repo, repo_id, &recorded, CheckStatus::Completed, Some(CheckConclusion::Success)).await;
        report(&repo, repo_id, &unrecorded, CheckStatus::Completed, Some(CheckConclusion::Success)).await;

        let linked: (Option<Uuid>, Option<Uuid>) = sqlx::query_as("SELECT repository_change_id, agent_task_id FROM evidence WHERE repo_id = $1 AND subject_ref = $2").bind(repo_id.as_uuid()).bind(recorded.as_str()).fetch_one(&pool).await.unwrap();
        assert_eq!(linked, (Some(repository_change_id), Some(task.id)));
        assert_eq!(evidence_of(&pool, repo_id, &unrecorded).await.iter().map(|row| row.2).collect::<Vec<_>>(), vec![None], "a commit nobody recorded keeps its evidence, unlinked");
    }

    #[tokio::test]
    async fn upsert_then_list_round_trips_with_annotations() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repo = PostgresCheckRunRepository::new(pool);
        let sha = a_sha();

        let annotations = vec![NewAnnotation { file_path: "src/main.rs".to_string(), line: 42, message: "unused variable".to_string() }];
        let created = repo
            .upsert_check_run(
                repo_id,
                &sha,
                "jenkins/build",
                CheckStatus::Completed,
                Some(CheckConclusion::Failure),
                serde_json::json!({ "summary": "1 test failed" }),
                Some("https://ci.example.com/build/1"),
                &annotations,
            )
            .await
            .unwrap();
        assert_eq!(created.status, CheckStatus::Completed);
        assert_eq!(created.conclusion, Some(CheckConclusion::Failure));
        assert_eq!(created.annotations.len(), 1);
        assert_eq!(created.annotations[0].line, 42);

        let listed = repo.list_check_runs(repo_id, &sha).await.unwrap();
        assert_eq!(listed, vec![created]);
    }

    #[tokio::test]
    async fn reporting_the_same_context_again_updates_in_place_not_a_second_row() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repo = PostgresCheckRunRepository::new(pool);
        let sha = a_sha();

        let first =
            repo.upsert_check_run(repo_id, &sha, "jenkins/build", CheckStatus::Queued, None, serde_json::json!({}), None, &[]).await.unwrap();
        assert_eq!(first.status, CheckStatus::Queued);
        assert!(first.conclusion.is_none());

        let second = repo
            .upsert_check_run(repo_id, &sha, "jenkins/build", CheckStatus::Completed, Some(CheckConclusion::Success), serde_json::json!({"ok": true}), None, &[])
            .await
            .unwrap();
        assert_eq!(second.id, first.id, "the same (repo, sha, context) reported again must update the same row");
        assert_eq!(second.status, CheckStatus::Completed);
        assert_eq!(second.conclusion, Some(CheckConclusion::Success));

        let listed = repo.list_check_runs(repo_id, &sha).await.unwrap();
        assert_eq!(listed.len(), 1, "queued-then-completed for the same context should still be exactly one row: {listed:?}");
    }

    #[tokio::test]
    async fn a_second_report_replaces_annotations_wholesale_not_appends() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repo = PostgresCheckRunRepository::new(pool);
        let sha = a_sha();

        let first_annotations = vec![NewAnnotation { file_path: "a.rs".to_string(), line: 1, message: "first".to_string() }];
        repo.upsert_check_run(repo_id, &sha, "ci/lint", CheckStatus::Completed, Some(CheckConclusion::Failure), serde_json::json!({}), None, &first_annotations)
            .await
            .unwrap();

        let second_annotations = vec![NewAnnotation { file_path: "b.rs".to_string(), line: 2, message: "second".to_string() }];
        let updated = repo
            .upsert_check_run(repo_id, &sha, "ci/lint", CheckStatus::Completed, Some(CheckConclusion::Success), serde_json::json!({}), None, &second_annotations)
            .await
            .unwrap();

        assert_eq!(updated.annotations.len(), 1, "the old annotation should be gone, not accumulated: {:?}", updated.annotations);
        assert_eq!(updated.annotations[0].file_path, "b.rs");
    }

    #[tokio::test]
    async fn different_contexts_on_the_same_sha_are_independent_rows() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repo = PostgresCheckRunRepository::new(pool);
        let sha = a_sha();

        repo.upsert_check_run(repo_id, &sha, "jenkins/build", CheckStatus::Completed, Some(CheckConclusion::Success), serde_json::json!({}), None, &[]).await.unwrap();
        repo.upsert_check_run(repo_id, &sha, "argocd/deploy", CheckStatus::Completed, Some(CheckConclusion::Success), serde_json::json!({}), None, &[]).await.unwrap();

        let listed = repo.list_check_runs(repo_id, &sha).await.unwrap();
        assert_eq!(listed.len(), 2, "two distinct contexts on the same commit are two real checks, not one: {listed:?}");
    }

    #[tokio::test]
    async fn listing_checks_for_an_unknown_sha_is_an_empty_list_not_an_error() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let repo = PostgresCheckRunRepository::new(pool);
        assert_eq!(repo.list_check_runs(repo_id, &a_sha()).await.unwrap(), vec![]);
    }
}
