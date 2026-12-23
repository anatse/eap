//! Durable conversation sessions and ordered protocol events.
//!
//! The database is the source of truth: browser reconnects re-read the event
//! log, and a client event id is an idempotency key rather than a UI hint.

use crate::agent_task::{AgentTask, AgentTaskPriority, AgentTaskRepository};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Error, RepoId, Result};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

/// What a conversation is for. Chosen when it is created; an exploration asks an explorer about the
/// repository, an intent is a dialogue an agent writes a proposal from.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConversationMode {
    Explore,
    Intent,
}

impl ConversationMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Explore => "explore",
            Self::Intent => "intent",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "explore" => Ok(Self::Explore),
            "intent" => Ok(Self::Intent),
            other => Err(Error::InvalidInput(format!(
                "conversation mode must be \"explore\" or \"intent\", got {other:?}"
            ))),
        }
    }
}

/// Who a conversation is open to besides its owner (public-dialogs, REQ-DLG-016/017). Every conversation starts private.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConversationVisibility {
    Private,
    Public,
}

impl ConversationVisibility {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Private => "private",
            Self::Public => "public",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "private" => Ok(Self::Private),
            "public" => Ok(Self::Public),
            other => Err(Error::InvalidInput(format!(
                "conversation visibility must be \"private\" or \"public\", got {other:?}"
            ))),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConversationSession {
    pub id: Uuid,
    pub repo_id: RepoId,
    pub subject: String,
    pub title: Option<String>,
    pub mode: ConversationMode,
    pub visibility: ConversationVisibility,
    pub intent_sha: Option<String>,
    pub spec_sha: Option<String>,
    pub status: String,
    pub next_sequence: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl ConversationSession {
    /// Whether `subject` may see this conversation at all (public-dialogs, REQ-DLG-018): its owner always, anyone else only when it is public.
    /// The one place the rule lives, for the REST handlers and the MCP tools alike; the right to read or write the repository is the caller's own
    /// check and comes before this one. A conversation that is not visible is answered as not found, so its existence is not told either.
    pub fn is_visible_to(&self, subject: &str) -> bool {
        self.subject == subject || self.visibility == ConversationVisibility::Public
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ConversationEvent {
    pub id: Uuid,
    pub session_id: Uuid,
    pub sequence: i64,
    pub client_event_id: String,
    pub kind: String,
    pub actor_subject: String,
    pub payload: Value,
    pub created_at: DateTime<Utc>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ConversationVersionApproval {
    pub id: Uuid,
    pub session_id: Uuid,
    pub previous_intent_sha: Option<String>,
    pub previous_spec_sha: Option<String>,
    pub intent_sha: String,
    pub spec_sha: String,
    pub approved_by: String,
    /// REQ-AAP-009: the approver's token kind at approval time. Only 'human' counts as the
    /// approval the adoption fence and proposal gate read; an approval recorded by an agent
    /// token does not. NULL on rows written before the column existed: they do not count
    /// either, which re-arms the fence and returns the approval action to a person.
    pub approved_kind: Option<String>,
    pub clarification_event_id: Option<Uuid>,
    pub impact: Value,
    pub applicable_task_ids: Vec<Uuid>,
    pub created_at: DateTime<Utc>,
}

/// A question a human asked an explorer inside a conversation, and the agent
/// task that answers it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExploreRequest {
    pub id: Uuid,
    pub session_id: Uuid,
    pub agent_task_id: Uuid,
    pub client_event_id: String,
    pub requested_by: String,
    pub question: String,
    pub created_at: DateTime<Utc>,
}

/// Idempotently records an explore question and its queue task. The task id is
/// derived from the session and client event key, so retries recover a task
/// created immediately before a process crash instead of creating another one.
// Existing request composition joins repositories and attribution in one transaction.
#[allow(clippy::too_many_arguments)]
pub async fn request_explore(
    pool: &PgPool,
    conversations: &dyn ConversationRepository,
    tasks: &dyn AgentTaskRepository,
    repo_id: RepoId,
    session_id: Uuid,
    client_event_id: &str,
    actor_subject: &str,
    question: &str,
    repository_change_id: Uuid,
) -> Result<(ConversationEvent, AgentTask, bool)> {
    let question = question.trim();
    if question.is_empty() || client_event_id.trim().is_empty() {
        return Err(Error::InvalidInput(
            "question and client_event_id must not be empty".to_string(),
        ));
    }
    let (event, _) = conversations
        .append_event(NewConversationEvent {
            session_id,
            client_event_id: client_event_id.to_string(),
            kind: "message".to_string(),
            actor_subject: actor_subject.to_string(),
            payload: serde_json::json!({ "text": question }),
        })
        .await?;

    let task_id: Uuid = sqlx::query_scalar(
        "SELECT md5('enterprise-git-platform:explore-task:v1:' || $1::text || ':' || $2)::uuid",
    )
    .bind(session_id)
    .bind(client_event_id)
    .fetch_one(pool)
    .await
    .map_err(|e| Error::Other(format!("failed to derive explore task id: {e}")))?;
    if let Some(existing) = conversations
        .find_explore_request(session_id, client_event_id)
        .await?
    {
        if existing.question != question || existing.requested_by != actor_subject {
            return Err(Error::Conflict(
                "client_event_id was already used for a different explore request".to_string(),
            ));
        }
        let task = tasks.get(existing.agent_task_id).await?;
        return Ok((event, task, false));
    }

    let title = format!("Explore: {}", question.chars().take(80).collect::<String>());
    let tags = vec!["explore".to_string()];
    let task = match tasks.get(task_id).await {
        Ok(task) => task,
        Err(Error::NotFound(_)) => match tasks
            .create(
                task_id,
                repo_id,
                &title,
                question,
                AgentTaskPriority::Normal,
                actor_subject,
                None,
                Some(repository_change_id),
                &tags,
            )
            .await
        {
            Ok(task) => task,
            Err(create_error) => tasks.get(task_id).await.map_err(|_| create_error)?,
        },
        Err(error) => return Err(error),
    };
    if task.repo_id != repo_id
        || task.author_subject != actor_subject
        || task.title != title
        || task.description != question
        || task.repository_change_id != Some(repository_change_id)
        || task.skill_tags != tags
    {
        return Err(Error::Conflict(
            "deterministic explore task id is already bound to different task data".to_string(),
        ));
    }

    let (link, inserted) = conversations
        .create_explore_request(
            session_id,
            task_id,
            client_event_id,
            actor_subject,
            question,
        )
        .await?;
    if link.agent_task_id != task_id {
        return Err(Error::Conflict(
            "explore request is linked to a different task".to_string(),
        ));
    }
    Ok((event, task, inserted))
}

/// A person's request that an agent write the proposal for an approved conversation.
#[derive(Clone, Debug, PartialEq)]
pub struct ProposalRequest {
    pub id: Uuid,
    pub session_id: Uuid,
    pub agent_task_id: Uuid,
    pub client_event_id: String,
    pub requested_by: String,
    pub instruction: String,
    pub request_mode: String,
    pub target_merge_request_id: Option<Uuid>,
    pub expected_base_sha: Option<String>,
    /// ITD-R01 (review round 3, P0): the exact approved pair this request was
    /// made on, recorded at request time. The worker's context is bound to
    /// THIS pair -- a version published after the request must not rebind it.
    pub intent_sha: Option<String>,
    pub spec_sha: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProposalRevisionTarget {
    pub merge_request_id: Uuid,
    pub expected_base_sha: String,
    pub request_mode: String,
}

type ProposalRequestRow = (
    Uuid,
    Uuid,
    Uuid,
    String,
    String,
    String,
    String,
    Option<Uuid>,
    Option<String>,
    Option<String>,
    Option<String>,
    DateTime<Utc>,
);
const PROPOSAL_REQUEST_COLUMNS: &str = "id, session_id, agent_task_id, client_event_id, requested_by, instruction, request_mode, target_merge_request_id, expected_base_sha, intent_sha, spec_sha, created_at";

fn proposal_request(row: ProposalRequestRow) -> ProposalRequest {
    ProposalRequest {
        id: row.0,
        session_id: row.1,
        agent_task_id: row.2,
        client_event_id: row.3,
        requested_by: row.4,
        instruction: row.5,
        request_mode: row.6,
        target_merge_request_id: row.7,
        expected_base_sha: row.8,
        intent_sha: row.9,
        spec_sha: row.10,
        created_at: row.11,
    }
}

/// Idempotently records a request for a proposal and its queue task (tag `propose`), and
/// tells the controller. Allowed only for a conversation whose exact intent/spec version a
/// person approved: the agent writes after that approval, never in place of it. The task id
/// is derived from the session and the client key, so a retry recovers a task created just
/// before a crash instead of creating another.
// Existing request composition joins repositories and attribution in one transaction.
#[allow(clippy::too_many_arguments)]
pub async fn request_proposal(
    pool: &PgPool,
    tasks: &dyn AgentTaskRepository,
    repo_id: RepoId,
    session_id: Uuid,
    client_event_id: &str,
    actor_subject: &str,
    instruction: &str,
    repository_change_id: Uuid,
    revision_target: Option<&ProposalRevisionTarget>,
) -> Result<(AgentTask, ProposalRequest, bool)> {
    let instruction = instruction.trim();
    if instruction.is_empty() || client_event_id.trim().is_empty() {
        return Err(Error::InvalidInput(
            "instruction and client_event_id must not be empty".to_string(),
        ));
    }
    let mut tx = pool.begin().await.map_err(|e| {
        Error::Other(format!(
            "failed to start the proposal request transaction: {e}"
        ))
    })?;
    let session_row: Option<SessionRow> = sqlx::query_as(
        "SELECT id, repo_id, subject, title, mode, visibility, intent_sha, spec_sha, status, next_sequence, created_at, updated_at FROM conversation_session WHERE id = $1 FOR SHARE",
    )
    .bind(session_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| Error::Other(format!("failed to lock the proposal conversation: {e}")))?;
    let session = session_row
        .map(session)
        .ok_or_else(|| Error::NotFound(format!("conversation session {session_id} not found")))?;
    if session.repo_id != repo_id {
        return Err(Error::NotFound(
            "conversation session does not belong to this repository".to_string(),
        ));
    }
    if session.mode != ConversationMode::Intent {
        return Err(Error::Conflict("a proposal is written from an intent conversation; this conversation explores the repository".to_string()));
    }
    let request_mode = if let Some(target) = revision_target {
        if target.expected_base_sha.len() != 40
            || !target
                .expected_base_sha
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        {
            return Err(Error::InvalidInput(
                "expected_base_sha must be a lowercase 40-character commit SHA".to_string(),
            ));
        }
        let target_proposal: Option<(String, String)> = sqlx::query_as(
            "SELECT mr.status, event.payload->>'commit'
               FROM merge_request mr
               JOIN conversation_event event ON event.payload->>'merge_request_id' = mr.id::text
              WHERE mr.id = $1 AND mr.status IN ('open', 'merged')
                AND mr.source_repo_id = $2 AND mr.target_repo_id = $2
                AND mr.source_branch LIKE 'agent/proposal/' || $3::text || '/%'
                AND event.session_id = $3 AND event.kind = 'provenance'
                AND event.payload->>'action' IN ('proposal_created', 'proposal_updated')
                AND event.payload->>'session_id' = $3::text
                AND event.payload->>'branch' = mr.source_branch
              ORDER BY event.sequence DESC LIMIT 1",
        )
        .bind(target.merge_request_id)
        .bind(repo_id.as_uuid())
        .bind(session_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|error| {
            Error::Other(format!(
                "failed to verify the proposal revision target: {error}"
            ))
        })?;
        let Some((status, current_base)) = target_proposal else {
            return Err(Error::Conflict(
                "the selected merge request is not a proposal belonging to this conversation"
                    .to_string(),
            ));
        };
        if current_base != target.expected_base_sha {
            return Err(Error::Conflict("the selected proposal base is stale; reopen the current merge request and request a new revision".to_string()));
        }
        match (status.as_str(), target.request_mode.as_str()) {
            ("open", "revision") => "revision",
            ("merged", "amendment") => "amendment",
            ("open" | "merged", _) => return Err(Error::Conflict("the selected proposal state does not match the requested revision or amendment mode".to_string())),
            _ => return Err(Error::Conflict("the selected proposal is no longer open or merged".to_string())),
        }
    } else {
        "initial"
    };
    let existing: Option<ProposalRequestRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {PROPOSAL_REQUEST_COLUMNS} FROM conversation_proposal_request WHERE session_id = $1 AND client_event_id = $2"
    )))
    .bind(session_id)
    .bind(client_event_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| Error::Other(format!("failed to inspect an existing proposal request: {e}")))?;
    if let Some(row) = existing {
        let existing = proposal_request(row);
        if existing.instruction != instruction
            || existing.requested_by != actor_subject
            || existing.request_mode != request_mode
            || existing.target_merge_request_id
                != revision_target.map(|target| target.merge_request_id)
            || existing.expected_base_sha.as_deref()
                != revision_target.map(|target| target.expected_base_sha.as_str())
        {
            return Err(Error::Conflict(
                "client_event_id was already used for a different proposal request".to_string(),
            ));
        }
        let task = tasks.get(existing.agent_task_id).await?;
        tx.commit().await.map_err(|e| {
            Error::Other(format!(
                "failed to finish the existing proposal request read: {e}"
            ))
        })?;
        return Ok((task, existing, false));
    }

    let (Some(intent_sha), Some(spec_sha)) =
        (session.intent_sha.as_deref(), session.spec_sha.as_deref())
    else {
        return Err(Error::Conflict(
            "proposal work requires human approval for the current intent/spec version".to_string(),
        ));
    };
    let has_current_human_approval: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM conversation_version_approval WHERE session_id = $1 AND intent_sha = $2 AND spec_sha = $3 AND approved_kind = 'human')",
    )
    .bind(session_id)
    .bind(intent_sha)
    .bind(spec_sha)
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| Error::Other(format!("failed to check current proposal approval: {e}")))?;
    if !has_current_human_approval {
        return Err(Error::Conflict(
            "proposal work requires human approval for the current intent/spec version".to_string(),
        ));
    }

    let task_id: Uuid = sqlx::query_scalar(
        "SELECT md5('enterprise-git-platform:proposal-task:v1:' || $1::text || ':' || $2)::uuid",
    )
    .bind(session_id)
    .bind(client_event_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| Error::Other(format!("failed to derive the proposal task id: {e}")))?;
    let title = format!(
        "{}: {}",
        match request_mode {
            "revision" => "Revise",
            "amendment" => "Amend",
            _ => "Propose",
        },
        instruction.chars().take(80).collect::<String>()
    );
    let tags = vec!["propose".to_string()];
    let task = match tasks.get(task_id).await {
        Ok(task) => task,
        Err(Error::NotFound(_)) => match tasks
            .create(
                task_id,
                repo_id,
                &title,
                instruction,
                AgentTaskPriority::Normal,
                actor_subject,
                None,
                Some(repository_change_id),
                &tags,
            )
            .await
        {
            Ok(task) => task,
            Err(create_error) => tasks.get(task_id).await.map_err(|_| create_error)?,
        },
        Err(error) => return Err(error),
    };
    if task.repo_id != repo_id
        || task.author_subject != actor_subject
        || task.title != title
        || task.description != instruction
        || task.skill_tags != tags
    {
        return Err(Error::Conflict(
            "deterministic proposal task id is already bound to different task data".to_string(),
        ));
    }
    let inserted: Option<ProposalRequestRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "INSERT INTO conversation_proposal_request (session_id, agent_task_id, client_event_id, requested_by, instruction, request_mode, target_merge_request_id, expected_base_sha, intent_sha, spec_sha) \
         SELECT $1, $2, $3, $4, $5, $6, $7, $8, session.intent_sha, session.spec_sha FROM conversation_session session WHERE session.id = $1 \
         ON CONFLICT (session_id, client_event_id) DO NOTHING RETURNING {PROPOSAL_REQUEST_COLUMNS}"
    )))
    .bind(session_id)
    .bind(task_id)
    .bind(client_event_id)
    .bind(actor_subject)
    .bind(instruction)
    .bind(request_mode)
    .bind(revision_target.map(|target| target.merge_request_id))
    .bind(revision_target.map(|target| target.expected_base_sha.as_str()))
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| Error::Other(format!("failed to record the proposal request: {e}")))?;
    if let Some(row) = inserted {
        // The durable link and its dispatch event commit together: a crash cannot leave a
        // linked task that the controller was never told about.
        sqlx::query(
            "INSERT INTO outbox (repo_id, topic, event_key, payload) \
             SELECT repo_id, 'task-status-changed', id::text, \
                    jsonb_build_object('task_id', id::text, 'repo_id', repo_id::text, 'title', title, \
                      'old_status', 'created', 'new_status', status, 'claimed_by', claimed_by, \
                      'skill_tags', to_jsonb(skill_tags), 'occurred_at', updated_at::text, 'openspec', NULL) \
             FROM agent_task WHERE id = $1",
        )
        .bind(task_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| Error::Other(format!("failed to enqueue the proposal task dispatch: {e}")))?;
        tx.commit()
            .await
            .map_err(|e| Error::Other(format!("failed to commit the proposal request: {e}")))?;
        return Ok((task, proposal_request(row), true));
    }
    let existing: ProposalRequestRow = sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT {PROPOSAL_REQUEST_COLUMNS} FROM conversation_proposal_request WHERE session_id = $1 AND client_event_id = $2")))
        .bind(session_id)
        .bind(client_event_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| Error::Other(format!("failed to read the existing proposal request: {e}")))?;
    tx.commit()
        .await
        .map_err(|e| Error::Other(format!("failed to end the proposal request read: {e}")))?;
    let existing = proposal_request(existing);
    if existing.instruction != instruction
        || existing.requested_by != actor_subject
        || existing.agent_task_id != task_id
        || existing.request_mode != request_mode
        || existing.target_merge_request_id != revision_target.map(|target| target.merge_request_id)
        || existing.expected_base_sha.as_deref()
            != revision_target.map(|target| target.expected_base_sha.as_str())
    {
        return Err(Error::Conflict(
            "client_event_id was already used for a different proposal request".to_string(),
        ));
    }
    Ok((task, existing, false))
}

