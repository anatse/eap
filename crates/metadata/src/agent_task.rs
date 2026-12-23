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

use crate::evidence;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentTaskStatus {
    Open,
    InProgress,
    Done,
    Cancelled,
    /// `agent-task-orchestration` task 1.1 (REQ-AEP-004): the task has at
    /// least one dependency whose blocking task is not closed yet.
    /// Claimability is not read off this column -- [`
    /// AgentTaskRepository::claim`]'s own CAS re-checks the edges -- so a
    /// row left `open` with live blockers is still refused rather than
    /// claimed. The column exists because task 1.2's unblocking needs a
    /// state to transition *from* when it publishes `task_status_changed`.
    Blocked,
}

impl AgentTaskStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            AgentTaskStatus::Open => "open",
            AgentTaskStatus::InProgress => "in_progress",
            AgentTaskStatus::Done => "done",
            AgentTaskStatus::Cancelled => "cancelled",
            AgentTaskStatus::Blocked => "blocked",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "open" => Ok(AgentTaskStatus::Open),
            "in_progress" => Ok(AgentTaskStatus::InProgress),
            "done" => Ok(AgentTaskStatus::Done),
            "cancelled" => Ok(AgentTaskStatus::Cancelled),
            "blocked" => Ok(AgentTaskStatus::Blocked),
            other => Err(Error::Other(format!("unknown agent_task.status {other:?} in a stored row"))),
        }
    }
}

/// Why a task is `blocked` (`agent-coding-iteration` REQ-ACI-017, ACI27). Only
/// `Dependencies` is lifted by the dependency graph; the other two wait for a
/// person, since reopening them automatically would dispatch the same text
/// again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentTaskBlockedReason {
    Dependencies,
    Clarification,
    /// A coding chain stopped because the task is too large for one attempt
    /// and must be split before anyone works on it again.
    Decomposition,
    /// scenario-evidence-contract REQ-SEC-001: adoption could not resolve a scenario the task names, or the check
    /// context of a scenario, into one task of `.platform/tasks.yaml`. Lifted by a repeated adoption that resolves it.
    EvidenceUnresolved,
}

impl AgentTaskBlockedReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            AgentTaskBlockedReason::Dependencies => "dependencies",
            AgentTaskBlockedReason::Clarification => "clarification",
            AgentTaskBlockedReason::Decomposition => "decomposition",
            AgentTaskBlockedReason::EvidenceUnresolved => "evidence_unresolved",
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "dependencies" => Ok(AgentTaskBlockedReason::Dependencies),
            "clarification" => Ok(AgentTaskBlockedReason::Clarification),
            "decomposition" => Ok(AgentTaskBlockedReason::Decomposition),
            "evidence_unresolved" => Ok(AgentTaskBlockedReason::EvidenceUnresolved),
            other => Err(Error::Other(format!("unknown agent_task.blocked_reason {other:?} in a stored row"))),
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
    /// Monotonic CAS token for human task-control commands.
    pub revision: i64,
    /// Monotonic attempt fence, advanced only after a managed recovery is confirmed.
    pub attempt_generation: i64,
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
    /// `agent-task-orchestration` task 2.1: free-text labels a harness
    /// interprets on its own (load a same-named skill, if it has one) --
    /// the platform stores and returns the tag, never loads, versions,
    /// or validates what it names. Always present, `[]` when untagged;
    /// not `Option<Vec<String>>`, since "no tags" and "empty list" are
    /// the same state here, unlike `merge_request_id`'s real absence.
    pub skill_tags: Vec<String>,
    /// Present exactly when `status` is `blocked` (a database CHECK holds
    /// the two together).
    pub blocked_reason: Option<AgentTaskBlockedReason>,
    /// scheduled-task-start (REQ-STS-001): the task may start no earlier than this. While it is ahead the task is not
    /// dispatched and `claim` refuses it. `None` -- start at once.
    pub start_not_before: Option<DateTime<Utc>>,
    /// scenario-evidence-contract REQ-SEC-001: the scenarios this task proves and the `.platform/tasks.yaml` task that runs
    /// each check, or why a binding could not be resolved (`spec::EvidenceBinding` as JSON). `None` when adoption bound
    /// nothing.
    pub evidence_binding: Option<serde_json::Value>,
    /// SDEL (REQ-SDEL-004/005): a task is `held` until an authorized release. Historic and manually created tasks default
    /// to `released`, so migration does not change their dispatch semantics.
    pub execution_release: String,
    pub execution_release_at: Option<DateTime<Utc>>,
    pub execution_release_by: Option<String>,
    pub execution_release_reason: Option<String>,
}

/// One adopted task's evidence binding as adoption resolved it (see [`AgentTaskRepository::apply_evidence_bindings`]).
#[derive(Debug, Clone, PartialEq)]
pub struct EvidenceBindingUpdate {
    pub spec_change_task_id: Uuid,
    /// `spec::EvidenceBinding` as JSON; `None` stores NULL (nothing to bind).
    pub binding: Option<serde_json::Value>,
    /// The binding has an entry that blocks the task.
    pub blocking: bool,
}

/// How far ahead a start time may be set (REQ-STS-001): a typo in the year must not hide a task for good.
pub const MAX_START_DELAY_DAYS: i64 = 30;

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
        // task 2.1: form-validated by the caller (REST/MCP), not here --
        // content is never validated at any layer (decided in interview).
        skill_tags: &[String],
    ) -> Result<AgentTask>;

    /// [`Self::create`] with a start time (REQ-STS-001), in the one INSERT, so that no claim can slip in between the task and its
    /// time. `start_not_before` is checked by [`validate_start_not_before`] first.
    #[allow(clippy::too_many_arguments)]
    async fn create_with_start(
        &self,
        id: Uuid,
        repo_id: RepoId,
        title: &str,
        description: &str,
        priority: AgentTaskPriority,
        author_subject: &str,
        merge_request_id: Option<Uuid>,
        repository_change_id: Option<Uuid>,
        skill_tags: &[String],
        start_not_before: Option<DateTime<Utc>>,
    ) -> Result<AgentTask>;

    /// Sets (`Some`) or clears (`None`) the start time of a task that has no run under way (REQ-STS-002). A task that is done
    /// or cancelled, or one with a live run -- a run `created` or `running`, or an intent being leased or already holding a
    /// run -- answers `Conflict` and is not changed. The waiting intent of the task takes the new time in the same
    /// transaction, so clearing it makes the task due at the next sweep, not at the next event.
    async fn set_start_not_before(&self, id: Uuid, start_not_before: Option<DateTime<Utc>>) -> Result<AgentTask>;

    /// Create the single active task that represents all currently-open
    /// review feedback for one merge request. The partial unique index is
    /// the concurrency boundary shared by REST and MCP callers: a repeated
    /// review or comment returns `None` instead of creating a second task.
    async fn create_review_follow_up(&self, repo_id: RepoId, merge_request_id: Uuid, author_subject: &str) -> Result<Option<AgentTask>>;

    /// Idempotently adopts the source tasks named by `spec_change_task_ids` -- the lines that belong to this repository
    /// (`spec::SpecStore::tasks_bound_to_repository_change`) -- into the repo-scoped queue. A line of the change that is
    /// not named is not adopted here. The unique pair in the database means a repeated adoption or a concurrent retry
    /// cannot duplicate work.
    async fn adopt(
        &self,
        spec_change_id: Uuid,
        repository_change_id: Uuid,
        repo_id: RepoId,
        change_slug: &str,
        author_subject: &str,
        spec_change_task_ids: &[Uuid],
    ) -> Result<Vec<AgentTask>>;

    /// Stores what each adopted task of `repository_change_id` proves (REQ-SEC-001) and moves the task by it, without
    /// touching a task that is under way. A blocking binding blocks an `open` task, or one blocked only by its
    /// dependencies, with `evidence_unresolved`; a non-blocking binding lifts that block, back to `open` or, with an
    /// unfinished blocker, to `dependencies`. A task blocked for clarification or decomposition, a claimed one and a done
    /// one keep their state and only take the binding. Repeatable: a repeated adoption re-resolves.
    async fn apply_evidence_bindings(&self, repository_change_id: Uuid, updates: &[EvidenceBindingUpdate]) -> Result<()>;

    async fn get(&self, id: Uuid) -> Result<AgentTask>;

    /// `status` narrows to one state; `None` lists every task on this
    /// repo regardless of state. Newest first.
    async fn list_for_repo(&self, repo_id: RepoId, status: Option<AgentTaskStatus>) -> Result<Vec<AgentTask>>;

    /// One bounded page of the queue with the counts the page's filters need; the search and the kind
    /// filter run in the database, so the browser never downloads a queue it will not show.
    async fn page_for_repo(&self, repo_id: RepoId, filters: AgentTaskPageFilters) -> Result<AgentTaskPage>;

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
    async fn update_fields(
        &self,
        id: Uuid,
        title: Option<&str>,
        description: Option<&str>,
        priority: Option<AgentTaskPriority>,
        // task 2.1: `None` leaves existing tags untouched, matching every
        // other field here; `Some(&[])` is the explicit way to clear them.
        skill_tags: Option<&[String]>,
    ) -> Result<AgentTask>;

    /// `open -> in_progress`. Atomic CAS: `Conflict` if not `open`
    /// (including "someone else already claimed it" as its own,
    /// specifically-worded case). Review follow-ups are additionally
    /// restricted to their persisted `author_subject`: the review
    /// workflow must return the correction to the profile that authored
    /// the MR, rather than merely displaying that subject on the task.
    async fn claim(&self, id: Uuid, claimant: &str) -> Result<AgentTask>;

    /// SDEL L1 (REQ-SDEL-005): durable release of one task's execution, separate from its claim. Only an authorized
    /// human reaches this method; it never creates or cancels a Run.
    async fn release_execution(&self, id: Uuid, actor: &str, reason: &str) -> Result<AgentTask>;

    /// SDEL L1 (REQ-SDEL-004/005): a task-specific hold. It survives a change-level release and only an explicit task
    /// release clears it.
    async fn hold_execution(&self, id: Uuid, actor: &str, reason: &str) -> Result<AgentTask>;

    /// SDEL L1 (REQ-SDEL-005): release every held task of one repository change and remember the change-level state, so
    /// a later adoption starts released instead of re-holding. Returns the number of tasks moved.
    async fn release_execution_for_change(&self, repository_change_id: Uuid, repo_id: RepoId, actor: &str, reason: &str) -> Result<u64>;

    /// SDEL L4 (REQ-SDEL-004/005): re-hold the whole repository change, stronger than any task-level release. It does not
    /// rewrite individual task execution states (a task-specific hold survives both directions). Returns the number of
    /// tasks now effectively held by the change.
    async fn hold_execution_for_change(&self, repository_change_id: Uuid, repo_id: RepoId, actor: &str, reason: &str) -> Result<u64>;

    /// `in_progress -> blocked`, clearing the active claim. This is used when
    /// an execution cannot safely continue until a human clarifies the
    /// approved intent; it is idempotent for an already-blocked task.
    async fn block(&self, id: Uuid, claimant: &str) -> Result<AgentTask>;

    /// `blocked -> open` for a human-approved new intent/spec attempt. The
    /// old run remains historical; only a task explicitly named by the
    /// approval can become claimable again. Only a task blocked for
    /// clarification: a task waiting for decomposition is reopened by
    /// [`Self::reopen_after_decomposition`], one waiting for its
    /// dependencies by the dependency graph.
    async fn reopen_for_new_attempt(&self, id: Uuid) -> Result<AgentTask>;

    /// `in_progress -> blocked` with the reason `decomposition`, clearing
    /// the active claim (REQ-ACI-017): a coding chain stopped because the
    /// task is too large for one attempt. No claimant restriction -- the
    /// caller has already tied the stopping run to this task. Idempotent for
    /// a task already blocked for decomposition.
    async fn block_for_decomposition(&self, id: Uuid) -> Result<AgentTask>;

    /// `in_progress -> blocked` with the reason `clarification`, clearing the active claim: a coding
    /// chain stopped because the task's declared evidence proves nothing (ACI28, `evidence_invalid`).
    /// Like [`Self::block_for_decomposition`], the caller has already tied the stopping run to the
    /// task. The way out is the clarification one ([`Self::reopen_for_new_attempt`]).
    async fn block_for_clarification(&self, id: Uuid) -> Result<AgentTask>;

    /// `blocked (decomposition) -> open`: a person decided the task can be
    /// attempted again, typically after rewriting its text. The only way
    /// such a task returns to dispatch; callers admit human credentials only.
    async fn reopen_after_decomposition(&self, id: Uuid) -> Result<AgentTask>;

    /// `cancelled -> open` or `done -> open` (reopen-cancelled-task, REQ-RCT-001/002; a task closed by mistake returns the same way):
    /// a person brings a cancelled or finished task back. The task is `open`, or
    /// `blocked` by its dependencies when a blocker is not closed, so a reopened task never skips them. The owner and the claim time
    /// are cleared; the start time is kept. The keys of the intents the cancel ended are freed (the rows and their history stay), so
    /// the next reservation for the task makes a new intent. `Conflict` while a run of the task is under way, or when the task is
    /// neither `cancelled` nor `done`. Callers admit human credentials only. The history records `reopened` with the status it came from.
    async fn reopen_cancelled(&self, id: Uuid) -> Result<AgentTask>;

    /// `in_progress -> open`, clearing `claimed_by`/`claimed_at`.
    /// `Conflict` if not `in_progress`, or if `claimed_by` isn't
    /// `claimant` (only the current claimant may release their own
    /// claim).
    async fn release(&self, id: Uuid, claimant: &str) -> Result<AgentTask>;

    /// `in_progress -> done`, setting `completed_at`. Same `claimant`
    /// restriction as [`Self::release`].
    async fn complete(&self, id: Uuid, claimant: &str) -> Result<AgentTask> {
        self.complete_with_merge_request(id, claimant, None).await
    }

    /// [`Self::complete`] that also names the merge request which delivered the task, in the one UPDATE. `None` keeps the
    /// merge request the task already has (a follow-up task is born with one); it never clears it. The caller checks that the
    /// merge request belongs to the task's repository.
    async fn complete_with_merge_request(&self, id: Uuid, claimant: &str, merge_request_id: Option<Uuid>) -> Result<AgentTask>;

    /// `{open, in_progress, blocked} -> cancelled`. No claimant restriction --
    /// see this module's own doc. A blocked task is cancellable so that a
    /// person can drop a task replaced by the tasks of its decomposition.
    async fn cancel(&self, id: Uuid) -> Result<AgentTask>;

    async fn delete(&self, id: Uuid) -> Result<()>;

    /// Declare that `blocked` cannot start until `blocking` is done
    /// (REQ-AEP-004). The two tasks may live in different repositories.
    /// Returns the blocked task as it now stands -- `open` becomes
    /// `blocked` here when the new blocker is not already done, which is
    /// the state task 1.2's unblocking transitions back out of.
    ///
    /// `Conflict` if the edge would close a cycle: every task on the
    /// cycle would otherwise be permanently unclaimable, and refusing at
    /// declaration time is the only moment at which a caller can still
    /// do something about it. Idempotent -- re-declaring an existing
    /// edge succeeds without changing anything.
    async fn add_dependency(&self, blocked: Uuid, blocking: Uuid, created_by: &str) -> Result<AgentTask>;

    /// Drop one edge. `NotFound` if it was never declared. Returns the
    /// task's state afterward -- if that was its last unfinished
    /// blocker, this call is design.md's own named escape hatch for
    /// Развилка 11 (a `cancelled` blocker leaves its dependent `blocked`
    /// forever, on purpose) and MUST actually unblock, not merely drop
    /// the edge and leave the escape hatch fake. The caller (REST/MCP)
    /// compares the returned status to what it fetched before this call
    /// to decide whether to announce `task_status_changed`.
    async fn remove_dependency(&self, blocked: Uuid, blocking: Uuid) -> Result<AgentTask>;

    /// What must finish before this task can start.
    async fn list_blockers(&self, blocked: Uuid) -> Result<Vec<AgentTask>>;

    /// What this task is holding up -- the reverse direction, which is
    /// what makes a dependency visible from both ends rather than only
    /// from the task that declared it.
    async fn list_blocked_by(&self, blocking: Uuid) -> Result<Vec<AgentTask>>;
    /// The task's history after `after_seq` (REQ-ATH-002), oldest first, with the journal state of each event's run.
    async fn history(&self, task_id: Uuid, after_seq: i32, limit: i64) -> Result<Vec<crate::agent_task_event::TaskHistoryEvent>>;

    /// `agent-task-orchestration` task 1.2 (REQ-AEP-005). Call after
    /// `blocking` transitions to `done`: every dependent whose *every*
    /// blocker is now closed moves `blocked -> open`, one atomic
    /// per-row `UPDATE ... WHERE status = 'blocked'` so a second call
    /// (e.g. a duplicate event redelivery) finds nothing left to do.
    /// Returns exactly the tasks that transitioned, so the caller
    /// announces each with `task_status_changed` exactly once -- never
    /// once per closed blocker, only once per task that actually opened.
    ///
    /// Deliberately not called from `cancel` (design.md, Развилка 11):
    /// only a `done` blocker unblocks anything, on purpose.
    async fn unblock_dependents(&self, blocking: Uuid) -> Result<Vec<AgentTask>>;
}

/// The run that the cancellation of a task ends before it started.
#[derive(sqlx::FromRow)]
struct CancelledRun {
    id: Uuid,
    repo_id: Uuid,
    subject: String,
    repository_change_id: Option<Uuid>,
    agent_task_id: Option<Uuid>,
    grant_id: Option<Uuid>,
}

