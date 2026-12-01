//! The repo-level AI review rule over REST (`managed-mr-ai-review` 2.2): the settings a person
//! needs to configure before the feature can run at all.
//!
//! | route | requires |
//! |---|---|
//! | `GET /repos/{id}/ai-review-rule` | `read` on the repo |
//! | `PUT /repos/{id}/ai-review-rule` | `admin` on the repo |
//!
//! `read` is enough to see how a repository is configured; only an admin changes it, the same bar
//! `default_reviewers.rs` and `branch_protection.rs` already set for this settings page. A
//! repository with no rule answers the disabled default rather than 404: that *is* its setting.

use crate::authn;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use common::{Error, RepoId};
use metadata::{
    AiReviewRuleConfig, AiReviewRuleRepository, AiReviewSequenceMode, NewAiReviewReviewer, PostgresAiReviewRuleRepository, AiReviewRule,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

fn error_response(e: Error) -> Response {
    match e {
        Error::NotFound(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
        Error::InvalidInput(msg) => (StatusCode::BAD_REQUEST, msg).into_response(),
        Error::Conflict(msg) => (StatusCode::CONFLICT, msg).into_response(),
        Error::Forbidden(_) => authn::forbidden(e),
        other => {
            tracing::error!(error = %other, "ai-review-rule API request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

#[allow(clippy::result_large_err)]
async fn authorize(state: &AppState, headers: &HeaderMap, id: RepoId, action: Action) -> Result<auth::Claims, Response> {
    let claims = authn::authenticate(state, headers).await?;
    state.authorizer.enforce(&claims, Resource::Repository(id), action).await.map_err(authn::forbidden)?;
    Ok(claims)
}

#[derive(Debug, Serialize)]
pub struct AiReviewReviewerResponse {
    pub position: i16,
    pub model: String,
    pub focus: String,
    pub skills: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct AiReviewRuleResponse {
    pub enabled: bool,
    pub sequence_mode: String,
    pub synthesizer_model: Option<String>,
    pub token_budget: Option<i64>,
    pub follow_up_tasks: bool,
    pub reviewers: Vec<AiReviewReviewerResponse>,
}

impl From<AiReviewRule> for AiReviewRuleResponse {
    fn from(rule: AiReviewRule) -> Self {
        Self {
            enabled: rule.enabled,
            sequence_mode: rule.sequence_mode.as_str().to_owned(),
            synthesizer_model: rule.synthesizer_model,
            token_budget: rule.token_budget,
            follow_up_tasks: rule.follow_up_tasks,
            reviewers: rule
                .reviewers
                .into_iter()
                .map(|reviewer| AiReviewReviewerResponse { position: reviewer.position, model: reviewer.model, focus: reviewer.focus, skills: reviewer.skills })
                .collect(),
        }
    }
}

fn disabled_default() -> AiReviewRuleResponse {
    AiReviewRuleResponse { enabled: false, sequence_mode: "sequential".to_owned(), synthesizer_model: None, token_budget: None, follow_up_tasks: false, reviewers: Vec::new() }
}

pub async fn get_ai_review_rule(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    match PostgresAiReviewRuleRepository::new(state.db_pool.clone()).get_rule(repo_id).await {
        Ok(Some(rule)) => Json(AiReviewRuleResponse::from(rule)).into_response(),
        Ok(None) => Json(disabled_default()).into_response(),
        Err(e) => error_response(e),
    }
}

#[derive(Debug, Deserialize)]
pub struct AiReviewReviewerRequest {
    pub model: String,
    #[serde(default)]
    pub focus: String,
    #[serde(default)]
    pub skills: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct AiReviewRuleRequest {
    pub enabled: bool,
    pub sequence_mode: String,
    #[serde(default)]
    pub synthesizer_model: Option<String>,
    #[serde(default)]
    pub token_budget: Option<i64>,
    #[serde(default)]
    pub follow_up_tasks: bool,
    #[serde(default)]
    pub reviewers: Vec<AiReviewReviewerRequest>,
}

pub async fn put_ai_review_rule(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>, Json(req): Json<AiReviewRuleRequest>) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Admin).await {
        return response;
    }
    let sequence_mode = match AiReviewSequenceMode::parse(&req.sequence_mode) {
        Ok(mode) => mode,
        Err(_) => return (StatusCode::BAD_REQUEST, format!("sequence_mode must be sequential or parallel, got {:?}", req.sequence_mode)).into_response(),
    };
    let config = AiReviewRuleConfig {
        enabled: req.enabled,
        sequence_mode,
        synthesizer_model: req.synthesizer_model.map(|model| model.trim().to_owned()).filter(|model| !model.is_empty()),
        token_budget: req.token_budget,
        follow_up_tasks: req.follow_up_tasks,
        reviewers: req
            .reviewers
            .into_iter()
            .map(|reviewer| NewAiReviewReviewer { model: reviewer.model.trim().to_owned(), focus: reviewer.focus.trim().to_owned(), skills: reviewer.skills })
            .collect(),
    };
    match PostgresAiReviewRuleRepository::new(state.db_pool.clone()).save_rule(repo_id, config).await {
        Ok(rule) => Json(AiReviewRuleResponse::from(rule)).into_response(),
        Err(e) => error_response(e),
    }
}
