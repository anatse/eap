//! Durable conversation sessions and ordered protocol events.
//!
//! The database is the source of truth: browser reconnects re-read the event
//! log, and a client event id is an idempotency key rather than a UI hint.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{Error, RepoId, Result};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConversationSession {
    pub id: Uuid,
    pub repo_id: RepoId,
    pub subject: String,
    pub title: Option<String>,
    pub intent_sha: Option<String>,
    pub spec_sha: Option<String>,
    pub status: String,
    pub next_sequence: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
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

#[derive(Clone, Debug)]
pub struct NewConversationSession {
    pub repo_id: RepoId,
    pub subject: String,
    pub title: Option<String>,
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
/// `append_conversation_event`) run before storing an event. A typed
/// clarification/approval/risk/acceptance action is stored as
/// `kind: "request"` with an `"action"` key -- and only the action
/// endpoints check the exact `intent_sha`/`spec_sha` and the session
/// owner. Letting the plain endpoint store the same shape would make that
/// gate optional: a direct call writes the "approval" with no check at
/// all. So the shape is reserved for the gated path.
pub fn refuse_typed_action_on_plain_append(kind: &str, payload: &Value) -> Result<()> {
    if kind == "request" && payload.get("action").is_some() {
        return Err(Error::InvalidInput(
            "a typed conversation action (clarification/approval/risk_approval/acceptance) must be submitted through the action endpoint, not appended as a plain event".to_string(),
        ));
    }
    Ok(())
}

#[async_trait]
pub trait ConversationRepository: Send + Sync {
    async fn create_session(&self, input: NewConversationSession) -> Result<ConversationSession>;
    async fn get_session(&self, session_id: Uuid) -> Result<ConversationSession>;
    /// Newest-first, for the UI's own "your conversations" list -- a
    /// durable store a human can never navigate back to is durable in
    /// name only.
    async fn list_sessions(&self, repo_id: RepoId, subject: &str, limit: i64) -> Result<Vec<ConversationSession>>;
    /// Returns `(event, inserted)`. A duplicate client event returns the
    /// original event with `inserted = false`, never a second sequence.
    async fn append_event(&self, input: NewConversationEvent) -> Result<(ConversationEvent, bool)>;
    async fn list_events(&self, session_id: Uuid, after_sequence: i64, limit: i64) -> Result<Vec<ConversationEvent>>;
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

fn session(row: SessionRow) -> ConversationSession {
    ConversationSession {
        id: row.id,
        repo_id: RepoId::new(row.repo_id),
        subject: row.subject,
        title: row.title,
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

const SESSION_COLUMNS: &str = "id, repo_id, subject, title, intent_sha, spec_sha, status, next_sequence, created_at, updated_at";
const EVENT_COLUMNS: &str = "id, session_id, sequence, client_event_id, kind, actor_subject, payload, created_at";

#[async_trait]
impl ConversationRepository for PostgresConversationRepository {
    async fn create_session(&self, input: NewConversationSession) -> Result<ConversationSession> {
        let row: SessionRow = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "INSERT INTO conversation_session (repo_id, subject, title, intent_sha, spec_sha) VALUES ($1, $2, $3, $4, $5) RETURNING {SESSION_COLUMNS}"
        )))
        .bind(input.repo_id.as_uuid())
        .bind(input.subject)
        .bind(input.title)
        .bind(input.intent_sha)
        .bind(input.spec_sha)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| Error::Other(format!("failed to create conversation session: {e}")))?;
        Ok(session(row))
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

    async fn list_sessions(&self, repo_id: RepoId, subject: &str, limit: i64) -> Result<Vec<ConversationSession>> {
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
        let mut tx = self.pool.begin().await.map_err(|e| Error::Other(format!("failed to start conversation transaction: {e}")))?;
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
            tx.commit().await.map_err(|e| Error::Other(format!("failed to commit conversation event: {e}")))?;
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
        if row.kind != input.kind || row.actor_subject != input.actor_subject || row.payload != input.payload {
            return Err(Error::Conflict(format!("client_event_id {:?} was already used for a different conversation event", input.client_event_id)));
        }
        tx.commit().await.map_err(|e| Error::Other(format!("failed to commit duplicate conversation event: {e}")))?;
        Ok((event(row), false))
    }

    async fn list_events(&self, session_id: Uuid, after_sequence: i64, limit: i64) -> Result<Vec<ConversationEvent>> {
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
}