/// REQ-ACI-029 / REQ-STS-005: cancels the retries the given tasks' chains still hold -- waiting, or reserved without a Job -- and the
/// runs created under them, revoking those runs' grants. Runs inside the caller's transaction, so the controller's due
/// list never sees a half-cancelled chain. Shared by [`AgentTaskRepository::cancel`] and the product-process
/// cancellation acknowledgement in the `spec` crate, which cancels its tasks without going through `cancel`.
/// A run past `created` has a Job or a worker behind it and is left alone.
/// REQ-SDEL-005 (intent-to-delivery-short-path follow-up): the execution hold
/// is checked in EVERY run-creation path, REST and MCP alike -- the trap the
/// requirement names outright is a hold that only one path checks. Refuses
/// with the same human-readable reasons the REST path has always given.
pub async fn ensure_execution_released(pool: &sqlx::PgPool, task_id: Uuid) -> Result<()> {
    let row: Option<(Option<String>, Option<Uuid>)> = sqlx::query_as(
        "SELECT execution_release, repository_change_id FROM agent_task WHERE id = $1",
    )
    .bind(task_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| Error::Other(e.to_string()))?;
    let Some((task_release, change_id)) = row else {
        return Err(Error::NotFound(format!("agent task {task_id} not found")));
    };
    if task_release.as_deref() == Some("held") {
        return Err(Error::Conflict(
            "Agent Runs cannot start while the task is held for execution release".to_string(),
        ));
    }
    // Legacy rows predate the hold column; NULL means not held.
    let change_held: Option<bool> = sqlx::query_scalar(
        "SELECT COALESCE(execution_release = 'held', false) FROM repository_change WHERE id = $1",
    )
    .bind(change_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| Error::Other(e.to_string()))?;
    if change_held == Some(true) {
        return Err(Error::Conflict(
            "Agent Runs cannot start while the repository change is held for execution release".to_string(),
        ));
    }
    Ok(())
}

pub async fn cancel_pending_retries(conn: &mut sqlx::PgConnection, task_ids: &[Uuid]) -> Result<()> {
    // The intent of a task that has not started -- waiting for its time, for a slot or for a token budget -- ends with the task
    // (REQ-STS-005): no run, claim or Job is made for it afterwards, and its place in the profile's queue is free.
    sqlx::query(
        "UPDATE managed_job_intent SET state = 'blocked', last_error = 'the task was cancelled before it started',
                lease_owner = NULL, lease_expires_at = NULL, updated_at = now()
          WHERE task_id = ANY($1) AND state IN ('pending', 'waiting_budget')",
    )
    .bind(task_ids)
    .execute(&mut *conn)
    .await
    .map_err(|e| Error::Other(e.to_string()))?;
    let child_runs: Vec<Uuid> = sqlx::query_scalar(
        "UPDATE managed_job_retry SET state = 'cancelled', updated_at = now()
          WHERE task_id = ANY($1) AND state IN ('reserved', 'run_created')
      RETURNING child_run_id",
    )
    .bind(task_ids)
    .fetch_all(&mut *conn)
    .await
    .map_err(|e| Error::Other(e.to_string()))?;
    if child_runs.is_empty() {
        return Ok(());
    }
    let cancelled: Vec<CancelledRun> = sqlx::query_as(
        "UPDATE agent_run SET status = 'cancelled', outcome = 'cancelled', finished_at = now(), updated_at = now()
          WHERE id = ANY($1) AND status = 'created'
      RETURNING id, repo_id, subject, repository_change_id, agent_task_id, grant_id",
    )
    .bind(&child_runs)
    .fetch_all(&mut *conn)
    .await
    .map_err(|e| Error::Other(e.to_string()))?;
    finish_cancelled_runs(conn, cancelled).await
}

pub(crate) async fn cancel_review_tasks(
    conn: &mut sqlx::PgConnection,
    task_ids: &[Uuid],
) -> Result<()> {
    if task_ids.is_empty() {
        return Ok(());
    }
    sqlx::query(
        "UPDATE agent_task SET status = 'cancelled', blocked_reason = NULL, updated_at = now()
         WHERE id = ANY($1) AND status IN ('open', 'in_progress', 'blocked')",
    )
    .bind(task_ids)
    .execute(&mut *conn)
    .await
    .map_err(|e| Error::Other(e.to_string()))?;
    cancel_pending_retries(conn, task_ids).await?;
    let cancelled: Vec<CancelledRun> = sqlx::query_as(
        "UPDATE agent_run SET status = 'cancelled', outcome = 'cancelled', finished_at = now(), updated_at = now()
         WHERE agent_task_id = ANY($1) AND status IN ('created', 'running', 'waiting_feedback', 'waiting_human', 'waiting_external')
         RETURNING id, repo_id, subject, repository_change_id, agent_task_id, grant_id",
    )
    .bind(task_ids)
    .fetch_all(&mut *conn)
    .await
    .map_err(|e| Error::Other(e.to_string()))?;
    finish_cancelled_runs(conn, cancelled).await
}

async fn finish_cancelled_runs(
    conn: &mut sqlx::PgConnection,
    cancelled: Vec<CancelledRun>,
) -> Result<()> {
    for run in &cancelled {
        evidence::record_agent_reported(
            &mut *conn,
            &evidence::AgentReport {
                repo_id: RepoId::new(run.repo_id),
                run_id: run.id,
                subject: &run.subject,
                status: "cancelled",
                outcome: Some("cancelled"),
                repository_change_id: run.repository_change_id,
                agent_task_id: run.agent_task_id,
            },
        )
        .await?;
    }
    let grants: Vec<Uuid> = cancelled.into_iter().filter_map(|run| run.grant_id).collect();
    sqlx::query("UPDATE personal_access_token SET revoked_at = now() WHERE id = ANY($1) AND revoked_at IS NULL")
        .bind(&grants)
        .execute(&mut *conn)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;
    Ok(())
}

pub(crate) async fn reopen_cancelled_task(conn: &mut sqlx::PgConnection, id: Uuid) -> Result<AgentTask> {
    // The row is locked for the whole move: a claim or a dispatch cannot start a run between the check and the write.
    let status: Option<String> = sqlx::query_scalar("SELECT status FROM agent_task WHERE id = $1 FOR UPDATE")
        .bind(id).fetch_optional(&mut *conn).await.map_err(|e| Error::Other(e.to_string()))?;
    let Some(status) = status else { return Err(Error::NotFound(format!("agent task {id}"))); };
    // A task a person closed by mistake (`done`) returns by the same decision as a cancelled one.
    if status != "cancelled" && status != "done" {
        return Err(Error::Conflict(format!("agent task {id} is {status}, neither cancelled nor done")));
    }
    if task_has_live_run(conn, id).await? {
        return Err(Error::Conflict(format!("agent task {id} has a run under way; it cannot return to the queue now")));
    }
    // Free the keys of the intents that ended: the key is unique, so a closed intent would answer every new reservation of
    // this task as "already reconciled". The row, its retries and runs stay as history.
    sqlx::query(
        "UPDATE managed_job_intent
            SET dedup_key = dedup_key || ':returned:' || id, operation_key = operation_key || ':returned:' || id, updated_at = now()
          WHERE task_id = $1 AND state = 'blocked' AND dedup_key NOT LIKE '%:returned:%'",
    ).bind(id).execute(&mut *conn).await.map_err(|e| Error::Other(e.to_string()))?;
    let unblocked = unblocked_predicate();
    let query = format!(
        "UPDATE agent_task
            SET status = CASE WHEN {unblocked} THEN 'open' ELSE 'blocked' END,
                blocked_reason = CASE WHEN {unblocked} THEN NULL ELSE 'dependencies' END,
                claimed_by = NULL, claimed_at = NULL, completed_at = NULL, attempt_generation = attempt_generation + 1, updated_at = now()
          WHERE id = $1 RETURNING {TASK_COLUMNS}"
    );
    let row: Row = sqlx::query_as(sqlx::AssertSqlSafe(query)).bind(id).fetch_one(&mut *conn).await.map_err(|e| Error::Other(e.to_string()))?;
    row_to_task(row)
}

pub struct PostgresAgentTaskRepository {
    pool: PgPool,
}

impl PostgresAgentTaskRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

/// One `agent_task` row as `TASK_COLUMNS` selects it.
#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    revision: i64,
    attempt_generation: i64,
    repo_id: Uuid,
    title: String,
    description: String,
    status: String,
    priority: String,
    claimed_by: Option<String>,
    claimed_at: Option<DateTime<Utc>>,
    completed_at: Option<DateTime<Utc>>,
    author_subject: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    spec_change_task_id: Option<Uuid>,
    repository_change_id: Option<Uuid>,
    merge_request_id: Option<Uuid>,
    skill_tags: Vec<String>,
    blocked_reason: Option<String>,
    start_not_before: Option<DateTime<Utc>>,
    evidence_binding: Option<serde_json::Value>,
    execution_release: Option<String>,
    execution_release_at: Option<DateTime<Utc>>,
    execution_release_by: Option<String>,
    execution_release_reason: Option<String>,
}

fn row_to_task(row: Row) -> Result<AgentTask> {
    Ok(AgentTask {
        id: row.id,
        revision: row.revision,
        attempt_generation: row.attempt_generation,
        repo_id: RepoId::new(row.repo_id),
        title: row.title,
        description: row.description,
        status: AgentTaskStatus::parse(&row.status)?,
        priority: AgentTaskPriority::parse(&row.priority)?,
        claimed_by: row.claimed_by,
        claimed_at: row.claimed_at,
        completed_at: row.completed_at,
        author_subject: row.author_subject,
        created_at: row.created_at,
        updated_at: row.updated_at,
        spec_change_task_id: row.spec_change_task_id,
        repository_change_id: row.repository_change_id,
        merge_request_id: row.merge_request_id,
        skill_tags: row.skill_tags,
        blocked_reason: row.blocked_reason.as_deref().map(AgentTaskBlockedReason::parse).transpose()?,
        start_not_before: row.start_not_before,
        evidence_binding: row.evidence_binding,
        execution_release: row.execution_release.unwrap_or_else(|| "released".to_owned()),
        execution_release_at: row.execution_release_at,
        execution_release_by: row.execution_release_by,
        execution_release_reason: row.execution_release_reason,
    })
}

const TASK_COLUMNS: &str =
    "id, revision, attempt_generation, repo_id, title, description, status, priority, claimed_by, claimed_at, completed_at, author_subject, created_at, updated_at, spec_change_task_id, repository_change_id, merge_request_id, skill_tags, blocked_reason, start_not_before, evidence_binding, execution_release, execution_release_at, execution_release_by, execution_release_reason";

/// Qualifies every column with a table alias, so `TASK_COLUMNS` can be
/// reused in the joined reads without `id`/`status`/`created_at` turning
/// ambiguous between `agent_task` and `agent_task_dependency`.
fn prefixed_task_columns(alias: &str) -> String {
    TASK_COLUMNS.split(", ").map(|c| format!("{alias}.{c}")).collect::<Vec<_>>().join(", ")
}

/// Serializes dependency-edge creation. A cycle is a property of the
/// whole graph, so no per-row lock can guard it; see
/// [`AgentTaskRepository::add_dependency`] for why a single global lock
/// is the honest price here.
const AGENT_TASK_DEPENDENCY_LOCK: i64 = 0x0104_0DEF_0DEF_0104;

/// One page of a repository's task queue: the rows and the totals its own filters need. The task list
/// used to return every task with every description, which is megabytes for a long-lived queue; a page
/// keeps the answer bounded while the search still sees the whole queue.
#[derive(Debug, Clone, Default)]
pub struct AgentTaskPageFilters {
    pub status: Option<AgentTaskStatus>,
    /// Literal, case-insensitive match over title, description and claimant.
    pub query: Option<String>,
    /// `all`, `without_explore`, `explore`, `propose`, `review`, `spec` or `other`; unknown values mean no filter.
    pub kind: Option<String>,
    pub limit: i64,
    pub offset: i64,
}

#[derive(Debug, Clone)]
pub struct AgentTaskPage {
    pub tasks: Vec<AgentTask>,
    /// How many tasks the status/search/kind filters match, not just the page.
    pub total: i64,
    /// Counts per kind for the status/search filters alone, so the kind choice can show what it hides.
    pub kind_counts: std::collections::BTreeMap<String, i64>,
}

/// The statuses at which a blocking task stops holding its dependents.
/// One definition, one place: `claim`'s CAS, `blocker_count`'s
/// diagnostic and (later) task 1.2's unblocking all read it, so they
/// cannot drift into disagreeing about what "closed" means.
///
/// `done` only, deliberately. The proposal says a task becomes claimable
/// "когда все блокирующие её задачи в статусе `done`", and whether a
/// `cancelled` blocker should release its dependents too is task 1.2's
/// own named fork -- widening it here would decide that fork silently,
/// which is exactly what the working agreement forbids.
const BLOCKER_CLOSED_STATUSES: &str = "('done')";

/// True when no unfinished blocker remains for the `agent_task` row the
/// enclosing statement is acting on. Written as a correlated subquery so
/// it can live *inside* `claim`'s single atomic `UPDATE` rather than in a
/// separate `SELECT` before it: a check-then-act pair would let an edge
/// added between the two calls be ignored, handing out a claim on a task
/// that is blocked by the time the claim lands.
fn unblocked_predicate() -> String {
    format!(
        "NOT EXISTS (SELECT 1 FROM agent_task_dependency d \
         JOIN agent_task b ON b.id = d.blocking_task_id \
         WHERE d.blocked_task_id = agent_task.id AND b.status NOT IN {BLOCKER_CLOSED_STATUSES})"
    )
}

/// How many unfinished blockers a task has. Diagnostic only -- never a
/// gate, so its inherent raciness is harmless: by the time the caller
/// reads it, the authoritative CAS has already refused.
async fn unfinished_blocker_count(pool: &PgPool, id: Uuid) -> i64 {
    let query = format!(
        "SELECT count(*) FROM agent_task_dependency d \
         JOIN agent_task b ON b.id = d.blocking_task_id \
         WHERE d.blocked_task_id = $1 AND b.status NOT IN {BLOCKER_CLOSED_STATUSES}"
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(query)).bind(id).fetch_one(pool).await.unwrap_or(0)
}

/// The one place `blocked -> open` is written (task 1.2). Both call
/// sites -- `remove_dependency` acting on one specific task, and
/// `unblock_dependents` sweeping every dependent of a task that just
/// finished -- reduce to "try this one task", so there is exactly one
/// query to get right rather than two copies that could drift. `WHERE
/// status = 'blocked'` is what makes a repeat call harmless: once a row
/// has flipped to `open`, a second attempt (a duplicate event redelivery,
/// or `unblock_dependents` revisiting a task another blocker already
/// freed) matches nothing and returns `Ok(None)`, not a second open row
/// and not an error. Only a task blocked by its dependencies moves: one
/// waiting for clarification or decomposition waits for a person
/// (REQ-ACI-017), whatever happens to its edges.
async fn try_open_if_unblocked(pool: &PgPool, blocked: Uuid) -> Result<Option<AgentTask>> {
    let unblocked = unblocked_predicate();
    let query = format!(
        "UPDATE agent_task SET status = 'open', blocked_reason = NULL, updated_at = now() \
         WHERE id = $1 AND status = 'blocked' AND blocked_reason = 'dependencies' AND {unblocked} \
         RETURNING {TASK_COLUMNS}"
    );
    let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query)).bind(blocked).fetch_optional(pool).await.map_err(|e| Error::Other(e.to_string()))?;
    row.map(row_to_task).transpose()
}

/// True while a run of the task is under way: a run in `created`/`running`, or an intent that has a run created, a Job with a
/// live run, or a live lease. The start time and a return to the queue both wait for it (REQ-STS-002, REQ-RCT-001).
async fn task_has_live_run(tx: &mut sqlx::PgConnection, id: Uuid) -> Result<bool> {
    // A run made and never started for a day is abandoned (stale-created-runs): it is not under way, whatever else names it.
    let under_way = crate::agent_run::run_under_way_sql("run", false);
    let abandoned = crate::agent_run::run_abandoned_sql("run");
    let query = format!(
        "SELECT EXISTS (SELECT 1 FROM agent_run run WHERE run.agent_task_id = $1 AND {under_way})
             OR EXISTS (SELECT 1 FROM managed_job_intent intent LEFT JOIN agent_run run ON run.id = intent.run_id
                         WHERE intent.task_id = $1
                           AND ((intent.state = 'run_created' AND NOT {abandoned})
                                OR (intent.state = 'job_created' AND {under_way})
                                OR (intent.state = 'pending' AND intent.lease_expires_at > now())))"
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(query)).bind(id).fetch_one(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))
}

/// Disambiguates a failed state-changing CAS: does the row not exist at
/// all, is it in the wrong state, or (for `release`/`complete`) is it
/// claimed by someone other than `actor`? Mirrors
/// `merge_request::not_found_or_conflict`'s own reasoning, extended with
/// the claimant check the other two state-changing calls here also need.
/// The task's start time when it is still ahead, else `None`. Diagnostic for a refused claim, never a gate.
async fn task_start_in_the_future(pool: &PgPool, id: Uuid) -> Option<DateTime<Utc>> {
    sqlx::query_scalar::<_, Option<DateTime<Utc>>>("SELECT start_not_before FROM agent_task WHERE id = $1 AND start_not_before > now()")
        .bind(id).fetch_optional(pool).await.ok().flatten().flatten()
}

/// REQ-STS-001: a start time may be at most [`MAX_START_DELAY_DAYS`] ahead. A time in the past is allowed and means "now".
pub fn validate_start_not_before(at: DateTime<Utc>, now: DateTime<Utc>) -> Result<()> {
    if at > now + chrono::Duration::days(MAX_START_DELAY_DAYS) {
        return Err(Error::InvalidInput(format!("start_not_before must be within {MAX_START_DELAY_DAYS} days from now")));
    }
    Ok(())
}

type ClaimConflictRow = (String, Option<String>, String, String);