/// The proposal request a task carries out, if it is one. A run finds its conversation
/// through this, never through anything it states itself.
pub async fn proposal_request_for_task(
    pool: &PgPool,
    agent_task_id: Uuid,
) -> Result<Option<ProposalRequest>> {
    let row: Option<ProposalRequestRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT {PROPOSAL_REQUEST_COLUMNS} FROM conversation_proposal_request WHERE agent_task_id = $1")))
        .bind(agent_task_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read the proposal request for a task: {e}")))?;
    Ok(row.map(proposal_request))
}

/// One finished question of a conversation and the answer an explorer gave.
/// Only what a later question may quote: the trace and the model's unverified
/// text are deliberately not here.
#[derive(Clone, Debug, PartialEq)]
pub struct ExploreTurn {
    pub question: String,
    pub asked_at: DateTime<Utc>,
    pub answer: String,
    pub grounded: bool,
    /// The provenance sources of that answer, as published.
    pub sources: Value,
}

/// What a person sees for a question asked of an explorer. Derived, never stored
/// (`question-status` QS1): a stored copy would go stale exactly when the
/// controller loses an event, which is the case this exists to show.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestionStatus {
    /// Waiting for a worker to be started.
    Queued,
    /// Not taken within [`QUESTION_STUCK_AFTER_SECS`]: nobody is working on it.
    Stuck,
    /// A run is working on it.
    Answering,
    /// The answer is in the conversation.
    Answered,
    /// The run ended without an answer, or the task was closed without one.
    Failed,
}

