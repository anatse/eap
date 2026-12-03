//! Durable rework task creation for failed verification.
//!
//! One failure observation is identified by a stable fingerprint.  Repeated
//! check-run delivery therefore returns the existing task, while a new source
//! SHA creates a new attempt.  This module never retries the external side
//! effect; it only records bounded evidence for an agent to inspect.

#[cfg(test)]
use crate::state::AppState;

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use common::{Error, Oid, RepoId};
use metadata::{AgentTask, AgentTaskPriority, AgentTaskRepository, CheckConclusion, CheckRun, CheckRunRepository};
use sha2::{Digest, Sha256};
use uuid::Uuid;

const MAX_EVIDENCE_BYTES: usize = 32 * 1024;

fn bounded_evidence(check: &CheckRun) -> serde_json::Value {
    let full = serde_json::json!({
        "check_id": check.id,
        "context": check.context,
        "summary": check.details.get("summary"),
        "details": check.details,
        "target_url": check.target_url,
        "annotations": check.annotations.iter().map(|annotation| serde_json::json!({
            "file": annotation.file_path,
            "line": annotation.line,
            "message": annotation.message,
        })).collect::<Vec<_>>(),
    });
    let encoded = serde_json::to_vec(&full).expect("JSON evidence is serializable");
    if encoded.len() <= MAX_EVIDENCE_BYTES {
        return full;
    }
    serde_json::json!({
        "check_id": check.id,
        "context": check.context,
        "summary": check.details.get("summary").and_then(serde_json::Value::as_str).unwrap_or("failure evidence exceeded the storage limit"),
        "target_url": check.target_url,
        "truncated": true,
        "original_bytes": encoded.len(),
    })
}

/// How many rework tasks in a row one check context of a repository may breed before the platform stops and
/// leaves it to a person. The repository can set its own number (`repo_rework_limit`).
pub const DEFAULT_REWORK_LIMIT: i64 = 3;

/// Ensures one rework task for a failed check.  `None` means the check is not a failure, or that the
/// repository's limit for the context is reached (the stop is recorded).  The returned task is the existing
/// task on a duplicate.
#[cfg(test)]
// Test fixtures deliberately assert by panicking and index their known response shape.
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
pub async fn ensure_for_check(state: &AppState, repo_id: RepoId, sha: &Oid, check: &CheckRun) -> Result<Option<AgentTask>, Error> {
    ensure(&state.db_pool, state.agent_tasks.as_ref(), repo_id, sha, check).await
}

