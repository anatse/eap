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
/// A real user request ("all long outputs need paging"): `offset`'s own
/// ceiling. Bounds the worst-case overfetch below (`(offset + limit) *
/// OVERFETCH_FACTOR` real tantivy candidates) rather than letting a
/// caller ask for an arbitrarily deep page — nothing in this UI's own
/// "Load more" flow ever needs to go this far, and a raw `q=`/`offset=`
/// URL is otherwise an easy way to force an expensive query.
const MAX_OFFSET: usize = 2_000;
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
    /// How many *already-ACL-filtered* results to skip — a "Load more"
    /// page boundary, not a raw tantivy rank position (see
    /// `paginate_after_acl_filter`'s own doc for why offset has to apply
    /// after the ACL filter, not before it).
    pub offset: Option<usize>,
}

/// One page of ACL-filtered search results, plus whether a real next page
/// exists — the frontend's own "Load more" button needs this to know
/// whether to keep showing itself, and `results.len() == limit` alone
/// can't answer that (the true last page can legitimately be exactly
/// `limit` items long too). Determined by asking for one extra result
/// past `limit` and not shipping it, not by a separate count query.
#[derive(Debug, Serialize)]
pub struct SearchPage<T> {
    pub results: Vec<T>,
    pub has_more: bool,
}

/// The shared page-boundary logic both `/search/commits` and
/// `/search/code` need: `search_index.search`'s own ACL-blind ranking has
/// to be walked from position 0 every time (tantivy has no notion of
/// "resume after this ACL-filtered result"), skipping `offset` real,
/// already-permitted hits before collecting the next `limit` -- offset
/// applied *after* the same per-hit `enforce` check every hit already
/// goes through, never before it. Applying `offset` to the raw tantivy
/// rank instead (i.e. pushing it into the query's own `and_offset`)
/// would make page boundaries depend on which candidates happen to be
/// ACL-denied for *this* caller, which shifts per caller and can skip or
/// duplicate real results across pages -- exactly the kind of subtle,
/// caller-dependent inconsistency `OVERFETCH_FACTOR`'s own doc already
/// warns about for plain filtering, now for pagination too.
async fn paginate_after_acl_filter<H, R>(
    state: &AppState,
    claims: &auth::Claims,
    candidates: Vec<H>,
    repo_of: impl Fn(&H) -> common::RepoId,
    to_response: impl Fn(H) -> R,
    offset: usize,
    limit: usize,
) -> SearchPage<R> {
    let mut results = Vec::with_capacity(limit);
    let mut skipped = 0usize;
    let mut has_more = false;
    for hit in candidates {
        if state.authorizer.enforce(claims, Resource::Repository(repo_of(&hit)), Action::Read).await.is_err() {
            // Not an error worth logging -- a caller without read access
            // to a matched repo is the expected, common case for any
            // broad query, not a failure.
            continue;
        }
        if skipped < offset {
            skipped += 1;
            continue;
        }
        if results.len() >= limit {
            // A real, permitted result exists past this page -- the
            // signal `has_more` exists for, never shipped as part of
            // `results` itself.
            has_more = true;
            break;
        }
        results.push(to_response(hit));
    }
    SearchPage { results, has_more }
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
    let offset = query.offset.unwrap_or(0).min(MAX_OFFSET);
    let repo_id = query.repo_id.map(common::RepoId::new);

    // `+ 1`: `paginate_after_acl_filter`'s own real `has_more` probe.
    let candidates = match state.search_index.search(&query.q, repo_id, (offset + limit + 1) * OVERFETCH_FACTOR) {
        Ok(hits) => hits,
        Err(common::Error::InvalidInput(msg)) => return (axum::http::StatusCode::BAD_REQUEST, msg).into_response(),
        Err(e) => {
            tracing::error!(error = %e, query = %query.q, "search query failed");
            return (axum::http::StatusCode::INTERNAL_SERVER_ERROR, "search query failed").into_response();
        }
    };

    let page = paginate_after_acl_filter(&state, &claims, candidates, |hit| hit.repo_id, CommitHitResponse::from, offset, limit).await;
    Json(page).into_response()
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
    /// Same "Load more" page boundary as `SearchCommitsQuery::offset`.
    pub offset: Option<usize>,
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
    let offset = query.offset.unwrap_or(0).min(MAX_OFFSET);
    let repo_id = query.repo_id.map(common::RepoId::new);

    let candidates = match state.file_content_index.search(&query.q, repo_id, (offset + limit + 1) * OVERFETCH_FACTOR) {
        Ok(hits) => hits,
        Err(common::Error::InvalidInput(msg)) => return (axum::http::StatusCode::BAD_REQUEST, msg).into_response(),
        Err(e) => {
            tracing::error!(error = %e, query = %query.q, "code search query failed");
            return (axum::http::StatusCode::INTERNAL_SERVER_ERROR, "search query failed").into_response();
        }
    };

    let page = paginate_after_acl_filter(&state, &claims, candidates, |hit| hit.repo_id, FileHitResponse::from, offset, limit).await;
    Json(page).into_response()
}
