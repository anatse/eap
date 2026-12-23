//! REST surface for durable human/agent conversation events.

use crate::{authn, state::AppState};
use auth::authz::{Action, Resource};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{
        IntoResponse, Response,
        sse::{Event, KeepAlive, Sse},
    },
};
use common::{Error, Oid, RepoId};
use git::{FileMode, FileOp, Signature};
use metadata::{
    ConversationEvent, ConversationSession, NewConversationEvent, NewConversationSession,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::VecDeque, convert::Infallible, time::Duration};
use uuid::Uuid;

#[derive(Debug, Deserialize)]
pub struct CreateSessionRequest {
    pub title: Option<String>,
    pub client_key: Option<String>,
    /// "explore" (default) or "intent". Chosen here; a conversation does not change its kind.
    #[serde(default)]
    pub mode: Option<String>,
    pub intent_sha: Option<String>,
    pub spec_sha: Option<String>,
    /// Pinned Git source when a person starts from an inherited catalog entry.
    pub inherited_source: Option<InheritedSourceRequest>,
    /// ITD-R01 (intent-to-delivery-short-path): the Explore session a person
    /// is leaving when the action starts a linked Intent session. The source
    /// keeps its mode; the new session only records where it came from, so
    /// the research context stays reachable and the provenance is durable.
    #[serde(default)]
    pub linked_source_session_id: Option<Uuid>,
}

#[derive(Debug, Deserialize)]
pub struct InheritedSourceRequest {
    pub target_ref: String,
    pub source_ref: String,
    pub source_sha: String,
    pub source_path: String,
    pub source_change_id: Option<Uuid>,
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
    pub mode: String,
    /// `private` or `public`; every conversation starts private.
    pub visibility: String,
    pub intent_sha: Option<String>,
    pub spec_sha: Option<String>,
    pub status: String,
    pub next_sequence: i64,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    /// REQ-AAP-009 (2026-11-23 client incident): the durable approval of the CURRENT version
    /// pair, whatever its kind -- who approved, when, and whether it counts. The UI offers the
    /// approval action whenever this is null or the kind is not `human`: an approval an agent
    /// recorded for itself must not lock the change behind a person's back.
    pub version_approval: Option<VersionApprovalResponse>,
}

#[derive(Debug, Serialize)]
pub struct VersionApprovalResponse {
    pub approved_by: String,
    /// `human` or `agent`; only a human approval counts.
    pub approved_kind: Option<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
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
        Self {
            id: value.id,
            repo_id: value.repo_id.as_uuid(),
            subject: value.subject,
            title: value.title,
            mode: value.mode.as_str().to_owned(),
            visibility: value.visibility.as_str().to_owned(),
            intent_sha: value.intent_sha,
            spec_sha: value.spec_sha,
            status: value.status,
            next_sequence: value.next_sequence,
            created_at: value.created_at,
            updated_at: value.updated_at,
            version_approval: None,
        }
    }
}

impl From<metadata::ConversationVersionApproval> for VersionApprovalResponse {
    fn from(value: metadata::ConversationVersionApproval) -> Self {
        Self {
            approved_by: value.approved_by,
            approved_kind: value.approved_kind,
            created_at: value.created_at,
        }
    }
}

impl From<ConversationEvent> for EventResponse {
    fn from(value: ConversationEvent) -> Self {
        Self {
            id: value.id,
            session_id: value.session_id,
            sequence: value.sequence,
            client_event_id: value.client_event_id,
            kind: value.kind,
            actor_subject: value.actor_subject,
            payload: value.payload,
            created_at: value.created_at,
        }
    }
}

// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
async fn authorize(
    state: &AppState,
    headers: &HeaderMap,
    repo_id: RepoId,
    action: Action,
) -> Result<auth::Claims, Response> {
    let claims = authn::authenticate(state, headers).await?;
    state
        .authorizer
        .enforce(&claims, Resource::Repository(repo_id), action)
        .await
        .map_err(authn::forbidden)?;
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

// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
async fn visible_session(
    state: &AppState,
    repo_id: RepoId,
    session_id: Uuid,
    subject: &str,
) -> Result<ConversationSession, Response> {
    let not_found = || (StatusCode::NOT_FOUND, "conversation session not found").into_response();
    let session = match state.conversations.get_session(session_id).await {
        Ok(session) => session,
        Err(common::Error::NotFound(_)) => return Err(not_found()),
        Err(error) => return Err(error_response(error)),
    };
    // Another repository's session and another person's private one are answered alike, and like a session that is not there.
    if session.repo_id != repo_id || !session.is_visible_to(subject) {
        return Err(not_found());
    }
    Ok(session)
}

// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn create_session(
    State(state): State<AppState>,
    Path(repo_id): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<CreateSessionRequest>,
) -> Result<Json<SessionResponse>, Response> {
    let claims = authorize(&state, &headers, RepoId::new(repo_id), Action::Write).await?;
    let mode = request
        .mode
        .as_deref()
        .map(metadata::ConversationMode::parse)
        .transpose()
        .map_err(error_response)?
        .unwrap_or(metadata::ConversationMode::Explore);
    let inherited_source = if let Some(source) = request.inherited_source {
        if mode != metadata::ConversationMode::Intent
            || !source.target_ref.starts_with("refs/heads/")
            || !source.source_ref.starts_with("refs/heads/")
            || !source.source_path.starts_with("openspec/changes/")
            || source.source_path.contains("..")
            || !source.source_path.ends_with('/')
        {
            return Err((
                StatusCode::BAD_REQUEST,
                "inherited_source requires an intent session and an OpenSpec change directory",
            )
                .into_response());
        }
        let source_sha = crate::browse::resolve_ref(
            state.git_backend.as_ref(),
            RepoId::new(repo_id),
            &source.source_ref,
        )
        .await?;
        if source_sha.to_string() != source.source_sha {
            return Err((
                StatusCode::CONFLICT,
                "inherited source ref moved; reload the selected line",
            )
                .into_response());
        }
        let target_sha = crate::browse::resolve_ref(
            state.git_backend.as_ref(),
            RepoId::new(repo_id),
            &source.target_ref,
        )
        .await?;
        let proposal_path = format!("{}proposal.md", source.source_path);
        if state
            .git_backend
            .read_blob_at_path(RepoId::new(repo_id), source_sha.clone(), &proposal_path)
            .await
            .map_err(error_response)?
            .is_none()
        {
            return Err((
                StatusCode::NOT_FOUND,
                "inherited change proposal was not found at the pinned source",
            )
                .into_response());
        }
        let slug = source
            .source_path
            .strip_prefix("openspec/changes/")
            .and_then(|path| path.strip_suffix('/'))
            .filter(|slug| !slug.is_empty() && !slug.contains('/'))
            .ok_or_else(|| {
                (
                    StatusCode::BAD_REQUEST,
                    "source_path must name one OpenSpec change directory",
                )
                    .into_response()
            })?;
        let selected_changes =
            crate::spec_api::parse_line_changes(&state, RepoId::new(repo_id), &source_sha)
                .await
                .map_err(|response| *response)?;
        let default_branch = state
            .git_backend
            .resolve_head(RepoId::new(repo_id))
            .await
            .map_err(error_response)?
            .ok_or_else(|| {
                (StatusCode::CONFLICT, "repository has no default branch").into_response()
            })?;
        let default_sha = crate::browse::resolve_ref(
            state.git_backend.as_ref(),
            RepoId::new(repo_id),
            &format!(
                "refs/heads/{}",
                default_branch.trim_start_matches("refs/heads/")
            ),
        )
        .await?;
        let default_changes =
            crate::spec_api::parse_line_changes(&state, RepoId::new(repo_id), &default_sha)
                .await
                .map_err(|response| *response)?;
        let source_change = selected_changes.iter().find(|change| change.slug == slug);
        let inherited_change = default_changes.iter().find(|change| change.slug == slug);
        if !source_change
            .zip(inherited_change)
            .is_some_and(|(source, inherited)| source.same_catalog_entry(inherited))
        {
            return Err((
                StatusCode::CONFLICT,
                "selected change is not identical to a change in the default catalog",
            )
                .into_response());
        }
        Some((source, target_sha))
    } else {
        None
    };
    // ITD-R01: the Explore source is checked before anything is saved -- a
    // bad link never leaves an Intent session behind.
    let linked_source = match request.linked_source_session_id {
        Some(source_session_id) => {
            if mode != metadata::ConversationMode::Intent {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "linked_source_session_id requires an intent session",
                )
                    .into_response());
            }
            let source = visible_session(&state, RepoId::new(repo_id), source_session_id, &claims.subject).await?;
            if source.mode != metadata::ConversationMode::Explore {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "only an exploration can be linked as the research source of an intent session",
                )
                    .into_response());
            }
            Some((source_session_id, source))
        }
        None => None,
    };
    let input = NewConversationSession {
        repo_id: RepoId::new(repo_id),
        subject: claims.subject.clone(),
        title: request.title,
        mode,
        intent_sha: request.intent_sha,
        spec_sha: request.spec_sha,
    };
    let session = match request.client_key {
        Some(key) => {
            state
                .conversations
                .create_session_idempotent(input, &key)
                .await
        }
        None => state.conversations.create_session(input).await,
    }
    .map_err(error_response)?;
    if let Some((source, target_sha)) = inherited_source {
        let source_context = format!(
            "Продолжай из унаследованного OpenSpec-каталога `{}` по `{}` @ `{}`. Создай новый change для `{}`; считай исходные документы входом, но не переноси задачи, approvals, evidence, workspace или статусы.",
            source.source_path, source.source_ref, source.source_sha, source.target_ref,
        );
        state
            .conversations
            .append_event(NewConversationEvent {
                session_id: session.id,
                client_event_id: "inherited-source:v1".to_string(),
                kind: "provenance".to_string(),
                actor_subject: claims.subject.clone(),
                payload: serde_json::json!({
                    "action": "inherited_source_pinned",
                    "target_ref": source.target_ref,
                    "target_sha_at_start": target_sha.to_string(),
                    "source_repo_id": repo_id,
                    "source_ref": source.source_ref,
                    "source_sha": source.source_sha,
                    "source_path": source.source_path,
                    "source_change_id": source.source_change_id,
                }),
            })
            .await
            .map_err(error_response)?;
        state
            .conversations
            .append_event(NewConversationEvent {
                session_id: session.id,
                client_event_id: "inherited-source-context:v1".to_string(),
                kind: "message".to_string(),
                actor_subject: claims.subject.clone(),
                payload: serde_json::json!({ "text": source_context }),
            })
            .await
            .map_err(error_response)?;
    }
    // ITD-R01: a linked Intent session records where it came from. The source
    // session keeps its Explore mode untouched; the link is the durable
    // provenance the propose agent and the UI read the research context
    // through.
    if let Some((source_session_id, source)) = linked_source {
        state
            .conversations
            .append_event(NewConversationEvent {
                session_id: session.id,
                client_event_id: format!("session-linked:v1:{}", source_session_id),
                kind: "provenance".to_string(),
                actor_subject: claims.subject.clone(),
                payload: serde_json::json!({
                    "action": "session_linked",
                    "source_session_id": source_session_id,
                    "source_mode": source.mode.as_str(),
                    "source_subject": source.subject,
                }),
            })
            .await
            .map_err(error_response)?;
        // ITD-R01: the discussion comes WITH the new session -- the owner
        // continues from what was already said instead of retyping it. The
        // carried context is a plain visible message (flagged), so it shows
        // in the log, reaches the proposal context, and prefills the draft.
        let source_events = state
            .conversations
            .list_events(source_session_id, 0, 500)
            .await
            .map_err(error_response)?;
        let carried: Vec<String> = source_events
            .iter()
            .filter(|event| event.kind == "message")
            .filter_map(|event| event.payload.get("text").and_then(Value::as_str).map(str::to_owned))
            .rev()
            .take(10)
            .map(|text| format!("- {}", text.chars().take(4000).collect::<String>()))
            .collect();
        if !carried.is_empty() {
            state
                .conversations
                .append_event(NewConversationEvent {
                    session_id: session.id,
                    client_event_id: format!("session-linked-context:v1:{}", source_session_id),
                    kind: "message".to_string(),
                    actor_subject: claims.subject.clone(),
                    payload: serde_json::json!({
                        "text": format!("Перенесённый контекст обсуждения из этой сессии:\n{}", carried.join("\n")),
                        "linked_context": true,
                    }),
                })
                .await
                .map_err(error_response)?;
        }
    }
    Ok(Json(session.into()))
}

#[derive(Debug, Deserialize)]
pub struct UpdateSessionRequest {
    /// The new name; blank or `null` clears it. Absent leaves the name as it is.
    #[serde(default, deserialize_with = "present")]
    pub title: Option<Option<String>>,
    /// `private` or `public`. Absent leaves it as it is.
    pub visibility: Option<String>,
}

/// A field that is in the body -- even as `null` -- is `Some`; one that is not is `None`.
fn present<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(deserializer).map(Some)
}