pub async fn ensure(pool: &sqlx::PgPool, agent_tasks: &dyn AgentTaskRepository, repo_id: RepoId, sha: &Oid, check: &CheckRun) -> Result<Option<AgentTask>, Error> {
    if check.status != metadata::CheckStatus::Completed {
        return Ok(None);
    }
    if check.conclusion == Some(CheckConclusion::Success) {
        // A green result ends the run of failures of its context: the stop and the count start again, and the rework tasks of the
        // context nobody has taken up are done with it -- the failure they were made for is not the state of the repository any more.
        // A task an agent works on (`in_progress`) is left to its claimant, who completes or releases it.
        let mut tx = pool.begin().await.map_err(|error| Error::Other(format!("failed to begin the green result transaction: {error}")))?;
        sqlx::query("DELETE FROM agent_rework_stop WHERE repo_id = $1 AND context = $2").bind(repo_id.as_uuid()).bind(&check.context).execute(&mut *tx).await.map_err(|error| Error::Other(format!("failed to clear a rework stop: {error}")))?;
        let reason = format!("\n\nЗакрыта автоматически (superseded by green check): проверка {} прошла на commit {sha}, check {}.", check.context, check.id);
        let superseded: Vec<Uuid> = sqlx::query_scalar(
            "UPDATE agent_task t SET status = 'done', completed_at = now(), updated_at = now(), description = t.description || $3 \
               FROM agent_rework_task r WHERE r.task_id = t.id AND r.repo_id = $1 AND r.context = $2 AND t.status = 'open' \
           RETURNING t.id",
        ).bind(repo_id.as_uuid()).bind(&check.context).bind(&reason).fetch_all(&mut *tx).await.map_err(|error| Error::Other(format!("failed to close the superseded rework tasks: {error}")))?;
        if !superseded.is_empty() {
            metadata::cancel_pending_retries(&mut tx, &superseded).await.map_err(|error| Error::Other(format!("failed to cancel the retries of the superseded rework tasks: {error}")))?;
        }
        tx.commit().await.map_err(|error| Error::Other(format!("failed to commit the green result: {error}")))?;
        return Ok(None);
    }
    if check.conclusion != Some(CheckConclusion::Failure) {
        return Ok(None);
    }
    let source_ref = check.id.to_string();
    let fingerprint_input = format!("check:{repo_id}:{sha}:{}:{source_ref}", check.context);
    let fingerprint = format!("sha256:{}", URL_SAFE_NO_PAD.encode(Sha256::digest(fingerprint_input.as_bytes())));
    let evidence = bounded_evidence(check);
    let title = format!("Rework: {} on {}", check.context, sha);
    let description = format!("Исправить failure проверки {} для commit {}. Evidence сохранён в agent_rework_task; повторять внешний side effect вслепую нельзя.", check.context, sha);
    let mut tx = pool.begin().await.map_err(|error| Error::Other(format!("failed to begin rework task transaction: {error}")))?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))").bind(&fingerprint).execute(&mut *tx).await.map_err(|error| Error::Other(format!("failed to serialize rework task creation: {error}")))?;
    if let Some((task_id,)) = sqlx::query_as::<_, (Uuid,)>("SELECT task_id FROM agent_rework_task WHERE fingerprint = $1").bind(&fingerprint).fetch_optional(&mut *tx).await.map_err(|error| Error::Other(format!("failed to inspect rework task: {error}")))? {
        tx.commit().await.map_err(|error| Error::Other(format!("failed to commit duplicate rework lookup: {error}")))?;
        return agent_tasks.get(task_id).await.map(Some);
    }
    // The repository's limit counts the tasks this context bred since its last green result. Two failures
    // arriving together for one context are counted one after the other.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))").bind(format!("rework-limit:{repo_id}:{}", check.context)).execute(&mut *tx).await.map_err(|error| Error::Other(format!("failed to serialize the rework limit: {error}")))?;
    let limit: i64 = sqlx::query_scalar("SELECT max_consecutive::bigint FROM repo_rework_limit WHERE repo_id = $1").bind(repo_id.as_uuid()).fetch_optional(&mut *tx).await.map_err(|error| Error::Other(format!("failed to read the rework limit: {error}")))?.unwrap_or(DEFAULT_REWORK_LIMIT);
    let consecutive: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM agent_rework_task r WHERE r.repo_id = $1 AND r.context = $2 \
           AND r.created_at > COALESCE((SELECT max(c.updated_at) FROM mr_status_check c WHERE c.repo_id = $1 AND c.context = $2 AND c.conclusion = 'success'), '-infinity'::timestamptz)",
    ).bind(repo_id.as_uuid()).bind(&check.context).fetch_one(&mut *tx).await.map_err(|error| Error::Other(format!("failed to count rework tasks: {error}")))?;
    if consecutive >= limit {
        sqlx::query("INSERT INTO agent_rework_stop (repo_id, context, source_sha, consecutive) VALUES ($1, $2, $3, $4) ON CONFLICT (repo_id, context) DO UPDATE SET source_sha = EXCLUDED.source_sha, consecutive = EXCLUDED.consecutive, reached_at = now()")
            .bind(repo_id.as_uuid()).bind(&check.context).bind(sha.as_str()).bind(consecutive as i32).execute(&mut *tx).await.map_err(|error| Error::Other(format!("failed to record the rework stop: {error}")))?;
        tx.commit().await.map_err(|error| Error::Other(format!("failed to commit the rework stop: {error}")))?;
        return Ok(None);
    }
    let task_id = Uuid::new_v4();
    sqlx::query("INSERT INTO agent_task (id, repo_id, title, description, priority, author_subject, task_kind) VALUES ($1, $2, $3, $4, $5, $6, 'rework')")
        .bind(task_id).bind(repo_id.as_uuid()).bind(&title).bind(&description).bind(AgentTaskPriority::High.as_str()).bind("system:verification")
        .execute(&mut *tx).await.map_err(|error| Error::Other(format!("failed to create rework task: {error}")))?;
    sqlx::query("INSERT INTO agent_rework_task (task_id, repo_id, fingerprint, source_kind, source_ref, source_sha, context, evidence) VALUES ($1, $2, $3, 'check', $4, $5, $6, $7)")
        .bind(task_id).bind(repo_id.as_uuid()).bind(&fingerprint).bind(source_ref).bind(sha.as_str()).bind(&check.context).bind(&evidence)
        .execute(&mut *tx).await.map_err(|error| Error::Other(format!("failed to persist rework evidence: {error}")))?;
    tx.commit().await.map_err(|error| Error::Other(format!("failed to commit rework task: {error}")))?;
    agent_tasks.get(task_id).await.map(Some)
}

