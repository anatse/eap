//! Check Run API (P2-8, `P2-T6, part 1`, `ARCHITECTURE.md` §3.3/§4.2a) —
//! the inbound half of the two-seam CI/CD integration. Storage/policy
//! lives in `crates/metadata::check_run`; this module owns authorization
//! and the REST surface, the same split every other metadata submodule
//! uses.
//!
//! | route | requires |
//! |---|---|
//! | `POST`/`PATCH /repos/{id}/commits/{sha}/check-runs` | `write` on the repo |
//! | `GET /repos/{id}/commits/{sha}/check-runs` | `read` on the repo |
//!
//! **`write`, not a special "CI user" concept** — `ARCHITECTURE.md`
//! §4.2a's own words: "access for CI/CD is just another identity-path
//! credential," the same authority a real push needs, nothing more.
//!
//! **`POST` and `PATCH` do the exact same upsert, on purpose.** GitHub's
//! real Checks API creates via `POST` (returns an opaque id) and updates
//! via `PATCH /check-runs/{id}` — a second path segment this API's own
//! route (named directly in the task's DoD, no `{check_run_id}` segment)
//! doesn't carry. Instead, `(repo_id, sha, context)` — already the real
//! business key `ARCHITECTURE.md`'s ER design names ("keyed by commit
//! SHA... ") — is what identifies one check across its whole lifecycle
//! (`queued` → `in_progress` → `completed`), so both verbs upsert on it:
//! simpler than threading an id back to the caller, and idempotent by
//! construction for a CI job's own inevitable retries or a redelivered
//! webhook.
//!
//! **A report replaces its own annotation set wholesale, not appends.**
//! Each `POST`/`PATCH` is a fresh, complete snapshot of one check's
//! current findings — a build that fixes 3 of 5 lint errors and
//! re-reports should show 2 annotations, not 5.

use crate::authn;
use crate::events;
use crate::outbox;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    Json,
};
use chrono::{DateTime, Utc};
use common::{Error, Oid, RepoId};
use metadata::{Annotation, CheckConclusion, CheckRun, CheckStatus, NewAnnotation};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