/// `PATCH /repos/{id}/conversations/{session}`: gives the conversation a name and/or makes it private or public. Only its owner may, public or not.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn update_session(
    State(state): State<AppState>,
    Path((repo_id, session_id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    Json(request): Json<UpdateSessionRequest>,
) -> Result<Json<SessionResponse>, Response> {
    let claims = authorize(&state, &headers, RepoId::new(repo_id), Action::Write).await?;
    let session =
        visible_session(&state, RepoId::new(repo_id), session_id, &claims.subject).await?;
    if session.subject != claims.subject {
        return Err((
            StatusCode::FORBIDDEN,
            "conversation session belongs to another subject",
        )
            .into_response());
    }
    if request.title.is_none() && request.visibility.is_none() {
        return Err((
            StatusCode::BAD_REQUEST,
            "give a title or a visibility to change",
        )
            .into_response());
    }
    // Everything that can be refused is refused before anything is written.
    let visibility = request
        .visibility
        .as_deref()
        .map(metadata::ConversationVisibility::parse)
        .transpose()
        .map_err(error_response)?;
    let mut updated = session;
    if let Some(title) = &request.title {
        updated = state
            .conversations
            .rename_session(session_id, title.as_deref())
            .await
            .map_err(error_response)?;
    }
    if let Some(visibility) = visibility {
        updated = state
            .conversations
            .set_visibility(session_id, visibility)
            .await
            .map_err(error_response)?;
    }
    Ok(Json(updated.into()))
}

/// `DELETE /repos/{id}/conversations/{session}`: only its owner may. Refused (409) while an agent works
/// on it and while a person's approval of a version of it exists; its queued requests are cancelled.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn delete_session(
    State(state): State<AppState>,
    Path((repo_id, session_id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<StatusCode, Response> {
    let claims = authorize(&state, &headers, RepoId::new(repo_id), Action::Write).await?;
    let session =
        visible_session(&state, RepoId::new(repo_id), session_id, &claims.subject).await?;
    if session.subject != claims.subject {
        return Err((
            StatusCode::FORBIDDEN,
            "conversation session belongs to another subject",
        )
            .into_response());
    }
    state
        .conversations
        .delete_session(session_id)
        .await
        .map_err(error_response)?;
    Ok(StatusCode::NO_CONTENT)
}

/// The caller's own conversations in this repository, newest first -- a
/// durable store the UI can navigate back into, not only one a caller
/// can read given a session id it already had.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn list_sessions(
    State(state): State<AppState>,
    Path(repo_id): Path<Uuid>,
    headers: HeaderMap,
) -> Result<Json<Vec<SessionResponse>>, Response> {
    let claims = authorize(&state, &headers, RepoId::new(repo_id), Action::Read).await?;
    let sessions = state
        .conversations
        .list_sessions(RepoId::new(repo_id), &claims.subject, 50)
        .await
        .map_err(error_response)?;
    Ok(Json(sessions.into_iter().map(Into::into).collect()))
}

/// One session by id, so the chat page can learn the exact `intent_sha`/
/// `spec_sha` the typed-action buttons must name -- the list endpoint is
/// capped, and a session older than its window would otherwise render
/// with its actions silently missing.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn get_session(
    State(state): State<AppState>,
    Path((repo_id, session_id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<Json<SessionResponse>, Response> {
    let claims = authorize(&state, &headers, RepoId::new(repo_id), Action::Read).await?;
    let session =
        visible_session(&state, RepoId::new(repo_id), session_id, &claims.subject).await?;
    let mut response = SessionResponse::from(session.clone());
    if let (Some(intent_sha), Some(spec_sha)) =
        (session.intent_sha.as_deref(), session.spec_sha.as_deref())
    {
        response.version_approval = state
            .conversations
            .current_version_approval(session_id, intent_sha, spec_sha)
            .await
            .map_err(error_response)?
            .map(VersionApprovalResponse::from);
    }
    Ok(Json(response))
}

// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn list_events(
    State(state): State<AppState>,
    Path((repo_id, session_id)): Path<(Uuid, Uuid)>,
    Query(query): Query<EventQuery>,
    headers: HeaderMap,
) -> Result<Json<Vec<EventResponse>>, Response> {
    let claims = authorize(&state, &headers, RepoId::new(repo_id), Action::Read).await?;
    visible_session(&state, RepoId::new(repo_id), session_id, &claims.subject).await?;
    let events = state
        .conversations
        .list_events(
            session_id,
            query.after_sequence.unwrap_or(0),
            query.limit.unwrap_or(100),
        )
        .await
        .map_err(error_response)?;
    Ok(Json(events.into_iter().map(Into::into).collect()))
}

// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn append_event(
    State(state): State<AppState>,
    Path((repo_id, session_id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    Json(request): Json<AppendEventRequest>,
) -> Result<(StatusCode, Json<EventResponse>), Response> {
    let claims = authorize(&state, &headers, RepoId::new(repo_id), Action::Write).await?;
    visible_session(&state, RepoId::new(repo_id), session_id, &claims.subject).await?;
    if request.client_event_id.trim().is_empty() {
        return Err((StatusCode::BAD_REQUEST, "client_event_id must not be empty").into_response());
    }
    if !matches!(
        request.kind.as_str(),
        "message" | "tool" | "provenance" | "request"
    ) {
        return Err((
            StatusCode::BAD_REQUEST,
            "unsupported conversation event kind",
        )
            .into_response());
    }
    metadata::refuse_reserved_shapes_on_plain_append(&request.kind, &request.payload)
        .map_err(error_response)?;
    let (event, inserted) = state
        .conversations
        .append_event(NewConversationEvent {
            session_id,
            client_event_id: request.client_event_id,
            kind: request.kind,
            actor_subject: claims.subject,
            payload: request.payload,
        })
        .await
        .map_err(error_response)?;
    Ok((
        if inserted {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        Json(event.into()),
    ))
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
        .unwrap_or_else(|_| {
            Event::default()
                .event("conversation_event")
                .data("invalid conversation event")
        })
}

// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn stream_events(
    State(state): State<AppState>,
    Path((repo_id, session_id)): Path<(Uuid, Uuid)>,
    Query(query): Query<EventQuery>,
    headers: HeaderMap,
) -> Result<Sse<impl futures::Stream<Item = Result<Event, Infallible>>>, Response> {
    let claims = authorize(&state, &headers, RepoId::new(repo_id), Action::Read).await?;
    visible_session(&state, RepoId::new(repo_id), session_id, &claims.subject).await?;
    // A browser `EventSource` reconnects with the last SSE `id:` it saw
    // (`sse_event` sets that to the event's sequence) in `Last-Event-ID`
    // and cannot add a query parameter; an explicit `after_sequence` wins.
    let last_event_id = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<i64>().ok());
    let after_sequence = query.after_sequence.or(last_event_id).unwrap_or(0).max(0);
    let conversations = state.conversations.clone();
    let stream = futures::stream::unfold(
        (
            conversations,
            session_id,
            after_sequence,
            VecDeque::<ConversationEvent>::new(),
            false,
        ),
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
                        let event = Event::default()
                            .event("error")
                            .data("conversation stream failed");
                        return Some((
                            Ok(event),
                            (conversations, session_id, cursor, pending, true),
                        ));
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

#[derive(Debug, Deserialize)]
pub struct ProposalRequestBody {
    pub client_event_id: String,
    /// What the agent is asked to write; the conversation itself is the input.
    pub instruction: String,
    #[serde(default)]
    pub revision_target: Option<ProposalRevisionTargetBody>,
    #[serde(default)]
    pub amendment_target: Option<ProposalRevisionTargetBody>,
}

#[derive(Debug, Deserialize)]
pub struct ProposalRevisionTargetBody {
    pub merge_request_id: Uuid,
    pub expected_base_sha: String,
}

#[derive(Debug, Serialize)]
pub struct ProposalRequestResponse {
    pub task_id: Uuid,
    pub created: bool,
    pub request_mode: String,
}

#[derive(Debug, Serialize)]
pub struct ExploreRequestResponse {
    pub event: EventResponse,
    pub task_id: Uuid,
}

/// ITD-R01/D2 (intent-to-delivery-short-path): the owner publishes the FIRST
/// intent/spec version of an intent session from the Conversation UI itself.
/// The server computes the content hashes exactly like the existing propose
/// path, records the provenance, and names the pair as the current version
/// WITHOUT approving it: a person still approves the exact pair through the
/// usual conversation action before anything downstream (proposal-request)
/// accepts it. Client-supplied SHAs are not accepted anywhere in this call,
/// and an agent token is refused: publishing what the owner intends is a
/// human-only act.
#[derive(Debug, Deserialize)]
pub struct PublishVersionRequest {
    pub client_event_id: String,
    pub intent_text: String,
    /// Spec files as capability/content pairs; hashed in the same sorted
    /// order the propose path uses, so approval and adoption agree on one
    /// spec hash.
    #[serde(default)]
    pub specs: Vec<PublishSpecFile>,
}

#[derive(Debug, Deserialize)]
pub struct PublishSpecFile {
    pub capability: String,
    pub content: String,
}

#[derive(Debug, Serialize)]
pub struct PublishVersionResponse {
    pub intent_sha: String,
    pub spec_sha: String,
    pub event: EventResponse,
    /// False when the same `client_event_id` already recorded this exact
    /// publication; the pair is then the stored one, unchanged.
    pub inserted: bool,
}

/// ITD-R01 (review round 4): the authoritative published content of the
/// session's current pair. The UI must never show locally kept text as the
/// content of the current version, and the event may live far beyond the
/// first page of the log -- so the server, which can see every event,
/// answers from the durable record.
#[derive(Debug, Deserialize)]
pub struct VersionContentQuery {
    pub intent_sha: String,
    pub spec_sha: String,
}

#[derive(Debug, Serialize)]
pub struct VersionContentResponse {
    pub intent_sha: String,
    pub spec_sha: String,
    pub intent_text: String,
    pub specs: Value,
}

/// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn get_version_content(
    State(state): State<AppState>,
    Path((repo_id, session_id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    axum::extract::Query(query): axum::extract::Query<VersionContentQuery>,
) -> Result<Json<VersionContentResponse>, Response> {
    let claims = authorize(&state, &headers, RepoId::new(repo_id), Action::Read).await?;
    let session = visible_session(&state, RepoId::new(repo_id), session_id, &claims.subject).await?;
    if session.subject != claims.subject {
        return Err((
            StatusCode::FORBIDDEN,
            "conversation session belongs to another subject",
        )
            .into_response());
    }
    let payload: Option<Value> = sqlx::query_scalar(
        "SELECT payload FROM conversation_event
          WHERE session_id = $1 AND kind = 'provenance'
            AND payload->>'action' = 'version_published'
            AND payload->>'intent_sha' = $2
            AND payload->>'spec_sha' = $3
          ORDER BY sequence DESC LIMIT 1",
    )
    .bind(session_id)
    .bind(&query.intent_sha)
    .bind(&query.spec_sha)
    .fetch_optional(&state.db_pool)
    .await
    .map_err(|e| error_response(Error::Other(format!("failed to read the published version content: {e}"))))?;
    let Some(payload) = payload else {
        return Err((StatusCode::NOT_FOUND, "no published version for this pair").into_response());
    };
    Ok(Json(VersionContentResponse {
        intent_sha: query.intent_sha,
        spec_sha: query.spec_sha,
        intent_text: payload.get("intent_text").and_then(Value::as_str).unwrap_or_default().to_owned(),
        specs: payload.get("specs").cloned().unwrap_or_else(|| Value::Array(vec![])),
    }))
}

/// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn publish_version(
    State(state): State<AppState>,
    Path((repo_id, session_id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    Json(request): Json<PublishVersionRequest>,
) -> Result<Json<PublishVersionResponse>, Response> {
    let claims = authorize(&state, &headers, RepoId::new(repo_id), Action::Write).await?;
    // Publishing what the owner intends is a human-only act: an agent token,
    // however scoped, never names the version a person must approve.
    if claims.token_kind != auth::pat::TokenKind::Human {
        return Err((
            StatusCode::FORBIDDEN,
            "publishing the owner's intent/spec version is a human-only operation",
        )
            .into_response());
    }
    let session = visible_session(&state, RepoId::new(repo_id), session_id, &claims.subject).await?;
    if session.subject != claims.subject {
        return Err((
            StatusCode::FORBIDDEN,
            "conversation session belongs to another subject",
        )
            .into_response());
    }
    if session.mode != metadata::ConversationMode::Intent {
        return Err((
            StatusCode::CONFLICT,
            "only an intent session carries an intent/spec version",
        )
            .into_response());
    }
    if request.client_event_id.trim().is_empty() || request.intent_text.trim().is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            "client_event_id and intent_text must not be empty",
        )
            .into_response());
    }
    for file in &request.specs {
        if file.capability.trim().is_empty() || !file.capability.chars().all(|c| c.is_ascii_lowercase() || c == '-' || c == '_') {
            return Err((
                StatusCode::BAD_REQUEST,
                "each spec file needs a capability slug",
            )
                .into_response());
        }
    }
    // Hash exactly like the propose path (agentgw proposal.rs): the intent by
    // its own bytes; the spec by the sorted capability/content pairs. The
    // client never names a SHA, so a fabricated one cannot enter the pair.
    let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
    use sha2::Digest as _;
    let intent_sha = hex(&sha2::Sha256::digest(request.intent_text.as_bytes()));
    let mut specs: Vec<&PublishSpecFile> = request.specs.iter().collect();
    specs.sort_by(|a, b| a.capability.cmp(&b.capability));
    let mut hasher = sha2::Sha256::new();
    for file in &specs {
        hasher.update(file.capability.as_bytes());
        hasher.update([0]);
        hasher.update(file.content.as_bytes());
        hasher.update([0]);
    }
    let spec_sha = hex(&hasher.finalize());
    // Content the page reloads must come back byte-exact, so the provenance
    // event carries the published texts themselves, not only their hashes.
    let payload = serde_json::json!({
        "action": "version_published",
        "authored": "owner",
        "intent_sha": intent_sha,
        "spec_sha": spec_sha,
        "intent_text": request.intent_text,
        "specs": request.specs.iter().map(|f| serde_json::json!({"capability": f.capability, "content": f.content})).collect::<Vec<_>>(),
    });
    // The pair moves and the provenance event lands in one transaction: a
    // half-published version is unobservable. A repeated client_event_id with
    // the same content returns the stored pair and never touches the current
    // version; with different content it is refused outright.
    let existing = state
        .conversations
        .list_events(session_id, 0, 500)
        .await
        .map_err(error_response)?
        .into_iter()
        .find(|event| event.client_event_id == request.client_event_id);
    if let Some(existing) = existing {
        let same = existing.payload.get("intent_sha").and_then(Value::as_str) == Some(intent_sha.as_str())
            && existing.payload.get("spec_sha").and_then(Value::as_str) == Some(spec_sha.as_str());
        if !same {
            return Err((
                StatusCode::CONFLICT,
                "client_event_id already recorded a different content; use a new client_event_id",
            )
                .into_response());
        }
        return Ok(Json(PublishVersionResponse {
            intent_sha,
            spec_sha,
            event: existing.into(),
            inserted: false,
        }));
    }
    let (event, inserted) = state
        .conversations
        .publish_owner_version(session_id, &intent_sha, &spec_sha, NewConversationEvent {
            session_id,
            client_event_id: request.client_event_id,
            kind: "provenance".to_string(),
            actor_subject: claims.subject.clone(),
            payload,
        })
        .await
        .map_err(error_response)?;
    Ok(Json(PublishVersionResponse {
        intent_sha,
        spec_sha,
        event: event.into(),
        inserted,
    }))
}

#[derive(Debug, Deserialize)]
pub struct CreateProposalRequest {
    pub client_event_id: String,
    pub slug: String,
    pub title: String,
}

#[derive(Debug, Serialize)]
pub struct CreateProposalResponse {
    pub event: EventResponse,
    pub branch: String,
    pub commit: String,
    pub merge_request_id: Uuid,
    pub artifact_paths: Vec<String>,
}

const PROPOSAL_MARKER: &str = "<!-- egp-mvp-proposal:v1 -->";

/// Builds the five OpenSpec files from the durable conversation, keeping the
/// generated proposal auditable even when the model is unavailable. The
/// conversation is input data only; approval is checked by the handler.
fn proposal_files(
    session: &ConversationSession,
    events: &[ConversationEvent],
    slug: &str,
    title: &str,
) -> Vec<(String, Vec<u8>)> {
    let messages = events
        .iter()
        .filter_map(|event| {
            event
                .payload
                .get("text")
                .and_then(Value::as_str)
                .map(|text| format!("- {}: {}", event.actor_subject, text.trim()))
        })
        .collect::<Vec<_>>()
        .join("\n");
    let trace = format!(
        "session: {}\nintent_version: {}\nspec_version: {}\n",
        session.id,
        session.intent_sha.as_deref().unwrap_or("unversioned"),
        session.spec_sha.as_deref().unwrap_or("unversioned")
    );
    let inherited = events.iter().find(|event| {
        event.kind == "provenance"
            && event.payload.get("action").and_then(Value::as_str)
                == Some("inherited_source_pinned")
    });
    let origin = inherited.map(|event| format!(
        "\n## Унаследованный источник\n- Цель: `{}`\n- Источник: `{}` @ `{}`\n- Путь: `{}`\n- Исходный change ID: `{}`\n",
        event.payload.get("target_ref").and_then(Value::as_str).unwrap_or(""),
        event.payload.get("source_ref").and_then(Value::as_str).unwrap_or(""),
        event.payload.get("source_sha").and_then(Value::as_str).unwrap_or(""),
        event.payload.get("source_path").and_then(Value::as_str).unwrap_or(""),
        event.payload.get("source_change_id").and_then(Value::as_str).unwrap_or("неизвестен"),
    )).unwrap_or_default();
    let intent = format!(
        "{PROPOSAL_MARKER}\n# {title}\n\n## Исходное намерение\n{messages}\n\n## Цели\n- GOAL-001: провести согласованный change через проверяемый draft MR\n\n## Критерии успеха\n- Все пять артефактов созданы одним коммитом и связаны с этой сессией.\n\n## Трассировка\n{trace}{origin}"
    );
    let proposal = format!(
        "{PROPOSAL_MARKER}\n# {title}\n\n## Why\nПостановка сформирована из согласованной conversation session.\n\n## What changes\nРеализуется change `{slug}` с явной трассировкой к GOAL-001.\n\n## Trace\n{trace}{origin}"
    );
    let design = format!(
        "{PROPOSAL_MARKER}\n# Design: {title}\n\n## Решение\nИзменение выполняется как вертикальный срез; execution начинается только после отдельного human approval.\n\n## Trace\n{trace}{origin}"
    );
    let tasks = format!(
        "{PROPOSAL_MARKER}\n# Tasks: {title}\n\n- [ ] Реализовать вертикальный срез GOAL-001\n- [ ] Запустить repository-native validation\n- [ ] Предъявить evidence и запросить acceptance\n\n## Trace\n{trace}{origin}"
    );
    let spec = format!(
        "{PROPOSAL_MARKER}\n# {title}\n\n## Purpose\nПроверяемый результат для GOAL-001.\n\n## Requirements\n\n### Requirement: Change сохраняет трассировку session\n<!-- id: REQ-MVP-001 -->\nСистема MUST сохранять ссылку на исходную сессию и точную версию постановки.\n\n#### Scenario: Draft создан\n- **WHEN** человек одобрил точную версию session\n- **THEN** draft MR содержит intent, proposal, design, tasks и этот spec\n\n## Trace\n{trace}{origin}"
    );
    vec![
        (
            format!("openspec/changes/{slug}/intent.md"),
            intent.into_bytes(),
        ),
        (
            format!("openspec/changes/{slug}/proposal.md"),
            proposal.into_bytes(),
        ),
        (
            format!("openspec/changes/{slug}/design.md"),
            design.into_bytes(),
        ),
        (
            format!("openspec/changes/{slug}/tasks.md"),
            tasks.into_bytes(),
        ),
        (
            format!("openspec/changes/{slug}/specs/{slug}/spec.md"),
            spec.into_bytes(),
        ),
        (
            format!("openspec/changes/{slug}/scope.yaml"),
            agentgw::change_scope_file(&[session.repo_id]).into_bytes(),
        ),
    ]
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
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn ask_explorer(
    State(state): State<AppState>,
    Path((repo_id, session_id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    Json(request): Json<ExploreRequestBody>,
) -> Result<(StatusCode, Json<ExploreRequestResponse>), Response> {
    let claims = authorize(&state, &headers, RepoId::new(repo_id), Action::Write).await?;
    let session =
        visible_session(&state, RepoId::new(repo_id), session_id, &claims.subject).await?;
    if session.subject != claims.subject {
        return Err((
            StatusCode::FORBIDDEN,
            "conversation session belongs to another subject",
        )
            .into_response());
    }
    if session.mode != metadata::ConversationMode::Explore {
        return Err((StatusCode::CONFLICT, "this is an intent conversation: what is written here goes to the agent that writes the proposal, not to an explorer").into_response());
    }
    let question = request.question.trim().to_owned();
    if question.is_empty() || request.client_event_id.trim().is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            "question and client_event_id must not be empty",
        )
            .into_response());
    }
    let operations = state
        .spec
        .ensure_operations_change(RepoId::new(repo_id))
        .await
        .map_err(error_response)?;
    let (event, task, created) = metadata::conversation::request_explore(
        &state.db_pool,
        state.conversations.as_ref(),
        state.agent_tasks.as_ref(),
        RepoId::new(repo_id),
        session_id,
        &request.client_event_id,
        &claims.subject,
        &question,
        operations.id,
    )
    .await
    .map_err(error_response)?;
    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((
        status,
        Json(ExploreRequestResponse {
            event: event.into(),
            task_id: task.id,
        }),
    ))
}

/// `POST /repos/{id}/conversations/{session_id}/proposal-request` -- ask an agent to write the
/// proposal for this approved conversation (`agent-authored-proposal`). One linked task
/// (`propose`) is created and announced to the controller, once; the agent's result comes back
/// through `submit_proposal`, and nothing is merged or approved on anyone's behalf.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn request_proposal(
    State(state): State<AppState>,
    Path((repo_id, session_id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    Json(request): Json<ProposalRequestBody>,
) -> Result<(StatusCode, Json<ProposalRequestResponse>), Response> {
    let claims = authorize(&state, &headers, RepoId::new(repo_id), Action::Write).await?;
    let session =
        visible_session(&state, RepoId::new(repo_id), session_id, &claims.subject).await?;
    if session.subject != claims.subject {
        return Err((
            StatusCode::FORBIDDEN,
            "conversation session belongs to another subject",
        )
            .into_response());
    }
    let operations = state
        .spec
        .ensure_operations_change(RepoId::new(repo_id))
        .await
        .map_err(error_response)?;
    let (selected_target, request_mode) = match (
        request.revision_target.as_ref(),
        request.amendment_target.as_ref(),
    ) {
        (Some(target), None) => (Some(target), "revision"),
        (None, Some(target)) => (Some(target), "amendment"),
        (None, None) => (None, "initial"),
        (Some(_), Some(_)) => {
            return Err((
                StatusCode::BAD_REQUEST,
                "choose either revision_target or amendment_target",
            )
                .into_response());
        }
    };
    let revision_target =
        selected_target.map(|target| metadata::conversation::ProposalRevisionTarget {
            merge_request_id: target.merge_request_id,
            expected_base_sha: target.expected_base_sha.clone(),
            request_mode: request_mode.to_string(),
        });
    let (task, link, created) = metadata::conversation::request_proposal(
        &state.db_pool,
        state.agent_tasks.as_ref(),
        RepoId::new(repo_id),
        session_id,
        &request.client_event_id,
        &claims.subject,
        &request.instruction,
        operations.id,
        revision_target.as_ref(),
    )
    .await
    .map_err(error_response)?;
    let status = if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    };
    Ok((
        status,
        Json(ProposalRequestResponse {
            task_id: task.id,
            created,
            request_mode: link.request_mode,
        }),
    ))
}

#[derive(Debug, Serialize)]
pub struct QuestionStatusResponse {
    pub client_event_id: String,
    pub task_id: Uuid,
    pub status: metadata::QuestionStatus,
    pub asked_at: chrono::DateTime<chrono::Utc>,
    pub waiting_seconds: i64,
}

/// `GET /repos/{id}/conversations/{session_id}/questions` -- what is happening to
/// each question this session asked of an explorer (`question-status`). Owner
/// only, like asking: it says nothing about a session that is not the caller's.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn list_questions(
    State(state): State<AppState>,
    Path((repo_id, session_id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
) -> Result<Json<Vec<QuestionStatusResponse>>, Response> {
    let claims = authorize(&state, &headers, RepoId::new(repo_id), Action::Read).await?;
    let session =
        visible_session(&state, RepoId::new(repo_id), session_id, &claims.subject).await?;
    if session.subject != claims.subject {
        return Err((
            StatusCode::FORBIDDEN,
            "conversation session belongs to another subject",
        )
            .into_response());
    }
    let now = chrono::Utc::now();
    let rows = state
        .conversations
        .explore_questions(session_id)
        .await
        .map_err(error_response)?;
    Ok(Json(
        rows.into_iter()
            .map(|row| {
                let waiting_seconds = (now - row.asked_at).num_seconds().max(0);
                QuestionStatusResponse {
                    status: metadata::question_status(
                        &row.task_status,
                        row.run_status.as_deref(),
                        row.answered,
                        waiting_seconds,
                    ),
                    client_event_id: row.client_event_id,
                    task_id: row.agent_task_id,
                    asked_at: row.asked_at,
                    waiting_seconds,
                }
            })
            .collect(),
    ))
}

/// `POST /repos/{id}/conversations/{session_id}/proposal` -- materialise an
/// explicitly approved conversation as one real OpenSpec commit and a draft
/// MR. There is intentionally no queue-task shortcut here: the approval event
/// and the resulting commit are the durable boundary between discussion and a
/// proposal that can later be accepted.
// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn create_proposal(
    State(state): State<AppState>,
    Path((repo_id, session_id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    Json(request): Json<CreateProposalRequest>,
) -> Result<(StatusCode, Json<CreateProposalResponse>), Response> {
    let claims = authorize(&state, &headers, RepoId::new(repo_id), Action::Write).await?;
    let session =
        visible_session(&state, RepoId::new(repo_id), session_id, &claims.subject).await?;
    if session.subject != claims.subject {
        return Err((
            StatusCode::FORBIDDEN,
            "conversation session belongs to another subject",
        )
            .into_response());
    }
    if request.client_event_id.trim().is_empty()
        || request.slug.trim().is_empty()
        || request.title.trim().is_empty()
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "client_event_id, slug and title must not be empty",
        )
            .into_response());
    }
    let events = state
        .conversations
        .list_events(session_id, 0, 500)
        .await
        .map_err(error_response)?;
    let approved = match (session.intent_sha.as_deref(), session.spec_sha.as_deref()) {
        (Some(intent_sha), Some(spec_sha)) => state
            .conversations
            .has_version_approval(session_id, intent_sha, spec_sha)
            .await
            .map_err(error_response)?,
        _ => false,
    };
    if !approved {
        return Err((StatusCode::CONFLICT, "proposal requires an explicit approval of the session's exact intent/spec version by a person -- only a human approval counts, and an approval of an older version does not carry after edits").into_response());
    }
    if let Some(existing) = events
        .iter()
        .find(|event| event.client_event_id == request.client_event_id)
    {
        if existing.kind == "provenance"
            && existing.payload.get("action").and_then(Value::as_str) == Some("proposal_created")
        {
            let branch = existing
                .payload
                .get("branch")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let commit = existing
                .payload
                .get("commit")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let mr_id = existing
                .payload
                .get("merge_request_id")
                .and_then(Value::as_str)
                .and_then(|v| v.parse().ok())
                .ok_or_else(|| {
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "proposal event has invalid merge request id",
                    )
                        .into_response()
                })?;
            return Ok((
                StatusCode::OK,
                Json(CreateProposalResponse {
                    event: existing.clone().into(),
                    branch,
                    commit,
                    merge_request_id: mr_id,
                    artifact_paths: proposal_files(
                        &session,
                        &events,
                        &request.slug,
                        &request.title,
                    )
                    .into_iter()
                    .map(|(path, _)| path)
                    .collect(),
                }),
            ));
        }
        return Err((
            StatusCode::CONFLICT,
            "client_event_id was already used for another event",
        )
            .into_response());
    }
    let slug: String = request
        .slug
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    if slug.is_empty() || slug.len() > 64 {
        return Err((
            StatusCode::BAD_REQUEST,
            "slug must contain 1..64 ASCII letters, digits or hyphens",
        )
            .into_response());
    }
    let inherited_source = events.iter().find(|event| {
        event.kind == "provenance"
            && event.payload.get("action").and_then(Value::as_str)
                == Some("inherited_source_pinned")
    });
    let default_branch = match inherited_source
        .and_then(|event| event.payload.get("target_ref").and_then(Value::as_str))
    {
        Some(target_ref) => target_ref
            .strip_prefix("refs/heads/")
            .unwrap_or(target_ref)
            .to_string(),
        None => state
            .git_backend
            .resolve_head(RepoId::new(repo_id))
            .await
            .map_err(error_response)?
            .ok_or_else(|| {
                (StatusCode::CONFLICT, "repository has no default branch").into_response()
            })?,
    };
    let base = crate::browse::resolve_ref(
        state.git_backend.as_ref(),
        RepoId::new(repo_id),
        &default_branch,
    )
    .await?;
    let branch = format!("agent/proposal/{session_id}/{slug}");
    let files = proposal_files(&session, &events, &slug, request.title.trim());
    let operations = files
        .iter()
        .map(|(path, content)| FileOp::Write {
            path: path.clone(),
            mode: FileMode::Regular,
            content: content.clone(),
        })
        .collect::<Vec<_>>();
    let tree = state
        .git_backend
        .write_tree_with_files(RepoId::new(repo_id), base.clone(), &operations)
        .await
        .map_err(error_response)?;
    let commit = state
        .git_backend
        .create_commit(
            RepoId::new(repo_id),
            tree,
            &[base],
            Signature {
                name: claims.subject.clone(),
                email: format!("{}@platform.invalid", claims.subject),
            },
            &format!("proposal: {}", request.title.trim()),
        )
        .await
        .map_err(error_response)?;
    let zero = Oid::new("0".repeat(40)).expect("zero oid is valid");
    state
        .git_backend
        .update_ref(
            RepoId::new(repo_id),
            &format!("refs/heads/{branch}"),
            zero,
            commit.clone(),
        )
        .await
        .map_err(error_response)?;
    let mr = state
        .merge_requests
        .create(
            Uuid::new_v4(),
            RepoId::new(repo_id),
            &default_branch,
            RepoId::new(repo_id),
            &branch,
            request.title.trim(),
            &format!(
                "Generated from conversation session {session_id}.\n\nIntent SHA: {}\nSpec SHA: {}",
                session.intent_sha.as_deref().unwrap_or_default(),
                session.spec_sha.as_deref().unwrap_or_default()
            ),
            &claims.subject,
            true,
            None,
        )
        .await
        .map_err(error_response)?;
    let payload = serde_json::json!({ "action": "proposal_created", "authored": "skeleton", "session_id": session_id, "branch": branch, "commit": commit.to_string(), "merge_request_id": mr.id, "intent_sha": session.intent_sha, "spec_sha": session.spec_sha, "artifact_paths": files.iter().map(|(path, _)| path).collect::<Vec<_>>() });
    let (event, _) = state
        .conversations
        .append_event(NewConversationEvent {
            session_id,
            client_event_id: request.client_event_id,
            kind: "provenance".to_string(),
            actor_subject: claims.subject,
            payload,
        })
        .await
        .map_err(error_response)?;
    Ok((
        StatusCode::CREATED,
        Json(CreateProposalResponse {
            event: event.into(),
            branch,
            commit: commit.to_string(),
            merge_request_id: mr.id,
            artifact_paths: files.into_iter().map(|(path, _)| path).collect(),
        }),
    ))
}

// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
pub async fn submit_action(
    State(state): State<AppState>,
    Path((repo_id, session_id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    Json(request): Json<ConversationActionRequest>,
) -> Result<(StatusCode, Json<EventResponse>), Response> {
    let claims = authorize(&state, &headers, RepoId::new(repo_id), Action::Write).await?;
    let session =
        visible_session(&state, RepoId::new(repo_id), session_id, &claims.subject).await?;
    if session.subject != claims.subject {
        return Err((
            StatusCode::FORBIDDEN,
            "conversation session belongs to another subject",
        )
            .into_response());
    }
    if request.client_event_id.trim().is_empty() {
        return Err((StatusCode::BAD_REQUEST, "client_event_id must not be empty").into_response());
    }
    let approver_kind = crate::agent_runs::token_kind(&state, &headers).await;
    // REQ-AAP-009: a person approves the exact intent/spec version and a person carries the
    // change to acceptance. An agent token is refused before any fact is read -- on an
    // agent-authored conversation the session's owner is the agent itself, so without this
    // check it could record the approval the adoption fence would read as a person's
    // (live client incident 2026-11-23: an approval nobody pressed held the change hostage).
    if matches!(
        request.action,
        ConversationAction::Approval
            | ConversationAction::RiskApproval
            | ConversationAction::Acceptance
    ) && approver_kind == "agent"
    {
        return Err((StatusCode::FORBIDDEN, "only a person approves a version, carries a risk approval, or accepts a change; an agent token cannot submit this action").into_response());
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
            && existing.payload.get("action").and_then(Value::as_str)
                == Some(request.action.as_str())
            && existing.payload.get("intent_sha").and_then(Value::as_str)
                == Some(if request.action.as_str() == "approval" {
                    request
                        .payload
                        .get("new_intent_sha")
                        .and_then(Value::as_str)
                        .unwrap_or(request.intent_sha.as_str())
                } else {
                    request.intent_sha.as_str()
                })
            && existing.payload.get("spec_sha").and_then(Value::as_str)
                == Some(if request.action.as_str() == "approval" {
                    request
                        .payload
                        .get("new_spec_sha")
                        .and_then(Value::as_str)
                        .unwrap_or(request.spec_sha.as_str())
                } else {
                    request.spec_sha.as_str()
                });
        if same_action {
            return Ok((StatusCode::OK, Json(existing.into())));
        }
        return Err((
            StatusCode::CONFLICT,
            "client_event_id was already used for another event",
        )
            .into_response());
    }
    if session.intent_sha.as_deref() != Some(request.intent_sha.as_str())
        || session.spec_sha.as_deref() != Some(request.spec_sha.as_str())
    {
        return Err((
            StatusCode::CONFLICT,
            "conversation action version does not match the session",
        )
            .into_response());
    }

    // A clarification approval is the only action that may advance the
    // conversation version. The old pair stays the request's CAS fence;
    // the new pair is explicit payload, never inferred from free text.
    if matches!(request.action, ConversationAction::Approval)
        && request.payload.get("new_intent_sha").is_some()
    {
        let object = request.payload.as_object().ok_or_else(|| {
            (
                StatusCode::BAD_REQUEST,
                "approval payload must be an object",
            )
                .into_response()
        })?;
        let new_intent_sha = object
            .get("new_intent_sha")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        let new_spec_sha = object
            .get("new_spec_sha")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        let clarification_event_id = object
            .get("clarification_event_id")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                (
                    StatusCode::BAD_REQUEST,
                    "clarification_event_id is required",
                )
                    .into_response()
            })?
            .parse::<Uuid>()
            .map_err(|_| {
                (
                    StatusCode::BAD_REQUEST,
                    "clarification_event_id must be a UUID",
                )
                    .into_response()
            })?;
        if new_intent_sha.is_empty() || new_spec_sha.is_empty() {
            return Err((
                StatusCode::BAD_REQUEST,
                "new_intent_sha and new_spec_sha are required",
            )
                .into_response());
        }
        if new_intent_sha == request.intent_sha && new_spec_sha == request.spec_sha {
            return Err((
                StatusCode::BAD_REQUEST,
                "new approval version must differ from the current version",
            )
                .into_response());
        }
        let events = state
            .conversations
            .list_events(session_id, 0, 200)
            .await
            .map_err(error_response)?;
        let clarification = events
            .iter()
            .find(|event| event.id == clarification_event_id)
            .ok_or_else(|| {
                (
                    StatusCode::CONFLICT,
                    "clarification event is not in this conversation",
                )
                    .into_response()
            })?;
        let clarification_is_typed = clarification.kind == "request"
            && clarification.payload.get("action").and_then(Value::as_str) == Some("clarification");
        if !clarification_is_typed {
            return Err((
                StatusCode::CONFLICT,
                "approval must reference a typed clarification request",
            )
                .into_response());
        }
        let task_ids = object
            .get("applicable_task_ids")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                (StatusCode::BAD_REQUEST, "applicable_task_ids is required").into_response()
            })?
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .ok_or_else(|| {
                        (
                            StatusCode::BAD_REQUEST,
                            "applicable_task_ids must contain UUID strings",
                        )
                            .into_response()
                    })?
                    .parse::<Uuid>()
                    .map_err(|_| {
                        (
                            StatusCode::BAD_REQUEST,
                            "applicable_task_ids must contain UUID strings",
                        )
                            .into_response()
                    })
            })
            .collect::<Result<Vec<_>, Response>>()?;
        if task_ids.is_empty() {
            return Err((
                StatusCode::BAD_REQUEST,
                "applicable_task_ids must not be empty",
            )
                .into_response());
        }
        for task_id in &task_ids {
            let task = state
                .agent_tasks
                .get(*task_id)
                .await
                .map_err(error_response)?;
            if task.repo_id != RepoId::new(repo_id)
                || task.status != metadata::AgentTaskStatus::Blocked
            {
                return Err((
                    StatusCode::CONFLICT,
                    format!("task {task_id} is not a blocked task in this repository"),
                )
                    .into_response());
            }
        }
        let changed_paths = object
            .get("changed_paths")
            .and_then(Value::as_array)
            .map(|paths| {
                paths
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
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
        let impact = serde_json::to_value(impact).map_err(|error| {
            error_response(Error::Other(format!(
                "failed to serialize impact analysis: {error}"
            )))
        })?;
        let (event, _, inserted) = state
            .conversations
            .approve_version(
                session_id,
                &request.intent_sha,
                &request.spec_sha,
                new_intent_sha,
                new_spec_sha,
                &claims.subject,
                approver_kind,
                &request.client_event_id,
                Some(clarification_event_id),
                &impact,
                &task_ids,
            )
            .await
            .map_err(error_response)?;
        if inserted {
            for task_id in &task_ids {
                let task = state
                    .agent_tasks
                    .reopen_for_new_attempt(*task_id)
                    .await
                    .map_err(error_response)?;
                crate::agent_tasks::publish_task_status_changed(&state, &task, "open").await;
            }
        }
        return Ok((
            if inserted {
                StatusCode::CREATED
            } else {
                StatusCode::OK
            },
            Json(event.into()),
        ));
    }
    if matches!(request.action, ConversationAction::Approval) {
        let (event, _, inserted) = state
            .conversations
            .approve_version(
                session_id,
                &request.intent_sha,
                &request.spec_sha,
                &request.intent_sha,
                &request.spec_sha,
                &claims.subject,
                approver_kind,
                &request.client_event_id,
                None,
                &serde_json::json!({}),
                &[],
            )
            .await
            .map_err(error_response)?;
        return Ok((
            if inserted {
                StatusCode::CREATED
            } else {
                StatusCode::OK
            },
            Json(event.into()),
        ));
    }

    let mut accepted: Option<(Uuid, String)> = None;
    if matches!(request.action, ConversationAction::Acceptance) {
        let object = request.payload.as_object().ok_or_else(|| {
            (
                StatusCode::BAD_REQUEST,
                "acceptance payload must be an object",
            )
                .into_response()
        })?;
        let repository_change_id = object
            .get("repository_change_id")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                (
                    StatusCode::BAD_REQUEST,
                    "acceptance requires repository_change_id",
                )
                    .into_response()
            })?
            .parse::<Uuid>()
            .map_err(|_| {
                (
                    StatusCode::BAD_REQUEST,
                    "repository_change_id must be a UUID",
                )
                    .into_response()
            })?;
        let commit_sha = object
            .get("commit_sha")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                (StatusCode::BAD_REQUEST, "acceptance requires commit_sha").into_response()
            })?
            .to_owned();
        let target = crate::mvp_acceptance::HumanAcceptanceRequest {
            conversation_session_id: Some(session_id),
            intent_sha: Some(request.intent_sha.clone()),
            spec_sha: Some(request.spec_sha.clone()),
            commit_sha: commit_sha.clone(),
            client_event_id: request.client_event_id.clone(),
        };
        let verdict = crate::mvp_acceptance::evaluate_human_acceptance(
            &state,
            RepoId::new(repo_id),
            repository_change_id,
            &target,
        )
        .await
        .map_err(error_response)?;
        if !verdict.accepted() {
            return Err((
                StatusCode::CONFLICT,
                Json(serde_json::json!({
                    "accepted": false,
                    "missing": verdict.missing.iter().map(|item| item.as_str()).collect::<Vec<_>>()
                })),
            )
                .into_response());
        }
        accepted = Some((repository_change_id, commit_sha.trim().to_owned()));
    }

    let payload = serde_json::json!({
        "action": request.action.as_str(),
        "intent_sha": request.intent_sha,
        "spec_sha": request.spec_sha,
        "payload": request.payload,
    });
    let (event, inserted) = state
        .conversations
        .append_event(NewConversationEvent {
            session_id,
            client_event_id: request.client_event_id,
            kind: "request".to_string(),
            actor_subject: claims.subject.clone(),
            payload,
        })
        .await
        .map_err(error_response)?;
    // evidence-human-kinds REQ-EVK-002: the accepted action is a statement in Evidence; a replay writes it if the first attempt did not.
    if let Some((repository_change_id, commit_sha)) = accepted {
        crate::mvp_acceptance::record_human_accepted_after_event(
            &state,
            RepoId::new(repo_id),
            repository_change_id,
            &commit_sha,
            &claims.subject,
        )
        .await
        .map_err(error_response)?;
    }
    Ok((
        if inserted {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        Json(event.into()),
    ))
}