async fn claim_conflict_reason(pool: &PgPool, id: Uuid, actor: &str, action: &str) -> Error {
    let row: sqlx::Result<Option<ClaimConflictRow>> = sqlx::query_as(
        "SELECT task.status, task.claimed_by, COALESCE(task.execution_release, 'released'), \
                COALESCE((SELECT rc.execution_release FROM repository_change rc WHERE rc.id = task.repository_change_id), 'released') \
           FROM agent_task task WHERE task.id = $1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await;
    match row {
        Ok(Some((_, _, release, change_release))) if release == "held" || change_release == "held" => {
            Error::Conflict(format!("agent task {id} is held until an authorized execution release"))
        }
        Ok(Some((status, claimed_by, _, _))) if status == "in_progress" && claimed_by.as_deref() != Some(actor) => {
            Error::Conflict(format!("agent task {id} is claimed by someone else"))
        }
        // `agent-task-orchestration` task 1.1: a task refused because of
        // its dependencies must say so. Two rows reach here -- one still
        // marked `open` whose blockers were added after it (the CAS is
        // authoritative, the column is not), and one already marked
        // `blocked` -- and to the caller they are the same situation, so
        // they get the same answer rather than one useful message and
        // one "wrong state" that names no state worth acting on.
        // scheduled-task-start (REQ-STS-001): a task whose start time is ahead says when it may start.
        Ok(Some((status, _, _, _))) if status == "open" && task_start_in_the_future(pool, id).await.is_some() => {
            let at = task_start_in_the_future(pool, id).await.map_or_else(String::new, |at| at.format("%Y-%m-%d %H:%M").to_string());
            Error::Conflict(format!("agent task {id} may not start before {at} UTC"))
        }
        Ok(Some((status, _, _, _))) if status == "open" || status == "blocked" => {
            let blockers = unfinished_blocker_count(pool, id).await;
            if blockers > 0 {
                Error::Conflict(format!("agent task {id} cannot {action}: {blockers} blocking task(s) are not done yet"))
            } else {
                Error::Conflict(format!("agent task {id} cannot {action} from its current state ({status})"))
            }
        }
        Ok(Some((status, _, _, _))) => Error::Conflict(format!("agent task {id} cannot {action} from its current state ({status})")),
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
        skill_tags: &[String],
    ) -> Result<AgentTask> {
        self.create_with_start(id, repo_id, title, description, priority, author_subject, merge_request_id, repository_change_id, skill_tags, None).await
    }

    async fn create_with_start(
        &self,
        id: Uuid,
        repo_id: RepoId,
        title: &str,
        description: &str,
        priority: AgentTaskPriority,
        author_subject: &str,
        merge_request_id: Option<Uuid>,
        repository_change_id: Option<Uuid>,
        skill_tags: &[String],
        start_not_before: Option<DateTime<Utc>>,
    ) -> Result<AgentTask> {
        if let Some(at) = start_not_before {
            validate_start_not_before(at, Utc::now())?;
        }
        let query = format!("INSERT INTO agent_task (id, repo_id, title, description, priority, author_subject, merge_request_id, repository_change_id, skill_tags, start_not_before) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) \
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
            .bind(skill_tags)
            .bind(start_not_before)
            .fetch_one(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        row_to_task(row)
    }

    async fn set_start_not_before(&self, id: Uuid, start_not_before: Option<DateTime<Utc>>) -> Result<AgentTask> {
        if let Some(at) = start_not_before {
            validate_start_not_before(at, Utc::now())?;
        }
        let mut tx = self.pool.begin().await.map_err(|e| Error::Other(e.to_string()))?;
        // The row is locked for the check and the write: a claim or a dispatch cannot start a run between them.
        let status: Option<String> = sqlx::query_scalar("SELECT status FROM agent_task WHERE id = $1 FOR UPDATE")
            .bind(id).fetch_optional(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        let Some(status) = status else { return Err(Error::NotFound(format!("agent task {id}"))); };
        if matches!(status.as_str(), "done" | "cancelled") {
            return Err(Error::Conflict(format!("agent task {id} is {status}; its start time can no longer change")));
        }
        if task_has_live_run(&mut tx, id).await? {
            return Err(Error::Conflict(format!("agent task {id} has a run under way; its start time cannot change now")));
        }
        let query = format!("UPDATE agent_task SET start_not_before = $2, updated_at = now() WHERE id = $1 RETURNING {TASK_COLUMNS}");
        let row: Row = sqlx::query_as(sqlx::AssertSqlSafe(query)).bind(id).bind(start_not_before)
            .fetch_one(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        sqlx::query("UPDATE managed_job_intent SET start_not_before = $2, updated_at = now() WHERE task_id = $1 AND state IN ('pending', 'waiting_budget')")
            .bind(id).bind(start_not_before).execute(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
        row_to_task(row)
    }

    async fn create_review_follow_up(&self, repo_id: RepoId, merge_request_id: Uuid, author_subject: &str) -> Result<Option<AgentTask>> {
        let title = format!("Ответить на отзыв по MR {merge_request_id}");
        let description = format!("Обработать запрос изменений или замечание категории issue по merge request {merge_request_id}.");
        let query = format!(
            "INSERT INTO agent_task (id, repo_id, title, description, priority, author_subject, merge_request_id, task_kind) \
             VALUES ($1, $2, $3, $4, 'normal', $5, $6, 'review_follow_up') \
             ON CONFLICT DO NOTHING \
             RETURNING {TASK_COLUMNS}"
        );
        let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(Uuid::new_v4())
            .bind(repo_id.as_uuid())
            .bind(title)
            .bind(description)
            .bind(author_subject)
            .bind(merge_request_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| Error::Other(format!("failed to create review follow-up task: {e}")))?;
        row.map(row_to_task).transpose()
    }

    async fn adopt(
        &self,
        spec_change_id: Uuid,
        repository_change_id: Uuid,
        repo_id: RepoId,
        change_slug: &str,
        author_subject: &str,
        spec_change_task_ids: &[Uuid],
    ) -> Result<Vec<AgentTask>> {
        // A line whose task in this repository change was cancelled still names work that is
        // ahead: a re-adopt gives the line a fresh task, and the cancelled task retires its
        // line link instead of occupying the schema's one slot per line (the partial unique
        // index on (spec_change_task_id, repository_change_id)). The cancellation itself is
        // never undone -- the task keeps its status and history -- and a non-cancelled task of
        // the same line in another repository's change is untouched (this update is scoped to
        // this repository change).
        sqlx::query(
            "UPDATE agent_task SET spec_change_task_id = NULL, updated_at = now() \
              WHERE repository_change_id = $1 AND spec_change_task_id = ANY($2) AND status = 'cancelled'",
        )
        .bind(repository_change_id)
        .bind(spec_change_task_ids)
        .execute(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to retire cancelled tasks before adoption: {e}")))?;

        // SDEL L1 (REQ-SDEL-004): the first adoption of a change holds its execution; a later adoption keeps whatever
        // release state the change already has. Existing changes default to released, so this never re-holds history.
        sqlx::query(
            "UPDATE repository_change rc SET execution_release = 'held', execution_release_at = now(), \
                    execution_release_by = $2, execution_release_reason = 'adoption default hold' \
              WHERE rc.id = $1 AND (rc.execution_release IS NULL OR rc.execution_release = 'released') \
                AND NOT EXISTS (SELECT 1 FROM agent_task at WHERE at.repository_change_id = rc.id)",
        )
        .bind(repository_change_id)
        .bind(author_subject)
        .execute(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to hold the repository change before adoption: {e}")))?;

        let insert = "INSERT INTO agent_task (id, repo_id, title, description, priority, status, completed_at, author_subject, spec_change_task_id, repository_change_id, graph_version, execution_release, execution_release_at, execution_release_by, execution_release_reason) \
             SELECT gen_random_uuid(), $3, \
                    'Implement OpenSpec task ' || COALESCE(sct.number, 'item') || \
                    CASE WHEN sct.text = '' THEN '' ELSE ': ' || left(regexp_replace(sct.text, '\\s+', ' ', 'g'), 180) END, \
                    'Adopted from OpenSpec change ' || $4 || ': ' || sct.text, \
                    'normal', CASE WHEN sct.done THEN 'done' ELSE 'open' END, CASE WHEN sct.done THEN now() ELSE NULL END, $5, sct.id, $2, \
                    (SELECT COALESCE(MAX(v.version), 1) FROM work_graph_version v WHERE v.spec_change_id = $1), \
                    'released', NULL, NULL, NULL \
             FROM spec_change_task sct \
             WHERE sct.spec_change_id = $1 AND sct.id = ANY($6) \
             ON CONFLICT (spec_change_task_id, repository_change_id) \
             WHERE spec_change_task_id IS NOT NULL AND repository_change_id IS NOT NULL DO NOTHING";
        sqlx::query(insert)
            .bind(spec_change_id)
            .bind(repository_change_id)
            .bind(repo_id.as_uuid())
            .bind(change_slug)
            .bind(author_subject)
            .bind(spec_change_task_ids)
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

        // The dependencies a task declares in its own text ("зависит от 1.1") become edges between the adopted
        // tasks, so a dependent waits, blocked, for its blockers. The reading is the validator's
        // (`common::task_dependencies`). The pass covers every task of the change that exists now, in every
        // repository (REQ-TRB-005): a repository is adopted on its own, so the edge whose two ends lie in two
        // repositories is made by the `adopt` that comes second, and `add_dependency` is idempotent for the rest. A
        // number that is no task of this change is skipped here: the validator names it when the proposal is written.
        // `add_dependency` refuses a loop and moves only an `open` dependent, never one already under way.
        let declared: Vec<(Uuid, Option<Uuid>, Option<String>, String)> = sqlx::query_as(
            "SELECT at.id, at.repository_change_id, sct.number, sct.text FROM agent_task at JOIN spec_change_task sct ON sct.id = at.spec_change_task_id \
             WHERE sct.spec_change_id = $1 ORDER BY sct.position, at.id",
        )
        .bind(spec_change_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read the declared task dependencies: {e}")))?;
        let mut by_number: std::collections::BTreeMap<&str, Vec<(Uuid, Option<Uuid>)>> = std::collections::BTreeMap::new();
        for (id, task_repository_change, number, _) in &declared {
            if let Some(number) = number.as_deref() {
                by_number.entry(number).or_default().push((*id, *task_repository_change));
            }
        }
        for (blocked, blocked_repository_change, _, text) in &declared {
            for dependency in common::task_dependencies::declared_task_dependencies(text) {
                // The line's task in the dependent's own repository first (what a change that predates the binding of
                // lines to repositories has, one copy per repository); otherwise the only task the line has.
                let candidates = by_number.get(dependency.as_str()).map(Vec::as_slice).unwrap_or_default();
                let blocker = candidates
                    .iter()
                    .find(|(_, task_repository_change)| task_repository_change == blocked_repository_change)
                    .or(match candidates { [only] => Some(only), _ => None })
                    .map(|(id, _)| *id)
                    .filter(|blocker| blocker != blocked);
                if let Some(blocker) = blocker {
                    self.add_dependency(*blocked, blocker, author_subject).await?;
                }
            }
        }

        let query = format!("SELECT {TASK_COLUMNS} FROM agent_task WHERE repository_change_id = $1 ORDER BY created_at, id");
        let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(repository_change_id)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| Error::Other(format!("failed to read adopted OpenSpec tasks: {e}")))?;
        rows.into_iter().map(row_to_task).collect()
    }

    async fn apply_evidence_bindings(&self, repository_change_id: Uuid, updates: &[EvidenceBindingUpdate]) -> Result<()> {
        let unblocked = unblocked_predicate();
        for update in updates {
            sqlx::query("UPDATE agent_task SET evidence_binding = $3, updated_at = now() WHERE spec_change_task_id = $1 AND repository_change_id = $2")
                .bind(update.spec_change_task_id)
                .bind(repository_change_id)
                .bind(&update.binding)
                .execute(&self.pool)
                .await
                .map_err(|e| Error::Other(format!("failed to store the evidence binding of a task: {e}")))?;
            let query = if update.blocking {
                "UPDATE agent_task SET status = 'blocked', blocked_reason = 'evidence_unresolved', updated_at = now() \
                 WHERE spec_change_task_id = $1 AND repository_change_id = $2 \
                   AND (status = 'open' OR (status = 'blocked' AND blocked_reason = 'dependencies'))"
                    .to_owned()
            } else {
                format!(
                    "UPDATE agent_task SET status = CASE WHEN {unblocked} THEN 'open' ELSE 'blocked' END, \
                            blocked_reason = CASE WHEN {unblocked} THEN NULL ELSE 'dependencies' END, updated_at = now() \
                     WHERE spec_change_task_id = $1 AND repository_change_id = $2 AND status = 'blocked' AND blocked_reason = 'evidence_unresolved'"
                )
            };
            sqlx::query(sqlx::AssertSqlSafe(query))
                .bind(update.spec_change_task_id)
                .bind(repository_change_id)
                .execute(&self.pool)
                .await
                .map_err(|e| Error::Other(format!("failed to move a task by its evidence binding: {e}")))?;
        }
        Ok(())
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

    async fn page_for_repo(&self, repo_id: RepoId, filters: AgentTaskPageFilters) -> Result<AgentTaskPage> {
        const TAG_EXPLORE: &str = "EXISTS (SELECT 1 FROM unnest(skill_tags) AS t(tag) WHERE lower(btrim(t.tag)) = 'explore')";
        const TAG_PROPOSE: &str = "EXISTS (SELECT 1 FROM unnest(skill_tags) AS t(tag) WHERE lower(btrim(t.tag)) = 'propose')";
        // Literal, case-insensitive containment rather than ILIKE: a typed `%` or `_` stays a character the
        // reader meant, not a wildcard that quietly widens the search.
        let base = "repo_id = $1 AND ($2::text IS NULL OR status = $2) \
                    AND ($3::text IS NULL OR strpos(lower(title), lower($3)) > 0 \
                         OR strpos(lower(description), lower($3)) > 0 \
                         OR strpos(lower(COALESCE(claimed_by, '')), lower($3)) > 0)";
        let kind = filters.kind.as_deref().and_then(|kind| match kind {
            "explore" => Some(format!("({TAG_EXPLORE})")),
            "propose" => Some(format!("({TAG_PROPOSE})")),
            "without_explore" => Some(format!("NOT ({TAG_EXPLORE})")),
            "review" => Some(format!("(merge_request_id IS NOT NULL AND NOT ({TAG_EXPLORE}) AND NOT ({TAG_PROPOSE}))")),
            "spec" => Some(format!("(spec_change_task_id IS NOT NULL AND merge_request_id IS NULL AND NOT ({TAG_EXPLORE}) AND NOT ({TAG_PROPOSE}))")),
            "other" => Some(format!("(merge_request_id IS NULL AND spec_change_task_id IS NULL AND NOT ({TAG_EXPLORE}) AND NOT ({TAG_PROPOSE}))")),
            _ => None,
        });
        let status = filters.status.map(|status| status.as_str().to_owned());
        let pattern = filters.query.as_deref().map(str::trim).filter(|query| !query.is_empty()).map(str::to_owned);
        let limit = filters.limit.clamp(1, 200);
        let offset = filters.offset.max(0);

        let counts_sql = format!(
            "SELECT kind, count(*) FROM (\
               SELECT CASE \
                 WHEN {TAG_EXPLORE} THEN 'explore' \
                 WHEN {TAG_PROPOSE} THEN 'propose' \
                 WHEN merge_request_id IS NOT NULL THEN 'review' \
                 WHEN spec_change_task_id IS NOT NULL THEN 'spec' \
                 ELSE 'other' END AS kind \
               FROM agent_task WHERE {base}) counted GROUP BY kind"
        );
        let counts: Vec<(String, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(counts_sql))
            .bind(repo_id.as_uuid()).bind(status.as_deref()).bind(pattern.as_deref())
            .fetch_all(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        let kind_counts = counts.into_iter().collect();

        let filtered = match &kind { Some(kind) => format!(" AND {kind}"), None => String::new() };
        let total_sql = format!("SELECT count(*) FROM agent_task WHERE {base}{filtered}");
        let total: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(total_sql))
            .bind(repo_id.as_uuid()).bind(status.as_deref()).bind(pattern.as_deref())
            .fetch_one(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;

        let page_sql = format!(
            "SELECT {TASK_COLUMNS} FROM agent_task WHERE {base}{filtered} ORDER BY created_at DESC, id DESC LIMIT $4 OFFSET $5"
        );
        let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(page_sql))
            .bind(repo_id.as_uuid()).bind(status.as_deref()).bind(pattern.as_deref())
            .bind(limit).bind(offset)
            .fetch_all(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        let tasks = rows.into_iter().map(row_to_task).collect::<Result<Vec<_>>>()?;
        Ok(AgentTaskPage { tasks, total, kind_counts })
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

    async fn update_fields(
        &self,
        id: Uuid,
        title: Option<&str>,
        description: Option<&str>,
        priority: Option<AgentTaskPriority>,
        skill_tags: Option<&[String]>,
    ) -> Result<AgentTask> {
        let query = format!("UPDATE agent_task SET title = COALESCE($2, title), description = COALESCE($3, description), \
             priority = COALESCE($4, priority), skill_tags = COALESCE($5, skill_tags), updated_at = now() \
             WHERE id = $1 \
             RETURNING {TASK_COLUMNS}");
        let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(id)
            .bind(title)
            .bind(description)
            .bind(priority.map(|p| p.as_str()))
            .bind(skill_tags)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        row_to_task(row.ok_or_else(|| Error::NotFound(format!("agent task {id}")))?)
    }

    async fn claim(&self, id: Uuid, claimant: &str) -> Result<AgentTask> {
        let unblocked = unblocked_predicate();
        let query = format!("UPDATE agent_task SET status = 'in_progress', claimed_by = $2, claimed_at = now(), updated_at = now() \
             WHERE id = $1 AND status = 'open' AND {unblocked} \
               AND (execution_release IS NULL OR execution_release = 'released') \
               AND (repository_change_id IS NULL OR EXISTS (SELECT 1 FROM repository_change rc WHERE rc.id = agent_task.repository_change_id AND (rc.execution_release IS NULL OR rc.execution_release = 'released'))) \
               AND (task_kind <> 'review_follow_up' OR author_subject = $2) \
               AND (start_not_before IS NULL OR start_not_before <= now()) \
             RETURNING {TASK_COLUMNS}");
        let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query)).bind(id).bind(claimant).fetch_optional(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        match row {
            Some(row) => row_to_task(row),
            None => Err(claim_conflict_reason(&self.pool, id, claimant, "be claimed").await),
        }
    }

    async fn release_execution(&self, id: Uuid, actor: &str, reason: &str) -> Result<AgentTask> {
        let query = format!(
            "UPDATE agent_task SET execution_release = 'released', execution_release_at = now(), \
                    execution_release_by = $2, execution_release_reason = $3, updated_at = now() \
              WHERE id = $1 RETURNING {TASK_COLUMNS}"
        );
        let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(id)
            .bind(actor)
            .bind(reason)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        row.map(row_to_task).transpose()?.ok_or_else(|| Error::NotFound(format!("agent task {id}")))
    }

    async fn hold_execution(&self, id: Uuid, actor: &str, reason: &str) -> Result<AgentTask> {
        let query = format!(
            "UPDATE agent_task SET execution_release = 'held', execution_release_at = now(), \
                    execution_release_by = $2, execution_release_reason = $3, updated_at = now() \
              WHERE id = $1 RETURNING {TASK_COLUMNS}"
        );
        let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(id)
            .bind(actor)
            .bind(reason)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        row.map(row_to_task).transpose()?.ok_or_else(|| Error::NotFound(format!("agent task {id}")))
    }

    async fn release_execution_for_change(&self, repository_change_id: Uuid, repo_id: RepoId, actor: &str, reason: &str) -> Result<u64> {
        let mut tx = self.pool.begin().await.map_err(|e| Error::Other(e.to_string()))?;
        let changed = sqlx::query(
            "UPDATE repository_change SET execution_release = 'released', execution_release_at = now(), \
                    execution_release_by = $2, execution_release_reason = $3 \
              WHERE id = $1 AND repo_id = $4",
        )
        .bind(repository_change_id)
        .bind(actor)
        .bind(reason)
        .bind(repo_id.as_uuid())
        .execute(&mut *tx)
        .await
        .map_err(|e| Error::Other(e.to_string()))?
        .rows_affected();
        if changed == 0 {
            return Err(Error::NotFound(format!("repository change {repository_change_id}")));
        }
        let released: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM agent_task WHERE repository_change_id = $1 AND (execution_release IS NULL OR execution_release = 'released')",
        )
        .bind(repository_change_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;
        tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
        Ok(u64::try_from(released).unwrap_or(u64::MAX))
    }

    async fn hold_execution_for_change(&self, repository_change_id: Uuid, repo_id: RepoId, actor: &str, reason: &str) -> Result<u64> {
        let mut tx = self.pool.begin().await.map_err(|e| Error::Other(e.to_string()))?;
        let changed = sqlx::query(
            "UPDATE repository_change SET execution_release = 'held', execution_release_at = now(), \
                    execution_release_by = $2, execution_release_reason = $3 \
              WHERE id = $1 AND repo_id = $4",
        )
        .bind(repository_change_id)
        .bind(actor)
        .bind(reason)
        .bind(repo_id.as_uuid())
        .execute(&mut *tx)
        .await
        .map_err(|e| Error::Other(e.to_string()))?
        .rows_affected();
        if changed == 0 {
            return Err(Error::NotFound(format!("repository change {repository_change_id}")));
        }
        // The change hold does not rewrite task rows: a task-specific hold is kept, and tasks without one are now held by
        // the change. The count is the number of tasks whose effective state the change hold now governs.
        let held: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM agent_task WHERE repository_change_id = $1 AND (execution_release IS NULL OR execution_release = 'released')",
        )
        .bind(repository_change_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;
        tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
        Ok(u64::try_from(held).unwrap_or(u64::MAX))
    }

    async fn block(&self, id: Uuid, claimant: &str) -> Result<AgentTask> {
        // A repeated call on an already-blocked task keeps the reason it was blocked for.
        let query = format!("UPDATE agent_task SET status = 'blocked', blocked_reason = COALESCE(blocked_reason, 'clarification'), \
             claimed_by = NULL, claimed_at = NULL, updated_at = now() \
             WHERE id = $1 AND ((status = 'in_progress' AND claimed_by = $2) OR status = 'blocked') \
             RETURNING {TASK_COLUMNS}");
        let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query)).bind(id).bind(claimant).fetch_optional(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        match row {
            Some(row) => row_to_task(row),
            None => Err(claim_conflict_reason(&self.pool, id, claimant, "be blocked").await),
        }
    }

    async fn reopen_cancelled(&self, id: Uuid) -> Result<AgentTask> {
        let mut tx = self.pool.begin().await.map_err(|e| Error::Other(e.to_string()))?;
        let task = reopen_cancelled_task(&mut tx, id).await?;
        tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
        Ok(task)
    }

    async fn reopen_for_new_attempt(&self, id: Uuid) -> Result<AgentTask> {
        let query = format!(
            "UPDATE agent_task SET status = 'open', blocked_reason = NULL, claimed_by = NULL, claimed_at = NULL, attempt_generation = attempt_generation + 1, updated_at = now() \
             WHERE id = $1 AND status = 'blocked' AND blocked_reason = 'clarification' RETURNING {TASK_COLUMNS}"
        );
        let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        row_to_task(row.ok_or_else(|| Error::Conflict(format!("agent task {id} is not blocked for clarification")))?)
    }

    async fn block_for_decomposition(&self, id: Uuid) -> Result<AgentTask> {
        let query = format!(
            "UPDATE agent_task SET status = 'blocked', blocked_reason = 'decomposition', claimed_by = NULL, claimed_at = NULL, updated_at = now() \
             WHERE id = $1 AND (status = 'in_progress' OR (status = 'blocked' AND blocked_reason = 'decomposition')) RETURNING {TASK_COLUMNS}"
        );
        let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query)).bind(id).fetch_optional(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        match row {
            Some(row) => row_to_task(row),
            None => Err(claim_conflict_reason(&self.pool, id, "", "be blocked for decomposition").await),
        }
    }

    async fn block_for_clarification(&self, id: Uuid) -> Result<AgentTask> {
        let query = format!(
            "UPDATE agent_task SET status = 'blocked', blocked_reason = 'clarification', claimed_by = NULL, claimed_at = NULL, updated_at = now() \
             WHERE id = $1 AND (status = 'in_progress' OR (status = 'blocked' AND blocked_reason = 'clarification')) RETURNING {TASK_COLUMNS}"
        );
        let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query)).bind(id).fetch_optional(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        match row {
            Some(row) => row_to_task(row),
            None => Err(claim_conflict_reason(&self.pool, id, "", "be blocked for clarification").await),
        }
    }

    async fn reopen_after_decomposition(&self, id: Uuid) -> Result<AgentTask> {
        let query = format!(
            "UPDATE agent_task SET status = 'open', blocked_reason = NULL, attempt_generation = attempt_generation + 1, updated_at = now() \
             WHERE id = $1 AND status = 'blocked' AND blocked_reason = 'decomposition' RETURNING {TASK_COLUMNS}"
        );
        let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query)).bind(id).fetch_optional(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        match row {
            Some(row) => row_to_task(row),
            None => {
                let task = self.get(id).await?;
                Err(Error::Conflict(format!("agent task {id} is not blocked for decomposition (status {})", task.status.as_str())))
            }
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

    async fn complete_with_merge_request(&self, id: Uuid, claimant: &str, merge_request_id: Option<Uuid>) -> Result<AgentTask> {
        let query = format!("UPDATE agent_task SET status = 'done', completed_at = now(), updated_at = now(), \
             merge_request_id = COALESCE($3, merge_request_id) \
             WHERE id = $1 AND status = 'in_progress' AND claimed_by = $2 \
             RETURNING {TASK_COLUMNS}");
        let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query)).bind(id).bind(claimant).bind(merge_request_id).fetch_optional(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        match row {
            Some(row) => row_to_task(row),
            None => Err(claim_conflict_reason(&self.pool, id, claimant, "be completed").await),
        }
    }

    async fn cancel(&self, id: Uuid) -> Result<AgentTask> {
        // REQ-ACI-029 (task 4.2): the retries the chain still holds for this task (waiting, or reserved but without a
        // Job) are cancelled in the same transaction, so the controller's due list never returns them. The run reserved
        // under such a retry is cancelled and its grant revoked with it. A run past `created` has a Job or a worker
        // behind it and is left alone here.
        let mut tx = self.pool.begin().await.map_err(|e| Error::Other(e.to_string()))?;
        let query = format!("UPDATE agent_task SET status = 'cancelled', blocked_reason = NULL, updated_at = now() \
             WHERE id = $1 AND status IN ('open', 'in_progress', 'blocked') \
             RETURNING {TASK_COLUMNS}");
        let row: Option<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query)).bind(id).fetch_optional(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
        let Some(row) = row else {
            // A missing actor is safe here: the CAS above already
            // accepts every state `claim_conflict_reason`'s own
            // claimant-mismatch branch could otherwise fire for
            // (`open`, `in_progress`, `blocked`), so reaching this arm means the
            // real row is `done`/`cancelled` -- always the plain
            // state-conflict message, actor unused.
            return Err(claim_conflict_reason(&self.pool, id, "", "be cancelled").await);
        };
        cancel_pending_retries(&mut tx, &[id]).await?;
        tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
        row_to_task(row)
    }

    async fn delete(&self, id: Uuid) -> Result<()> {
        let result = sqlx::query("DELETE FROM agent_task WHERE id = $1").bind(id).execute(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        if result.rows_affected() == 0 {
            return Err(Error::NotFound(format!("agent task {id}")));
        }
        Ok(())
    }

    async fn add_dependency(&self, blocked: Uuid, blocking: Uuid, created_by: &str) -> Result<AgentTask> {
        if blocked == blocking {
            return Err(Error::Conflict(format!("agent task {blocked} cannot block itself")));
        }

        let mut tx = self.pool.begin().await.map_err(|e| Error::Other(e.to_string()))?;

        // Two callers adding edges concurrently can each see an
        // acyclic graph and together create a cycle -- the classic
        // check-then-act hole, and one the correlated subquery trick
        // used in `claim` cannot close, because the thing being checked
        // is the graph, not one row. Edge creation is rare (a handful
        // per adopted change), so serializing all of it behind one
        // advisory lock costs nothing real and removes the hole
        // outright, which a narrower per-task lock would not: a cycle
        // is a property of the whole graph, not of either endpoint.
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(AGENT_TASK_DEPENDENCY_LOCK)
            .execute(&mut *tx)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;

        for id in [blocked, blocking] {
            let exists: Option<(Uuid,)> =
                sqlx::query_as("SELECT id FROM agent_task WHERE id = $1").bind(id).fetch_optional(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
            if exists.is_none() {
                return Err(Error::NotFound(format!("agent task {id}")));
            }
        }

        // Does `blocking` already sit downstream of `blocked`? If so,
        // this edge closes a loop. `reach` walks the graph in the
        // blocking -> blocked direction from `blocked`, collecting
        // everything that `blocked` already holds up, transitively.
        let closes_cycle: bool = sqlx::query_scalar(
            "WITH RECURSIVE reach(id) AS ( \
                 SELECT $1::uuid \
               UNION \
                 SELECT d.blocked_task_id FROM agent_task_dependency d JOIN reach r ON d.blocking_task_id = r.id \
             ) \
             SELECT EXISTS (SELECT 1 FROM reach WHERE id = $2)",
        )
        .bind(blocked)
        .bind(blocking)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| Error::Other(e.to_string()))?;
        if closes_cycle {
            return Err(Error::Conflict(format!(
                "agent task {blocking} is already blocked by {blocked}, directly or transitively -- this dependency would close a cycle and leave both unclaimable"
            )));
        }

        sqlx::query("INSERT INTO agent_task_dependency (blocked_task_id, blocking_task_id, created_by) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING")
            .bind(blocked)
            .bind(blocking)
            .bind(created_by)
            .execute(&mut *tx)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;

        // Only `open` moves. An `in_progress` task is already being
        // worked on and yanking it back would strand its claimant; a
        // terminal task is nobody's business to reopen. The edge is
        // still recorded for all of them -- it just has nothing to say
        // about a task that is no longer waiting to start.
        let unblocked = unblocked_predicate();
        let query = format!(
            "UPDATE agent_task SET status = 'blocked', blocked_reason = 'dependencies', updated_at = now() \
             WHERE id = $1 AND status = 'open' AND NOT {unblocked} \
             RETURNING {TASK_COLUMNS}"
        );
        let updated: Option<Row> =
            sqlx::query_as(sqlx::AssertSqlSafe(query)).bind(blocked).fetch_optional(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;

        let task = match updated {
            Some(row) => row_to_task(row)?,
            None => {
                let query = format!("SELECT {TASK_COLUMNS} FROM agent_task WHERE id = $1");
                let row: Row =
                    sqlx::query_as(sqlx::AssertSqlSafe(query)).bind(blocked).fetch_one(&mut *tx).await.map_err(|e| Error::Other(e.to_string()))?;
                row_to_task(row)?
            }
        };

        tx.commit().await.map_err(|e| Error::Other(e.to_string()))?;
        Ok(task)
    }

    async fn remove_dependency(&self, blocked: Uuid, blocking: Uuid) -> Result<AgentTask> {
        let result = sqlx::query("DELETE FROM agent_task_dependency WHERE blocked_task_id = $1 AND blocking_task_id = $2")
            .bind(blocked)
            .bind(blocking)
            .execute(&self.pool)
            .await
            .map_err(|e| Error::Other(e.to_string()))?;
        if result.rows_affected() == 0 {
            return Err(Error::NotFound(format!("dependency of agent task {blocked} on {blocking}")));
        }
        // If that was the last unfinished blocker, this is design.md's
        // own escape hatch for Развилка 11: a `cancelled` blocker leaves
        // its dependent `blocked` forever until someone removes the
        // edge, and that removal has to actually unblock, or the escape
        // hatch is fake. If other blockers remain, `try_open_if_unblocked`
        // is a no-op and the task stays `blocked` as it should.
        match try_open_if_unblocked(&self.pool, blocked).await? {
            Some(task) => Ok(task),
            None => self.get(blocked).await,
        }
    }

    async fn list_blockers(&self, blocked: Uuid) -> Result<Vec<AgentTask>> {
        let query = format!(
            "SELECT {} FROM agent_task t JOIN agent_task_dependency d ON d.blocking_task_id = t.id \
             WHERE d.blocked_task_id = $1 ORDER BY t.created_at, t.id",
            prefixed_task_columns("t")
        );
        let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query)).bind(blocked).fetch_all(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        rows.into_iter().map(row_to_task).collect()
    }

    async fn history(&self, task_id: Uuid, after_seq: i32, limit: i64) -> Result<Vec<crate::agent_task_event::TaskHistoryEvent>> {
        crate::agent_task_event::history(&self.pool, task_id, after_seq, limit).await
    }

    async fn list_blocked_by(&self, blocking: Uuid) -> Result<Vec<AgentTask>> {
        let query = format!(
            "SELECT {} FROM agent_task t JOIN agent_task_dependency d ON d.blocked_task_id = t.id \
             WHERE d.blocking_task_id = $1 ORDER BY t.created_at, t.id",
            prefixed_task_columns("t")
        );
        let rows: Vec<Row> = sqlx::query_as(sqlx::AssertSqlSafe(query)).bind(blocking).fetch_all(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;
        rows.into_iter().map(row_to_task).collect()
    }

    async fn unblock_dependents(&self, blocking: Uuid) -> Result<Vec<AgentTask>> {
        // Candidates only, deliberately unfiltered by status: the real
        // gate is `try_open_if_unblocked`'s own `WHERE status =
        // 'blocked' AND {unblocked}`, re-checked per candidate. A task
        // another blocker already freed, or one still not `blocked` at
        // all, simply yields `None` here rather than needing to be
        // excluded up front.
        let candidates: Vec<(Uuid,)> =
            sqlx::query_as("SELECT DISTINCT blocked_task_id FROM agent_task_dependency WHERE blocking_task_id = $1").bind(blocking).fetch_all(&self.pool).await.map_err(|e| Error::Other(e.to_string()))?;

        let mut opened = Vec::new();
        for (blocked,) in candidates {
            if let Some(task) = try_open_if_unblocked(&self.pool, blocked).await? {
                opened.push(task);
            }
        }
        Ok(opened)
    }
}

/// REQ-ECI-001/005: whether a task carries an execution-pin tag. Pins are set
/// by a person, seed or adoption; an agent token may not add, replace or
/// remove one through the task REST/MCP write paths.
pub fn carries_execution_pin(tags: &[String]) -> bool {
    tags.iter().any(|tag| {
        tag.starts_with("product-process-profile:") || tag.starts_with("product-process-deployment:")
    })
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

    /// Every line of a change: what adoption was before a line could name its repository.
    async fn all_task_ids(pool: &PgPool, spec_change_id: Uuid) -> Vec<Uuid> {
        sqlx::query_scalar("SELECT id FROM spec_change_task WHERE spec_change_id = $1 ORDER BY position").bind(spec_change_id).fetch_all(pool).await.unwrap()
    }

    async fn make_merge_request(pool: &PgPool, repo_id: RepoId) -> Uuid {
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO merge_request (id, target_repo_id, target_branch, source_repo_id, source_branch, title, author_subject) \
             VALUES ($1, $2, 'main', $2, 'feature-' || $1::text, 'Title', 'alice')",
        )
        .bind(id)
        .bind(repo_id.as_uuid())
        .execute(pool)
        .await
        .unwrap();
        id
    }

    /// Decided with the user (mvp-ai-programming-path 4.1): the dependencies a task declares in its text
    /// ("зависит от 1.1") become edges between the adopted tasks. The dependent waits, blocked, until its blockers
    /// are done; a redelivered adoption adds no task and no edge; a number that is not a task of the change is skipped.
    #[tokio::test]
    async fn adoption_turns_the_declared_dependencies_of_the_tasks_into_edges_once() {
        let pool = test_support::ephemeral_db_pool().await;
        let implementation_repo = make_repo(&pool).await;
        let spec_repo = make_repo(&pool).await;
        let system_id = Uuid::new_v4();
        let spec_change_id = Uuid::new_v4();
        let repository_change_id = Uuid::new_v4();
        sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')").bind(system_id).bind(format!("dag-system-{system_id}")).bind(format!("dag_{}", &system_id.simple().to_string()[..16])).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)").bind(spec_repo.as_uuid()).bind(system_id).bind("a".repeat(40)).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'dag-change', $4)").bind(spec_change_id).bind(system_id).bind(spec_repo.as_uuid()).bind("a".repeat(40)).execute(&pool).await.unwrap();
        for (position, (number, text)) in [
            ("1.1", "Build the model (Sonnet; REQ-X-001)"),
            ("1.2", "Add the route (Sonnet; зависит от 1.1; REQ-X-001)"),
            ("2.1", "Add the page (Sonnet; зависит от 1.1, 1.2 и `other-change` 4.4; REQ-X-001)"),
            ("2.2", "Write the guide (Sonnet; зависит от 9.9; REQ-X-001)"),
        ].into_iter().enumerate() {
            sqlx::query("INSERT INTO spec_change_task (id, spec_change_id, section, number, text, done, position) VALUES ($1, $2, 'Plan', $3, $4, false, $5)").bind(Uuid::new_v4()).bind(spec_change_id).bind(number).bind(text).bind(position as i32).execute(&pool).await.unwrap();
        }
        sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'PLANNED')").bind(repository_change_id).bind(spec_change_id).bind(implementation_repo.as_uuid()).execute(&pool).await.unwrap();
        let tasks = PostgresAgentTaskRepository::new(pool.clone());

        let adopted = tasks.adopt(spec_change_id, repository_change_id, implementation_repo, "dag-change", "adopter", &all_task_ids(&pool, spec_change_id).await).await.unwrap();
        tasks.release_execution_for_change(repository_change_id, implementation_repo, "test", "claim in this test").await.unwrap();
        let by_number = |number: &str| { let pool = pool.clone(); let number = number.to_string(); async move { sqlx::query_as::<_, (Uuid, String, Option<String>)>("SELECT t.id, t.status, t.blocked_reason FROM agent_task t JOIN spec_change_task sct ON sct.id = t.spec_change_task_id WHERE t.repository_change_id = $1 AND sct.number = $2").bind(repository_change_id).bind(number).fetch_one(&pool).await.unwrap() } };
        let edges = || { let pool = pool.clone(); async move { sqlx::query_as::<_, (String, String)>("SELECT blocked.title, blocker.title FROM agent_task_dependency d JOIN agent_task blocked ON blocked.id = d.blocked_task_id JOIN agent_task blocker ON blocker.id = d.blocking_task_id WHERE blocked.repository_change_id = $1 ORDER BY 1, 2").bind(repository_change_id).fetch_all(&pool).await.unwrap().into_iter().map(|(a, b)| (a[24..27].to_string(), b[24..27].to_string())).collect::<Vec<_>>() } };
        assert_eq!(adopted.len(), 4, "four tasks");
        assert_eq!(edges().await, vec![("1.2".to_string(), "1.1".to_string()), ("2.1".to_string(), "1.1".to_string()), ("2.1".to_string(), "1.2".to_string())], "the declared edges and no others: 9.9 is no task of the change and 4.4 belongs to another one");
        let ((_, first, _), (_, second, second_reason), (_, third, _), (_, fourth, _)) = (by_number("1.1").await, by_number("1.2").await, by_number("2.1").await, by_number("2.2").await);
        assert_eq!((first.as_str(), second.as_str(), second_reason.as_deref(), third.as_str(), fourth.as_str()), ("open", "blocked", Some("dependencies"), "blocked", "open"), "only a task with nothing to wait for is open");

        // A redelivery makes no task and no edge.
        tasks.adopt(spec_change_id, repository_change_id, implementation_repo, "dag-change", "adopter", &all_task_ids(&pool, spec_change_id).await).await.unwrap();
        assert_eq!(edges().await.len(), 3);
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_task WHERE repository_change_id = $1").bind(repository_change_id).fetch_one(&pool).await.unwrap();
        assert_eq!(count, 4);

        // The dependent opens when its last blocker is done, and not before.
        let (first_id, ..) = by_number("1.1").await;
        tasks.claim(first_id, "worker").await.unwrap();
        tasks.complete(first_id, "worker").await.unwrap();
        let opened = tasks.unblock_dependents(first_id).await.unwrap();
        assert_eq!(opened.iter().map(|t| &t.title[24..27]).collect::<Vec<_>>(), vec!["1.2"], "2.1 still waits for 1.2");
        assert_eq!(by_number("2.1").await.1, "blocked");
    }

    /// evidence-graph REQ-EVG-003: the run that the cancellation of a task ends before it started is terminal like any other, so it leaves
    /// its report too, once, in the transaction of the cancellation.
    #[tokio::test]
    async fn a_run_cancelled_with_its_task_leaves_its_report() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool.clone());
        let task = tasks.create(Uuid::new_v4(), repo_id, "cancelled task", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        let parent = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_run (id, repo_id, subject, token_kind, harness, agent_task_id) VALUES ($1, $2, 'controller', 'agent', 'managed', $3)").bind(parent).bind(repo_id.as_uuid()).bind(task.id).execute(&pool).await.unwrap();
        let intent_id: Uuid = sqlx::query_scalar(
            "INSERT INTO managed_job_intent (repo_id, task_id, dedup_key, operation_key, profile_id, profile_version, run_id, state) VALUES ($1, $2, $3, $4, 'p', 1, $5, 'job_created') RETURNING id",
        )
        .bind(repo_id.as_uuid())
        .bind(task.id)
        .bind(format!("k-{}", task.id))
        .bind(format!("o-{}", task.id))
        .bind(parent)
        .fetch_one(&pool)
        .await
        .unwrap();
        let child = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_run (id, repo_id, subject, token_kind, harness, agent_task_id) VALUES ($1, $2, 'controller', 'agent', 'managed', $3)").bind(child).bind(repo_id.as_uuid()).bind(task.id).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO managed_job_retry (intent_id, repo_id, task_id, attempt, parent_run_id, child_run_id, operation_key, profile_id, profile_version, escalation_level, root_profile_id, root_profile_version, profile_attempt) VALUES ($1, $2, $3, 2, $4, $5, 'retry-op', 'p', 1, 0, 'p', 1, 1)")
            .bind(intent_id).bind(repo_id.as_uuid()).bind(task.id).bind(parent).bind(child).execute(&pool).await.unwrap();
        let reports = |run: Uuid| {
            let pool = pool.clone();
            async move { sqlx::query_as::<_, (String, serde_json::Value, String)>("SELECT subject_kind, predicate, produced_by_id FROM evidence WHERE subject_ref = $1 AND predicate_type = 'agent.reported'").bind(run.to_string()).fetch_all(&pool).await.unwrap() }
        };
        assert!(reports(child).await.is_empty());

        tasks.cancel(task.id).await.unwrap();
        let status: String = sqlx::query_scalar("SELECT status FROM agent_run WHERE id = $1").bind(child).fetch_one(&pool).await.unwrap();
        assert_eq!(status, "cancelled");
        assert_eq!(reports(child).await, vec![("agent_run".to_string(), serde_json::json!({ "outcome": "cancelled", "status": "cancelled" }), "controller".to_string())]);
        assert!(reports(parent).await.is_empty(), "a run past `created` is left alone, and so is its report");
    }

    /// REQ-TRB-002: `adopt` creates the lines it is told to create and no other line of the change; a later call that names
    /// another line adds it, and a repeated call adds nothing.
    #[tokio::test]
    async fn adopt_creates_only_the_lines_it_is_told_to() {
        let pool = test_support::ephemeral_db_pool().await;
        let implementation_repo = make_repo(&pool).await;
        let spec_repo = make_repo(&pool).await;
        let (system_id, spec_change_id, repository_change_id) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')").bind(system_id).bind(format!("subset-{system_id}")).bind(format!("subset_{}", &system_id.simple().to_string()[..16])).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', 'sha')").bind(spec_repo.as_uuid()).bind(system_id).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'subset-change', 'sha')").bind(spec_change_id).bind(system_id).bind(spec_repo.as_uuid()).execute(&pool).await.unwrap();
        let mut ids = Vec::new();
        for (position, number) in ["1.1", "1.2", "2.1"].into_iter().enumerate() {
            let id = Uuid::new_v4();
            sqlx::query("INSERT INTO spec_change_task (id, spec_change_id, section, number, text, done, position) VALUES ($1, $2, 'Plan', $3, 'Do it', false, $4)").bind(id).bind(spec_change_id).bind(number).bind(position as i32).execute(&pool).await.unwrap();
            ids.push(id);
        }
        sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'PLANNED')").bind(repository_change_id).bind(spec_change_id).bind(implementation_repo.as_uuid()).execute(&pool).await.unwrap();
        let tasks = PostgresAgentTaskRepository::new(pool.clone());
        let numbers = |adopted: &[AgentTask]| { let mut numbers: Vec<String> = adopted.iter().map(|task| task.title[24..27].to_string()).collect(); numbers.sort(); numbers };

        let first = tasks.adopt(spec_change_id, repository_change_id, implementation_repo, "subset-change", "adopter", &ids[..2]).await.unwrap();
        assert_eq!(numbers(&first), vec!["1.1", "1.2"], "only the two named lines");
        let repeated = tasks.adopt(spec_change_id, repository_change_id, implementation_repo, "subset-change", "adopter", &ids[..2]).await.unwrap();
        assert_eq!(numbers(&repeated), vec!["1.1", "1.2"], "a repeated call adds nothing");
        let none = tasks.adopt(spec_change_id, repository_change_id, implementation_repo, "subset-change", "adopter", &[]).await.unwrap();
        assert_eq!(numbers(&none), vec!["1.1", "1.2"], "naming no line adds no line");
        let later = tasks.adopt(spec_change_id, repository_change_id, implementation_repo, "subset-change", "adopter", &ids[2..]).await.unwrap();
        assert_eq!(numbers(&later), vec!["1.1", "1.2", "2.1"], "a later call adds the line it names");
    }

    /// SDEL L1 (REQ-SDEL-004/005): first adoption holds the change, not the task; change release releases ordinary tasks but
    /// not a task-specific hold; repeat adoption keeps both the tasks and the hold; a manual task stays released.
    #[tokio::test]
    async fn adoption_holds_the_change_and_a_task_specific_hold_survives_change_release() {
        let pool = test_support::ephemeral_db_pool().await;
        let implementation_repo = make_repo(&pool).await;
        let spec_repo = make_repo(&pool).await;
        let (system_id, spec_change_id, repository_change_id) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')").bind(system_id).bind(format!("sdel-{system_id}")).bind(format!("sdel_{}", &system_id.simple().to_string()[..16])).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', 'sha')").bind(spec_repo.as_uuid()).bind(system_id).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'sdel-change', 'sha')").bind(spec_change_id).bind(system_id).bind(spec_repo.as_uuid()).execute(&pool).await.unwrap();
        let mut ids = Vec::new();
        for (position, number) in ["1.1", "1.2"].into_iter().enumerate() {
            let id = Uuid::new_v4();
            sqlx::query("INSERT INTO spec_change_task (id, spec_change_id, section, number, text, done, position) VALUES ($1, $2, 'Plan', $3, 'Do it', false, $4)").bind(id).bind(spec_change_id).bind(number).bind(position as i32).execute(&pool).await.unwrap();
            ids.push(id);
        }
        sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'PLANNED')").bind(repository_change_id).bind(spec_change_id).bind(implementation_repo.as_uuid()).execute(&pool).await.unwrap();
        let tasks = PostgresAgentTaskRepository::new(pool.clone());
        let adopted = tasks.adopt(spec_change_id, repository_change_id, implementation_repo, "sdel-change", "adopter", &ids).await.unwrap();
        let task_ids: Vec<Uuid> = adopted.iter().map(|task| task.id).collect();
        assert!(adopted.iter().all(|task| task.execution_release == "released"), "the change holds, not the task");
        let (change_release,): (String,) = sqlx::query_as("SELECT execution_release FROM repository_change WHERE id = $1").bind(repository_change_id).fetch_one(&pool).await.unwrap();
        assert_eq!(change_release, "held");
        assert!(tasks.claim(task_ids[0], "worker").await.is_err(), "the change hold blocks the claim");
        assert_eq!(tasks.release_execution_for_change(repository_change_id, implementation_repo, "owner", "ready").await.unwrap(), 2);
        assert_eq!(tasks.claim(task_ids[0], "worker").await.unwrap().status, AgentTaskStatus::InProgress);

        assert_eq!(tasks.hold_execution(task_ids[1], "owner", "hold me").await.unwrap().execution_release, "held");
        assert_eq!(tasks.release_execution_for_change(repository_change_id, implementation_repo, "owner", "again").await.unwrap(), 1);
        assert_eq!(tasks.get(task_ids[1]).await.unwrap().execution_release, "held", "change release does not clear a task-specific hold");
        assert!(tasks.claim(task_ids[1], "worker").await.is_err());
        assert_eq!(tasks.release_execution(task_ids[1], "owner", "task ready").await.unwrap().execution_release, "released");
        assert_eq!(tasks.claim(task_ids[1], "worker").await.unwrap().status, AgentTaskStatus::InProgress);

        let repeated = tasks.adopt(spec_change_id, repository_change_id, implementation_repo, "sdel-change", "adopter", &ids).await.unwrap();
        assert_eq!(repeated.len(), 2, "re-adoption adds no duplicate");
        assert_eq!(tasks.get(task_ids[1]).await.unwrap().execution_release, "released", "re-adoption does not invent a hold");

        let manual = tasks.create(Uuid::new_v4(), implementation_repo, "manual", "", AgentTaskPriority::Normal, "owner", None, None, &[]).await.unwrap();
        assert_eq!(manual.execution_release, "released");
        assert_eq!(tasks.claim(manual.id, "worker").await.unwrap().status, AgentTaskStatus::InProgress);
    }

    /// SDEL L4 (REQ-SDEL-004/005): re-holding the whole change after a release blocks claims again without rewriting the
    /// task rows, and a task-specific hold survives it.
    #[tokio::test]
    async fn change_hold_again_does_not_rewrite_task_state_and_a_task_hold_survives() {
        let pool = test_support::ephemeral_db_pool().await;
        let implementation_repo = make_repo(&pool).await;
        let spec_repo = make_repo(&pool).await;
        let (system_id, spec_change_id, repository_change_id) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')").bind(system_id).bind(format!("ecu-{system_id}")).bind(format!("ecu_{}", &system_id.simple().to_string()[..16])).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', 'sha')").bind(spec_repo.as_uuid()).bind(system_id).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'ecu-change', 'sha')").bind(spec_change_id).bind(system_id).bind(spec_repo.as_uuid()).execute(&pool).await.unwrap();
        let mut ids = Vec::new();
        for (position, number) in ["1.1", "1.2"].into_iter().enumerate() {
            let id = Uuid::new_v4();
            sqlx::query("INSERT INTO spec_change_task (id, spec_change_id, section, number, text, done, position) VALUES ($1, $2, 'Plan', $3, 'Do it', false, $4)").bind(id).bind(spec_change_id).bind(number).bind(position as i32).execute(&pool).await.unwrap();
            ids.push(id);
        }
        sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'PLANNED')").bind(repository_change_id).bind(spec_change_id).bind(implementation_repo.as_uuid()).execute(&pool).await.unwrap();
        let tasks = PostgresAgentTaskRepository::new(pool.clone());
        let adopted = tasks.adopt(spec_change_id, repository_change_id, implementation_repo, "ecu-change", "adopter", &ids).await.unwrap();
        let task_ids: Vec<Uuid> = adopted.iter().map(|task| task.id).collect();
        tasks.release_execution_for_change(repository_change_id, implementation_repo, "owner", "ready").await.unwrap();
        assert_eq!(tasks.hold_execution(task_ids[1], "owner", "hold me").await.unwrap().execution_release, "held");

        // The change hold governs only the task without its own hold, and blocks its claim again.
        assert_eq!(tasks.hold_execution_for_change(repository_change_id, implementation_repo, "owner", "pause").await.unwrap(), 1);
        let (change_release,): (String,) = sqlx::query_as("SELECT execution_release FROM repository_change WHERE id = $1").bind(repository_change_id).fetch_one(&pool).await.unwrap();
        assert_eq!(change_release, "held");
        assert!(tasks.claim(task_ids[0], "worker").await.is_err(), "the change hold blocks the claim again");
        assert_eq!(tasks.get(task_ids[1]).await.unwrap().execution_release, "held", "the change hold does not rewrite the task row, and the task hold is kept");
        assert!(tasks.claim(task_ids[1], "worker").await.is_err());
        // A task-level release does not bypass the change hold either.
        assert_eq!(tasks.release_execution(task_ids[1], "owner", "task ready").await.unwrap().execution_release, "released");
        assert!(tasks.claim(task_ids[1], "worker").await.is_err(), "a task release does not bypass the change hold");
    }

    /// SDEL L1 (REQ-SDEL-005): release is idempotent; a released dependent waits for its DAG blocker and becomes claimable
    /// after the blocker is done without a second release.
    #[tokio::test]
    async fn release_is_idempotent_and_a_released_dependent_becomes_eligible_after_its_blocker() {
        let pool = test_support::ephemeral_db_pool().await;
        let implementation_repo = make_repo(&pool).await;
        let spec_repo = make_repo(&pool).await;
        let (system_id, spec_change_id, repository_change_id) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')").bind(system_id).bind(format!("sdel-dag-{system_id}")).bind(format!("sdel_dag_{}", &system_id.simple().to_string()[..16])).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', 'sha')").bind(spec_repo.as_uuid()).bind(system_id).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'sdel-dag', 'sha')").bind(spec_change_id).bind(system_id).bind(spec_repo.as_uuid()).execute(&pool).await.unwrap();
        let mut ids = Vec::new();
        for (position, (number, text)) in [("1.1", "First (Sonnet; REQ-X-001)"), ("1.2", "Second (Sonnet; зависит от 1.1; REQ-X-001)")].into_iter().enumerate() {
            let id = Uuid::new_v4();
            sqlx::query("INSERT INTO spec_change_task (id, spec_change_id, section, number, text, done, position) VALUES ($1, $2, 'Plan', $3, $4, false, $5)").bind(id).bind(spec_change_id).bind(number).bind(text).bind(position as i32).execute(&pool).await.unwrap();
            ids.push(id);
        }
        sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'PLANNED')").bind(repository_change_id).bind(spec_change_id).bind(implementation_repo.as_uuid()).execute(&pool).await.unwrap();
        let tasks = PostgresAgentTaskRepository::new(pool.clone());
        let adopted = tasks.adopt(spec_change_id, repository_change_id, implementation_repo, "sdel-dag", "adopter", &ids).await.unwrap();
        let first = adopted.iter().find(|task| task.spec_change_task_id == Some(ids[0])).unwrap().id;
        let second = adopted.iter().find(|task| task.spec_change_task_id == Some(ids[1])).unwrap().id;
        assert_eq!(tasks.get(second).await.unwrap().blocked_reason, Some(AgentTaskBlockedReason::Dependencies));

        tasks.release_execution_for_change(repository_change_id, implementation_repo, "owner", "ready").await.unwrap();
        let again = tasks.release_execution_for_change(repository_change_id, implementation_repo, "owner", "again").await.unwrap();
        assert_eq!(again, 2, "the second release is idempotent and moves nothing");
        assert!(tasks.claim(second, "worker").await.is_err(), "the dependency still blocks the released task");

        tasks.claim(first, "worker").await.unwrap();
        tasks.complete(first, "worker").await.unwrap();
        tasks.unblock_dependents(first).await.unwrap();
        assert_eq!(tasks.claim(second, "worker").await.unwrap().status, AgentTaskStatus::InProgress, "no second release is needed");
    }

    /// SDEL L1 (REQ-SDEL-009): the migration default `released` preserves the limits that already existed; it does not make a
    /// cancelled or blocked task claimable and does not invent a dispatch permission for a held change.
    #[tokio::test]
    async fn migration_default_release_preserves_existing_dispatch_limits() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool.clone());
        let legacy = tasks.create(Uuid::new_v4(), repo_id, "legacy open", "", AgentTaskPriority::Normal, "owner", None, None, &[]).await.unwrap();
        assert_eq!(legacy.execution_release, "released");
        assert_eq!(tasks.claim(legacy.id, "worker").await.unwrap().status, AgentTaskStatus::InProgress);

        let blocked = tasks.create(Uuid::new_v4(), repo_id, "blocked", "", AgentTaskPriority::Normal, "owner", None, None, &[]).await.unwrap();
        sqlx::query("UPDATE agent_task SET status = 'blocked', blocked_reason = 'clarification' WHERE id = $1").bind(blocked.id).execute(&pool).await.unwrap();
        assert!(tasks.claim(blocked.id, "worker").await.is_err(), "the default release does not unblock a blocked task");

        let cancelled = tasks.create(Uuid::new_v4(), repo_id, "cancelled", "", AgentTaskPriority::Normal, "owner", None, None, &[]).await.unwrap();
        sqlx::query("UPDATE agent_task SET status = 'cancelled' WHERE id = $1").bind(cancelled.id).execute(&pool).await.unwrap();
        assert!(tasks.claim(cancelled.id, "worker").await.is_err(), "the default release does not unblock a cancelled task");

        let held_change = Uuid::new_v4();
        sqlx::query("INSERT INTO repository_change (id, repo_id, kind, status, execution_release) VALUES ($1, $2, 'operations', 'IN_PROGRESS', 'held')").bind(held_change).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        let held = tasks.create(Uuid::new_v4(), repo_id, "held", "", AgentTaskPriority::Normal, "owner", None, Some(held_change), &[]).await.unwrap();
        assert!(tasks.claim(held.id, "worker").await.is_err(), "a task in a held change is not made claimable by the task default");
    }

    /// REQ-SEC-001: a blocking evidence binding blocks an `open` task and lifts again on a repeated adoption; a task blocked by
    /// a dependency returns to `dependencies`, not `open`, while its blocker is unfinished; a task under way keeps its state.
    #[tokio::test]
    async fn an_evidence_binding_blocks_and_lifts_a_task_without_touching_work_under_way() {
        let pool = test_support::ephemeral_db_pool().await;
        let implementation_repo = make_repo(&pool).await;
        let spec_repo = make_repo(&pool).await;
        let (system_id, spec_change_id, repository_change_id) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')").bind(system_id).bind(format!("evb-{system_id}")).bind(format!("evb_{}", &system_id.simple().to_string()[..16])).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', 'sha')").bind(spec_repo.as_uuid()).bind(system_id).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'evb-change', 'sha')").bind(spec_change_id).bind(system_id).bind(spec_repo.as_uuid()).execute(&pool).await.unwrap();
        let mut ids = Vec::new();
        for (position, (number, text)) in [("1.1", "First (Sonnet; REQ-X-001)"), ("1.2", "Second (Sonnet; зависит от 1.1; REQ-X-001)"), ("1.3", "Third (Sonnet; REQ-X-001)")].into_iter().enumerate() {
            let id = Uuid::new_v4();
            sqlx::query("INSERT INTO spec_change_task (id, spec_change_id, section, number, text, done, position) VALUES ($1, $2, 'Plan', $3, $4, false, $5)").bind(id).bind(spec_change_id).bind(number).bind(text).bind(position as i32).execute(&pool).await.unwrap();
            ids.push(id);
        }
        sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'PLANNED')").bind(repository_change_id).bind(spec_change_id).bind(implementation_repo.as_uuid()).execute(&pool).await.unwrap();
        let tasks = PostgresAgentTaskRepository::new(pool.clone());
        let adopted = tasks.adopt(spec_change_id, repository_change_id, implementation_repo, "evb-change", "adopter", &ids).await.unwrap();
        tasks.release_execution_for_change(repository_change_id, implementation_repo, "test", "claim in this test").await.unwrap();
        let by_line = |line: Uuid| adopted.iter().find(|task| task.spec_change_task_id == Some(line)).unwrap().id;
        let (first, second, third) = (by_line(ids[0]), by_line(ids[1]), by_line(ids[2]));
        let state = |id: Uuid| { let tasks = &tasks; async move { let task = tasks.get(id).await.unwrap(); (task.status, task.blocked_reason, task.evidence_binding) } };
        let update = |line: Uuid, blocking: bool| EvidenceBindingUpdate { spec_change_task_id: line, binding: Some(serde_json::json!({"unresolved": [{"blocking": blocking}]})), blocking };
        assert_eq!(state(first).await.0, AgentTaskStatus::Open);
        assert_eq!(state(second).await.1, Some(AgentTaskBlockedReason::Dependencies));

        // Blocking: an open task and a dependency-blocked one both wait for evidence; the binding is kept.
        tasks.apply_evidence_bindings(repository_change_id, &[update(ids[0], true), update(ids[1], true)]).await.unwrap();
        let (status, reason, binding) = state(first).await;
        assert_eq!((status, reason), (AgentTaskStatus::Blocked, Some(AgentTaskBlockedReason::EvidenceUnresolved)));
        assert_eq!(binding, Some(serde_json::json!({"unresolved": [{"blocking": true}]})));
        assert_eq!(state(second).await.1, Some(AgentTaskBlockedReason::EvidenceUnresolved));

        // Lifting: the free task is open again; the one whose blocker is unfinished returns to its dependency, not to open.
        tasks.apply_evidence_bindings(repository_change_id, &[update(ids[0], false), update(ids[1], false)]).await.unwrap();
        assert_eq!(state(first).await.0, AgentTaskStatus::Open);
        let (status, reason, binding) = state(second).await;
        assert_eq!((status, reason), (AgentTaskStatus::Blocked, Some(AgentTaskBlockedReason::Dependencies)));
        assert_eq!(binding, Some(serde_json::json!({"unresolved": [{"blocking": false}]})));

        // Work under way is never moved, only annotated.
        tasks.claim(third, "worker").await.unwrap();
        tasks.apply_evidence_bindings(repository_change_id, &[update(ids[2], true)]).await.unwrap();
        let (status, reason, binding) = state(third).await;
        assert_eq!((status, reason), (AgentTaskStatus::InProgress, None));
        assert!(binding.is_some());
        // A task blocked for another reason keeps that reason.
        tasks.claim(first, "worker").await.unwrap();
        tasks.block_for_clarification(first).await.unwrap();
        tasks.apply_evidence_bindings(repository_change_id, &[update(ids[0], true)]).await.unwrap();
        assert_eq!(state(first).await.1, Some(AgentTaskBlockedReason::Clarification));
        tasks.apply_evidence_bindings(repository_change_id, &[update(ids[0], false)]).await.unwrap();
        assert_eq!(state(first).await.1, Some(AgentTaskBlockedReason::Clarification), "lifting touches only evidence_unresolved");
    }

    /// REQ-TRB-005: repositories are adopted one at a time (the REST route and the MCP tool take one), so the edge whose two
    /// ends lie in two repositories is made by the `adopt` that comes second, whichever repository that is; a repeated call
    /// adds no edge, and a dependent that is already under way is not moved.
    #[tokio::test]
    async fn adoption_links_a_dependency_across_repositories_whichever_repository_is_adopted_second() {
        for dependent_repository_first in [true, false] {
            let pool = test_support::ephemeral_db_pool().await;
            let spec_repo = make_repo(&pool).await;
            let (blocker_repo, dependent_repo) = (make_repo(&pool).await, make_repo(&pool).await);
            let (system_id, spec_change_id) = (Uuid::new_v4(), Uuid::new_v4());
            let (blocker_change, dependent_change) = (Uuid::new_v4(), Uuid::new_v4());
            let (blocker_line, dependent_line) = (Uuid::new_v4(), Uuid::new_v4());
            sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')").bind(system_id).bind(format!("cross-{system_id}")).bind(format!("cross_{}", &system_id.simple().to_string()[..16])).execute(&pool).await.unwrap();
            sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', 'sha')").bind(spec_repo.as_uuid()).bind(system_id).execute(&pool).await.unwrap();
            sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'cross-change', 'sha')").bind(spec_change_id).bind(system_id).bind(spec_repo.as_uuid()).execute(&pool).await.unwrap();
            for (id, number, text, position) in [(blocker_line, "1.1", "Build the model (Sonnet; REQ-X-001)", 0), (dependent_line, "2.1", "Add the page (Sonnet; зависит от 1.1; REQ-X-001)", 1)] {
                sqlx::query("INSERT INTO spec_change_task (id, spec_change_id, section, number, text, done, position) VALUES ($1, $2, 'Plan', $3, $4, false, $5)").bind(id).bind(spec_change_id).bind(number).bind(text).bind(position).execute(&pool).await.unwrap();
            }
            for (change, repo) in [(blocker_change, blocker_repo), (dependent_change, dependent_repo)] {
                sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'PLANNED')").bind(change).bind(spec_change_id).bind(repo.as_uuid()).execute(&pool).await.unwrap();
            }
            let tasks = PostgresAgentTaskRepository::new(pool.clone());
            let (blocker_ids, dependent_ids) = ([blocker_line], [dependent_line]);
            let adopt_blocker = || tasks.adopt(spec_change_id, blocker_change, blocker_repo, "cross-change", "adopter", &blocker_ids);
            let adopt_dependent = || tasks.adopt(spec_change_id, dependent_change, dependent_repo, "cross-change", "adopter", &dependent_ids);
            let edges = || { let pool = pool.clone(); async move { sqlx::query_scalar::<_, i64>("SELECT count(*) FROM agent_task_dependency d JOIN agent_task a ON a.id = d.blocked_task_id JOIN spec_change_task s ON s.id = a.spec_change_task_id WHERE s.spec_change_id = $1").bind(spec_change_id).fetch_one(&pool).await.unwrap() } };
            let dependent_status = || { let pool = pool.clone(); async move { sqlx::query_scalar::<_, String>("SELECT status FROM agent_task WHERE spec_change_task_id = $1").bind(dependent_line).fetch_one(&pool).await.unwrap() } };

            if dependent_repository_first {
                adopt_dependent().await.unwrap();
                assert_eq!((edges().await, dependent_status().await.as_str()), (0, "open"), "the blocker does not exist yet: no edge, the dependent is open");
                adopt_blocker().await.unwrap();
            } else {
                adopt_blocker().await.unwrap();
                adopt_dependent().await.unwrap();
            }
            assert_eq!((edges().await, dependent_status().await.as_str()), (1, "blocked"), "the second adopt made the edge (dependent repository first: {dependent_repository_first})");
            adopt_blocker().await.unwrap();
            adopt_dependent().await.unwrap();
            assert_eq!(edges().await, 1, "a repeated adopt adds no edge");
        }
    }

    /// A change adopted before lines named their repositories has one copy of every line in every repository. A dependency
    /// there stays inside each repository (the copy in the dependent's own repository wins), and no edge crosses.
    #[tokio::test]
    async fn adoption_keeps_a_dependency_inside_each_repository_when_every_repository_has_a_copy_of_the_line() {
        let pool = test_support::ephemeral_db_pool().await;
        let spec_repo = make_repo(&pool).await;
        let repos = [make_repo(&pool).await, make_repo(&pool).await];
        let (system_id, spec_change_id) = (Uuid::new_v4(), Uuid::new_v4());
        let (first_line, second_line) = (Uuid::new_v4(), Uuid::new_v4());
        let changes = [Uuid::new_v4(), Uuid::new_v4()];
        sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')").bind(system_id).bind(format!("legacy-{system_id}")).bind(format!("legacy_{}", &system_id.simple().to_string()[..16])).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', 'sha')").bind(spec_repo.as_uuid()).bind(system_id).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'legacy-change', 'sha')").bind(spec_change_id).bind(system_id).bind(spec_repo.as_uuid()).execute(&pool).await.unwrap();
        for (id, number, text, position) in [(first_line, "1.1", "Build the model (Sonnet; REQ-X-001)", 0), (second_line, "2.1", "Add the page (Sonnet; зависит от 1.1; REQ-X-001)", 1)] {
            sqlx::query("INSERT INTO spec_change_task (id, spec_change_id, section, number, text, done, position) VALUES ($1, $2, 'Plan', $3, $4, false, $5)").bind(id).bind(spec_change_id).bind(number).bind(text).bind(position).execute(&pool).await.unwrap();
        }
        let tasks = PostgresAgentTaskRepository::new(pool.clone());
        for (change, repo) in changes.into_iter().zip(repos) {
            sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'PLANNED')").bind(change).bind(spec_change_id).bind(repo.as_uuid()).execute(&pool).await.unwrap();
            tasks.adopt(spec_change_id, change, repo, "legacy-change", "adopter", &[first_line, second_line]).await.unwrap();
        }
        let (all, inside): (i64, i64) = sqlx::query_as(
            "SELECT count(*), count(*) FILTER (WHERE a.repository_change_id = b.repository_change_id) FROM agent_task_dependency d \
             JOIN agent_task a ON a.id = d.blocked_task_id JOIN agent_task b ON b.id = d.blocking_task_id \
             JOIN spec_change_task s ON s.id = a.spec_change_task_id WHERE s.spec_change_id = $1",
        ).bind(spec_change_id).fetch_one(&pool).await.unwrap();
        assert_eq!((all, inside), (2, 2), "one edge per repository, none across");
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
        let adopted = tasks.adopt(spec_change_id, repository_change_id, implementation_repo, "adopt-change", "agent-a", &all_task_ids(&pool, spec_change_id).await).await.unwrap();
        assert_eq!(adopted.len(), 2);
        assert!(adopted.iter().all(|task| task.status == AgentTaskStatus::Open && task.spec_change_task_id.is_some() && task.repository_change_id == Some(repository_change_id)));
        let first_ids: Vec<Uuid> = adopted.iter().map(|task| task.id).collect();

        let repeated = tasks.adopt(spec_change_id, repository_change_id, implementation_repo, "adopt-change", "agent-a", &all_task_ids(&pool, spec_change_id).await).await.unwrap();
        let repeated_ids: Vec<Uuid> = repeated.iter().map(|task| task.id).collect();
        assert_eq!(repeated_ids, first_ids, "re-adoption must not duplicate queue rows");
        tasks.release_execution_for_change(repository_change_id, implementation_repo, "test", "claim in this test").await.unwrap();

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
        let first = tasks.adopt(spec_change_id, repository_change_id, implementation_repo, "adoption-sync", "agent-a", &all_task_ids(&pool, spec_change_id).await).await.unwrap();
        assert_eq!(first[0].status, AgentTaskStatus::Open);
        sqlx::query("UPDATE spec_change_task SET done = true WHERE id = $1").bind(source_task_id).execute(&pool).await.unwrap();
        let reconciled = tasks.adopt(spec_change_id, repository_change_id, implementation_repo, "adoption-sync", "agent-a", &all_task_ids(&pool, spec_change_id).await).await.unwrap();
        assert_eq!(reconciled[0].status, AgentTaskStatus::Done);
        assert!(reconciled[0].completed_at.is_some());
        let repeated = tasks.adopt(spec_change_id, repository_change_id, implementation_repo, "adoption-sync", "agent-a", &all_task_ids(&pool, spec_change_id).await).await.unwrap();
        assert_eq!(repeated[0].status, AgentTaskStatus::Done);
        assert_eq!(repeated[0].id, reconciled[0].id);
    }

    #[tokio::test]
    async fn create_then_get_round_trips_every_field_with_defaults() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);

        let t = tasks.create(Uuid::new_v4(), repo_id, "Fix the flaky test", "It fails on retry #3", AgentTaskPriority::High, "alice", None, None, &[]).await.unwrap();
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
        let t = tasks.create(Uuid::new_v4(), repo_id, "Task", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();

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
    async fn block_releases_the_claim_and_is_idempotent_for_the_blocked_task() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);
        let t = tasks.create(Uuid::new_v4(), repo_id, "Task", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        tasks.claim(t.id, "agent-a").await.unwrap();

        let blocked = tasks.block(t.id, "agent-a").await.unwrap();
        assert_eq!(blocked.status, AgentTaskStatus::Blocked);
        assert!(blocked.claimed_by.is_none());
        assert!(blocked.claimed_at.is_none());

        let repeated = tasks.block(t.id, "agent-a").await.unwrap();
        assert_eq!(repeated.status, AgentTaskStatus::Blocked);
    }

    /// REQ-ACI-017: a chain stopped for decomposition leaves the task `blocked` with that reason,
    /// and neither closing nor removing a dependency, nor a clarification approval, reopens it --
    /// only the person's own reopen does.
    #[tokio::test]
    async fn a_task_blocked_for_decomposition_waits_for_a_person() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);
        let done_blocker = tasks.create(Uuid::new_v4(), repo_id, "Done first", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        tasks.claim(done_blocker.id, "bob").await.unwrap();
        tasks.complete(done_blocker.id, "bob").await.unwrap();
        let t = tasks.create(Uuid::new_v4(), repo_id, "Too large", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        tasks.add_dependency(t.id, done_blocker.id, "alice").await.unwrap();
        tasks.claim(t.id, "controller").await.unwrap();

        let blocked = tasks.block_for_decomposition(t.id).await.unwrap();
        assert_eq!((blocked.status, blocked.blocked_reason), (AgentTaskStatus::Blocked, Some(AgentTaskBlockedReason::Decomposition)));
        assert!(blocked.claimed_by.is_none() && blocked.claimed_at.is_none());
        assert_eq!(tasks.block_for_decomposition(t.id).await.unwrap().status, AgentTaskStatus::Blocked, "a repeated stop is harmless");

        // A new blocker that later closes, and an edge that is removed: neither opens the task.
        let later = tasks.create(Uuid::new_v4(), repo_id, "Later", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        tasks.add_dependency(t.id, later.id, "alice").await.unwrap();
        tasks.claim(later.id, "bob").await.unwrap();
        tasks.complete(later.id, "bob").await.unwrap();
        assert!(tasks.unblock_dependents(later.id).await.unwrap().is_empty());
        let after_removal = tasks.remove_dependency(t.id, done_blocker.id).await.unwrap();
        assert_eq!(after_removal.status, AgentTaskStatus::Blocked);
        assert!(matches!(tasks.claim(t.id, "controller").await.unwrap_err(), Error::Conflict(_)));
        assert!(matches!(tasks.reopen_for_new_attempt(t.id).await.unwrap_err(), Error::Conflict(_)), "a clarification approval is not the person's reopen");
        assert_eq!(tasks.get(t.id).await.unwrap().blocked_reason, Some(AgentTaskBlockedReason::Decomposition));

        let reopened = tasks.reopen_after_decomposition(t.id).await.unwrap();
        assert_eq!((reopened.status, reopened.blocked_reason), (AgentTaskStatus::Open, None));
        assert!(matches!(tasks.reopen_after_decomposition(t.id).await.unwrap_err(), Error::Conflict(_)));
        tasks.claim(t.id, "controller").await.unwrap();
    }

    /// A task closed by mistake returns to the queue by a person's decision, like a cancelled one: open again with no owner and no
    /// completion time, still held by its unclosed blockers, and never while a run of it is under way. An open or claimed task is no
    /// candidate.
    #[tokio::test]
    async fn a_task_closed_by_mistake_can_be_returned_to_the_queue() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool.clone());
        let t = tasks.create(Uuid::new_v4(), repo_id, "Closed by mistake", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        assert!(matches!(tasks.reopen_cancelled(t.id).await.unwrap_err(), Error::Conflict(_)), "an open task is not returned");
        tasks.claim(t.id, "bob").await.unwrap();
        assert!(matches!(tasks.reopen_cancelled(t.id).await.unwrap_err(), Error::Conflict(_)), "a claimed task is not returned");
        tasks.complete(t.id, "bob").await.unwrap();
        assert!(tasks.get(t.id).await.unwrap().completed_at.is_some());

        let back = tasks.reopen_cancelled(t.id).await.unwrap();
        assert_eq!(back.status, AgentTaskStatus::Open);
        assert!(back.claimed_by.is_none() && back.claimed_at.is_none() && back.completed_at.is_none(), "no owner, no completion time: {back:?}");
        let from: String = sqlx::query_scalar("SELECT data->>'from' FROM agent_task_event WHERE task_id = $1 AND kind = 'reopened'")
            .bind(t.id).fetch_one(&pool).await.unwrap();
        assert_eq!(from, "done", "the history says where the task came back from");
        tasks.claim(t.id, "bob").await.unwrap();

        // A run under way refuses the return of a finished task too.
        let busy = tasks.create(Uuid::new_v4(), repo_id, "Done with a run under way", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        tasks.claim(busy.id, "bob").await.unwrap();
        tasks.complete(busy.id, "bob").await.unwrap();
        sqlx::query("INSERT INTO agent_run (id, repo_id, agent_task_id, subject, token_kind, harness, status) VALUES (gen_random_uuid(), $1, $2, 'alice', 'agent', 'test', 'running')")
            .bind(repo_id.as_uuid()).bind(busy.id).execute(&pool).await.unwrap();
        assert!(matches!(tasks.reopen_cancelled(busy.id).await.unwrap_err(), Error::Conflict(_)), "a run under way refuses the return");
        assert_eq!(tasks.get(busy.id).await.unwrap().status, AgentTaskStatus::Done);
    }

    /// ACI28: a chain stopped on declared evidence that proves nothing leaves the task blocked for
    /// clarification, off dispatch until the clarification way out reopens it.
    #[tokio::test]
    async fn a_task_blocked_for_clarification_by_its_chain_leaves_dispatch() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);
        let t = tasks.create(Uuid::new_v4(), repo_id, "Evidence proves nothing", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        assert!(matches!(tasks.block_for_clarification(t.id).await.unwrap_err(), Error::Conflict(_)), "an open task has no chain to stop");
        tasks.claim(t.id, "controller").await.unwrap();

        let blocked = tasks.block_for_clarification(t.id).await.unwrap();
        assert_eq!((blocked.status, blocked.blocked_reason), (AgentTaskStatus::Blocked, Some(AgentTaskBlockedReason::Clarification)));
        assert!(blocked.claimed_by.is_none() && blocked.claimed_at.is_none());
        assert_eq!(tasks.block_for_clarification(t.id).await.unwrap().status, AgentTaskStatus::Blocked, "a repeated stop is harmless");
        assert!(matches!(tasks.claim(t.id, "controller").await.unwrap_err(), Error::Conflict(_)));

        let reopened = tasks.reopen_for_new_attempt(t.id).await.unwrap();
        assert_eq!((reopened.status, reopened.blocked_reason), (AgentTaskStatus::Open, None));
    }

    /// A task blocked by its dependencies is not the person's to reopen as a decomposition, and a
    /// clarification-blocked task is not opened by its dependencies either.
    #[tokio::test]
    async fn each_blocked_reason_has_its_own_way_out() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool.clone());
        let blocker = tasks.create(Uuid::new_v4(), repo_id, "First", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        let waiting = tasks.create(Uuid::new_v4(), repo_id, "Waits", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        let blocked = tasks.add_dependency(waiting.id, blocker.id, "alice").await.unwrap();
        assert_eq!(blocked.blocked_reason, Some(AgentTaskBlockedReason::Dependencies));
        assert!(matches!(tasks.reopen_after_decomposition(waiting.id).await.unwrap_err(), Error::Conflict(_)));

        let asked = tasks.create(Uuid::new_v4(), repo_id, "Asks", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        tasks.claim(asked.id, "agent-a").await.unwrap();
        assert_eq!(tasks.block(asked.id, "agent-a").await.unwrap().blocked_reason, Some(AgentTaskBlockedReason::Clarification));
        assert_eq!(tasks.remove_dependency(waiting.id, blocker.id).await.unwrap().status, AgentTaskStatus::Open);
        assert_eq!(tasks.reopen_for_new_attempt(asked.id).await.unwrap().blocked_reason, None);

        // The database holds status and reason together: a `blocked` row without a reason is refused.
        let refused = sqlx::query("UPDATE agent_task SET status = 'blocked' WHERE id = $1").bind(asked.id).execute(&pool).await;
        assert!(refused.is_err(), "a blocked task without a reason must not be stored");
    }

    #[tokio::test]
    async fn claim_of_an_already_done_task_is_a_state_conflict_not_a_claimant_one() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);
        let t = tasks.create(Uuid::new_v4(), repo_id, "Task", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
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
        let t = tasks.create(Uuid::new_v4(), repo_id, "Task", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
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
        let t = tasks.create(Uuid::new_v4(), repo_id, "Task", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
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
        let t = tasks.create(Uuid::new_v4(), repo_id, "Task", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();

        let err = tasks.complete(t.id, "agent-a").await.unwrap_err();
        assert!(matches!(err, Error::Conflict(_)));
    }

    #[tokio::test]
    async fn cancel_works_from_open_or_in_progress_but_not_from_a_terminal_state() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);

        let t1 = tasks.create(Uuid::new_v4(), repo_id, "Task 1", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        let cancelled = tasks.cancel(t1.id).await.unwrap();
        assert_eq!(cancelled.status, AgentTaskStatus::Cancelled);

        let err = tasks.cancel(t1.id).await.unwrap_err();
        assert!(matches!(err, Error::Conflict(_)));

        let t2 = tasks.create(Uuid::new_v4(), repo_id, "Task 2", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        tasks.claim(t2.id, "agent-a").await.unwrap();
        let cancelled2 = tasks.cancel(t2.id).await.unwrap();
        assert_eq!(cancelled2.status, AgentTaskStatus::Cancelled);

        // A task replaced by the tasks of its decomposition is dropped by cancelling it.
        let t3 = tasks.create(Uuid::new_v4(), repo_id, "Task 3", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        tasks.claim(t3.id, "controller").await.unwrap();
        tasks.block_for_decomposition(t3.id).await.unwrap();
        let cancelled3 = tasks.cancel(t3.id).await.unwrap();
        assert_eq!((cancelled3.status, cancelled3.blocked_reason), (AgentTaskStatus::Cancelled, None));
    }

    #[tokio::test]
    async fn list_for_repo_filters_by_status_and_is_newest_first() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);

        let t1 = tasks.create(Uuid::new_v4(), repo_id, "First", "", AgentTaskPriority::Low, "alice", None, None, &[]).await.unwrap();
        let t2 = tasks.create(Uuid::new_v4(), repo_id, "Second", "", AgentTaskPriority::Low, "alice", None, None, &[]).await.unwrap();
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

        let t = tasks.create(Uuid::new_v4(), repo_id, "Fix off-by-one", "", AgentTaskPriority::Normal, "alice", Some(mr_id), None, &[]).await.unwrap();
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

        let t1 = tasks.create(Uuid::new_v4(), repo_id, "First", "", AgentTaskPriority::Normal, "alice", Some(mr_id), None, &[]).await.unwrap();
        let t2 = tasks.create(Uuid::new_v4(), repo_id, "Second", "", AgentTaskPriority::Normal, "alice", Some(mr_id), None, &[]).await.unwrap();
        tasks.cancel(t2.id).await.unwrap();
        // Unlinked -- must never show up under either MR.
        tasks.create(Uuid::new_v4(), repo_id, "Unlinked", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();

        let linked = tasks.list_for_merge_request(mr_id).await.unwrap();
        assert_eq!(linked.len(), 2);
        assert_eq!(linked[0].id, t2.id, "newest first");
        assert_eq!(linked[1].id, t1.id);
        assert_eq!(linked[0].status, AgentTaskStatus::Cancelled, "closed tasks stay visible, not just open ones");

        let empty = tasks.list_for_merge_request(other_mr_id).await.unwrap();
        assert!(empty.is_empty(), "a different MR with no linked tasks must not see this MR's tasks");
    }

    #[tokio::test]
    async fn review_follow_up_is_deduplicated_atomically_and_recreated_after_close() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let mr_id = make_merge_request(&pool, repo_id).await;
        let tasks = PostgresAgentTaskRepository::new(pool);

        let (left, right) = tokio::join!(
            tasks.create_review_follow_up(repo_id, mr_id, "mr-author"),
            tasks.create_review_follow_up(repo_id, mr_id, "mr-author"),
        );
        let left = left.unwrap();
        let right = right.unwrap();
        let first = left.clone().or(right.clone()).expect("one racing caller creates the follow-up");
        assert!(left.is_none() || right.is_none());
        assert_eq!(first.author_subject, "mr-author");
        assert_eq!(first.merge_request_id, Some(mr_id));
        assert_eq!(first.status, AgentTaskStatus::Open);

        let wrong_claimant = tasks.claim(first.id, "different-agent").await;
        assert!(matches!(wrong_claimant, Err(Error::Conflict(_))), "a review follow-up must be claimable only by its author profile");
        tasks.claim(first.id, "mr-author").await.unwrap();
        assert!(tasks.create_review_follow_up(repo_id, mr_id, "mr-author").await.unwrap().is_none());
        tasks.complete(first.id, "mr-author").await.unwrap();

        let next = tasks.create_review_follow_up(repo_id, mr_id, "mr-author").await.unwrap().expect("closed feedback permits a new occasion");
        assert_ne!(next.id, first.id);
    }

    #[tokio::test]
    async fn review_follow_up_is_ready_for_dispatch_with_an_operations_trace_and_proposal_role() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let mr_id = make_merge_request(&pool, repo_id).await;
        sqlx::query("UPDATE merge_request SET source_branch = $2 WHERE id = $1")
            .bind(mr_id)
            .bind(format!("agent/proposal/session-{mr_id}/public-dialogs"))
            .execute(&pool)
            .await
            .unwrap();

        sqlx::query(
            "INSERT INTO mr_review (mr_id, reviewer_subject, state) VALUES ($1, 'reviewer', 'changes_requested')",
        )
            .bind(mr_id)
            .execute(&pool)
            .await
            .unwrap();
        let task_id: Uuid = sqlx::query_scalar(
            "SELECT id FROM agent_task WHERE merge_request_id = $1 AND task_kind = 'review_follow_up'",
        )
        .bind(mr_id)
        .fetch_one(&pool)
        .await
        .unwrap();

        let (repository_change_id, skill_tags): (Option<Uuid>, Vec<String>) =
            sqlx::query_as("SELECT repository_change_id, skill_tags FROM agent_task WHERE id = $1")
                .bind(task_id)
                .fetch_one(&pool)
                .await
                .unwrap();
        let repository_change_id =
            repository_change_id.expect("managed follow-up must carry an operations trace");
        let (kind,): (String,) =
            sqlx::query_as("SELECT kind FROM repository_change WHERE id = $1")
                .bind(repository_change_id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(kind, "operations");
        assert_eq!(skill_tags, vec!["propose"]);

        let coding_ready: bool = sqlx::query_scalar(
            "SELECT (payload->>'coding_ready')::boolean FROM outbox WHERE topic = 'task-status-changed' AND event_key = $1",
        )
        .bind(task_id.to_string())
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(coding_ready, "the initial event must pass the controller's plan_for gate");

        sqlx::query(
            "UPDATE agent_task SET repository_change_id = NULL, skill_tags = ARRAY[]::TEXT[] WHERE id = $1",
        )
            .bind(task_id)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE outbox SET payload = payload - 'coding_ready', sent_at = now() WHERE event_key = $1",
        )
            .bind(task_id.to_string())
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("SELECT repair_review_follow_up_dispatch()")
            .execute(&pool)
            .await
            .unwrap();

        let replay_count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM outbox WHERE event_key = $1",
        )
        .bind(format!("review-follow-up-replay:{task_id}"))
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(replay_count, 1, "a stranded open task gets one replay event");
        let replay_payload: serde_json::Value = sqlx::query_scalar(
            "SELECT payload FROM outbox WHERE event_key = $1",
        )
        .bind(format!("review-follow-up-replay:{task_id}"))
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(replay_payload["coding_ready"].as_bool().unwrap());
        assert_eq!(replay_payload["skill_tags"], serde_json::json!(["propose"]));

        sqlx::query("SELECT repair_review_follow_up_dispatch()")
            .execute(&pool)
            .await
            .unwrap();
        let replay_count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM outbox WHERE event_key = $1",
        )
        .bind(format!("review-follow-up-replay:{task_id}"))
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(replay_count, 1, "reconciliation remains idempotent");
    }

    #[tokio::test]
    async fn proposal_review_follow_up_carries_its_originating_proposal_context() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let mr_id = make_merge_request(&pool, repo_id).await;
        let session_id = Uuid::new_v4();
        let original_task_id = Uuid::new_v4();
        let original_run_id = Uuid::new_v4();
        let source_branch = format!("agent/proposal/{session_id}/public-dialogs");

        sqlx::query("UPDATE merge_request SET source_branch = $2 WHERE id = $1")
            .bind(mr_id)
            .bind(&source_branch)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO conversation_session (id, repo_id, subject, title, intent_sha, spec_sha, mode) \
             VALUES ($1, $2, 'alice', 'Public dialogs', 'intent-pin', 'spec-pin', 'intent')",
        )
            .bind(session_id)
            .bind(repo_id.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO agent_task (id, repo_id, title, description, priority, author_subject) \
             VALUES ($1, $2, 'Initial proposal', 'Build public dialogs', 'normal', 'alice')",
        )
            .bind(original_task_id)
            .bind(repo_id.as_uuid())
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO conversation_proposal_request \
             (session_id, agent_task_id, client_event_id, requested_by, instruction) \
             VALUES ($1, $2, 'initial-proposal', 'alice', 'Build public dialogs')",
        )
            .bind(session_id)
            .bind(original_task_id)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO conversation_event \
             (session_id, sequence, client_event_id, kind, actor_subject, payload) \
             VALUES ($1, 1, 'initial-proposal-created', 'provenance', 'alice', $2)",
        )
            .bind(session_id)
            .bind(serde_json::json!({
                "action": "proposal_created",
                "agent_run_id": original_run_id,
                "merge_request_id": mr_id,
                "branch": source_branch,
            }))
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("UPDATE conversation_session SET next_sequence = 2 WHERE id = $1")
            .bind(session_id)
            .execute(&pool)
            .await
            .unwrap();

        sqlx::query(
            "INSERT INTO mr_review (mr_id, reviewer_subject, state) \
             VALUES ($1, 'reviewer', 'changes_requested')",
        )
            .bind(mr_id)
            .execute(&pool)
            .await
            .unwrap();
        let follow_up_task_id: Uuid = sqlx::query_scalar(
            "SELECT id FROM agent_task WHERE merge_request_id = $1 AND task_kind = 'review_follow_up'",
        )
        .bind(mr_id)
        .fetch_one(&pool)
        .await
        .unwrap();

        let (linked_session_id, instruction): (Uuid, String) = sqlx::query_as(
            "SELECT session_id, instruction FROM conversation_proposal_request WHERE agent_task_id = $1",
        )
        .bind(follow_up_task_id)
        .fetch_one(&pool)
        .await
        .expect("the proposal worker needs a durable request linked to this review follow-up task");
        assert_eq!(linked_session_id, session_id);
        assert!(instruction.contains(&mr_id.to_string()), "{instruction}");

        let feedback: String = sqlx::query_scalar(
            "SELECT payload->>'text' FROM conversation_event \
             WHERE session_id = $1 AND client_event_id LIKE 'review-follow-up:%' \
             ORDER BY sequence DESC LIMIT 1",
        )
        .bind(session_id)
        .fetch_one(&pool)
        .await
        .expect("the proposal conversation should carry the actual review feedback");
        assert!(feedback.contains("changes_requested"), "{feedback}");
    }

    #[tokio::test]
    async fn update_fields_only_touches_the_field_given() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);
        let t = tasks.create(Uuid::new_v4(), repo_id, "Title", "Desc", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();

        let updated = tasks.update_fields(t.id, Some("New title"), None, None, None).await.unwrap();
        assert_eq!(updated.title, "New title");
        assert_eq!(updated.description, "Desc");

        let updated2 = tasks.update_fields(t.id, None, None, Some(AgentTaskPriority::Urgent), None).await.unwrap();
        assert_eq!(updated2.priority, AgentTaskPriority::Urgent);
        assert_eq!(updated2.title, "New title");
    }

    #[tokio::test]
    async fn delete_removes_the_task() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);
        let t = tasks.create(Uuid::new_v4(), repo_id, "Task", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();

        tasks.delete(t.id).await.unwrap();
        assert!(matches!(tasks.get(t.id).await.unwrap_err(), Error::NotFound(_)));
    }

    #[tokio::test]
    async fn delete_of_a_nonexistent_task_is_not_found() {
        let pool = test_support::ephemeral_db_pool().await;
        let tasks = PostgresAgentTaskRepository::new(pool);
        assert!(matches!(tasks.delete(Uuid::new_v4()).await.unwrap_err(), Error::NotFound(_)));
    }

    #[tokio::test]
    async fn a_task_with_an_unfinished_blocker_cannot_be_claimed() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);
        let blocker = tasks.create(Uuid::new_v4(), repo_id, "First", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        let dependent = tasks.create(Uuid::new_v4(), repo_id, "Second", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();

        let dependent = tasks.add_dependency(dependent.id, blocker.id, "alice").await.unwrap();
        assert_eq!(dependent.status, AgentTaskStatus::Blocked);

        let err = tasks.claim(dependent.id, "bob").await.unwrap_err();
        // The refusal names the dependency rather than the state, so a
        // caller learns what to wait for instead of only that it lost.
        assert!(matches!(&err, Error::Conflict(m) if m.contains("blocking task(s) are not done")), "{err:?}");

        tasks.claim(blocker.id, "bob").await.unwrap();
        tasks.complete(blocker.id, "bob").await.unwrap();

        // The blocker is done, but nothing has moved `dependent` out of
        // `blocked` -- that transition is task 1.2's. The CAS, not the
        // column, is what decides claimability, so the claim must still
        // be refused here for the state reason and not the edge reason.
        let err = tasks.claim(dependent.id, "bob").await.unwrap_err();
        assert!(matches!(&err, Error::Conflict(m) if m.contains("(blocked)")), "{err:?}");
    }

    #[tokio::test]
    async fn an_edge_added_after_the_task_went_open_still_refuses_the_claim() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool.clone());
        let blocker = tasks.create(Uuid::new_v4(), repo_id, "First", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        let dependent = tasks.create(Uuid::new_v4(), repo_id, "Second", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        tasks.add_dependency(dependent.id, blocker.id, "alice").await.unwrap();

        // Force the row back to `open` while the edge stays live -- the
        // exact drift the claim CAS exists to survive. Were claimability
        // read off the status column, this row would be handed out.
        sqlx::query("UPDATE agent_task SET status = 'open', blocked_reason = NULL WHERE id = $1").bind(dependent.id).execute(&pool).await.unwrap();

        let err = tasks.claim(dependent.id, "bob").await.unwrap_err();
        assert!(matches!(&err, Error::Conflict(m) if m.contains("blocking task(s) are not done")), "{err:?}");
    }

    #[tokio::test]
    async fn a_blocker_in_another_repository_holds_the_task_just_the_same() {
        let pool = test_support::ephemeral_db_pool().await;
        let one = make_repo(&pool).await;
        let two = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);
        let blocker = tasks.create(Uuid::new_v4(), one, "Upstream", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        let dependent = tasks.create(Uuid::new_v4(), two, "Downstream", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();

        let dependent = tasks.add_dependency(dependent.id, blocker.id, "alice").await.unwrap();
        assert_eq!(dependent.status, AgentTaskStatus::Blocked);
        assert!(tasks.claim(dependent.id, "bob").await.is_err());
    }

    #[tokio::test]
    async fn a_dependency_closing_a_cycle_is_refused() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);
        let a = tasks.create(Uuid::new_v4(), repo_id, "A", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        let b = tasks.create(Uuid::new_v4(), repo_id, "B", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        let c = tasks.create(Uuid::new_v4(), repo_id, "C", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();

        tasks.add_dependency(b.id, a.id, "alice").await.unwrap();
        tasks.add_dependency(c.id, b.id, "alice").await.unwrap();

        // a -> b -> c already; making a depend on c would close the loop.
        let err = tasks.add_dependency(a.id, c.id, "alice").await.unwrap_err();
        assert!(matches!(&err, Error::Conflict(m) if m.contains("close a cycle")), "{err:?}");

        // Refused means refused: the graph is untouched, not partly
        // written, so `a` is still claimable.
        assert!(tasks.list_blockers(a.id).await.unwrap().is_empty());
        tasks.claim(a.id, "bob").await.unwrap();
    }

    #[tokio::test]
    async fn a_task_cannot_block_itself() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);
        let t = tasks.create(Uuid::new_v4(), repo_id, "A", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();

        assert!(matches!(tasks.add_dependency(t.id, t.id, "alice").await.unwrap_err(), Error::Conflict(_)));
    }

    #[tokio::test]
    async fn a_dependency_is_visible_from_both_ends() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);
        let blocker = tasks.create(Uuid::new_v4(), repo_id, "First", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        let dependent = tasks.create(Uuid::new_v4(), repo_id, "Second", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        tasks.add_dependency(dependent.id, blocker.id, "alice").await.unwrap();

        let blockers = tasks.list_blockers(dependent.id).await.unwrap();
        assert_eq!(blockers.iter().map(|t| t.id).collect::<Vec<_>>(), vec![blocker.id]);

        let blocked = tasks.list_blocked_by(blocker.id).await.unwrap();
        assert_eq!(blocked.iter().map(|t| t.id).collect::<Vec<_>>(), vec![dependent.id]);
    }

    #[tokio::test]
    async fn declaring_the_same_dependency_twice_changes_nothing() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);
        let blocker = tasks.create(Uuid::new_v4(), repo_id, "First", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        let dependent = tasks.create(Uuid::new_v4(), repo_id, "Second", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();

        tasks.add_dependency(dependent.id, blocker.id, "alice").await.unwrap();
        let again = tasks.add_dependency(dependent.id, blocker.id, "alice").await.unwrap();

        assert_eq!(again.status, AgentTaskStatus::Blocked);
        assert_eq!(tasks.list_blockers(dependent.id).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_dependency_on_an_already_done_blocker_does_not_block() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);
        let blocker = tasks.create(Uuid::new_v4(), repo_id, "First", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        tasks.claim(blocker.id, "bob").await.unwrap();
        tasks.complete(blocker.id, "bob").await.unwrap();
        let dependent = tasks.create(Uuid::new_v4(), repo_id, "Second", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();

        let dependent = tasks.add_dependency(dependent.id, blocker.id, "alice").await.unwrap();
        assert_eq!(dependent.status, AgentTaskStatus::Open);
        tasks.claim(dependent.id, "bob").await.unwrap();
    }

    #[tokio::test]
    async fn an_in_progress_task_is_not_yanked_back_by_a_new_dependency() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);
        let blocker = tasks.create(Uuid::new_v4(), repo_id, "First", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        let dependent = tasks.create(Uuid::new_v4(), repo_id, "Second", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        tasks.claim(dependent.id, "bob").await.unwrap();

        // The edge is recorded, but stranding a claimant mid-work would
        // be worse than a late dependency: the task stays theirs.
        let dependent = tasks.add_dependency(dependent.id, blocker.id, "alice").await.unwrap();
        assert_eq!(dependent.status, AgentTaskStatus::InProgress);
        assert_eq!(tasks.list_blockers(dependent.id).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_dependency_on_a_task_that_does_not_exist_is_not_found() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);
        let t = tasks.create(Uuid::new_v4(), repo_id, "A", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();

        assert!(matches!(tasks.add_dependency(t.id, Uuid::new_v4(), "alice").await.unwrap_err(), Error::NotFound(_)));
        assert!(matches!(tasks.add_dependency(Uuid::new_v4(), t.id, "alice").await.unwrap_err(), Error::NotFound(_)));
    }

    #[tokio::test]
    async fn removing_the_last_live_blocker_unblocks_the_task() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);
        let blocker = tasks.create(Uuid::new_v4(), repo_id, "First", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        let dependent = tasks.create(Uuid::new_v4(), repo_id, "Second", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        tasks.add_dependency(dependent.id, blocker.id, "alice").await.unwrap();

        // This is design.md's own named escape hatch for Развилка 11: a
        // blocker that ends up `cancelled` leaves its dependent
        // `blocked` forever until someone removes the edge -- and that
        // removal must actually unblock, or the escape hatch is fake.
        let after = tasks.remove_dependency(dependent.id, blocker.id).await.unwrap();
        assert_eq!(after.status, AgentTaskStatus::Open);
        assert!(tasks.list_blockers(dependent.id).await.unwrap().is_empty());
        tasks.claim(dependent.id, "bob").await.unwrap();

        assert!(matches!(tasks.remove_dependency(dependent.id, blocker.id).await.unwrap_err(), Error::NotFound(_)));
    }

    #[tokio::test]
    async fn removing_one_of_several_blockers_leaves_the_task_blocked() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);
        let first = tasks.create(Uuid::new_v4(), repo_id, "First", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        let second = tasks.create(Uuid::new_v4(), repo_id, "Second", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        let dependent = tasks.create(Uuid::new_v4(), repo_id, "Third", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        tasks.add_dependency(dependent.id, first.id, "alice").await.unwrap();
        tasks.add_dependency(dependent.id, second.id, "alice").await.unwrap();

        // `second` still stands, so dropping the edge to `first` is not
        // yet enough to open the task.
        let after = tasks.remove_dependency(dependent.id, first.id).await.unwrap();
        assert_eq!(after.status, AgentTaskStatus::Blocked);
        assert_eq!(tasks.list_blockers(dependent.id).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn completing_the_only_blocker_unblocks_the_dependent() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);
        let blocker = tasks.create(Uuid::new_v4(), repo_id, "First", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        let dependent = tasks.create(Uuid::new_v4(), repo_id, "Second", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        tasks.add_dependency(dependent.id, blocker.id, "alice").await.unwrap();

        tasks.claim(blocker.id, "bob").await.unwrap();
        tasks.complete(blocker.id, "bob").await.unwrap();

        let opened = tasks.unblock_dependents(blocker.id).await.unwrap();
        assert_eq!(opened.iter().map(|t| t.id).collect::<Vec<_>>(), vec![dependent.id]);
        assert_eq!(tasks.get(dependent.id).await.unwrap().status, AgentTaskStatus::Open);
    }

    #[tokio::test]
    async fn closing_one_of_two_blockers_does_not_unblock_yet() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);
        let first = tasks.create(Uuid::new_v4(), repo_id, "First", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        let second = tasks.create(Uuid::new_v4(), repo_id, "Second", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        let dependent = tasks.create(Uuid::new_v4(), repo_id, "Third", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        tasks.add_dependency(dependent.id, first.id, "alice").await.unwrap();
        tasks.add_dependency(dependent.id, second.id, "alice").await.unwrap();

        tasks.claim(first.id, "bob").await.unwrap();
        tasks.complete(first.id, "bob").await.unwrap();
        // Closing `first` must not announce `dependent` yet: `second`
        // still stands. This is the named trap in tasks.md 1.2 -- the
        // transition must fire once per task, on its *last* blocker,
        // not once per blocker closed.
        assert!(tasks.unblock_dependents(first.id).await.unwrap().is_empty());
        assert_eq!(tasks.get(dependent.id).await.unwrap().status, AgentTaskStatus::Blocked);

        tasks.claim(second.id, "bob").await.unwrap();
        tasks.complete(second.id, "bob").await.unwrap();
        let opened = tasks.unblock_dependents(second.id).await.unwrap();
        assert_eq!(opened.iter().map(|t| t.id).collect::<Vec<_>>(), vec![dependent.id]);
    }

    #[tokio::test]
    async fn unblocking_the_same_completion_twice_opens_the_task_only_once() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);
        let blocker = tasks.create(Uuid::new_v4(), repo_id, "First", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        let dependent = tasks.create(Uuid::new_v4(), repo_id, "Second", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        tasks.add_dependency(dependent.id, blocker.id, "alice").await.unwrap();
        tasks.claim(blocker.id, "bob").await.unwrap();
        tasks.complete(blocker.id, "bob").await.unwrap();

        // A duplicate call -- e.g. a redelivered event, or two
        // concurrent completions of different blockers both sweeping
        // the same dependent -- must not report a second transition.
        let first_call = tasks.unblock_dependents(blocker.id).await.unwrap();
        let second_call = tasks.unblock_dependents(blocker.id).await.unwrap();
        assert_eq!(first_call.len(), 1);
        assert!(second_call.is_empty());
    }

    #[tokio::test]
    async fn cancelling_the_only_blocker_does_not_unblock_the_dependent() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);
        let blocker = tasks.create(Uuid::new_v4(), repo_id, "First", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        let dependent = tasks.create(Uuid::new_v4(), repo_id, "Second", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        tasks.add_dependency(dependent.id, blocker.id, "alice").await.unwrap();

        // design.md, Развилка 11: `cancelled` is terminal but is not
        // `done`, and on purpose does not release what it was blocking
        // -- a silent release would make cancellation an untracked way
        // to skip work that was depended on. The caller here mirrors
        // production: `cancel` never calls `unblock_dependents` at all,
        // but even a direct call finds nothing eligible, since
        // `BLOCKER_CLOSED_STATUSES` names `done` alone.
        tasks.cancel(blocker.id).await.unwrap();
        assert!(tasks.unblock_dependents(blocker.id).await.unwrap().is_empty());
        assert_eq!(tasks.get(dependent.id).await.unwrap().status, AgentTaskStatus::Blocked);
        assert!(tasks.claim(dependent.id, "bob").await.is_err());
    }

    #[tokio::test]
    async fn skill_tags_round_trip_through_create_and_get() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);
        let tags = vec!["grill-me".to_string(), "rust-clippy".to_string()];

        let t = tasks.create(Uuid::new_v4(), repo_id, "Task", "", AgentTaskPriority::Normal, "alice", None, None, &tags).await.unwrap();
        assert_eq!(t.skill_tags, tags);

        let fetched = tasks.get(t.id).await.unwrap();
        assert_eq!(fetched.skill_tags, tags);
    }

    #[tokio::test]
    async fn a_task_created_without_skill_tags_has_an_empty_vec_not_null() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);

        let t = tasks.create(Uuid::new_v4(), repo_id, "Task", "", AgentTaskPriority::Normal, "alice", None, None, &[]).await.unwrap();
        assert_eq!(t.skill_tags, Vec::<String>::new());
    }

    #[tokio::test]
    async fn update_fields_leaves_skill_tags_untouched_when_none_but_replaces_them_when_some() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = make_repo(&pool).await;
        let tasks = PostgresAgentTaskRepository::new(pool);
        let t = tasks.create(Uuid::new_v4(), repo_id, "Task", "", AgentTaskPriority::Normal, "alice", None, None, &["grill-me".to_string()]).await.unwrap();

        // `None` -- e.g. a PATCH that only touches the title -- must not
        // silently wipe tags nobody asked to change.
        let after_title_only = tasks.update_fields(t.id, Some("New title"), None, None, None).await.unwrap();
        assert_eq!(after_title_only.skill_tags, vec!["grill-me".to_string()]);

        // `Some(&[])` is the explicit way to clear them.
        let cleared = tasks.update_fields(t.id, None, None, None, Some(&[])).await.unwrap();
        assert_eq!(cleared.skill_tags, Vec::<String>::new());

        let replaced = tasks.update_fields(t.id, None, None, None, Some(&["rust-clippy".to_string()])).await.unwrap();
        assert_eq!(replaced.skill_tags, vec!["rust-clippy".to_string()]);
    }

    #[tokio::test]
    async fn an_adopted_task_has_no_skill_tags() {
        let pool = test_support::ephemeral_db_pool().await;
        let implementation_repo = make_repo(&pool).await;
        let system_id = Uuid::new_v4();
        let spec_change_id = Uuid::new_v4();
        let repository_change_id = Uuid::new_v4();
        let source_task = Uuid::new_v4();

        sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')")
            .bind(system_id)
            .bind(format!("skill-tags-test-{system_id}"))
            .bind(format!("skill_tags_test_{}", &system_id.simple().to_string()[..16]))
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)")
            .bind(implementation_repo.as_uuid())
            .bind(system_id)
            .bind("a".repeat(40))
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'skill-tags-change', $4)")
            .bind(spec_change_id)
            .bind(system_id)
            .bind(implementation_repo.as_uuid())
            .bind("a".repeat(40))
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO spec_change_task (id, spec_change_id, section, number, text, done, position) VALUES ($1, $2, 'Delivery', '1.1', 'Do the thing', false, 0)")
            .bind(source_task)
            .bind(spec_change_id)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'PLANNED')")
            .bind(repository_change_id)
            .bind(spec_change_id)
            .bind(implementation_repo.as_uuid())
            .execute(&pool)
            .await
            .unwrap();

        let tasks = PostgresAgentTaskRepository::new(pool.clone());
        let adopted = tasks.adopt(spec_change_id, repository_change_id, implementation_repo, "skill-tags-change", "alice", &all_task_ids(&pool, spec_change_id).await).await.unwrap();
        assert_eq!(adopted.len(), 1);
        assert_eq!(adopted[0].skill_tags, Vec::<String>::new());
    }
}