/// The check run repository the whole platform uses: recording a completed check run also makes its rework
/// task, so a check that failed through any path (the REST route, a validation run an agent started, the Dev
/// verification, a push check) has one. A failure of this step never fails the recording.
pub struct ReworkOnFailure {
    inner: std::sync::Arc<dyn CheckRunRepository>,
    pool: sqlx::PgPool,
    agent_tasks: std::sync::Arc<dyn AgentTaskRepository>,
}

impl ReworkOnFailure {
    pub fn new(inner: std::sync::Arc<dyn CheckRunRepository>, pool: sqlx::PgPool, agent_tasks: std::sync::Arc<dyn AgentTaskRepository>) -> Self {
        Self { inner, pool, agent_tasks }
    }
}

#[async_trait::async_trait]
impl CheckRunRepository for ReworkOnFailure {
    async fn upsert_check_run(&self, repo_id: RepoId, sha: &Oid, context: &str, status: metadata::CheckStatus, conclusion: Option<CheckConclusion>, details: serde_json::Value, target_url: Option<&str>, annotations: &[metadata::NewAnnotation]) -> Result<CheckRun, Error> {
        let check = self.inner.upsert_check_run(repo_id, sha, context, status, conclusion, details, target_url, annotations).await?;
        if let Err(error) = ensure(&self.pool, self.agent_tasks.as_ref(), repo_id, sha, &check).await {
            tracing::error!(%error, %repo_id, %sha, context = %check.context, "failed to make the rework task of a check run");
        }
        Ok(check)
    }

    async fn list_check_runs(&self, repo_id: RepoId, sha: &Oid) -> Result<Vec<CheckRun>, Error> {
        self.inner.list_check_runs(repo_id, sha).await
    }

    async fn list_check_runs_by_context_prefix(&self, repo_id: RepoId, prefix: &str) -> Result<Vec<CheckRun>, Error> {
        self.inner.list_check_runs_by_context_prefix(repo_id, prefix).await
    }
}

#[cfg(test)]
// Test fixtures deliberately assert by panicking and index their known response shape.
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn evidence_is_bounded_and_explicitly_marked_when_truncated() {
        let check = CheckRun {
            id: Uuid::new_v4(), repo_id: RepoId::generate(), sha: Oid::new("a".repeat(40)).unwrap(),
            context: "cargo/test".into(), status: metadata::CheckStatus::Completed,
            conclusion: Some(CheckConclusion::Failure), details: serde_json::json!({"summary": "x", "log": "x".repeat(100_000)}),
            target_url: None, annotations: vec![], created_at: chrono::Utc::now(), updated_at: chrono::Utc::now(),
        };
        let evidence = bounded_evidence(&check);
        assert_eq!(evidence["truncated"], true);
        assert!(serde_json::to_vec(&evidence).unwrap().len() < MAX_EVIDENCE_BYTES);
    }
}