fn error_response(e: Error) -> axum::response::Response {
    match e {
        Error::NotFound(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
        Error::InvalidInput(msg) => (StatusCode::BAD_REQUEST, msg).into_response(),
        Error::Conflict(msg) => (StatusCode::CONFLICT, msg).into_response(),
        Error::Forbidden(_) => authn::forbidden(e),
        other => {
            tracing::error!(error = %other, "check run API request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

// Deliberate: see authn.rs's own note on this idiom.
#[allow(clippy::result_large_err)]
async fn authorize(state: &AppState, headers: &HeaderMap, id: RepoId, action: Action) -> Result<auth::Claims, axum::response::Response> {
    let claims = authn::authenticate(state, headers).await?;
    state.authorizer.enforce(&claims, Resource::Repository(id), action).await.map_err(authn::forbidden)?;
    Ok(claims)
}

#[derive(Debug, Deserialize)]
pub struct AnnotationRequest {
    pub file: String,
    pub line: i32,
    pub message: String,
}

#[derive(Debug, Deserialize)]
pub struct ReportCheckRunRequest {
    pub context: String,
    /// `"queued"`, `"in_progress"`, or `"completed"`.
    pub status: String,
    /// Required when `status = "completed"`; see `metadata::CheckConclusion`.
    #[serde(default)]
    pub conclusion: Option<String>,
    #[serde(default)]
    pub details_json: serde_json::Value,
    #[serde(default)]
    pub target_url: Option<String>,
    #[serde(default)]
    pub annotations: Vec<AnnotationRequest>,
    /// Optional MR attribution for agent feedback routing. Commit checks
    /// remain valid without it because the consumer has a SHA fallback.
    #[serde(default)]
    pub mr_id: Option<Uuid>,
}

#[derive(Debug, Serialize)]
pub struct AnnotationResponse {
    pub file: String,
    pub line: i32,
    pub message: String,
}

impl From<Annotation> for AnnotationResponse {
    fn from(a: Annotation) -> Self {
        Self { file: a.file_path, line: a.line, message: a.message }
    }
}

#[derive(Debug, Serialize)]
pub struct CheckRunResponse {
    pub id: Uuid,
    pub repo_id: Uuid,
    pub sha: String,
    pub context: String,
    pub status: &'static str,
    pub conclusion: Option<&'static str>,
    pub details_json: serde_json::Value,
    pub target_url: Option<String>,
    pub annotations: Vec<AnnotationResponse>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<CheckRun> for CheckRunResponse {
    fn from(c: CheckRun) -> Self {
        Self {
            id: c.id,
            repo_id: c.repo_id.as_uuid(),
            sha: c.sha.as_str().to_string(),
            context: c.context,
            status: c.status.as_str(),
            conclusion: c.conclusion.map(|conc| conc.as_str()),
            details_json: c.details,
            target_url: c.target_url,
            annotations: c.annotations.into_iter().map(AnnotationResponse::from).collect(),
            created_at: c.created_at,
            updated_at: c.updated_at,
        }
    }
}

const BUILD_LOG_MAX_RECORDS: usize = 2_000;
const BUILD_LOG_HEAD_RECORDS: usize = 200;
const BUILD_LOG_TAIL_RECORDS: usize = 800;

fn bound_build_log_details(context: &str, details: &mut serde_json::Value) {
    if !context.starts_with("build-task/") {
        return;
    }
    let Some(logs) = details.get("logs").and_then(serde_json::Value::as_str) else {
        return;
    };
    let records: Vec<_> = logs.lines().collect();
    let (bounded_logs, truncated, omitted_records) = if records.len() > BUILD_LOG_MAX_RECORDS {
        let omitted = records.len() - BUILD_LOG_HEAD_RECORDS - BUILD_LOG_TAIL_RECORDS;
        let mut kept = Vec::with_capacity(BUILD_LOG_HEAD_RECORDS + BUILD_LOG_TAIL_RECORDS);
        kept.extend(records.iter().take(BUILD_LOG_HEAD_RECORDS).copied());
        kept.extend(
            records
                .iter()
                .skip(records.len().saturating_sub(BUILD_LOG_TAIL_RECORDS))
                .copied(),
        );
        (kept.join("\n"), true, omitted)
    } else {
        (logs.to_owned(), false, 0)
    };
    let Some(object) = details.as_object_mut() else {
        return;
    };
    object.insert("logs".to_owned(), serde_json::Value::String(bounded_logs));
    object.insert("truncated".to_owned(), serde_json::Value::Bool(truncated));
    object.insert("omitted_records".to_owned(), serde_json::Value::from(omitted_records));
}

pub async fn report_check_run(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, sha)): Path<(Uuid, String)>,
    Json(req): Json<ReportCheckRunRequest>,
) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    let sha = match Oid::new(sha) {
        Ok(sha) => sha,
        Err(e) => return error_response(e),
    };
    if req.context.is_empty() {
        return error_response(Error::InvalidInput("context must not be empty".to_string()));
    }
    if req.context.starts_with(agentgw::ACCEPTANCE_CHECK_PREFIX) {
        return error_response(Error::InvalidInput(format!("context {:?} is reserved: {}* is written only by the platform's own validation of a declared scenario check", req.context, agentgw::ACCEPTANCE_CHECK_PREFIX)));
    }
    let status = match CheckStatus::parse(&req.status) {
        Ok(s) => s,
        Err(_) => return error_response(Error::InvalidInput(format!("unknown status {:?} (expected queued, in_progress, or completed)", req.status))),
    };
    let conclusion = match req.conclusion.as_deref().map(CheckConclusion::parse).transpose() {
        Ok(c) => c,
        Err(_) => return error_response(Error::InvalidInput(format!("unknown conclusion {:?}", req.conclusion))),
    };
    if status == CheckStatus::Completed && conclusion.is_none() {
        return error_response(Error::InvalidInput("conclusion is required when status is completed".to_string()));
    }

    let annotations: Vec<NewAnnotation> = req.annotations.into_iter().map(|a| NewAnnotation { file_path: a.file, line: a.line, message: a.message }).collect();

    match state
        .check_runs
        .upsert_check_run(repo_id, &sha, &req.context, status, conclusion, req.details_json, req.target_url.as_deref(), &annotations)
        .await
    {
        Ok(check) => {
            tracing::info!(actor = %claims.subject, repo_id = %repo_id, sha = %sha, context = %check.context, status = check.status.as_str(), "check run reported");
            // P2-10: best-effort, never affects this response -- see
            // `failure_summary`'s own doc for why a failed auto-comment
            // must not turn a successfully-recorded check into a 500.
            if check.status == CheckStatus::Completed && check.conclusion == Some(CheckConclusion::Failure) {
                crate::failure_summary::post_failure_summary(&state, repo_id, &sha, &check).await;
            }
            // NF-18: only on the terminal status -- see
            // `CHECK_RUN_COMPLETED_TOPIC`'s own doc for why `queued`/
            // `in_progress` don't publish. Outbox-backed (`publish_mr_opened`'s
            // own doc in `merge_requests.rs` explains the same
            // non-transactional-but-still-outbox-backed shape).
            if let Some(conclusion) = check.conclusion.filter(|_| check.status == CheckStatus::Completed) {
                let payload =
                    events::CheckRunCompleted { repo_id: repo_id.to_string(), sha: sha.as_str().to_string(), context: check.context.clone(), conclusion: conclusion.as_str().to_string(), mr_id: req.mr_id.map(|id| id.to_string()), agent_run_id: None };
                let value = serde_json::to_value(&payload).expect("CheckRunCompleted always serializes to a valid JSON value");
                let event_key = format!("{repo_id}:{sha}:{}", check.context);
                if let Err(e) = outbox::record_event(&state.db_pool, repo_id.as_uuid(), events::CHECK_RUN_COMPLETED_TOPIC, &event_key, &value).await {
                    tracing::error!(error = %e, repo_id = %repo_id, sha = %sha, context = %check.context, "check run completed but failed to record its outbox event");
                }
            }
            (StatusCode::OK, Json(CheckRunResponse::from(check))).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// Task `8d-4f`, plan §A8/§8.10: a caller's `read` on the *checked*
/// repository (`authorize`, above) is not the same as `read` on every
/// repository an `architecture/conformance` finding's own elements are
/// bound to — this route's own `id` only ever names the repo whose
/// commit is being checked, never the repos its model's bindings point
/// at. `architecture_conformance::redact_details_for_caller` is the one
/// place that gap is closed, called only for that one real context so
/// every other check-run context's own `details` keeps passing through
/// unfiltered, exactly as reported.
pub async fn list_check_runs(State(state): State<AppState>, headers: HeaderMap, Path((id, sha)): Path<(Uuid, String)>) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Read).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let sha = match Oid::new(sha) {
        Ok(sha) => sha,
        Err(e) => return error_response(e),
    };
    match state.check_runs.list_check_runs(repo_id, &sha).await {
        Ok(checks) => {
            let mut responses = Vec::with_capacity(checks.len());
            for check in checks {
                let mut response = CheckRunResponse::from(check);
                bound_build_log_details(&response.context, &mut response.details_json);
                if response.context == crate::architecture_conformance::CONFORMANCE_CHECK_CONTEXT {
                    response.details_json = crate::architecture_conformance::redact_details_for_caller(&state, &claims, &response.details_json).await;
                }
                responses.push(response);
            }
            Json(responses).into_response()
        }
        Err(e) => error_response(e),
    }
}