/// The longest a question may wait for a run before it is shown as not taken. It
/// matches the longest the controller waits for a free slot.
pub const QUESTION_STUCK_AFTER_SECS: i64 = 120;

/// The status of one question from its task's status, its latest run's status,
/// whether an answer was published, and how long it has been waiting.
pub fn question_status(
    task_status: &str,
    run_status: Option<&str>,
    answered: bool,
    age_seconds: i64,
) -> QuestionStatus {
    if answered {
        return QuestionStatus::Answered;
    }
    match run_status {
        Some("created" | "running" | "waiting_feedback" | "waiting_human" | "waiting_external") => {
            QuestionStatus::Answering
        }
        Some(_) => QuestionStatus::Failed,
        None => match task_status {
            "open" | "blocked" if age_seconds >= QUESTION_STUCK_AFTER_SECS => QuestionStatus::Stuck,
            "open" | "blocked" => QuestionStatus::Queued,
            "in_progress" => QuestionStatus::Answering,
            _ => QuestionStatus::Failed,
        },
    }
}

/// One question with the facts its status is read from.
#[derive(Clone, Debug)]
pub struct QuestionRow {
    pub client_event_id: String,
    pub agent_task_id: Uuid,
    pub asked_at: DateTime<Utc>,
    pub task_status: String,
    pub run_status: Option<String>,
    pub answered: bool,
}

#[derive(Clone, Debug)]
pub struct NewConversationSession {
    pub repo_id: RepoId,
    pub subject: String,
    pub title: Option<String>,
    pub mode: ConversationMode,
    pub intent_sha: Option<String>,
    pub spec_sha: Option<String>,
}

#[derive(Clone, Debug)]
pub struct NewConversationEvent {
    pub session_id: Uuid,
    pub client_event_id: String,
    pub kind: String,
    pub actor_subject: String,
    pub payload: Value,
}

/// The one guard both plain-append surfaces (REST `POST .../events`, MCP
/// `append_conversation_event`) run before storing an event. Two payload
/// shapes carry a claim only the platform may make, so a plain append may not
/// carry them:
///
/// - A typed clarification/approval/risk/acceptance action is stored as
///   `kind: "request"` with an `"action"` key -- and only the action
///   endpoints check the exact `intent_sha`/`spec_sha` and the session owner.
///   Letting the plain endpoint store the same shape would make that gate
///   optional: a direct call writes the "approval" with no check at all.
/// - `"agent_run_id"` says "an Agent Run wrote this". Only
///   `publish_explore_result` may write it, after checking that run is the one
///   answering a question asked in this very session; anyone else typing it
///   would be forging an agent's answer.
pub fn refuse_reserved_shapes_on_plain_append(kind: &str, payload: &Value) -> Result<()> {
    if kind == "request" && payload.get("action").is_some() {
        return Err(Error::InvalidInput(
            "a typed conversation action (clarification/approval/risk_approval/acceptance) must be submitted through the action endpoint, not appended as a plain event".to_string(),
        ));
    }
    if kind == "provenance"
        && payload.get("action").and_then(Value::as_str) == Some("inherited_source_pinned")
    {
        return Err(Error::InvalidInput(
            "only the platform can pin an inherited conversation source".to_string(),
        ));
    }
    // intent-to-delivery-short-path (REQ-ITD-001): these provenance events are
    // the durable record of the platform's own transitions -- the research
    // source of an intent session and the owner-published version pair. A
    // plain event with either shape would forge exactly what approval and
    // proposal context trust, so only the platform writes them.
    if kind == "provenance"
        && matches!(
            payload.get("action").and_then(Value::as_str),
            Some("session_linked") | Some("version_published")
        )
    {
        return Err(Error::InvalidInput(
            "only the platform records session links and owner-published versions".to_string(),
        ));
    }
    if payload.get("agent_run_id").is_some() {
        return Err(Error::InvalidInput(
            "agent_run_id marks an event written by an Agent Run and is set only by the platform when a run publishes; it cannot be part of a plain event".to_string(),
        ));
    }
    Ok(())
}

#[async_trait]
pub trait ConversationRepository: Send + Sync {
    async fn create_session(&self, input: NewConversationSession) -> Result<ConversationSession>;
    async fn create_session_idempotent(
        &self,
        input: NewConversationSession,
        client_key: &str,
    ) -> Result<ConversationSession>;
    async fn get_session(&self, session_id: Uuid) -> Result<ConversationSession>;
    /// Gives a conversation its name (a person could not, and every conversation stayed untitled).
    /// A blank name clears it. The caller decides who may rename.
    async fn rename_session(
        &self,
        session_id: Uuid,
        title: Option<&str>,
    ) -> Result<ConversationSession>;
    /// Makes a conversation private or public (public-dialogs, REQ-DLG-017). Not conversation activity, so `updated_at` -- which orders the
    /// list -- stays. The caller decides who may.
    async fn set_visibility(
        &self,
        session_id: Uuid,
        visibility: ConversationVisibility,
    ) -> Result<ConversationSession>;
    /// Deletes a conversation with its events and requests. Refused while an agent still works on it,
    /// and while a person's approval of one of its versions exists (that record must outlive the
    /// dialogue it came from). What is left of its queued requests is cancelled, so no agent starts on
    /// a conversation that is gone. The caller decides who may delete.
    async fn delete_session(&self, session_id: Uuid) -> Result<()>;
    /// Newest-first, for the UI's own "your conversations" list -- a
    /// durable store a human can never navigate back to is durable in
    /// name only.
    async fn list_sessions(
        &self,
        repo_id: RepoId,
        subject: &str,
        limit: i64,
    ) -> Result<Vec<ConversationSession>>;
    /// Returns `(event, inserted)`. A duplicate client event returns the
    /// original event with `inserted = false`, never a second sequence.
    async fn append_event(&self, input: NewConversationEvent) -> Result<(ConversationEvent, bool)>;
    /// Atomically records approval of a new exact version, advances the
    /// session pointer, and preserves the previous version in immutable
    /// history. The returned task ids are only a plan; callers must still
    /// reopen each task with its own CAS before dispatching a new attempt.
    // The approval atomically binds both exact versions and their immutable attribution.
    #[allow(clippy::too_many_arguments)]
    async fn approve_version(
        &self,
        session_id: Uuid,
        expected_intent_sha: &str,
        expected_spec_sha: &str,
        intent_sha: &str,
        spec_sha: &str,
        approved_by: &str,
        approved_kind: &str,
        client_event_id: &str,
        clarification_event_id: Option<Uuid>,
        impact: &Value,
        applicable_task_ids: &[Uuid],
    ) -> Result<(ConversationEvent, ConversationVersionApproval, bool)>;
    /// Returns whether immutable human approval exists for this exact pair.
    async fn has_version_approval(
        &self,
        session_id: Uuid,
        intent_sha: &str,
        spec_sha: &str,
    ) -> Result<bool>;
    /// The approval row of one exact pair, whatever its kind -- the session read shows it to a
    /// person: who approved, when, and whether it counts (`approved_kind`).
    async fn current_version_approval(
        &self,
        session_id: Uuid,
        intent_sha: &str,
        spec_sha: &str,
    ) -> Result<Option<ConversationVersionApproval>>;
    /// Names the version an agent's proposal put forward as the session's current one, without
    /// approving it (`agent-authored-proposal`): a person approves that exact pair afterwards, or
    /// nothing downstream (adoption) accepts it. A pair that differs from an approved one leaves the
    /// old approval standing but no longer matching, which is what makes an edit invalidate it.
    async fn propose_version(
        &self,
        session_id: Uuid,
        intent_sha: &str,
        spec_sha: &str,
        ) -> Result<()>;
    /// ITD-R01/D2 (intent-to-delivery-short-path): the owner's first version
    /// publication is one transaction -- the session pair moves and the
    /// provenance event lands together, or neither happens. `inserted` is
    /// false when the same `client_event_id` already recorded this exact
    /// publication; the caller must then return the stored pair and leave the
    /// session's current version alone.
    async fn publish_owner_version(
        &self,
        session_id: Uuid,
        intent_sha: &str,
        spec_sha: &str,
        provenance: NewConversationEvent,
    ) -> Result<(ConversationEvent, bool)>;
    async fn list_events(
        &self,
        session_id: Uuid,
        after_sequence: i64,
        limit: i64,
    ) -> Result<Vec<ConversationEvent>>;
    /// Links a session to the agent task that answers a question asked in it.
    /// Idempotent per `(session_id, client_event_id)`: the same question asked
    /// again returns the first request (`inserted = false`), never a second task.
    async fn create_explore_request(
        &self,
        session_id: Uuid,
        agent_task_id: Uuid,
        client_event_id: &str,
        requested_by: &str,
        question: &str,
    ) -> Result<(ExploreRequest, bool)>;
    async fn find_explore_request(
        &self,
        session_id: Uuid,
        client_event_id: &str,
    ) -> Result<Option<ExploreRequest>>;
    /// The session a task publishes into -- how a run is allowed to write to
    /// a conversation at all.
    async fn explore_request_for_task(&self, agent_task_id: Uuid)
    -> Result<Option<ExploreRequest>>;
    /// The answered questions asked in the same session *before* the one this
    /// task answers, oldest first, at most `limit` (the newest ones). The
    /// session comes from the task's own request, never from a caller.
    async fn explore_history_before_task(
        &self,
        agent_task_id: Uuid,
        limit: i64,
    ) -> Result<Vec<ExploreTurn>>;
    /// Every question this session asked of an explorer, oldest first, with what the
    /// platform already knows about it: its task, the latest run, whether an answer
    /// was published (`question-status`).
    async fn explore_questions(&self, session_id: Uuid) -> Result<Vec<QuestionRow>>;
}

