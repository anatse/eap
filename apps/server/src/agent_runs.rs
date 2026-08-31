//! REST surface for Pilot Track PT-1's durable Agent Run.
//!
//! The route is repository-scoped so every read and state change reuses the
//! platform's normal repository authorization boundary. The run owner is the
//! authenticated subject; an agent cannot transition another subject's run
//! merely by guessing its UUID.

use crate::authn;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use base64::Engine;
use common::{Error, RepoId};
use metadata::{AgentRun, AgentRunFeedbackEvent, AgentRunStatus, NewAgentRun};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

const DEFAULT_LIMIT: i64 = 50;
const MAX_LIMIT: i64 = 200;

#[derive(Debug, Serialize)]
pub struct AgentRunResponse {
    pub id: Uuid,
    pub repo_id: Uuid,
    pub system_id: Option<Uuid>,
    pub spec_change_id: Option<Uuid>,
    pub agent_task_id: Option<Uuid>,
    pub repository_change_id: Option<Uuid>,
    pub parent_run_id: Option<Uuid>,
    pub subject: String,
    pub token_kind: String,
    pub harness: String,
    pub provider: Option<String>,
    pub model_id: Option<String>,
    pub status: &'static str,
    pub context_pack_id: Option<Uuid>,
    pub grant_id: Option<Uuid>,
    pub started_at: Option<chrono::DateTime<chrono::Utc>>,
    pub finished_at: Option<chrono::DateTime<chrono::Utc>>,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub reported_cost_micros: Option<i64>,
    pub usage_source: Option<String>,
    pub outcome: Option<String>,
    pub summary: Option<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    /// Returned only from create; credentials are never repeated by reads.
    pub grant_token: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct AgentRunFeedbackEventResponse {
    pub id: Uuid,
    pub agent_run_id: Uuid,
    pub event_key: String,
    pub topic: String,
    pub merge_request_id: Option<Uuid>,
    pub repo_id: Option<Uuid>,
    pub sha: Option<String>,
    pub context: Option<String>,
    pub conclusion: Option<String>,
    pub payload: serde_json::Value,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

impl From<AgentRunFeedbackEvent> for AgentRunFeedbackEventResponse {
    fn from(event: AgentRunFeedbackEvent) -> Self {
        Self {
            id: event.id,
            agent_run_id: event.agent_run_id,
            event_key: event.event_key,
            topic: event.topic,
            merge_request_id: event.merge_request_id,
            repo_id: event.repo_id,
            sha: event.sha,
            context: event.context,
            conclusion: event.conclusion,
            payload: event.payload,
            created_at: event.created_at,
        }
    }
}

impl From<AgentRun> for AgentRunResponse {
    fn from(run: AgentRun) -> Self {
        Self {
            id: run.id,
            repo_id: run.repo_id.as_uuid(),
            system_id: run.system_id,
            spec_change_id: run.spec_change_id,
            agent_task_id: run.agent_task_id,
            repository_change_id: run.repository_change_id,
            parent_run_id: run.parent_run_id,
            subject: run.subject,
            token_kind: run.token_kind,
            harness: run.harness,
            provider: run.provider,
            model_id: run.model_id,
            status: run.status.as_str(),
            context_pack_id: run.context_pack_id,
            grant_id: run.grant_id,
            started_at: run.started_at,
            finished_at: run.finished_at,
            input_tokens: run.input_tokens,
            output_tokens: run.output_tokens,
            reported_cost_micros: run.reported_cost_micros,
            usage_source: run.usage_source,
            outcome: run.outcome,
            summary: run.summary,
            created_at: run.created_at,
            updated_at: run.updated_at,
            grant_token: None,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct CreateAgentRunRequest {
    pub harness: String,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub system_id: Option<Uuid>,
    #[serde(default)]
    pub spec_change_id: Option<Uuid>,
    #[serde(default)]
    pub agent_task_id: Option<Uuid>,
    #[serde(default)]
    pub repository_change_id: Option<Uuid>,
    #[serde(default)]
    pub parent_run_id: Option<Uuid>,
}

#[derive(Debug, Deserialize)]
pub struct ListAgentRunsQuery {
    pub limit: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct TransitionAgentRunRequest {
    pub status: String,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub outcome: Option<String>,
}

fn error_response(error: Error) -> Response {
    match error {
        Error::NotFound(message) => (StatusCode::NOT_FOUND, message).into_response(),
        Error::InvalidInput(message) => (StatusCode::BAD_REQUEST, message).into_response(),
        Error::Conflict(message) => (StatusCode::CONFLICT, message).into_response(),
        Error::Forbidden(_) => (StatusCode::FORBIDDEN, "not allowed").into_response(),
        other => {
            tracing::error!(error = %other, "agent run API request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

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

async fn get_owned(state: &AppState, repo_id: RepoId, run_id: Uuid) -> Result<AgentRun, Error> {
    let run = state.agent_runs.get(run_id).await?;
    if run.repo_id != repo_id {
        return Err(Error::NotFound(format!(
            "agent run {run_id} on repo {repo_id}"
        )));
    }
    Ok(run)
}

/// Returns the actual PAT kind for REST callers when the credential is a PAT.
/// JWT and SSH-backed callers are human by default here; they do not carry the
/// PAT kind marker, while MCP uses its transport-side `verify_with_kind` path.
async fn token_kind(state: &AppState, headers: &HeaderMap) -> &'static str {
    let presented = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| {
            if let Some(token) = value.strip_prefix("Bearer ") {
                Some(token.to_string())
            } else if let Some(encoded) = value.strip_prefix("Basic ") {
                let decoded = base64::engine::general_purpose::STANDARD
                    .decode(encoded)
                    .ok()?;
                let credentials = String::from_utf8(decoded).ok()?;
                Some(credentials.split_once(':')?.1.to_string())
            } else {
                None
            }
        });
    match presented {
        Some(secret) => match auth::pat::verify_with_kind(&state.db_pool, &secret).await {
            Ok((_, auth::pat::TokenKind::Agent, _)) => "agent",
            _ => "human",
        },
        None => "human",
    }
}

async fn validate_links(
    state: &AppState,
    repo_id: RepoId,
    request: &CreateAgentRunRequest,
    subject: &str,
) -> Result<(), Error> {
    if let Some(task_id) = request.agent_task_id {
        let task = state.agent_tasks.get(task_id).await?;
        if task.repo_id != repo_id {
            return Err(Error::InvalidInput(
                "agent_task_id belongs to another repository".to_string(),
            ));
        }
    }
    if let Some(repository_change_id) = request.repository_change_id {
        let linked_repo: Option<Uuid> =
            sqlx::query_scalar("SELECT repo_id FROM repository_change WHERE id = $1")
                .bind(repository_change_id)
                .fetch_optional(&state.db_pool)
                .await
                .map_err(|e| Error::Other(e.to_string()))?;
        if linked_repo != Some(repo_id.as_uuid()) {
            return Err(Error::InvalidInput(
                "repository_change_id does not belong to this repository".to_string(),
            ));
        }
    }
    if let Some(parent_run_id) = request.parent_run_id {
        let parent = get_owned(state, repo_id, parent_run_id).await?;
        if parent.subject != subject {
            return Err(Error::InvalidInput(
                "parent_run_id belongs to another subject".to_string(),
            ));
        }
    }
    Ok(())
}

pub async fn create_agent_run(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(request): Json<CreateAgentRunRequest>,
) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if request.harness.trim().is_empty() {
        return (StatusCode::BAD_REQUEST, "harness must not be empty").into_response();
    }
    if let Err(error) = validate_links(&state, repo_id, &request, &claims.subject).await {
        return error_response(error);
    }
    let kind = token_kind(&state, &headers).await;
    let subject = claims.subject.clone();
    let grant = match auth::pat::create_agent_scoped(
        &state.db_pool,
        &subject,
        &format!("agent-run-{}", request.harness),
        Some(chrono::Utc::now() + chrono::Duration::hours(1)),
        agentgw::pilot_agent_run_scope(repo_id, &claims.agent_scope),
    )
    .await
    {
        Ok(grant) => grant,
        Err(error) => return error_response(error),
    };
    let run = NewAgentRun {
        id: Uuid::new_v4(),
        repo_id,
        system_id: request.system_id,
        spec_change_id: request.spec_change_id,
        agent_task_id: request.agent_task_id,
        repository_change_id: request.repository_change_id,
        parent_run_id: request.parent_run_id,
        subject: subject.clone(),
        token_kind: kind.to_string(),
        harness: request.harness,
        provider: request.provider,
        model_id: request.model_id,
    };
    let run = match state.agent_runs.create(run).await {
        Ok(run) => run,
        Err(error) => {
            let _ = auth::pat::revoke(&state.db_pool, grant.id, &subject).await;
            return error_response(error);
        }
    };
    let run = match state
        .agent_runs
        .set_grant_id(run.id, &subject, grant.id)
        .await
    {
        Ok(run) => run,
        Err(error) => {
            let _ = auth::pat::revoke(&state.db_pool, grant.id, &subject).await;
            return error_response(error);
        }
    };
    let mut response = AgentRunResponse::from(run);
    response.grant_token = Some(grant.token);
    (StatusCode::CREATED, Json(response)).into_response()
}

pub async fn list_agent_runs(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(query): Query<ListAgentRunsQuery>,
) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    let limit = query.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    match state.agent_runs.list_for_repo(repo_id, limit).await {
        Ok(runs) => Json(
            runs.into_iter()
                .map(AgentRunResponse::from)
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Err(error) => error_response(error),
    }
}

pub async fn get_agent_run(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, run_id)): Path<(Uuid, Uuid)>,
) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    match get_owned(&state, repo_id, run_id).await {
        Ok(run) => Json(AgentRunResponse::from(run)).into_response(),
        Err(error) => error_response(error),
    }
}

pub async fn get_agent_run_context_pack(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, run_id)): Path<(Uuid, Uuid)>,
) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    if let Err(error) = get_owned(&state, repo_id, run_id).await {
        return error_response(error);
    }
    match state.context_packs.get_for_run(run_id).await {
        Ok(pack) => Json(agentgw::ContextPackOutput::from(pack)).into_response(),
        Err(error) => error_response(error),
    }
}

pub async fn get_agent_run_feedback(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, run_id)): Path<(Uuid, Uuid)>,
) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    if let Err(error) = get_owned(&state, repo_id, run_id).await {
        return error_response(error);
    }
    match state.agent_run_feedback.list_for_run(run_id, 200).await {
        Ok(events) => Json(events.into_iter().map(AgentRunFeedbackEventResponse::from).collect::<Vec<_>>()).into_response(),
        Err(error) => error_response(error),
    }
}

pub async fn transition_agent_run(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, run_id)): Path<(Uuid, Uuid)>,
    Json(request): Json<TransitionAgentRunRequest>,
) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let status = match AgentRunStatus::parse(&request.status) {
        Ok(status) => status,
        Err(_) => return (StatusCode::BAD_REQUEST, "status must be one of created/running/waiting_feedback/waiting_human/completed/failed/cancelled/timed_out").into_response(),
    };
    if let Err(error) = get_owned(&state, repo_id, run_id).await {
        return error_response(error);
    }
    match state
        .agent_runs
        .transition(
            run_id,
            &claims.subject,
            status,
            request.summary.as_deref(),
            request.outcome.as_deref(),
        )
        .await
    {
        Ok(run) => {
            if run.status.is_terminal() {
                if let Some(grant_id) = run.grant_id {
                    if let Err(error) =
                        auth::pat::revoke(&state.db_pool, grant_id, &claims.subject).await
                    {
                        tracing::warn!(%error, %grant_id, "failed to revoke terminal Agent Run grant");
                    }
                }
            }
            Json(AgentRunResponse::from(run)).into_response()
        }
        Err(error) => error_response(error),
    }
}
