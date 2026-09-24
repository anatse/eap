//! REST surface for durable human/agent conversation events.

use crate::{authn, state::AppState};
use auth::authz::{Action, Resource};
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{sse::{Event, KeepAlive, Sse}, IntoResponse, Response},
    Json,
};
use common::{Error, RepoId};
use metadata::{AgentTaskPriority, ConversationEvent, ConversationSession, NewConversationEvent, NewConversationSession};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::VecDeque, convert::Infallible, time::Duration};
use uuid::Uuid;

#[derive(Debug, Deserialize)]
pub struct CreateSessionRequest {
    pub title: Option<String>,
    pub intent_sha: Option<String>,
    pub spec_sha: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct AppendEventRequest {
    pub client_event_id: String,
    pub kind: String,
    pub payload: Value,
}

#[derive(Debug, Deserialize)]
pub struct EventQuery {
    pub after_sequence: Option<i64>,
    pub limit: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct SessionResponse {
    pub id: Uuid,
    pub repo_id: Uuid,
    pub subject: String,
    pub title: Option<String>,
    pub intent_sha: Option<String>,
    pub spec_sha: Option<String>,
    pub status: String,
    pub next_sequence: i64,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Serialize)]
pub struct EventResponse {
    pub id: Uuid,
    pub session_id: Uuid,
    pub sequence: i64,
    pub client_event_id: String,
    pub kind: String,
    pub actor_subject: String,
    pub payload: Value,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

impl From<ConversationSession> for SessionResponse {
    fn from(value: ConversationSession) -> Self {
        Self { id: value.id, repo_id: value.repo_id.as_uuid(), subject: value.subject, title: value.title, intent_sha: value.intent_sha, spec_sha: value.spec_sha, status: value.status, next_sequence: value.next_sequence, created_at: value.created_at, updated_at: value.updated_at }
    }
}

impl From<ConversationEvent> for EventResponse {
    fn from(value: ConversationEvent) -> Self {
        Self { id: value.id, session_id: value.session_id, sequence: value.sequence, client_event_id: value.client_event_id, kind: value.kind, actor_subject: value.actor_subject, payload: value.payload, created_at: value.created_at }
    }
}

async fn authorize(state: &AppState, headers: &HeaderMap, repo_id: RepoId, action: Action) -> Result<auth::Claims, Response> {
    let claims = authn::authenticate(state, headers).await?;
    state.authorizer.enforce(&claims, Resource::Repository(repo_id), action).await.map_err(authn::forbidden)?;
    Ok(claims)
}

fn error_response(error: Error) -> Response {
    match error {
        Error::NotFound(message) => (StatusCode::NOT_FOUND, message).into_response(),
        Error::InvalidInput(message) => (StatusCode::BAD_REQUEST, message).into_response(),
        Error::Conflict(message) => (StatusCode::CONFLICT, message).into_response(),
        Error::Forbidden(_) => authn::forbidden(error),
        other => {
            tracing::error!(error = %other, "conversation API request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

async fn owned_session(state: &AppState, repo_id: RepoId, session_id: Uuid) -> Result<ConversationSession, Response> {
    let session = state.conversations.get_session(session_id).await.map_err(error_response)?;
    if session.repo_id != repo_id {
        return Err((StatusCode::NOT_FOUND, "conversation session not found").into_response());
    }
    Ok(session)
}

pub async fn create_session(State(state): State<AppState>, Path(repo_id): Path<Uuid>, headers: HeaderMap, Json(request): Json<CreateSessionRequest>) -> Result<Json<SessionResponse>, Response> {
    let claims = authorize(&state, &headers, RepoId::new(repo_id), Action::Write).await?;
    let session = state.conversations.create_session(NewConversationSession { repo_id: RepoId::new(repo_id), subject: claims.subject, title: request.title, intent_sha: request.intent_sha, spec_sha: request.spec_sha }).await.map_err(error_response)?;
    Ok(Json(session.into()))
}

/// The caller's own conversations in this repository, newest first -- a
/// durable store the UI can navigate back into, not only one a caller
/// can read given a session id it already had.
pub async fn list_sessions(State(state): State<AppState>, Path(repo_id): Path<Uuid>, headers: HeaderMap) -> Result<Json<Vec<SessionResponse>>, Response> {
    let claims = authorize(&state, &headers, RepoId::new(repo_id), Action::Read).await?;
    let sessions = state.conversations.list_sessions(RepoId::new(repo_id), &claims.subject, 50).await.map_err(error_response)?;
    Ok(Json(sessions.into_iter().map(Into::into).collect()))
}

/// One session by id, so the chat page can learn the exact `intent_sha`/
/// `spec_sha` the typed-action buttons must name -- the list endpoint is
/// capped, and a session older than its window would otherwise render
/// with its actions silently missing.
pub async fn get_session(State(state): State<AppState>, Path((repo_id, session_id)): Path<(Uuid, Uuid)>, headers: HeaderMap) -> Result<Json<SessionResponse>, Response> {
    authorize(&state, &headers, RepoId::new(repo_id), Action::Read).await?;
    let session = owned_session(&state, RepoId::new(repo_id), session_id).await?;
    Ok(Json(session.into()))
}

pub async fn list_events(State(state): State<AppState>, Path((repo_id, session_id)): Path<(Uuid, Uuid)>, Query(query): Query<EventQuery>, headers: HeaderMap) -> Result<Json<Vec<EventResponse>>, Response> {
    authorize(&state, &headers, RepoId::new(repo_id), Action::Read).await?;
    owned_session(&state, RepoId::new(repo_id), session_id).await?;
    let events = state.conversations.list_events(session_id, query.after_sequence.unwrap_or(0), query.limit.unwrap_or(100)).await.map_err(error_response)?;
    Ok(Json(events.into_iter().map(Into::into).collect()))
}

pub async fn append_event(State(state): State<AppState>, Path((repo_id, session_id)): Path<(Uuid, Uuid)>, headers: HeaderMap, Json(request): Json<AppendEventRequest>) -> Result<(StatusCode, Json<EventResponse>), Response> {
    let claims = authorize(&state, &headers, RepoId::new(repo_id), Action::Write).await?;
    owned_session(&state, RepoId::new(repo_id), session_id).await?;
    if request.client_event_id.trim().is_empty() {
        return Err((StatusCode::BAD_REQUEST, "client_event_id must not be empty").into_response());
    }
    if !matches!(request.kind.as_str(), "message" | "tool" | "provenance" | "request") {
        return Err((StatusCode::BAD_REQUEST, "unsupported conversation event kind").into_response());
    }
    metadata::refuse_reserved_shapes_on_plain_append(&request.kind, &request.payload).map_err(error_response)?;
    let (event, inserted) = state.conversations.append_event(NewConversationEvent { session_id, client_event_id: request.client_event_id, kind: request.kind, actor_subject: claims.subject, payload: request.payload }).await.map_err(error_response)?;
    Ok((if inserted { StatusCode::CREATED } else { StatusCode::OK }, Json(event.into())))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConversationAction {
    Clarification,
    Approval,
    RiskApproval,
    Acceptance,
}

impl ConversationAction {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Clarification => "clarification",
            Self::Approval => "approval",
            Self::RiskApproval => "risk_approval",
            Self::Acceptance => "acceptance",
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct ConversationActionRequest {
    pub client_event_id: String,
    pub action: ConversationAction,
    pub intent_sha: String,
    pub spec_sha: String,
    #[serde(default)]
    pub payload: Value,
}

fn sse_event(event: ConversationEvent) -> Event {
    Event::default()
        .id(event.sequence.to_string())
        .event("conversation_event")
        .json_data(EventResponse::from(event))
        .unwrap_or_else(|_| Event::default().event("conversation_event").data("invalid conversation event"))
}

pub async fn stream_events(
    State(state): State<AppState>,
    Path((repo_id, session_id)): Path<(Uuid, Uuid)>,
    Query(query): Query<EventQuery>,
    headers: HeaderMap,
) -> Result<Sse<impl futures::Stream<Item = Result<Event, Infallible>>>, Response> {
    authorize(&state, &headers, RepoId::new(repo_id), Action::Read).await?;
    owned_session(&state, RepoId::new(repo_id), session_id).await?;
    // A browser `EventSource` reconnects with the last SSE `id:` it saw
    // (`sse_event` sets that to the event's sequence) in `Last-Event-ID`
    // and cannot add a query parameter; an explicit `after_sequence` wins.
    let last_event_id = headers.get("last-event-id").and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<i64>().ok());
    let after_sequence = query.after_sequence.or(last_event_id).unwrap_or(0).max(0);
    let conversations = state.conversations.clone();
    let stream = futures::stream::unfold(
        (conversations, session_id, after_sequence, VecDeque::<ConversationEvent>::new(), false),
        |(conversations, session_id, mut cursor, mut pending, stopped)| async move {
            if stopped {
                return None;
            }
            loop {
                if let Some(event) = pending.pop_front() {
                    cursor = event.sequence;
                    return Some((
                        Ok(sse_event(event)),
                        (conversations, session_id, cursor, pending, false),
                    ));
                }
                match conversations.list_events(session_id, cursor, 100).await {
                    Ok(events) if !events.is_empty() => {
                        pending.extend(events);
                    }
                    Ok(_) => tokio::time::sleep(Duration::from_millis(500)).await,
                    Err(error) => {
                        tracing::error!(%error, %session_id, "conversation SSE stream failed");
                        let event = Event::default().event("error").data("conversation stream failed");
                        return Some((Ok(event), (conversations, session_id, cursor, pending, true)));
                    }
                }
            }
        },
    );
    Ok(Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(15))
            .text("keepalive"),
    ))
}

#[derive(Debug, Deserialize)]
pub struct ExploreRequestBody {
    pub client_event_id: String,
    pub question: String,
}

#[derive(Debug, Serialize)]
pub struct ExploreRequestResponse {
    pub event: EventResponse,
    pub task_id: Uuid,
}

/// `POST /repos/{id}/conversations/{session_id}/explore` -- a human asks an
/// explorer a question inside this conversation.
///
/// The question is recorded as an ordinary message; one agent task carries it
/// to whatever answers it; and the task is linked to this session and to the
/// repository's `operations` change. The link is what later lets the run
/// publish into *this* session and no other, and the change is what lets that
/// run carry a write trace at all.
///
/// The task is announced like any created task; its `explore` tag makes the
/// controller pick the read-only explore profile instead of a coding one. It is
/// announced only once the link exists, and a retry returns early above, so a
/// question starts at most one worker.
pub async fn ask_explorer(
    State(state): State<AppState>,
    Path((repo_id, session_id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    Json(request): Json<ExploreRequestBody>,
) -> Result<(StatusCode, Json<ExploreRequestResponse>), Response> {
    let claims = authorize(&state, &headers, RepoId::new(repo_id), Action::Write).await?;
    let session = owned_session(&state, RepoId::new(repo_id), session_id).await?;
    if session.subject != claims.subject {
        return Err((StatusCode::FORBIDDEN, "conversation session belongs to another subject").into_response());
    }
    let question = request.question.trim().to_owned();
    if question.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "question must not be empty").into_response());
    }
    if request.client_event_id.trim().is_empty() {
        return Err((StatusCode::BAD_REQUEST, "client_event_id must not be empty").into_response());
    }

    let (event, inserted) = state
        .conversations
        .append_event(NewConversationEvent {
            session_id,
            client_event_id: request.client_event_id.clone(),
            kind: "message".to_string(),
            actor_subject: claims.subject.clone(),
            payload: serde_json::json!({ "text": question }),
        })
        .await
        .map_err(error_response)?;

    // A retry: the question was already asked, so return its task.
    if let Some(existing) = state.conversations.find_explore_request(session_id, &request.client_event_id).await.map_err(error_response)? {
        return Ok((if inserted { StatusCode::CREATED } else { StatusCode::OK }, Json(ExploreRequestResponse { event: event.into(), task_id: existing.agent_task_id })));
    }

    let operations = state.spec.ensure_operations_change(RepoId::new(repo_id)).await.map_err(error_response)?;
    let title = format!("Explore: {}", question.chars().take(80).collect::<String>());
    let task = state
        .agent_tasks
        .create(
            Uuid::new_v4(),
            RepoId::new(repo_id),
            &title,
            &question,
            AgentTaskPriority::Normal,
            &claims.subject,
            None,
            Some(operations.id),
            &["explore".to_string()],
        )
        .await
        .map_err(error_response)?;
    let (link, _) = state
        .conversations
        .create_explore_request(session_id, task.id, &request.client_event_id, &claims.subject, &question)
        .await
        .map_err(error_response)?;
    crate::agent_tasks::publish_task_status_changed(&state, &task, "created").await;
    Ok((StatusCode::CREATED, Json(ExploreRequestResponse { event: event.into(), task_id: link.agent_task_id })))
}

pub async fn submit_action(
    State(state): State<AppState>,
    Path((repo_id, session_id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    Json(request): Json<ConversationActionRequest>,
) -> Result<(StatusCode, Json<EventResponse>), Response> {
    let claims = authorize(&state, &headers, RepoId::new(repo_id), Action::Write).await?;
    let session = owned_session(&state, RepoId::new(repo_id), session_id).await?;
    if session.subject != claims.subject {
        return Err((StatusCode::FORBIDDEN, "conversation session belongs to another subject").into_response());
    }
    if request.client_event_id.trim().is_empty() {
        return Err((StatusCode::BAD_REQUEST, "client_event_id must not be empty").into_response());
    }
    // A retried versioned approval may arrive after the session pointer has
    // advanced. Return the original durable event before applying the new
    // version CAS; otherwise a network retry would look like a stale action.
    if let Some(existing) = state
        .conversations
        .list_events(session_id, 0, 200)
        .await
        .map_err(error_response)?
        .into_iter()
        .find(|event| event.client_event_id == request.client_event_id)
    {
        let same_action = existing.actor_subject == claims.subject
            && existing.kind == "request"
            && existing.payload.get("action").and_then(Value::as_str) == Some(request.action.as_str())
            && existing.payload.get("intent_sha").and_then(Value::as_str)
                == Some(if request.action.as_str() == "approval" { request.payload.get("new_intent_sha").and_then(Value::as_str).unwrap_or(request.intent_sha.as_str()) } else { request.intent_sha.as_str() })
            && existing.payload.get("spec_sha").and_then(Value::as_str)
                == Some(if request.action.as_str() == "approval" { request.payload.get("new_spec_sha").and_then(Value::as_str).unwrap_or(request.spec_sha.as_str()) } else { request.spec_sha.as_str() });
        if same_action {
            return Ok((StatusCode::OK, Json(existing.into())));
        }
        return Err((StatusCode::CONFLICT, "client_event_id was already used for another event").into_response());
    }
    if session.intent_sha.as_deref() != Some(request.intent_sha.as_str())
        || session.spec_sha.as_deref() != Some(request.spec_sha.as_str())
    {
        return Err((StatusCode::CONFLICT, "conversation action version does not match the session").into_response());
    }

    // A clarification approval is the only action that may advance the
    // conversation version. The old pair stays the request's CAS fence;
    // the new pair is explicit payload, never inferred from free text.
    if matches!(request.action, ConversationAction::Approval)
        && request.payload.get("new_intent_sha").is_some()
    {
        let object = request.payload.as_object().ok_or_else(|| (StatusCode::BAD_REQUEST, "approval payload must be an object").into_response())?;
        let new_intent_sha = object.get("new_intent_sha").and_then(Value::as_str).unwrap_or_default().trim();
        let new_spec_sha = object.get("new_spec_sha").and_then(Value::as_str).unwrap_or_default().trim();
        let clarification_event_id = object
            .get("clarification_event_id")
            .and_then(Value::as_str)
            .ok_or_else(|| (StatusCode::BAD_REQUEST, "clarification_event_id is required").into_response())?
            .parse::<Uuid>()
            .map_err(|_| (StatusCode::BAD_REQUEST, "clarification_event_id must be a UUID").into_response())?;
        if new_intent_sha.is_empty() || new_spec_sha.is_empty() {
            return Err((StatusCode::BAD_REQUEST, "new_intent_sha and new_spec_sha are required").into_response());
        }
        if new_intent_sha == request.intent_sha && new_spec_sha == request.spec_sha {
            return Err((StatusCode::BAD_REQUEST, "new approval version must differ from the current version").into_response());
        }
        let events = state.conversations.list_events(session_id, 0, 200).await.map_err(error_response)?;
        let clarification = events.iter().find(|event| event.id == clarification_event_id).ok_or_else(|| (StatusCode::CONFLICT, "clarification event is not in this conversation").into_response())?;
        let clarification_is_typed = clarification.kind == "request"
            && clarification.payload.get("action").and_then(Value::as_str) == Some("clarification");
        if !clarification_is_typed {
            return Err((StatusCode::CONFLICT, "approval must reference a typed clarification request").into_response());
        }
        let task_ids = object
            .get("applicable_task_ids")
            .and_then(Value::as_array)
            .ok_or_else(|| (StatusCode::BAD_REQUEST, "applicable_task_ids is required").into_response())?
            .iter()
            .map(|value| value.as_str().ok_or_else(|| (StatusCode::BAD_REQUEST, "applicable_task_ids must contain UUID strings").into_response())?.parse::<Uuid>().map_err(|_| (StatusCode::BAD_REQUEST, "applicable_task_ids must contain UUID strings").into_response()))
            .collect::<Result<Vec<_>, Response>>()?;
        if task_ids.is_empty() {
            return Err((StatusCode::BAD_REQUEST, "applicable_task_ids must not be empty").into_response());
        }
        for task_id in &task_ids {
            let task = state.agent_tasks.get(*task_id).await.map_err(error_response)?;
            if task.repo_id != RepoId::new(repo_id) || task.status != metadata::AgentTaskStatus::Blocked {
                return Err((StatusCode::CONFLICT, format!("task {task_id} is not a blocked task in this repository")).into_response());
            }
        }
        let changed_paths = object
            .get("changed_paths")
            .and_then(Value::as_array)
            .map(|paths| paths.iter().filter_map(Value::as_str).map(str::to_owned).collect::<Vec<_>>())
            .unwrap_or_default();
        let analyzer = agentgw::ImpactAnalysis::new(
            state.authorizer.clone(),
            state.metadata.clone(),
            state.architecture.clone(),
            state.git_backend.clone(),
        );
        let impact = analyzer
            .analyze(&claims, RepoId::new(repo_id), &changed_paths)
            .await
            .map_err(error_response)?;
        let impact = serde_json::to_value(impact).map_err(|error| error_response(Error::Other(format!("failed to serialize impact analysis: {error}"))))?;
        let (event, _, inserted) = state.conversations.approve_version(
            session_id,
            &request.intent_sha,
            &request.spec_sha,
            new_intent_sha,
            new_spec_sha,
            &claims.subject,
            &request.client_event_id,
            Some(clarification_event_id),
            &impact,
            &task_ids,
        ).await.map_err(error_response)?;
        if inserted {
            for task_id in &task_ids {
                let task = state.agent_tasks.reopen_for_new_attempt(*task_id).await.map_err(error_response)?;
                crate::agent_tasks::publish_task_status_changed(&state, &task, "open").await;
            }
        }
        return Ok((if inserted { StatusCode::CREATED } else { StatusCode::OK }, Json(event.into())));
    }
    let payload = serde_json::json!({
        "action": request.action.as_str(),
        "intent_sha": request.intent_sha,
        "spec_sha": request.spec_sha,
        "payload": request.payload,
    });
    let (event, inserted) = state.conversations.append_event(NewConversationEvent {
        session_id,
        client_event_id: request.client_event_id,
        kind: "request".to_string(),
        actor_subject: claims.subject,
        payload,
    }).await.map_err(error_response)?;
    Ok((if inserted { StatusCode::CREATED } else { StatusCode::OK }, Json(event.into())))
}