pub struct PostgresConversationRepository {
    pool: PgPool,
}

impl PostgresConversationRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[derive(sqlx::FromRow)]
struct SessionRow {
    id: Uuid,
    repo_id: Uuid,
    subject: String,
    title: Option<String>,
    mode: String,
    visibility: String,
    intent_sha: Option<String>,
    spec_sha: Option<String>,
    status: String,
    next_sequence: i64,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct EventRow {
    id: Uuid,
    session_id: Uuid,
    sequence: i64,
    client_event_id: String,
    kind: String,
    actor_subject: String,
    payload: Value,
    created_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct ApprovalRow {
    id: Uuid,
    session_id: Uuid,
    previous_intent_sha: Option<String>,
    previous_spec_sha: Option<String>,
    intent_sha: String,
    spec_sha: String,
    approved_by: String,
    approved_kind: Option<String>,
    clarification_event_id: Option<Uuid>,
    impact: Value,
    applicable_task_ids: Vec<Uuid>,
    created_at: DateTime<Utc>,
}

fn session(row: SessionRow) -> ConversationSession {
    ConversationSession {
        id: row.id,
        repo_id: RepoId::new(row.repo_id),
        subject: row.subject,
        title: row.title,
        mode: ConversationMode::parse(&row.mode).unwrap_or(ConversationMode::Explore),
        // The table allows only the two words; a value that is neither is read as the closed one, never as the open one.
        visibility: ConversationVisibility::parse(&row.visibility)
            .unwrap_or(ConversationVisibility::Private),
        intent_sha: row.intent_sha,
        spec_sha: row.spec_sha,
        status: row.status,
        next_sequence: row.next_sequence,
        created_at: row.created_at,
        updated_at: row.updated_at,
    }
}

fn event(row: EventRow) -> ConversationEvent {
    ConversationEvent {
        id: row.id,
        session_id: row.session_id,
        sequence: row.sequence,
        client_event_id: row.client_event_id,
        kind: row.kind,
        actor_subject: row.actor_subject,
        payload: row.payload,
        created_at: row.created_at,
    }
}

fn approval(row: ApprovalRow) -> ConversationVersionApproval {
    ConversationVersionApproval {
        id: row.id,
        session_id: row.session_id,
        previous_intent_sha: row.previous_intent_sha,
        previous_spec_sha: row.previous_spec_sha,
        intent_sha: row.intent_sha,
        spec_sha: row.spec_sha,
        approved_by: row.approved_by,
        approved_kind: row.approved_kind,
        clarification_event_id: row.clarification_event_id,
        impact: row.impact,
        applicable_task_ids: row.applicable_task_ids,
        created_at: row.created_at,
    }
}

#[derive(sqlx::FromRow)]
struct ExploreRow {
    id: Uuid,
    session_id: Uuid,
    agent_task_id: Uuid,
    client_event_id: String,
    requested_by: String,
    question: String,
    created_at: DateTime<Utc>,
}

fn explore(row: ExploreRow) -> ExploreRequest {
    ExploreRequest {
        id: row.id,
        session_id: row.session_id,
        agent_task_id: row.agent_task_id,
        client_event_id: row.client_event_id,
        requested_by: row.requested_by,
        question: row.question,
        created_at: row.created_at,
    }
}

const EXPLORE_COLUMNS: &str =
    "id, session_id, agent_task_id, client_event_id, requested_by, question, created_at";

const SESSION_COLUMNS: &str = "id, repo_id, subject, title, mode, visibility, intent_sha, spec_sha, status, next_sequence, created_at, updated_at";
const EVENT_COLUMNS: &str =
    "id, session_id, sequence, client_event_id, kind, actor_subject, payload, created_at";

#[async_trait]
impl ConversationRepository for PostgresConversationRepository {
    async fn create_session(&self, input: NewConversationSession) -> Result<ConversationSession> {
        let row: SessionRow = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "INSERT INTO conversation_session (repo_id, subject, title, mode, intent_sha, spec_sha) VALUES ($1, $2, $3, $4, $5, $6) RETURNING {SESSION_COLUMNS}"
        )))
        .bind(input.repo_id.as_uuid())
        .bind(input.subject)
        .bind(input.title)
        .bind(input.mode.as_str())
        .bind(input.intent_sha)
        .bind(input.spec_sha)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to create conversation session: {e}")))?;
        Ok(session(row))
    }

    async fn create_session_idempotent(
        &self,
        input: NewConversationSession,
        client_key: &str,
    ) -> Result<ConversationSession> {
        let client_key = client_key.trim();
        if client_key.is_empty() || client_key.len() > 200 {
            return Err(Error::InvalidInput(
                "client_key must contain 1 to 200 bytes".to_string(),
            ));
        }
        let inserted: Option<SessionRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "INSERT INTO conversation_session (repo_id, subject, title, mode, intent_sha, spec_sha, client_key) \
             VALUES ($1,$2,$3,$4,$5,$6,$7) ON CONFLICT DO NOTHING RETURNING {SESSION_COLUMNS}"
        )))
        .bind(input.repo_id.as_uuid()).bind(&input.subject).bind(&input.title)
        .bind(input.mode.as_str()).bind(&input.intent_sha).bind(&input.spec_sha).bind(client_key)
        .fetch_optional(&self.pool).await
        .map_err(|error| Error::Other(format!("failed to prepare conversation session: {error}")))?;
        if let Some(row) = inserted {
            return Ok(session(row));
        }
        let row: SessionRow = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {SESSION_COLUMNS} FROM conversation_session WHERE repo_id = $1 AND subject = $2 AND client_key = $3"
        )))
        .bind(input.repo_id.as_uuid()).bind(&input.subject).bind(client_key)
        .fetch_optional(&self.pool).await
        .map_err(|error| Error::Other(format!("failed to recover prepared conversation session: {error}")))?
        .ok_or_else(|| Error::Conflict("client_key collided with another session constraint".to_string()))?;
        let existing = session(row);
        if existing.mode != input.mode
            || existing.title != input.title
            || existing.intent_sha != input.intent_sha
            || existing.spec_sha != input.spec_sha
        {
            return Err(Error::Conflict(
                "client_key was already used for a different conversation context".to_string(),
            ));
        }
        Ok(existing)
    }

    async fn get_session(&self, session_id: Uuid) -> Result<ConversationSession> {
        let row: SessionRow = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {SESSION_COLUMNS} FROM conversation_session WHERE id = $1"
        )))
        .bind(session_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read conversation session: {e}")))?
        .ok_or_else(|| Error::NotFound(format!("conversation session {session_id} not found")))?;
        Ok(session(row))
    }

    async fn rename_session(
        &self,
        session_id: Uuid,
        title: Option<&str>,
    ) -> Result<ConversationSession> {
        let title = title.map(str::trim).filter(|t| !t.is_empty());
        if title.is_some_and(|t| t.chars().count() > 120) {
            return Err(Error::InvalidInput(
                "a conversation name is at most 120 characters".to_string(),
            ));
        }
        let row: SessionRow = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "UPDATE conversation_session SET title = $2, updated_at = now() WHERE id = $1 RETURNING {SESSION_COLUMNS}"
        )))
        .bind(session_id)
        .bind(title)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to rename conversation session: {e}")))?
        .ok_or_else(|| Error::NotFound(format!("conversation session {session_id} not found")))?;
        Ok(session(row))
    }

    async fn set_visibility(
        &self,
        session_id: Uuid,
        visibility: ConversationVisibility,
    ) -> Result<ConversationSession> {
        let row: SessionRow = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "UPDATE conversation_session SET visibility = $2 WHERE id = $1 RETURNING {SESSION_COLUMNS}"
        )))
        .bind(session_id)
        .bind(visibility.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to set the visibility of a conversation session: {e}")))?
        .ok_or_else(|| Error::NotFound(format!("conversation session {session_id} not found")))?;
        Ok(session(row))
    }

    async fn delete_session(&self, session_id: Uuid) -> Result<()> {
        let db = |what: &str, e: sqlx::Error| Error::Other(format!("failed to {what}: {e}"));
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| db("start the conversation deletion", e))?;
        let found: Option<(Uuid,)> =
            sqlx::query_as("SELECT id FROM conversation_session WHERE id = $1 FOR UPDATE")
                .bind(session_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(|e| db("lock the conversation", e))?;
        if found.is_none() {
            return Err(Error::NotFound(format!(
                "conversation session {session_id} not found"
            )));
        }
        let (approvals,): (i64,) = sqlx::query_as(
            "SELECT count(*) FROM conversation_version_approval WHERE session_id = $1",
        )
        .bind(session_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| db("count the approvals", e))?;
        if approvals > 0 {
            return Err(Error::Conflict("a version of this conversation was approved by a person; that record is kept, so the conversation cannot be deleted".to_string()));
        }
        // The tasks the conversation asked for: the questions put to an explorer and the proposals requested.
        const LINKED: &str = "SELECT agent_task_id FROM conversation_explore_request WHERE session_id = $1 UNION SELECT agent_task_id FROM conversation_proposal_request WHERE session_id = $1";
        let (working,): (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT count(*) FROM agent_run WHERE agent_task_id IN ({LINKED}) AND status NOT IN ('completed', 'failed', 'cancelled', 'timed_out')"
        )))
        .bind(session_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| db("look for running agents", e))?;
        if working > 0 {
            return Err(Error::Conflict("an agent is still working on this conversation; delete it when the agent has finished".to_string()));
        }
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE agent_task SET status = 'cancelled', blocked_reason = NULL, updated_at = now() WHERE id IN ({LINKED}) AND status IN ('open', 'in_progress', 'blocked')"
        )))
        .bind(session_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| db("cancel the queued requests", e))?;
        sqlx::query("DELETE FROM conversation_session WHERE id = $1")
            .bind(session_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| db("delete the conversation", e))?;
        tx.commit()
            .await
            .map_err(|e| db("commit the conversation deletion", e))
    }

    async fn list_sessions(
        &self,
        repo_id: RepoId,
        subject: &str,
        limit: i64,
    ) -> Result<Vec<ConversationSession>> {
        let rows: Vec<SessionRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {SESSION_COLUMNS} FROM conversation_session WHERE repo_id = $1 AND subject = $2 ORDER BY updated_at DESC LIMIT $3"
        )))
        .bind(repo_id.as_uuid())
        .bind(subject)
        .bind(limit.clamp(1, 200))
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to list conversation sessions: {e}")))?;
        Ok(rows.into_iter().map(session).collect())
    }

    async fn append_event(&self, input: NewConversationEvent) -> Result<(ConversationEvent, bool)> {
        let mut tx =
            self.pool.begin().await.map_err(|e| {
                Error::Other(format!("failed to start conversation transaction: {e}"))
            })?;
        let row: Option<EventRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "WITH locked AS (SELECT id, next_sequence FROM conversation_session WHERE id = $1 FOR UPDATE) \
             INSERT INTO conversation_event (session_id, sequence, client_event_id, kind, actor_subject, payload) \
             SELECT id, next_sequence, $2, $3, $4, $5 FROM locked \
             ON CONFLICT (session_id, client_event_id) DO NOTHING RETURNING {EVENT_COLUMNS}"
        )))
        .bind(input.session_id)
        .bind(&input.client_event_id)
        .bind(&input.kind)
        .bind(&input.actor_subject)
        .bind(&input.payload)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| Error::Other(format!("failed to append conversation event: {e}")))?;

        if let Some(row) = row {
            sqlx::query("UPDATE conversation_session SET next_sequence = next_sequence + 1, updated_at = now() WHERE id = $1")
                .bind(input.session_id)
                .execute(&mut *tx)
                .await
                .map_err(|e| Error::Other(format!("failed to advance conversation sequence: {e}")))?;
            tx.commit()
                .await
                .map_err(|e| Error::Other(format!("failed to commit conversation event: {e}")))?;
            return Ok((event(row), true));
        }

        let row: EventRow = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {EVENT_COLUMNS} FROM conversation_event WHERE session_id = $1 AND client_event_id = $2"
        )))
        .bind(input.session_id)
        .bind(&input.client_event_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| Error::Other(format!("failed to read duplicate conversation event: {e}")))?
        .ok_or_else(|| Error::NotFound(format!("conversation session {} not found", input.session_id)))?;
        if row.kind != input.kind
            || row.actor_subject != input.actor_subject
            || row.payload != input.payload
        {
            return Err(Error::Conflict(format!(
                "client_event_id {:?} was already used for a different conversation event",
                input.client_event_id
            )));
        }
        tx.commit().await.map_err(|e| {
            Error::Other(format!(
                "failed to commit duplicate conversation event: {e}"
            ))
        })?;
        Ok((event(row), false))
    }

    async fn approve_version(
        &self,
        session_id: Uuid,
        expected_intent_sha: &str,
        expected_spec_sha: &str,
        intent_sha: &str,
        spec_sha: &str,
        approved_by: &str,
        approved_kind: &str,
        client_event_id: &str,
        clarification_event_id: Option<Uuid>,
        impact: &Value,
        applicable_task_ids: &[Uuid],
    ) -> Result<(ConversationEvent, ConversationVersionApproval, bool)> {
        let mut tx = self.pool.begin().await.map_err(|e| {
            Error::Other(format!("failed to start version approval transaction: {e}"))
        })?;
        let session: Option<(Option<String>, Option<String>, i64)> = sqlx::query_as(
            "SELECT intent_sha, spec_sha, next_sequence FROM conversation_session WHERE id = $1 FOR UPDATE",
        )
        .bind(session_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| Error::Other(format!("failed to lock conversation session: {e}")))?;
        let (current_intent, current_spec, next_sequence) = session.ok_or_else(|| {
            Error::NotFound(format!("conversation session {session_id} not found"))
        })?;
        // Idempotency is checked before the current-version CAS: a retry can
        // legitimately arrive after the first request advanced the pointer.
        if let Some(row) = sqlx::query_as::<_, EventRow>(sqlx::AssertSqlSafe(format!(
            "SELECT {EVENT_COLUMNS} FROM conversation_event WHERE session_id = $1 AND client_event_id = $2"
        )))
        .bind(session_id)
        .bind(client_event_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| Error::Other(format!("failed to inspect duplicate approval: {e}")))?
        {
            let same = row.actor_subject == approved_by
                && row.kind == "request"
                && row.payload.get("action").and_then(Value::as_str) == Some("approval")
                && row.payload.get("intent_sha").and_then(Value::as_str) == Some(intent_sha)
                && row.payload.get("spec_sha").and_then(Value::as_str) == Some(spec_sha);
            if !same {
                return Err(Error::Conflict(format!("client_event_id {client_event_id:?} was already used for a different approval")));
            }
            let approval_row: ApprovalRow = sqlx::query_as(
                "SELECT id, session_id, previous_intent_sha, previous_spec_sha, intent_sha, spec_sha, approved_by, approved_kind, clarification_event_id, impact, applicable_task_ids, created_at FROM conversation_version_approval WHERE session_id = $1 AND intent_sha = $2 AND spec_sha = $3",
            )
            .bind(session_id)
            .bind(intent_sha)
            .bind(spec_sha)
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to read duplicate version approval: {e}")))?;
            let approval = approval(approval_row);
            tx.commit().await.map_err(|e| Error::Other(format!("failed to commit duplicate version approval: {e}")))?;
            return Ok((event(row), approval, false));
        }
        if current_intent.as_deref() != Some(expected_intent_sha)
            || current_spec.as_deref() != Some(expected_spec_sha)
        {
            return Err(Error::Conflict(
                "conversation approval version is stale".to_string(),
            ));
        }
        if intent_sha.trim().is_empty() || spec_sha.trim().is_empty() {
            return Err(Error::InvalidInput(
                "approved intent_sha and spec_sha must not be empty".to_string(),
            ));
        }

        let payload = serde_json::json!({
            "action": "approval",
            "intent_sha": intent_sha,
            "spec_sha": spec_sha,
            "payload": {
                "clarification_event_id": clarification_event_id,
                "previous_intent_sha": current_intent.clone(),
                "previous_spec_sha": current_spec.clone(),
                "impact": impact,
                "applicable_task_ids": applicable_task_ids,
            }
        });
        let inserted_event: Option<EventRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "INSERT INTO conversation_event (session_id, sequence, client_event_id, kind, actor_subject, payload) VALUES ($1, $2, $3, 'request', $4, $5) ON CONFLICT (session_id, client_event_id) DO NOTHING RETURNING {EVENT_COLUMNS}"
        )))
        .bind(session_id)
        .bind(next_sequence)
        .bind(client_event_id)
        .bind(approved_by)
        .bind(&payload)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| Error::Other(format!("failed to append version approval event: {e}")))?;

        if let Some(row) = inserted_event {
            sqlx::query("UPDATE conversation_session SET intent_sha = $2, spec_sha = $3, next_sequence = next_sequence + 1, updated_at = now() WHERE id = $1")
                .bind(session_id)
                .bind(intent_sha)
                .bind(spec_sha)
                .execute(&mut *tx)
                .await
                .map_err(|e| Error::Other(format!("failed to advance conversation version: {e}")))?;
            let approval: ConversationVersionApproval = sqlx::query_as::<_, ApprovalRow>(
                "INSERT INTO conversation_version_approval (session_id, previous_intent_sha, previous_spec_sha, intent_sha, spec_sha, approved_by, approved_kind, clarification_event_id, impact, applicable_task_ids) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) RETURNING id, session_id, previous_intent_sha, previous_spec_sha, intent_sha, spec_sha, approved_by, approved_kind, clarification_event_id, impact, applicable_task_ids, created_at",
            )
            .bind(session_id)
            .bind(current_intent)
            .bind(current_spec)
            .bind(intent_sha)
            .bind(spec_sha)
            .bind(approved_by)
            .bind(approved_kind)
            .bind(clarification_event_id)
            .bind(impact)
            .bind(applicable_task_ids)
            .fetch_one(&mut *tx)
            .await
            .map(approval)
            .map_err(|e| Error::Other(format!("failed to persist version approval: {e}")))?;
            if approved_kind == "human" {
                sqlx::query("UPDATE proposal_adoption_work SET state = CASE WHEN state = 'import_blocked' THEN 'import_pending' ELSE 'pending' END, due_at = now(), lease_until = NULL, attempts = 0, last_error = NULL, updated_at = now() WHERE session_id = $1 AND state IN ('blocked', 'import_blocked')")
                    .bind(session_id)
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| Error::Other(format!("failed to wake blocked proposal adoption work after approval: {e}")))?;
            }
            tx.commit()
                .await
                .map_err(|e| Error::Other(format!("failed to commit version approval: {e}")))?;
            return Ok((event(row), approval, true));
        }

        let row: EventRow = sqlx::query_as(sqlx::AssertSqlSafe(format!("SELECT {EVENT_COLUMNS} FROM conversation_event WHERE session_id = $1 AND client_event_id = $2")))
            .bind(session_id)
            .bind(client_event_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to read duplicate approval event: {e}")))?
            .ok_or_else(|| Error::NotFound(format!("conversation event {client_event_id} not found")))?;
        if row.kind != "request" || row.actor_subject != approved_by || row.payload != payload {
            return Err(Error::Conflict(format!(
                "client_event_id {client_event_id:?} was already used for a different approval"
            )));
        }
        let approval_row: ApprovalRow = sqlx::query_as(
            "SELECT id, session_id, previous_intent_sha, previous_spec_sha, intent_sha, spec_sha, approved_by, approved_kind, clarification_event_id, impact, applicable_task_ids, created_at FROM conversation_version_approval WHERE session_id = $1 AND intent_sha = $2 AND spec_sha = $3",
        )
        .bind(session_id)
        .bind(intent_sha)
        .bind(spec_sha)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| Error::Other(format!("failed to read duplicate version approval: {e}")))?;
        let approval = approval(approval_row);
        tx.commit().await.map_err(|e| {
            Error::Other(format!("failed to commit duplicate version approval: {e}"))
        })?;
        Ok((event(row), approval, false))
    }

    async fn list_events(
        &self,
        session_id: Uuid,
        after_sequence: i64,
        limit: i64,
    ) -> Result<Vec<ConversationEvent>> {
        let rows: Vec<EventRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {EVENT_COLUMNS} FROM conversation_event WHERE session_id = $1 AND sequence > $2 ORDER BY sequence ASC LIMIT $3"
        )))
        .bind(session_id)
        .bind(after_sequence.max(0))
        .bind(limit.clamp(1, 500))
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to list conversation events: {e}")))?;
        Ok(rows.into_iter().map(event).collect())
    }
    async fn propose_version(
        &self,
        session_id: Uuid,
        intent_sha: &str,
        spec_sha: &str,
    ) -> Result<()> {
        let mut tx = self.pool.begin().await.map_err(|e| Error::Other(format!("failed to start proposed-version transaction: {e}")))?;
        let updated = sqlx::query("UPDATE conversation_session SET intent_sha = $2, spec_sha = $3, updated_at = now() WHERE id = $1")
            .bind(session_id)
            .bind(intent_sha)
            .bind(spec_sha)
            .execute(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to record the proposed conversation version: {e}")))?;
        if updated.rows_affected() == 0 {
            return Err(Error::NotFound(format!(
                "conversation session {session_id} not found"
            )));
        }
        sqlx::query("UPDATE proposal_adoption_work SET state = CASE WHEN state = 'import_blocked' THEN 'import_pending' ELSE 'pending' END, due_at = now(), lease_until = NULL, attempts = 0, last_error = NULL, updated_at = now() WHERE session_id = $1 AND state IN ('blocked', 'import_blocked')")
            .bind(session_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to wake blocked proposal adoption work after version change: {e}")))?;
        tx.commit().await.map_err(|e| Error::Other(format!("failed to commit proposed-version change: {e}")))?;
        Ok(())
    }

    async fn publish_owner_version(
        &self,
        session_id: Uuid,
        intent_sha: &str,
        spec_sha: &str,
        provenance: NewConversationEvent,
    ) -> Result<(ConversationEvent, bool)> {
        let mut tx = self.pool.begin().await.map_err(|e| Error::Other(format!("failed to start owner-version transaction: {e}")))?;
        // The event INSERT is decided BEFORE the pair moves: the row lock on
        // the session serializes concurrent publications with the same
        // client_event_id, and a conflicting duplicate -- however late --
        // rolls this transaction back without the pair ever changing.
        let row: Option<EventRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "WITH locked AS (SELECT id, next_sequence FROM conversation_session WHERE id = $1 FOR UPDATE) \
             INSERT INTO conversation_event (session_id, sequence, client_event_id, kind, actor_subject, payload) \
             SELECT id, next_sequence, $2, $3, $4, $5 FROM locked \
             ON CONFLICT (session_id, client_event_id) DO NOTHING RETURNING {EVENT_COLUMNS}"
        )))
        .bind(session_id)
        .bind(&provenance.client_event_id)
        .bind(&provenance.kind)
        .bind(&provenance.actor_subject)
        .bind(&provenance.payload)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| Error::Other(format!("failed to append owner-version provenance: {e}")))?;
        let (row, inserted) = match row {
            Some(row) => (row, true),
            None => {
                let row: EventRow = sqlx::query_as(sqlx::AssertSqlSafe(format!(
                    "SELECT {EVENT_COLUMNS} FROM conversation_event WHERE session_id = $1 AND client_event_id = $2"
                )))
                .bind(session_id)
                .bind(&provenance.client_event_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(|e| Error::Other(format!("failed to read duplicate owner-version provenance: {e}")))?
                .ok_or_else(|| Error::NotFound(format!("conversation session {session_id} not found")))?;
                // Same client_event_id, different content: refuse with the
                // stored pair untouched. The pair has not been written in
                // this transaction at all.
                if row.payload.get("intent_sha").and_then(Value::as_str) != Some(intent_sha)
                    || row.payload.get("spec_sha").and_then(Value::as_str) != Some(spec_sha)
                {
                    tx.rollback().await.map_err(|e| Error::Other(format!("failed to roll back a conflicting owner-version publication: {e}")))?;
                    return Err(Error::Conflict(format!(
                        "client_event_id {} already recorded a different content",
                        provenance.client_event_id
                    )));
                }
                (row, false)
            }
        };
        if inserted {
            sqlx::query("UPDATE conversation_session SET intent_sha = $2, spec_sha = $3, next_sequence = next_sequence + 1, updated_at = now() WHERE id = $1")
                .bind(session_id)
                .bind(intent_sha)
                .bind(spec_sha)
                .execute(&mut *tx)
                .await
                .map_err(|e| Error::Other(format!("failed to record the owner-published conversation version: {e}")))?;
            sqlx::query("UPDATE proposal_adoption_work SET state = CASE WHEN state = 'import_blocked' THEN 'import_pending' ELSE 'pending' END, due_at = now(), lease_until = NULL, attempts = 0, last_error = NULL, updated_at = now() WHERE session_id = $1 AND state IN ('blocked', 'import_blocked')")
                .bind(session_id)
                .execute(&mut *tx)
                .await
                .map_err(|e| Error::Other(format!("failed to wake blocked proposal adoption work after owner publication: {e}")))?;
        }
        tx.commit().await.map_err(|e| Error::Other(format!("failed to commit owner-version publication: {e}")))?;
        Ok((event(row), inserted))
    }
    async fn has_version_approval(
        &self,
        session_id: Uuid,
        intent_sha: &str,
        spec_sha: &str,
    ) -> Result<bool> {
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM conversation_version_approval WHERE session_id = $1 AND intent_sha = $2 AND spec_sha = $3 AND approved_kind = 'human')")
            .bind(session_id)
            .bind(intent_sha)
            .bind(spec_sha)
            .fetch_one(&self.pool)
            .await
            .map_err(|e| Error::Other(format!("failed to check conversation version approval: {e}")))
    }

    async fn current_version_approval(
        &self,
        session_id: Uuid,
        intent_sha: &str,
        spec_sha: &str,
    ) -> Result<Option<ConversationVersionApproval>> {
        let row: Option<ApprovalRow> = sqlx::query_as(
            "SELECT id, session_id, previous_intent_sha, previous_spec_sha, intent_sha, spec_sha, approved_by, approved_kind, clarification_event_id, impact, applicable_task_ids, created_at FROM conversation_version_approval WHERE session_id = $1 AND intent_sha = $2 AND spec_sha = $3",
        )
        .bind(session_id)
        .bind(intent_sha)
        .bind(spec_sha)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read conversation version approval: {e}")))?;
        Ok(row.map(approval))
    }
    async fn create_explore_request(
        &self,
        session_id: Uuid,
        agent_task_id: Uuid,
        client_event_id: &str,
        requested_by: &str,
        question: &str,
    ) -> Result<(ExploreRequest, bool)> {
        let mut tx = self.pool.begin().await.map_err(|e| {
            Error::Other(format!("failed to start explore request transaction: {e}"))
        })?;
        let inserted: Option<ExploreRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "INSERT INTO conversation_explore_request (session_id, agent_task_id, client_event_id, requested_by, question) VALUES ($1, $2, $3, $4, $5) \
             ON CONFLICT (session_id, client_event_id) DO NOTHING RETURNING {EXPLORE_COLUMNS}"
        )))
        .bind(session_id)
        .bind(agent_task_id)
        .bind(client_event_id)
        .bind(requested_by)
        .bind(question)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| Error::Other(format!("failed to record the explore request: {e}")))?;
        if let Some(row) = inserted {
            // The durable link and its dispatch event commit together. A crash
            // cannot leave a linked task that the controller was never told about.
            sqlx::query(
                "INSERT INTO outbox (repo_id, topic, event_key, payload) \
                 SELECT repo_id, 'task-status-changed', id::text, \
                        jsonb_build_object('task_id', id::text, 'repo_id', repo_id::text, 'title', title, \
                          'old_status', 'created', 'new_status', status, 'claimed_by', claimed_by, \
                          'skill_tags', to_jsonb(skill_tags), 'occurred_at', updated_at::text, 'openspec', NULL) \
                 FROM agent_task WHERE id = $1",
            )
            .bind(agent_task_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| Error::Other(format!("failed to enqueue explore task dispatch: {e}")))?;
            tx.commit()
                .await
                .map_err(|e| Error::Other(format!("failed to commit explore request: {e}")))?;
            return Ok((explore(row), true));
        }

        let row: ExploreRow = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {EXPLORE_COLUMNS} FROM conversation_explore_request WHERE session_id = $1 AND client_event_id = $2"
        )))
        .bind(session_id)
        .bind(client_event_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| Error::Other(format!("failed to read duplicate explore request: {e}")))?
        .ok_or_else(|| Error::Other("explore request vanished after a conflicting insert".to_string()))?;
        tx.commit().await.map_err(|e| {
            Error::Other(format!(
                "failed to commit duplicate explore request read: {e}"
            ))
        })?;
        Ok((explore(row), false))
    }

    async fn find_explore_request(
        &self,
        session_id: Uuid,
        client_event_id: &str,
    ) -> Result<Option<ExploreRequest>> {
        let row: Option<ExploreRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {EXPLORE_COLUMNS} FROM conversation_explore_request WHERE session_id = $1 AND client_event_id = $2"
        )))
        .bind(session_id)
        .bind(client_event_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read the explore request: {e}")))?;
        Ok(row.map(explore))
    }

    async fn explore_request_for_task(
        &self,
        agent_task_id: Uuid,
    ) -> Result<Option<ExploreRequest>> {
        let row: Option<ExploreRow> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {EXPLORE_COLUMNS} FROM conversation_explore_request WHERE agent_task_id = $1"
        )))
        .bind(agent_task_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| {
            Error::Other(format!(
                "failed to read the explore request for a task: {e}"
            ))
        })?;
        Ok(row.map(explore))
    }

    async fn explore_questions(&self, session_id: Uuid) -> Result<Vec<QuestionRow>> {
        let rows: Vec<(String, Uuid, DateTime<Utc>, String, Option<String>, bool)> = sqlx::query_as(
            "SELECT r.client_event_id, r.agent_task_id, r.created_at, t.status::text, \
                    (SELECT ar.status::text FROM agent_run ar WHERE ar.agent_task_id = r.agent_task_id ORDER BY ar.created_at DESC LIMIT 1), \
                    EXISTS ( \
                        SELECT 1 FROM agent_run ar \
                        JOIN conversation_event a ON a.session_id = r.session_id AND a.client_event_id = 'explore:' || ar.id::text || ':answer' \
                        WHERE ar.agent_task_id = r.agent_task_id) \
             FROM conversation_explore_request r \
             JOIN agent_task t ON t.id = r.agent_task_id \
             WHERE r.session_id = $1 \
             ORDER BY r.created_at, r.id",
        )
        .bind(session_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read the questions of a session: {e}")))?;
        Ok(rows
            .into_iter()
            .map(
                |(client_event_id, agent_task_id, asked_at, task_status, run_status, answered)| {
                    QuestionRow {
                        client_event_id,
                        agent_task_id,
                        asked_at,
                        task_status,
                        run_status,
                        answered,
                    }
                },
            )
            .collect())
    }

    async fn explore_history_before_task(
        &self,
        agent_task_id: Uuid,
        limit: i64,
    ) -> Result<Vec<ExploreTurn>> {
        // An answer is the `message` published under the run's own client event
        // id; a question with no such message is not finished and is not history.
        // Several runs of one task (a retry): the latest answer wins.
        let rows: Vec<(String, DateTime<Utc>, Value, Option<Value>)> = sqlx::query_as(
            "SELECT question, created_at, answer, provenance FROM (                 SELECT DISTINCT ON (r.id) r.question, r.created_at, a.payload AS answer, p.payload AS provenance                 FROM conversation_explore_request cur                 JOIN conversation_explore_request r ON r.session_id = cur.session_id AND r.created_at < cur.created_at                 JOIN agent_run ar ON ar.agent_task_id = r.agent_task_id                 JOIN conversation_event a ON a.session_id = r.session_id AND a.client_event_id = 'explore:' || ar.id::text || ':answer'                 LEFT JOIN conversation_event p ON p.session_id = r.session_id AND p.client_event_id = 'explore:' || ar.id::text || ':provenance'                 WHERE cur.agent_task_id = $1                 ORDER BY r.id, a.sequence DESC              ) t ORDER BY created_at DESC LIMIT $2",
        )
        .bind(agent_task_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to read the explore history: {e}")))?;
        let mut turns: Vec<ExploreTurn> = rows
            .into_iter()
            .map(|(question, asked_at, answer, provenance)| ExploreTurn {
                question,
                asked_at,
                answer: answer
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                grounded: answer
                    .get("grounded")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                sources: provenance
                    .and_then(|p| p.get("sources").cloned())
                    .unwrap_or_else(|| Value::Array(Vec::new())),
            })
            .collect();
        turns.reverse();
        Ok(turns)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ConversationRepository, NewConversationEvent, NewConversationSession,
        PostgresConversationRepository,
    };
    use common::{RepoId, Result};
    use serde_json::json;
    use uuid::Uuid;

    async fn repository(pool: &sqlx::PgPool) -> RepoId {
        let id = RepoId::generate();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(id.as_uuid())
            .bind(format!("conversation-{id}"))
            .bind(format!("/tmp/conversation-{id}"))
            .execute(pool)
            .await
            .unwrap();
        id
    }

    const MIGRATION_0199: &str =
        include_str!("../../../db/changelogs/0199-conversation-visibility.sql");

    /// public-dialogs 1.1 (REQ-DLG-016): the migration file itself, run on conversations that already exist, makes every one of them private; the
    /// default is in the table (a row written without naming the column is private too), and the column takes neither NULL nor a third word.
    ///
    /// It runs in a scratch schema: `ephemeral_db_pool` is one database shared by every test of this binary, which run concurrently, so a
    /// test that dropped the column from the real table would break the others. The scratch table is the real one without the column
    /// (`LIKE`, then `DROP COLUMN`), and `search_path` makes the migration's unqualified `ALTER TABLE` resolve to it.
    #[tokio::test]
    async fn a_conversation_is_private_unless_made_public_by_the_table_itself() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = repository(&pool).await;
        // One held connection: `search_path` belongs to the session.
        let mut conn = pool.acquire().await.unwrap();
        let schema = format!("mig_dlg_1_1_{}", Uuid::new_v4().simple());
        for statement in [
            format!("CREATE SCHEMA {schema}"),
            format!(
                "CREATE TABLE {schema}.conversation_session (LIKE public.conversation_session INCLUDING DEFAULTS INCLUDING CONSTRAINTS)"
            ),
            format!("ALTER TABLE {schema}.conversation_session DROP COLUMN visibility"),
            // The scratch table first, so the migration's unqualified name finds it; `public` stays for the types and functions.
            format!("SET search_path TO {schema}, public"),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(statement))
                .execute(&mut *conn)
                .await
                .unwrap();
        }
        let old_session = |subject: &'static str| {
            let query = sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(format!(
                "INSERT INTO {schema}.conversation_session (repo_id, subject) VALUES ($1, $2) RETURNING id"
            )));
            query.bind(repo_id.as_uuid()).bind(subject)
        };
        let (first, second) = (
            old_session("alice").fetch_one(&mut *conn).await.unwrap(),
            old_session("bob").fetch_one(&mut *conn).await.unwrap(),
        );
        // The migration file's own statements, as written.
        let migration = test_support::extract_changeset(
            MIGRATION_0199,
            "ai-author:0199-conversation-visibility",
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(migration))
            .execute(&mut *conn)
            .await
            .unwrap();

        let visibility = |id: Uuid| {
            sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(format!(
                "SELECT visibility FROM {schema}.conversation_session WHERE id = $1"
            )))
            .bind(id)
        };
        assert_eq!(
            (
                visibility(first).fetch_one(&mut *conn).await.unwrap(),
                visibility(second).fetch_one(&mut *conn).await.unwrap()
            ),
            ("private".to_owned(), "private".to_owned()),
            "conversations that existed are private"
        );
        // A row written without naming the column (the path that does not know about visibility) is private: the default is the table's.
        let carol = old_session("carol").fetch_one(&mut *conn).await.unwrap();
        assert_eq!(
            visibility(carol).fetch_one(&mut *conn).await.unwrap(),
            "private"
        );
        // The two words are the whole vocabulary, and the column has a value.
        let set = |value: &'static str| {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "UPDATE {schema}.conversation_session SET visibility = $1"
            )))
            .bind(value)
        };
        assert!(
            set("secret").execute(&mut *conn).await.is_err(),
            "a third word is refused"
        );
        assert!(
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "UPDATE {schema}.conversation_session SET visibility = NULL"
            )))
            .execute(&mut *conn)
            .await
            .is_err(),
            "NULL is refused"
        );
        assert!(set("public").execute(&mut *conn).await.is_ok());
        assert_eq!(
            visibility(first).fetch_one(&mut *conn).await.unwrap(),
            "public"
        );

        sqlx::query("SET search_path TO public")
            .execute(&mut *conn)
            .await
            .unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
            .execute(&mut *conn)
            .await
            .unwrap();
    }

    /// public-dialogs 1.2: a visibility that is neither word (the table refuses one, so only a bug elsewhere could produce it) is read as the closed
    /// one, never as the open one.
    #[test]
    fn a_visibility_that_is_neither_word_is_read_as_private() {
        let row = |visibility: &str| super::SessionRow {
            id: Uuid::new_v4(),
            repo_id: Uuid::new_v4(),
            subject: "alice".into(),
            title: None,
            mode: "intent".into(),
            visibility: visibility.into(),
            intent_sha: None,
            spec_sha: None,
            status: "open".into(),
            next_sequence: 1,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        };
        assert_eq!(
            super::session(row("public")).visibility,
            crate::ConversationVisibility::Public
        );
        assert_eq!(
            super::session(row("private")).visibility,
            crate::ConversationVisibility::Private
        );
        assert_eq!(
            super::session(row("PUBLIC ")).visibility,
            crate::ConversationVisibility::Private
        );
        assert_eq!(
            super::session(row("")).visibility,
            crate::ConversationVisibility::Private
        );
    }

    #[tokio::test]
    async fn approving_new_version_preserves_history_and_is_idempotent() -> Result<()> {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = repository(&pool).await;
        let conversations = PostgresConversationRepository::new(pool.clone());
        let session = conversations
            .create_session(NewConversationSession {
                repo_id,
                subject: "human".to_string(),
                title: None,
                mode: crate::ConversationMode::Intent,
                intent_sha: Some("intent-v1".to_string()),
                spec_sha: Some("spec-v1".to_string()),
            })
            .await?;
        let (clarification, _) = conversations
            .append_event(NewConversationEvent {
                session_id: session.id,
                client_event_id: "clarification-1".to_string(),
                kind: "request".to_string(),
                actor_subject: "agent".to_string(),
                payload: json!({"action":"clarification", "intent_sha":"intent-v1", "spec_sha":"spec-v1"}),
            })
            .await?;
        let task_id = Uuid::new_v4();
        let (event, approval, inserted) = conversations
            .approve_version(
                session.id,
                "intent-v1",
                "spec-v1",
                "intent-v2",
                "spec-v2",
                "human",
                "human",
                "approval-1",
                Some(clarification.id),
                &json!({"architecture":[],"submodules":[]}),
                &[task_id],
            )
            .await?;
        assert!(inserted);
        assert_eq!(event.payload["intent_sha"], "intent-v2");
        assert_eq!(approval.previous_intent_sha.as_deref(), Some("intent-v1"));
        assert_eq!(
            conversations
                .get_session(session.id)
                .await?
                .intent_sha
                .as_deref(),
            Some("intent-v2")
        );

        let (_, duplicate, inserted) = conversations
            .approve_version(
                session.id,
                "intent-v1",
                "spec-v1",
                "intent-v2",
                "spec-v2",
                "human",
                "human",
                "approval-1",
                Some(clarification.id),
                &json!({"architecture":[],"submodules":[]}),
                &[task_id],
            )
            .await?;
        assert!(!inserted);
        assert_eq!(duplicate.id, approval.id);
        let approvals: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM conversation_version_approval WHERE session_id = $1",
        )
        .bind(session.id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(approvals, 1);
        Ok(())
    }
}

