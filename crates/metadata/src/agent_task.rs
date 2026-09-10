//! `AGENT_TASK` (backlog item 9, `tasks/impr_and_errors.md`'s own
//! "Наброски" list): "Планирование задач для агентов" -- scoped down
//! (explicit decision, not the doc's own ambiguous one-liner) to a flat,
//! repo-scoped task queue, not a dependency graph or automatic
//! decomposition. The one property this whole module exists to
//! guarantee: **two agents racing to pick up the same task never both
//! succeed** -- [`AgentTaskRepository::claim`] is a single atomic SQL
//! `UPDATE ... WHERE status = 'open'`, so the race is resolved by
//! Postgres's own row-level locking, not by any check-then-act sequence
//! this crate would have to get right itself.
//!
//! State machine: `open -> in_progress -> {done, cancelled}`, plus
//! `in_progress -> open` (`release`, an agent giving up without
//! finishing). `release`/`complete` both require the caller to be the
//! same subject recorded in `claimed_by` -- one agent can never
//! complete or release another's claim out from under it. `cancel` has
//! no such restriction (a human/admin should be able to cancel any
//! non-terminal task regardless of who claimed it).

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Error, RepoId, Result};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentTaskStatus {
    Open,
    InProgress,
    Done,
    Cancelled,
}