#[cfg(test)]
// Test fixtures deliberately assert by panicking and index their known response shape.
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::{PROPOSAL_MARKER, proposal_files};
    use chrono::Utc;
    use common::RepoId;
    use metadata::{ConversationEvent, ConversationSession};
    use serde_json::json;
    use uuid::Uuid;

    #[test]
    fn proposal_preserves_pinned_inherited_source() {
        let session = ConversationSession {
            id: Uuid::new_v4(),
            repo_id: RepoId::generate(),
            subject: "alice".into(),
            title: Some("session".into()),
            mode: metadata::ConversationMode::Intent,
            visibility: metadata::ConversationVisibility::Private,
            intent_sha: Some("intent-sha".into()),
            spec_sha: Some("spec-sha".into()),
            status: "open".into(),
            next_sequence: 2,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        let event = ConversationEvent {
            id: Uuid::new_v4(),
            session_id: session.id,
            sequence: 1,
            client_event_id: "message-1".into(),
            kind: "message".into(),
            actor_subject: "alice".into(),
            payload: json!({"text": "Add a health check"}),
            created_at: Utc::now(),
        };
        let inherited = ConversationEvent {
            id: Uuid::new_v4(),
            session_id: session.id,
            sequence: 2,
            client_event_id: "inherited-source:v1".into(),
            kind: "provenance".into(),
            actor_subject: "alice".into(),
            payload: json!({
                "action": "inherited_source_pinned",
                "target_ref": "refs/heads/release/2.4",
                "source_ref": "refs/heads/release/2.4",
                "source_sha": "abc123",
                "source_path": "openspec/changes/legacy-change/",
                "source_change_id": "change-uuid",
            }),
            created_at: Utc::now(),
        };
        let files = proposal_files(
            &session,
            &[event, inherited],
            "health-check",
            "Health check",
        );
        assert_eq!(files.len(), 6, "five documents and the scope file");
        let documents: Vec<_> = files
            .iter()
            .filter(|(path, _)| path.ends_with(".md"))
            .collect();
        assert_eq!(documents.len(), 5);
        assert!(
            documents
                .iter()
                .all(|(_, content)| String::from_utf8_lossy(content).starts_with(PROPOSAL_MARKER))
        );
        assert!(documents.iter().all(|(_, content)| {
            String::from_utf8_lossy(content).contains(&session.id.to_string())
        }));
        assert!(documents.iter().all(|(_, content)| {
            let text = String::from_utf8_lossy(content);
            text.contains("refs/heads/release/2.4")
                && text.contains("abc123")
                && text.contains("legacy-change")
        }));
        assert!(
            files
                .iter()
                .any(|(path, content)| path.ends_with("/scope.yaml")
                    && String::from_utf8_lossy(content)
                        .contains(&session.repo_id.as_uuid().to_string()))
        );
        assert!(files.iter().any(|(path, _)| path.ends_with("/spec.md")));
    }

    /// `agent-authored-proposal` REQ-AAP-002/003: the platform's own template is not a
    /// proposal an agent wrote. The check runs on what `proposal_files` really produces,
    /// so a change to the template cannot slip past a validator that only knew an old copy.
    #[test]
    fn the_platforms_own_template_does_not_pass_the_proposal_check() {
        let session = ConversationSession {
            id: Uuid::new_v4(),
            repo_id: RepoId::generate(),
            subject: "alice".into(),
            title: Some("session".into()),
            mode: metadata::ConversationMode::Intent,
            visibility: metadata::ConversationVisibility::Private,
            intent_sha: Some("intent-sha".into()),
            spec_sha: Some("spec-sha".into()),
            status: "open".into(),
            next_sequence: 2,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        let event = ConversationEvent {
            id: Uuid::new_v4(),
            session_id: session.id,
            sequence: 1,
            client_event_id: "message-1".into(),
            kind: "message".into(),
            actor_subject: "alice".into(),
            payload: json!({"text": "Show the model under an answer"}),
            created_at: Utc::now(),
        };
        let files = proposal_files(&session, &[event], "show-model", "Show the model");
        let text = |suffix: &str| {
            files
                .iter()
                .find(|(path, _)| path.ends_with(suffix))
                .map(|(_, content)| String::from_utf8_lossy(content).into_owned())
                .unwrap()
        };
        let spec = text("/spec.md");
        let specs = [("show-model", spec.as_str())];
        let problems = spec::check_proposal(
            &spec::ProposalFiles {
                intent: &text("/intent.md"),
                proposal: &text("/proposal.md"),
                design: &text("/design.md"),
                tasks: &text("/tasks.md"),
                specs: &specs,
                change: "",
            },
            &spec::RequirementCatalog::issued_only(&|_| true),
        );
        assert!(
            problems.iter().any(|p| p.code == "template_text"),
            "the template must be recognised as the template: {problems:?}"
        );
        assert!(!problems.is_empty());
    }
}