#[cfg(test)]
mod question_status_tests {
    use super::*;

    /// `question-status` REQ-QST-001: what a person sees for a question, from the
    /// question's task, its latest run, whether an answer was published and how long
    /// the question has been waiting. Nothing is stored; every row of this table is a
    /// state the stand has really been in.
    #[test]
    fn a_question_status_is_read_from_its_task_and_run_and_age() {
        use QuestionStatus::*;
        type QuestionCase<'a> = (&'a str, Option<&'a str>, bool, i64, QuestionStatus, &'a str);
        let cases: &[QuestionCase<'_>] = &[
            (
                "open",
                None,
                false,
                5,
                Queued,
                "asked a moment ago, nobody has taken it",
            ),
            (
                "open",
                None,
                false,
                QUESTION_STUCK_AFTER_SECS - 1,
                Queued,
                "still inside the bound",
            ),
            (
                "open",
                None,
                false,
                QUESTION_STUCK_AFTER_SECS,
                Stuck,
                "not taken within the bound: the dispatcher dropped it (409 at capacity)",
            ),
            (
                "blocked",
                None,
                false,
                600,
                Stuck,
                "a blocked task never started either",
            ),
            (
                "in_progress",
                None,
                false,
                30,
                Answering,
                "claimed, its run about to exist",
            ),
            (
                "in_progress",
                Some("created"),
                false,
                30,
                Answering,
                "run created, worker starting",
            ),
            (
                "in_progress",
                Some("running"),
                false,
                90,
                Answering,
                "the model is working",
            ),
            (
                "in_progress",
                Some("waiting_human"),
                false,
                90,
                Answering,
                "still not finished",
            ),
            (
                "done",
                Some("completed"),
                true,
                100,
                Answered,
                "the answer is in the conversation",
            ),
            (
                "in_progress",
                Some("running"),
                true,
                100,
                Answered,
                "an answer wins over a status that lags behind it",
            ),
            (
                "done",
                Some("completed"),
                false,
                100,
                Failed,
                "completed but nothing was published",
            ),
            (
                "in_progress",
                Some("failed"),
                false,
                100,
                Failed,
                "the run failed",
            ),
            (
                "in_progress",
                Some("timed_out"),
                false,
                100,
                Failed,
                "the run timed out",
            ),
            (
                "in_progress",
                Some("cancelled"),
                false,
                100,
                Failed,
                "the run was cancelled",
            ),
            (
                "done",
                None,
                false,
                100,
                Failed,
                "closed without ever having a run",
            ),
            (
                "cancelled",
                None,
                false,
                100,
                Failed,
                "the task was cancelled",
            ),
        ];
        for (task, run, answered, age, want, why) in cases {
            assert_eq!(
                question_status(task, *run, *answered, *age),
                *want,
                "{task}/{run:?}/answered={answered}/age={age}: {why}"
            );
        }
    }
}