impl AgentTaskStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            AgentTaskStatus::Open => "open",
            AgentTaskStatus::InProgress => "in_progress",
            AgentTaskStatus::Done => "done",
            AgentTaskStatus::Cancelled => "cancelled",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "open" => Ok(AgentTaskStatus::Open),
            "in_progress" => Ok(AgentTaskStatus::InProgress),
            "done" => Ok(AgentTaskStatus::Done),
            "cancelled" => Ok(AgentTaskStatus::Cancelled),
            other => Err(Error::Other(format!("unknown agent_task.status {other:?} in a stored row"))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentTaskPriority {
    Low,
    Normal,
    High,
    Urgent,
}

impl AgentTaskPriority {
    pub fn as_str(&self) -> &'static str {
        match self {
            AgentTaskPriority::Low => "low",
            AgentTaskPriority::Normal => "normal",
            AgentTaskPriority::High => "high",
            AgentTaskPriority::Urgent => "urgent",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "low" => Ok(AgentTaskPriority::Low),
            "normal" => Ok(AgentTaskPriority::Normal),
            "high" => Ok(AgentTaskPriority::High),
            "urgent" => Ok(AgentTaskPriority::Urgent),
            other => Err(Error::Other(format!("unknown agent_task.priority {other:?} in a stored row"))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentTask {
    pub id: Uuid,
    pub repo_id: RepoId,
    pub title: String,
    pub description: String,
    pub status: AgentTaskStatus,
    pub priority: AgentTaskPriority,
    pub claimed_by: Option<String>,
    pub claimed_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub author_subject: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// Present for tasks adopted from one OpenSpec change; NULL for a
    /// manually-created queue item.
    pub spec_change_task_id: Option<Uuid>,
    /// Present together with `spec_change_task_id` and identifies the
    /// implementation repository's execution row.
    pub repository_change_id: Option<Uuid>,
    /// Backlog item 10 (tasks/improve_25-08.md): present for a task tied
    /// to one specific merge request -- a reviewer's concrete follow-up,
    /// not just a comment. `merge_requests::evaluate_merge_gate_for`
    /// refuses to merge while any non-terminal task here still names it.
    pub merge_request_id: Option<Uuid>,
}

#[async_trait]
pub trait AgentTaskRepository: Send + Sync {
    #[allow(clippy::too_many_arguments)]
    async fn create(
        &self,
        id: Uuid,
        repo_id: RepoId,
        title: &str,
        description: &str,
        priority: AgentTaskPriority,
        author_subject: &str,
        merge_request_id: Option<Uuid>,
        // `agent-writes-carry-their-trace`: attaches this task to a
        // repository change (the standing `operations` one, for ad-hoc
        // agent work). `None` for an ordinary queue task. Such a task has
        // `repository_change_id` set but no `spec_change_task_id` -- the
        // `0101` CHECK and `validate_artifact_trace`'s kind branch allow
        // exactly that.
        repository_change_id: Option<Uuid>,
    ) -> Result<AgentTask>;

    /// Idempotently adopts every source task of one repository change into
    /// the repo-scoped queue. The unique pair in the database means a
    /// repeated adoption or a concurrent retry cannot duplicate work.
    async fn adopt(
        &self,
        spec_change_id: Uuid,
        repository_change_id: Uuid,
        repo_id: RepoId,
        change_slug: &str,
        author_subject: &str,
    ) -> Result<Vec<AgentTask>>;

    async fn get(&self, id: Uuid) -> Result<AgentTask>;

    /// `status` narrows to one state; `None` lists every task on this
    /// repo regardless of state. Newest first.
    async fn list_for_repo(&self, repo_id: RepoId, status: Option<AgentTaskStatus>) -> Result<Vec<AgentTask>>;

    /// Backlog item 10 (tasks/improve_25-08.md): every task linked to one
    /// merge request, any status, newest first -- backs both the MR detail
    /// page's own Tasks tab and `merge_requests::evaluate_merge_gate_for`'s
    /// "don't merge while a linked task is still open" check. Deliberately
    /// not repo-scoped (a `merge_request_id` already names one repo
    /// unambiguously); callers that need repo-scoping do it themselves.
    async fn list_for_merge_request(&self, merge_request_id: Uuid) -> Result<Vec<AgentTask>>;

    /// Title/description/priority only -- allowed in any state (unlike
    /// `MergeRequestRepository::update_fields`, there's no "this stops
    /// being editable once claimed" invariant worth enforcing here: an
    /// agent mid-task might legitimately need its own description
    /// corrected).
    async fn update_fields(&self, id: Uuid, title: Option<&str>, description: Option<&str>, priority: Option<AgentTaskPriority>) -> Result<AgentTask>;

    /// `open -> in_progress`. Atomic CAS: `Conflict` if not `open`
    /// (including "someone else already claimed it" as its own,
    /// specifically-worded case).
    async fn claim(&self, id: Uuid, claimant: &str) -> Result<AgentTask>;

    /// `in_progress -> open`, clearing `claimed_by`/`claimed_at`.
    /// `Conflict` if not `in_progress`, or if `claimed_by` isn't
    /// `claimant` (only the current claimant may release their own
    /// claim).
    async fn release(&self, id: Uuid, claimant: &str) -> Result<AgentTask>;

    /// `in_progress -> done`, setting `completed_at`. Same `claimant`
    /// restriction as [`Self::release`].
    async fn complete(&self, id: Uuid, claimant: &str) -> Result<AgentTask>;

    /// `{open, in_progress} -> cancelled`. No claimant restriction --
    /// see this module's own doc.
    async fn cancel(&self, id: Uuid) -> Result<AgentTask>;

    async fn delete(&self, id: Uuid) -> Result<()>;
}

pub struct PostgresAgentTaskRepository {
    pool: PgPool,
}

impl PostgresAgentTaskRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

type Row = (
    Uuid,
    Uuid,
    String,
    String,
    String,
    String,
    Option<String>,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
    String,
    DateTime<Utc>,
    DateTime<Utc>,
    Option<Uuid>,
    Option<Uuid>,
    Option<Uuid>,
);

fn row_to_task(row: Row) -> Result<AgentTask> {
    Ok(AgentTask {
        id: row.0,
        repo_id: RepoId::new(row.1),
        title: row.2,
        description: row.3,
        status: AgentTaskStatus::parse(&row.4)?,
        priority: AgentTaskPriority::parse(&row.5)?,
        claimed_by: row.6,
        claimed_at: row.7,
        completed_at: row.8,
        author_subject: row.9,
        created_at: row.10,
        updated_at: row.11,
        spec_change_task_id: row.12,
        repository_change_id: row.13,
        merge_request_id: row.14,
    })
}

const TASK_COLUMNS: &str = "id, repo_id, title, description, status, priority, claimed_by, claimed_at, completed_at, author_subject, created_at, updated_at, spec_change_task_id, repository_change_id, merge_request_id";

/// Disambiguates a failed state-changing CAS: does the row not exist at
/// all, is it in the wrong state, or (for `release`/`complete`) is it
/// claimed by someone other than `actor`? Mirrors
/// `merge_request::not_found_or_conflict`'s own reasoning, extended with
/// the claimant check the other two state-changing calls here also need.
async fn claim_conflict_reason(pool: &PgPool, id: Uuid, actor: &str, action: &str) -> Error {
    let row: sqlx::Result<Option<(String, Option<String>)>> =
        sqlx::query_as("SELECT status, claimed_by FROM agent_task WHERE id = $1").bind(id).fetch_optional(pool).await;
    match row {
        Ok(Some((status, claimed_by))) if status == "in_progress" && claimed_by.as_deref() != Some(actor) => {
            Error::Conflict(format!("agent task {id} is claimed by someone else"))
        }
        Ok(Some((status, _))) => Error::Conflict(format!("agent task {id} cannot {action} from its current state ({status})")),
        Ok(None) => Error::NotFound(format!("agent task {id}")),
        Err(e) => Error::Other(e.to_string()),
    }
}

#[async_trait]
impl AgentTaskRepository for PostgresAgentTaskRepository {
    async fn create(
        &self,
        id: Uuid,
        repo_id: RepoId,
        title: &str,
        description: &str,
        priority: AgentTaskPriority,
        author_subject: &str,
        merge_request_id: Option<Uuid>,
        repository_change_id: Option<Uuid>,
    ) -> Result<AgentTask> {
        let query = format!("INSERT INTO agent_task (id, repo_id, title, description, priority, author_subject, merge_request_id, repository_change_id) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
             RETURNING {TASK_COLUMNS}");
        let row: Row = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(id)
            .bind(repo_id.as_uuid())
            .bind(title)
            .bind(description)
            .bind(priority.as_str())
            .bind(author_subject)
            .bind(merge_request_id)
            .bind(repository_change_id)
            .fetch_one(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        row_to_task(row)
    }

    async fn adopt(
        &self,
        spec_change_id: Uuid,
        repository_change_id: Uuid,
        repo_id: RepoId,
        change_slug: &str,
        author_subject: &str,
    ) -> Result<Vec<AgentTask>> {
        let insert = "INSERT INTO agent_task (id, repo_id, title, description, priority, status, completed_at, author_subject, spec_change_task_id, repository_change_id) \
             SELECT gen_random_uuid(), $3, \
                    'Implement OpenSpec task ' || COALESCE(sct.number, 'item') || \
                    CASE WHEN sct.text = '' THEN '' ELSE ': ' || left(regexp_replace(sct.text, '\\s+', ' ', 'g'), 180) END, \
                    'Adopted from OpenSpec change ' || $4 || ': ' || sct.text, \
                    'normal', CASE WHEN sct.done THEN 'done' ELSE 'open' END, CASE WHEN sct.done THEN now() ELSE NULL END, $5, sct.id, $2 \
             FROM spec_change_task sct \
             WHERE sct.spec_change_id = $1 \
             ON CONFLICT (spec_change_task_id, repository_change_id) \
             WHERE spec_change_task_id IS NOT NULL AND repository_change_id IS NOT NULL DO NOTHING";
        sqlx::query(insert)
            .bind(spec_change_id)
            .bind(repository_change_id)
            .bind(repo_id.as_uuid())
            .bind(change_slug)
            .bind(author_subject)
            .execute(&self.pool)
            .await
            .map_err(|e| Error::Other(format!("failed to adopt OpenSpec tasks: {e}")))?;

        // Adoption is also a reconciliation boundary. A task may have been
        // adopted before its source checklist was checked off; on a retry we
        // must materialize that durable fact without reopening a task that is
        // already done (or interrupting one currently claimed by an agent).
        sqlx::query(
            "UPDATE agent_task at
             SET status = 'done', completed_at = COALESCE(at.completed_at, now()), updated_at = now()
             FROM spec_change_task sct
             WHERE at.spec_change_task_id = sct.id
               AND at.repository_change_id = $1
               AND at.status = 'open'
               AND sct.done",
        )
        .bind(repository_change_id)
        .execute(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to reconcile adopted OpenSpec tasks: {e}")))?;

        let query = format!("SELECT {TASK_COLUMNS} FROM agent_task WHERE repository_change_id = $1 ORDER BY created_at, id");
        let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(repository_change_id)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| Error::Other(format!("failed to read adopted OpenSpec tasks: {e}")))?;
        rows.into_iter().map(row_to_task).collect()
    }

    async fn get(&self, id: Uuid) -> Result<AgentTask> {
        let query = format!("SELECT {TASK_COLUMNS} FROM agent_task WHERE id = $1");
        let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query)).bind(id).fetch_optional(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        row_to_task(row.ok_or_else(|| Error::NotFound(format!("agent task {id}")))?)
    }

    async fn list_for_repo(&self, repo_id: RepoId, status: Option<AgentTaskStatus>) -> Result<Vec<AgentTask>> {
        let rows: Vec<Row> = match status {
            Some(s) => {
                let query = format!("SELECT {TASK_COLUMNS} FROM agent_task WHERE repo_id = $1 AND status = $2 ORDER BY created_at DESC");
                sqlx::query_as(sqlx::AssertSqlSafe(query)).bind(repo_id.as_uuid()).bind(s.as_str()).fetch_all(&self.pool).await
            }
            None => {
                let query = format!("SELECT {TASK_COLUMNS} FROM agent_task WHERE repo_id = $1 ORDER BY created_at DESC");
                sqlx::query_as(sqlx::AssertSqlSafe(query)).bind(repo_id.as_uuid()).fetch_all(&self.pool).await
            }
        }
        .map_err(|e| Error::Other(e.to_string()))?;
        rows.into_iter().map(row_to_task).collect()
    }

    async fn list_for_merge_request(&self, merge_request_id: Uuid) -> Result<Vec<AgentTask>> {
        let query = format!("SELECT {TASK_COLUMNS} FROM agent_task WHERE merge_request_id = $1 ORDER BY created_at DESC");
        let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(merge_request_id)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        rows.into_iter().map(row_to_task).collect()
    }

    async fn update_fields(&self, id: Uuid, title: Option<&str>, description: Option<&str>, priority: Option<AgentTaskPriority>) -> Result<AgentTask> {
        let query = format!("UPDATE agent_task SET title = COALESCE($2, title), description = COALESCE($3, description), \
             priority = COALESCE($4, priority), updated_at = now() \
             WHERE id = $1 \
             RETURNING {TASK_COLUMNS}");
        let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(id)
            .bind(title)
            .bind(description)
            .bind(priority.map(|p| p.as_str()))
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        row_to_task(row.ok_or_else(|| Error::NotFound(format!("agent task {id}")))?)
    }

    async fn claim(&self, id: Uuid, claimant: &str) -> Result<AgentTask> {
        let query = format!("UPDATE agent_task SET status = 'in_progress', claimed_by = $2, claimed_at = now(), updated_at = now() \
             WHERE id = $1 AND status = 'open' \
             RETURNING {TASK_COLUMNS}");
        let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query)).bind(id).bind(claimant).fetch_optional(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        match row {
            Some(row) => row_to_task(row),
            None => Err(claim_conflict_reason(&self.pool, id, claimant, "be claimed").await),
        }
    }

    async fn release(&self, id: Uuid, claimant: &str) -> Result<AgentTask> {
        let query = format!("UPDATE agent_task SET status = 'open', claimed_by = NULL, claimed_at = NULL, updated_at = now() \
             WHERE id = $1 AND status = 'in_progress' AND claimed_by = $2 \
             RETURNING {TASK_COLUMNS}");
        let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query)).bind(id).bind(claimant).fetch_optional(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        match row {
            Some(row) => row_to_task(row),
            None => Err(claim_conflict_reason(&self.pool, id, claimant, "be released").await),
        }
    }

    async fn complete(&self, id: Uuid, claimant: &str) -> Result<AgentTask> {
        let query = format!("UPDATE agent_task SET status = 'done', completed_at = now(), updated_at = now() \
             WHERE id = $1 AND status = 'in_progress' AND claimed_by = $2 \
             RETURNING {TASK_COLUMNS}");
        let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query)).bind(id).bind(claimant).fetch_optional(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        match row {
            Some(row) => row_to_task(row),
            None => Err(claim_conflict_reason(&self.pool, id, claimant, "be completed").await),
        }
    }

    async fn cancel(&self, id: Uuid) -> Result<AgentTask> {
        let query = format!("UPDATE agent_task SET status = 'cancelled', updated_at = now() \
             WHERE id = $1 AND status IN ('open', 'in_progress') \
             RETURNING {TASK_COLUMNS}");
        let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query)).bind(id).fetch_optional(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        match row {
            Some(row) => row_to_task(row),
            // A missing actor is safe here: the CAS above already
            // accepts every state `claim_conflict_reason`'s own
            // claimant-mismatch branch could otherwise fire for
            // (`open`, `in_progress`), so reaching this arm means the
            // real row is `done`/`cancelled` -- always the plain
            // state-conflict message, actor unused.
            None => Err(claim_conflict_reason(&self.pool, id, "", "be cancelled").await),
        }
    }

    async fn delete(&self, id: Uuid) -> Result<()> {
        let result = sqlx::query("DELETE FROM agent_task WHERE id = $1").bind(id).execute(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        if result.rows_affected() == 0 {
            return Err(Error::NotFound(format!("agent task {id}")));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn make_repo(pool: &PgPool) -> RepoId {
        let id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(id.as_uuid())
            .bind(format!("repo-{id}"))
            .bind(format!("/tmp/repo-{id}"))
            .execute(pool)
            .await
            .unwrap();
        id
    }

    async fn make_merge_request(pool: &PgPool, repo_id: RepoId) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO merge_request (id, target_repo_id, target_branch, source_repo_id, source_branch, title, author_subject) \
             VALUES ($1, $2, 'main', $2, 'feature', 'Title', 'alice')",
        )
        .bind(id)
        .bind(repo_id.as_uuid())
        .execute(pool)
        .await
        .unwrap();
        id
    }

    #[tokio::test]
    async fn adopt_is_idempotent_and_keeps_both_traceability_links() {
        let pool = test_support::ephemeral_db_pool().await;
        let implementation_repo = make_repo(&pool).await;
        let spec_repo = make_repo(&pool).await;
        let system_id = Uuid::new_v4();
        let spec_change_id = Uuid::new_v4();
        let repository_change_id = Uuid::new_v4();
        let source_task_one = Uuid::new_v4();
        let source_task_two = Uuid::new_v4();

        sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')")
            .bind(system_id)
            .bind(format!("adoption-system-{system_id}"))
            .bind(format!("adopt_{}", &system_id.simple().to_string()[..16]))
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)")
            .bind(spec_repo.as_uuid())
            .bind(system_id)
            .bind("a".repeat(40))
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, $4, $5)")
            .bind(spec_change_id)
            .bind(system_id)
            .bind(spec_repo.as_uuid())
            .bind("adopt-change")
            .bind("a".repeat(40))
            .execute(&pool)
            .await
            .unwrap();
        for (task_id, number, text) in [(source_task_one, "1.1", "Implement the API"), (source_task_two, "1.2", "Add the regression test")] {
            sqlx::query("INSERT INTO spec_change_task (id, spec_change_id, section, number, text, done, position) VALUES ($1, $2, $3, $4, $5, false, $6)")
                .bind(task_id)
                .bind(spec_change_id)
                .bind("Implementation")
                .bind(number)
                .bind(text)
                .bind(if number == "1.1" { 0 } else { 1 })
                .execute(&pool)
                .await
                .unwrap();
        }
        sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'PLANNED')")
            .bind(repository_change_id)
            .bind(spec_change_id)
            .bind(implementation_repo.as_uuid())
            .execute(&pool)
            .await
            .unwrap();

        let tasks = PostgresAgentTaskRepository::new(pool.clone());
        let adopted = tasks.adopt(spec_change_id, repository_change_id, implementation_repo, "adopt-change", "agent-a").await.unwrap();
        assert_eq!(adopted.len(), 2);
        assert!(adopted.iter().all(|task| task.status == AgentTaskStatus::Open && task.spec_change_task_id.is_some() && task.repository_change_id == Some(repository_change_id)));
        let first_ids: Vec<Uuid> = adopted.iter().map(|task| task.id).collect();

        let repeated = tasks.adopt(spec_change_id, repository_change_id, implementation_repo, "adopt-change", "agent-a").await.unwrap();
        let repeated_ids: Vec<Uuid> = repeated.iter().map(|task| task.id).collect();
        assert_eq!(repeated_ids, first_ids, "re-adoption must not duplicate queue rows");

        let claimed = tasks.claim(first_ids[0], "agent-a").await.unwrap();
        assert_eq!(claimed.spec_change_task_id, adopted[0].spec_change_task_id);
        assert_eq!(tasks.complete(first_ids[0], "agent-a").await.unwrap().status, AgentTaskStatus::Done);
    }

    #[tokio::test]
    async fn adoption_preserves_done_source_tasks_and_reconciles_existing_open_rows() {
        let pool = test_support::ephemeral_db_pool().await;
        let implementation_repo = make_repo(&pool).await;
        let spec_repo = make_repo(&pool).await;
        let system_id = Uuid::new_v4();
        let spec_change_id = Uuid::new_v4();
        let repository_change_id = Uuid::new_v4();
        let source_task_id = Uuid::new_v4();

        sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')")
            .bind(system_id).bind(format!("adoption-sync-{system_id}")).bind(system_id.simple().to_string()).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', 'sha')")
            .bind(spec_repo.as_uuid()).bind(system_id).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'adoption-sync', 'sha')")
            .bind(spec_change_id).bind(system_id).bind(spec_repo.as_uuid()).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_change_task (id, spec_change_id, section, number, text, done, position) VALUES ($1, $2, 'Implementation', '1.1', 'Sync task', false, 0)")
            .bind(source_task_id).bind(spec_change_id).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'PLANNED')")
            .bind(repository_change_id).bind(spec_change_id).bind(implementation_repo.as_uuid()).execute(&pool).await.unwrap();

        let tasks = PostgresAgentTaskRepository::new(pool.clone());
        let first = tasks.adopt(spec_change_id, repository_change_id, implementation_repo, "adoption-sync", "agent-a").await.unwrap();
        assert_eq!(first[0].status, AgentTaskStatus::Open);
        sqlx::query("UPDATE spec_change_task SET done = true WHERE id = $1").bind(source_task_id).execute(&pool).await.unwrap();
        let reconciled = tasks.adopt(spec_change_id, repository_change_id, implementation_repo, "adoption-sync", "agent-a").await.unwrap();
        assert_eq!(reconciled[0].status, AgentTaskStatus::Done);
        assert!(reconciled[0].completed_at.is_some());
        let repeated = tasks.adopt(spec_change_id, repository_change_id, implementation_repo, "adoption-sync", "agent-a").await.unwrap();
        assert_eq!(repeated[0].status, AgentTaskStatus::Done);
        assert_eq!(repeated[0].id, reconciled[0].id);
    }

    #[tokio::test]
    async fn create_then_get_round_trips_every_field_with_defaults() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);

        let t = tasks.create(Uuid::new_v4(), repo_id, "Fix the flaky test", "It fails on retry #3", AgentTaskPriority::High, "alice", None, None).await.unwrap();
        assert_eq!(t.status, AgentTaskStatus::Open);
        assert_eq!(t.priority, AgentTaskPriority::High);
        assert!(t.claimed_by.is_none());
        assert!(t.merge_request_id.is_none());

        let fetched = tasks.get(t.id).await.unwrap();
        assert_eq!(fetched, t);
    }

    #[tokio::test]
    async fn claim_is_atomic_only_one_of_two_racing_callers_wins() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);
        let t = tasks.create(Uuid::new_v4(), repo_id, "Task", "", AgentTaskPriority::Normal, "alice", None, None).await.unwrap();

        let claimed = tasks.claim(t.id, "agent-a").await.unwrap();
        assert_eq!(claimed.status, AgentTaskStatus::InProgress);
        assert_eq!(claimed.claimed_by.as_deref(), Some("agent-a"));
        assert!(claimed.claimed_at.is_some());

        let err = tasks.claim(t.id, "agent-b").await.unwrap_err();
        match err {
            Error::Conflict(msg) => assert!(msg.contains("claimed by someone else"), "got {msg:?}"),
            other => panic!("expected Conflict, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn claim_of_an_already_done_task_is_a_state_conflict_not_a_claimant_one() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);
        let t = tasks.create(Uuid::new_v4(), repo_id, "Task", "", AgentTaskPriority::Normal, "alice", None, None).await.unwrap();
        tasks.claim(t.id, "agent-a").await.unwrap();
        tasks.complete(t.id, "agent-a").await.unwrap();

        let err = tasks.claim(t.id, "agent-b").await.unwrap_err();
        match err {
            Error::Conflict(msg) => assert!(msg.contains("current state (done)"), "got {msg:?}"),
            other => panic!("expected Conflict, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn release_only_the_claimant_can_release_their_own_claim() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);
        let t = tasks.create(Uuid::new_v4(), repo_id, "Task", "", AgentTaskPriority::Normal, "alice", None, None).await.unwrap();
        tasks.claim(t.id, "agent-a").await.unwrap();

        let err = tasks.release(t.id, "agent-b").await.unwrap_err();
        assert!(matches!(err, Error::Conflict(_)));

        let released = tasks.release(t.id, "agent-a").await.unwrap();
        assert_eq!(released.status, AgentTaskStatus::Open);
        assert!(released.claimed_by.is_none());
        assert!(released.claimed_at.is_none());

        // Now open again -- a different agent can claim it.
        let reclaimed = tasks.claim(t.id, "agent-b").await.unwrap();
        assert_eq!(reclaimed.claimed_by.as_deref(), Some("agent-b"));
    }

    #[tokio::test]
    async fn complete_only_the_claimant_can_complete_their_own_claim_and_it_sets_completed_at() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);
        let t = tasks.create(Uuid::new_v4(), repo_id, "Task", "", AgentTaskPriority::Normal, "alice", None, None).await.unwrap();
        tasks.claim(t.id, "agent-a").await.unwrap();

        let err = tasks.complete(t.id, "agent-b").await.unwrap_err();
        assert!(matches!(err, Error::Conflict(_)));

        let done = tasks.complete(t.id, "agent-a").await.unwrap();
        assert_eq!(done.status, AgentTaskStatus::Done);
        assert!(done.completed_at.is_some());
    }

    #[tokio::test]
    async fn complete_of_an_unclaimed_task_is_rejected() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);
        let t = tasks.create(Uuid::new_v4(), repo_id, "Task", "", AgentTaskPriority::Normal, "alice", None, None).await.unwrap();

        let err = tasks.complete(t.id, "agent-a").await.unwrap_err();
        assert!(matches!(err, Error::Conflict(_)));
    }

    #[tokio::test]
    async fn cancel_works_from_open_or_in_progress_but_not_from_a_terminal_state() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);

        let t1 = tasks.create(Uuid::new_v4(), repo_id, "Task 1", "", AgentTaskPriority::Normal, "alice", None, None).await.unwrap();
        let cancelled = tasks.cancel(t1.id).await.unwrap();
        assert_eq!(cancelled.status, AgentTaskStatus::Cancelled);

        let err = tasks.cancel(t1.id).await.unwrap_err();
        assert!(matches!(err, Error::Conflict(_)));

        let t2 = tasks.create(Uuid::new_v4(), repo_id, "Task 2", "", AgentTaskPriority::Normal, "alice", None, None).await.unwrap();
        tasks.claim(t2.id, "agent-a").await.unwrap();
        let cancelled2 = tasks.cancel(t2.id).await.unwrap();
        assert_eq!(cancelled2.status, AgentTaskStatus::Cancelled);
    }

    #[tokio::test]
    async fn list_for_repo_filters_by_status_and_is_newest_first() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);

        let t1 = tasks.create(Uuid::new_v4(), repo_id, "First", "", AgentTaskPriority::Low, "alice", None, None).await.unwrap();
        let t2 = tasks.create(Uuid::new_v4(), repo_id, "Second", "", AgentTaskPriority::Low, "alice", None, None).await.unwrap();
        tasks.claim(t2.id, "agent-a").await.unwrap();

        let open = tasks.list_for_repo(repo_id, Some(AgentTaskStatus::Open)).await.unwrap();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].id, t1.id);

        let all = tasks.list_for_repo(repo_id, None).await.unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].id, t2.id, "newest first");
    }

    #[tokio::test]
    async fn create_with_merge_request_link_round_trips() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let mr_id = make_merge_request(&pool, repo_id).await;
        let tasks = PostgresAgentTaskRepository::new(pool);

        let t = tasks.create(Uuid::new_v4(), repo_id, "Fix off-by-one", "", AgentTaskPriority::Normal, "alice", Some(mr_id), None).await.unwrap();
        assert_eq!(t.merge_request_id, Some(mr_id));

        let fetched = tasks.get(t.id).await.unwrap();
        assert_eq!(fetched.merge_request_id, Some(mr_id));
    }

    #[tokio::test]
    async fn list_for_merge_request_returns_every_status_newest_first_and_is_empty_for_an_unlinked_mr() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let mr_id = make_merge_request(&pool, repo_id).await;
        let other_mr_id = make_merge_request(&pool, repo_id).await;
        let tasks = PostgresAgentTaskRepository::new(pool);

        let t1 = tasks.create(Uuid::new_v4(), repo_id, "First", "", AgentTaskPriority::Normal, "alice", Some(mr_id), None).await.unwrap();
        let t2 = tasks.create(Uuid::new_v4(), repo_id, "Second", "", AgentTaskPriority::Normal, "alice", Some(mr_id), None).await.unwrap();
        tasks.cancel(t2.id).await.unwrap();
        // Unlinked -- must never show up under either MR.
        tasks.create(Uuid::new_v4(), repo_id, "Unlinked", "", AgentTaskPriority::Normal, "alice", None, None).await.unwrap();

        let linked = tasks.list_for_merge_request(mr_id).await.unwrap();
        assert_eq!(linked.len(), 2);
        assert_eq!(linked[0].id, t2.id, "newest first");
        assert_eq!(linked[1].id, t1.id);
        assert_eq!(linked[0].status, AgentTaskStatus::Cancelled, "closed tasks stay visible, not just open ones");

        let empty = tasks.list_for_merge_request(other_mr_id).await.unwrap();
        assert!(empty.is_empty(), "a different MR with no linked tasks must not see this MR's tasks");
    }

    #[tokio::test]
    async fn update_fields_only_touches_the_field_given() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);
        let t = tasks.create(Uuid::new_v4(), repo_id, "Title", "Desc", AgentTaskPriority::Normal, "alice", None, None).await.unwrap();

        let updated = tasks.update_fields(t.id, Some("New title"), None, None).await.unwrap();
        assert_eq!(updated.title, "New title");
        assert_eq!(updated.description, "Desc");

        let updated2 = tasks.update_fields(t.id, None, None, Some(AgentTaskPriority::Urgent)).await.unwrap();
        assert_eq!(updated2.priority, AgentTaskPriority::Urgent);
        assert_eq!(updated2.title, "New title");
    }

    #[tokio::test]
    async fn delete_removes_the_task() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);
        let t = tasks.create(Uuid::new_v4(), repo_id, "Task", "", AgentTaskPriority::Normal, "alice", None, None).await.unwrap();

        tasks.delete(t.id).await.unwrap();
        assert!(matches!(tasks.get(t.id).await.unwrap_err(), Error::NotFound(_)));
    }

    #[tokio::test]
    async fn delete_of_a_nonexistent_task_is_not_found() {
        let pool = test_support::ephemeral_db_pool().await;
        let tasks = PostgresAgentTaskRepository::new(pool);
        assert!(matches!(tasks.delete(Uuid::new_v4()).await.unwrap_err(), Error::NotFound(_)));
    }
}
