//! `GET /repos/{id}/commits/{sha}/rationale` -- "Наброски" idea #3
//! (`tasks/impr_and_errors.md`, the AI-agent-metadata half): surfaces
//! `intelligence::RationaleGraph::rationale_for_commit` -- the commit's
//! indexed message/author, any `decision_record`s attached to it, the MR
//! it was merged through (if any) with that MR's reviews and its own
//! decision records, and the commit's task references -- over REST.
//!
//! This exact bundle already exists and is already reachable, but only
//! through `crates/agentgw`'s `explain_commit` MCP tool -- an AI agent
//! calling in over MCP could already see all of this; a human looking at
//! the same commit in the web UI could not. This route (and the
//! `RationaleBundle` panel that reads it) closes that gap without adding
//! anything new to the data model -- every field here already existed for
//! `explain_commit`'s sake.
//!
//! `Action::Read`, same standing `history::get_commit_diff` and
//! `task_references::list_references` already have -- this is a read over
//! already-existing data about a commit any repo reader can already see.

use crate::authn;
use crate::state::AppState;
use crate::task_references::{resolve_url, to_response as task_reference_response, url_templates_for_repo, TaskReferenceResponse};
use auth::authz::{Action, Resource};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    Json,
};
use common::{Error, Oid, RepoId};
use intelligence::DecisionRecord;
use metadata::{MergeRequest, MrReview};
use serde::Serialize;
use uuid::Uuid;

fn error_response(e: Error) -> axum::response::Response {
    match e {
        Error::NotFound(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
        Error::InvalidInput(msg) => (StatusCode::BAD_REQUEST, msg).into_response(),
        Error::Forbidden(_) => authn::forbidden(e),
        other => {
            tracing::error!(error = %other, "rationale API request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

/// The bundle's own indexed-commit view -- deliberately its own small
/// type, not `history::CommitInfoResponse`: the source here is
/// `commit_index`'s `IndexedCommit` (flat `author_name`/`author_email`
/// fields, no parent-tree walk), not `GitBackend::commit_log_page`'s
/// `git::CommitInfo` (a `Signature` sub-struct) -- same data, genuinely
/// different shape, so reusing the other response type would mean
/// fabricating fields (`parents`) this route never actually has.
#[derive(Debug, Serialize)]
pub struct IndexedCommitResponse {
    pub sha: String,
    pub author_name: String,
    pub author_email: String,
    pub author_time: chrono::DateTime<chrono::Utc>,
    pub message: String,
}

impl From<metadata::IndexedCommit> for IndexedCommitResponse {
    fn from(c: metadata::IndexedCommit) -> Self {
        Self { sha: c.sha.as_str().to_string(), author_name: c.author_name, author_email: c.author_email, author_time: c.author_time, message: c.message }
    }
}

#[derive(Debug, Serialize)]
pub struct DecisionRecordResponse {
    pub id: Uuid,
    pub title: String,
    pub body: String,
    pub author_subject: String,
    pub author_kind: String,
    pub confidence: Option<f32>,
    pub commit_sha: Option<String>,
    pub mr_id: Option<Uuid>,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

impl From<DecisionRecord> for DecisionRecordResponse {
    fn from(d: DecisionRecord) -> Self {
        Self {
            id: d.id,
            title: d.title,
            body: d.body,
            author_subject: d.author_subject,
            author_kind: d.author_kind,
            confidence: d.confidence,
            commit_sha: d.commit_sha.map(|s| s.as_str().to_string()),
            mr_id: d.mr_id,
            created_at: d.created_at,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct MergeRequestSummaryResponse {
    pub id: Uuid,
    pub title: String,
    pub source_branch: String,
    pub target_branch: String,
    pub author_subject: String,
}

impl From<MergeRequest> for MergeRequestSummaryResponse {
    fn from(mr: MergeRequest) -> Self {
        Self { id: mr.id, title: mr.title, source_branch: mr.source_branch, target_branch: mr.target_branch, author_subject: mr.author_subject }
    }
}

#[derive(Debug, Serialize)]
pub struct MrReviewSummaryResponse {
    pub reviewer_subject: String,
    pub state: String,
    pub author_kind: String,
    pub submitted_at: chrono::DateTime<chrono::Utc>,
}

impl From<MrReview> for MrReviewSummaryResponse {
    fn from(r: MrReview) -> Self {
        Self { reviewer_subject: r.reviewer_subject, state: r.state.as_str().to_string(), author_kind: r.author_kind.as_str().to_string(), submitted_at: r.submitted_at }
    }
}

#[derive(Debug, Serialize)]
pub struct RationaleResponse {
    /// `None` when the commit exists in git but hasn't been indexed into
    /// `commit_index` (P2-6's read-model) yet -- everything else below
    /// still resolves either way, since none of it actually depends on
    /// `commit_index`.
    pub commit: Option<IndexedCommitResponse>,
    pub decision_records: Vec<DecisionRecordResponse>,
    /// Only ever `Some` when the requested commit is itself a real merge
    /// commit -- `merge_request.merge_commit_oid` is the only persisted
    /// link from a commit to the MR it came through (see
    /// `crates/intelligence`'s own module doc).
    pub merge_request: Option<MergeRequestSummaryResponse>,
    pub mr_reviews: Vec<MrReviewSummaryResponse>,
    pub mr_decision_records: Vec<DecisionRecordResponse>,
    pub task_references: Vec<TaskReferenceResponse>,
}

pub async fn get_rationale(State(state): State<AppState>, headers: HeaderMap, Path((id, sha)): Path<(Uuid, String)>) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(e) = state.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Read).await {
        return authn::forbidden(e);
    }

    let sha = match Oid::new(sha) {
        Ok(sha) => sha,
        Err(e) => return error_response(e),
    };

    let bundle = match state.rationale_graph.rationale_for_commit(repo_id, &sha).await {
        Ok(bundle) => bundle,
        Err(e) => return error_response(e),
    };

    let url_templates = match url_templates_for_repo(&state, repo_id).await {
        Ok(templates) => templates,
        Err(e) => return error_response(e),
    };
    let task_references = bundle
        .task_references
        .into_iter()
        .map(|r| {
            let url = resolve_url(&url_templates, &r);
            task_reference_response(r, url)
        })
        .collect();

    Json(RationaleResponse {
        commit: bundle.commit.map(IndexedCommitResponse::from),
        decision_records: bundle.decision_records.into_iter().map(DecisionRecordResponse::from).collect(),
        merge_request: bundle.merge_request.map(MergeRequestSummaryResponse::from),
        mr_reviews: bundle.mr_reviews.into_iter().map(MrReviewSummaryResponse::from).collect(),
        mr_decision_records: bundle.mr_decision_records.into_iter().map(DecisionRecordResponse::from).collect(),
        task_references,
    })
    .into_response()
}
