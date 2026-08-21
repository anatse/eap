//! `GET /search/commits` (P3-5) — the query half of the search service;
//! `search_indexer.rs` is the write half.
//!
//! **Every result is re-checked against casbin before it's returned, per
//! commit, not just per request.** `ARCHITECTURE.md` §7's own Phase 7
//! warning ("Permission-leaking retrieval is the sharpest risk in the
//! agent substrate ... a data breach wearing a 'search result' ... the
//! `AclFilter` on every retrieval path is a correctness requirement") is
//! written about the future semantic/graph index, but the same failure
//! mode already exists here: a commit message from a private, org-scoped
//! repository must never surface to a caller who couldn't `git clone`
//! that repository directly. tantivy has no concept of the org tree, so
//! this filter has to live here, at the query boundary — `search_index.search`
//! over-fetches (`OVERFETCH_FACTOR × limit`) so that ACL-filtering some
//! hits away still leaves up to `limit` real results rather than
//! under-filling a page.

use crate::authn;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

const DEFAULT_LIMIT: usize = 20;
const MAX_LIMIT: usize = 100;
/// How many more candidates to pull from tantivy than the caller asked
/// for, so ACL-filtering some away still leaves a full page when possible
/// — a caller with access to most of the matched repos sees `limit` real
/// results, not an under-filled page just because a few candidates were
/// filtered out ahead of them in score order.
const OVERFETCH_FACTOR: usize = 4;

#[derive(Debug, Deserialize)]
pub struct SearchCommitsQuery {
    /// `#[serde(default)]`, not required: a required field would fail
    /// axum's own `Query` extraction on a request with no query string at
    /// all, short-circuiting *before* this handler's own auth check ever
    /// runs — the handler's existing "empty q -> 400" check below already
    /// covers the real validation, and now runs strictly after auth,
    /// matching every other gated route (UI-1a, `browse.rs`'s own
    /// `RefPathQuery` doc has the fuller version of this reasoning).
    #[serde(default)]
    pub q: String,
    pub repo_id: Option<Uuid>,
    pub limit: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct CommitHitResponse {
    pub repo_id: Uuid,
    pub sha: String,
    pub message: String,
    pub author_name: String,
    pub author_email: String,
    pub author_time: chrono::DateTime<chrono::Utc>,
    pub score: f32,
}

impl From<search::CommitHit> for CommitHitResponse {
    fn from(hit: search::CommitHit) -> Self {
        Self {
            repo_id: hit.repo_id.as_uuid(),
            sha: hit.sha,
            message: hit.message,
            author_name: hit.author_name,
            author_email: hit.author_email,
            author_time: hit.author_time,
            score: hit.score,
        }
    }
}

pub async fn search_commits(State(state): State<AppState>, headers: HeaderMap, Query(query): Query<SearchCommitsQuery>) -> Response {
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if query.q.trim().is_empty() {
        return (axum::http::StatusCode::BAD_REQUEST, "q must not be empty").into_response();
    }
    let limit = query.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let repo_id = query.repo_id.map(common::RepoId::new);

    let candidates = match state.search_index.search(&query.q, repo_id, limit * OVERFETCH_FACTOR) {
        Ok(hits) => hits,
        Err(common::Error::InvalidInput(msg)) => return (axum::http::StatusCode::BAD_REQUEST, msg).into_response(),
        Err(e) => {
            tracing::error!(error = %e, query = %query.q, "search query failed");
            return (axum::http::StatusCode::INTERNAL_SERVER_ERROR, "search query failed").into_response();
        }
    };

    let mut results = Vec::with_capacity(limit);
    for hit in candidates {
        if results.len() >= limit {
            break;
        }
        match state.authorizer.enforce(&claims, Resource::Repository(hit.repo_id), Action::Read).await {
            Ok(_) => results.push(CommitHitResponse::from(hit)),
            // Not an error worth logging -- a caller without read access
            // to a matched repo is the expected, common case for any
            // broad query, not a failure.
            Err(_) => continue,
        }
    }

    Json(results).into_response()
}

/// `GET /search/code` (NF-35) — `search_commits`'s file-content sibling,
/// identical shape end to end: same query params, same over-fetch/
/// per-hit-ACL-recheck pattern (this module's own doc's warning about
/// permission-leaking retrieval applies exactly as much to a line of a
/// private repo's source file as to a commit message).
#[derive(Debug, Deserialize)]
pub struct SearchCodeQuery {
    #[serde(default)]
    pub q: String,
    pub repo_id: Option<Uuid>,
    pub limit: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct FileHitResponse {
    pub repo_id: Uuid,
    pub path: String,
    pub blob_oid: String,
    pub content: String,
    /// A real, on-disk-user-requested addition: "in the list of found
    /// files, highlight the matches, if possible" — a short excerpt
    /// around the best match (`search::FileHit`'s own doc has the full
    /// "why not pre-rendered HTML" reasoning).
    pub snippet: String,
    /// Byte offsets *into `snippet`* (not `content`) — `[start, end)`
    /// pairs, one per matched term, for the frontend to wrap in its own
    /// highlight markup.
    pub highlighted_ranges: Vec<(usize, usize)>,
    pub score: f32,
}

impl From<search::FileHit> for FileHitResponse {
    fn from(hit: search::FileHit) -> Self {
        Self {
            repo_id: hit.repo_id.as_uuid(),
            path: hit.path,
            blob_oid: hit.blob_oid,
            content: hit.content,
            snippet: hit.snippet,
            highlighted_ranges: hit.highlighted_ranges,
            score: hit.score,
        }
    }
}

pub async fn search_code(State(state): State<AppState>, headers: HeaderMap, Query(query): Query<SearchCodeQuery>) -> Response {
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if query.q.trim().is_empty() {
        return (axum::http::StatusCode::BAD_REQUEST, "q must not be empty").into_response();
    }
    let limit = query.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let repo_id = query.repo_id.map(common::RepoId::new);

    let candidates = match state.file_content_index.search(&query.q, repo_id, limit * OVERFETCH_FACTOR) {
        Ok(hits) => hits,
        Err(common::Error::InvalidInput(msg)) => return (axum::http::StatusCode::BAD_REQUEST, msg).into_response(),
        Err(e) => {
            tracing::error!(error = %e, query = %query.q, "code search query failed");
            return (axum::http::StatusCode::INTERNAL_SERVER_ERROR, "search query failed").into_response();
        }
    };

    let mut results = Vec::with_capacity(limit);
    for hit in candidates {
        if results.len() >= limit {
            break;
        }
        match state.authorizer.enforce(&claims, Resource::Repository(hit.repo_id), Action::Read).await {
            Ok(_) => results.push(FileHitResponse::from(hit)),
            Err(_) => continue,
        }
    }

    Json(results).into_response()
}
