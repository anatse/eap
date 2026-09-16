//! Commit history, ref listing, and blame API (UI-2a, `tasks/ui-workstream.md`):
//! `GET /repos/{id}/commits`, `GET /repos/{id}/refs`, `GET /repos/{id}/blame`
//! — the read-only HTTP surface a commit-history page, a branch/tag
//! switcher, and a blame view each need. Wires `GitBackend::commit_log_page`
//! and `GitBackend::blame` (both new, this task) plus the already-HTTP-exposed
//! `list_refs` to real routes.
//!
//! **Backlog item 10 (`tasks/impove_05_09.md`):** `GET /repos/{id}/commit-graph`
//! — the same commit metadata as `GET /repos/{id}/commits`, but merged
//! across every branch/tag tip at once (`GitBackend::commit_graph_page`)
//! and annotated with the ref labels pointing at each commit, for a
//! Bitbucket-style branch/commit network graph.
//!
//! **`Action::Read`-gated, same as `browse.rs`** — browsing a repository's
//! history is exactly as privileged as browsing its content.
//!
//! **UI-2d (2026-08-17, user-reported gap):** `GET /repos/{id}/commits/{sha}/diff`
//! — a single commit's own real diff, over the same `GitBackend::diff_tree`
//! `merge_requests::get_mr_diff` (UI-4a) already exposes for a two-tip
//! range. Diffs `sha` against its own first real parent (`commit_log_page`'s
//! own `.parents`, the same lookup UI-4h's `resolve_mr_diff_tips` uses to
//! pin a merged MR's frozen diff) — matching `git show <sha>`'s own real
//! default for a merge commit (diff against the first parent, not every
//! parent). A root commit (no parents at all) is diffed against Git's
//! canonical empty tree object (`4b825dc...`), so the first commit is a
//! normal, useful diff showing every tracked file as added rather than an
//! unexplained error.

use crate::authn;
use crate::browse::resolve_ref;
use crate::merge_requests::FileChangeResponse;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use common::{Oid, RepoId};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

const DEFAULT_LIMIT: usize = 30;
const MAX_LIMIT: usize = 200;

#[derive(Debug, Deserialize)]
pub struct CommitLogQuery {
    /// Same optional-not-required shape `browse.rs`'s `RefPathQuery` and
    /// `search_api.rs`'s `SearchCommitsQuery` already established, and for
    /// the identical reason: a required field here would fail axum's
    /// `Query` extraction before this handler's own auth check runs,
    /// breaking `GATED_ROUTES`'s unauthenticated-401 sweep.
    #[serde(rename = "ref", default)]
    pub rref: String,
    /// A commit oid to resume from — the previous page's own `next_cursor`,
    /// echoed back. Absent means "start at `ref`'s own tip," i.e. page one.
    #[serde(default)]
    pub cursor: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
pub struct BlamePathQuery {
    #[serde(rename = "ref", default)]
    pub rref: String,
    #[serde(default)]
    pub path: String,
}

#[derive(Debug, Serialize)]
pub struct SignatureResponse {
    pub name: String,
    pub email: String,
}

impl From<git::Signature> for SignatureResponse {
    fn from(s: git::Signature) -> Self {
        Self { name: s.name, email: s.email }
    }
}

#[derive(Debug, Serialize)]
pub struct CommitInfoResponse {
    pub oid: String,
    pub parents: Vec<String>,
    pub author: SignatureResponse,
    pub author_time: chrono::DateTime<chrono::Utc>,
    pub committer: SignatureResponse,
    pub committer_time: chrono::DateTime<chrono::Utc>,
    pub message: String,
}

impl From<git::CommitInfo> for CommitInfoResponse {
    fn from(c: git::CommitInfo) -> Self {
        Self {
            oid: c.oid.to_string(),
            parents: c.parents.into_iter().map(|p| p.to_string()).collect(),
            author: c.author.into(),
            author_time: c.author_time,
            committer: c.committer.into(),
            committer_time: c.committer_time,
            message: c.message,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct CommitLogResponse {
    pub commits: Vec<CommitInfoResponse>,
    /// `Some(oid)` when this page was cut off by `limit` (there may be
    /// more history) — pass it back as `cursor` for the next page.
    /// `None` means the walk reached a root commit, i.e. this really is
    /// the end of history, not just the end of a page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct RefResponse {
    pub name: String,
    pub target: String,
    /// NF-16: whether this ref is the repository's real, current default
    /// branch — resolved fresh from `GitBackend::resolve_head` for this
    /// one response (`indexer::is_default_branch`'s own read-time-derived
    /// contract, NF-15), not read from the `branch_metadata` read-model,
    /// so it can never be stale. `false` for every tag (only a
    /// `refs/heads/*` entry can ever be the default).
    pub is_default: bool,
}

#[derive(Debug, Serialize)]
pub struct BlameLineResponse {
    pub oid: String,
    pub author: SignatureResponse,
    pub author_time: chrono::DateTime<chrono::Utc>,
    pub summary: String,
    pub line_number: usize,
    pub content: String,
}

impl From<git::BlameLine> for BlameLineResponse {
    fn from(l: git::BlameLine) -> Self {
        Self {
            oid: l.oid.to_string(),
            author: l.author.into(),
            author_time: l.author_time,
            summary: l.summary,
            line_number: l.line_number,
            content: l.content,
        }
    }
}

/// `GET /repos/{id}/commits` — a page of commit history, newest-first,
/// starting at `ref` (or `cursor`, when resuming). Fetches `limit + 1`
/// commits from `GitBackend::commit_log_page` and, if a real `limit + 1`th
/// commit came back, uses it as the next page's cursor and trims it off
/// this page's own results — the standard "peek one past the page" cursor-
/// pagination shape, distinguishing "there's more" from "this was exactly
/// the last page."
pub async fn get_commits(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>, Query(query): Query<CommitLogQuery>) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(e) = state.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Read).await {
        return authn::forbidden(e);
    }

    let start = match &query.cursor {
        Some(cursor) => match common::Oid::new(cursor.clone()) {
            Ok(oid) => oid,
            Err(_) => return (StatusCode::BAD_REQUEST, format!("{cursor:?} is not a valid commit oid")).into_response(),
        },
        None => match resolve_ref(state.git_backend.as_ref(), repo_id, &query.rref).await {
            Ok(oid) => oid,
            Err(response) => return response,
        },
    };

    let limit = query.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    match state.git_backend.commit_log_page(repo_id, start, limit + 1).await {
        Ok(mut commits) => {
            let next_cursor = if commits.len() > limit { commits.pop().map(|c| c.oid.to_string()) } else { None };
            let commits: Vec<CommitInfoResponse> = commits.into_iter().map(CommitInfoResponse::from).collect();
            Json(CommitLogResponse { commits, next_cursor }).into_response()
        }
        Err(e) => {
            tracing::error!(error = %e, repo_id = %repo_id, "commit_log_page failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "failed to load commit history").into_response()
        }
    }
}

/// `GET /repos/{id}/refs` — every branch and tag, for a UI's ref switcher.
/// `list_refs` itself has existed since P0-7/P1-x; this is its first HTTP
/// exposure, the same "trait method exists and is tested, route comes
/// later" shape `list_tree`/`read_blob_at_path` were in before UI-1a.
pub async fn get_refs(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(e) = state.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Read).await {
        return authn::forbidden(e);
    }
    let refs = match state.git_backend.list_refs(repo_id).await {
        Ok(refs) => refs,
        Err(e) => {
            tracing::error!(error = %e, repo_id = %repo_id, "list_refs failed");
            return (StatusCode::INTERNAL_SERVER_ERROR, "failed to list refs").into_response();
        }
    };
    let default_branch_ref = match resolve_default_branch_ref(&state, repo_id).await {
        Ok(name) => name,
        Err(response) => return response,
    };
    let refs: Vec<RefResponse> = refs
        .into_iter()
        .map(|r| {
            let is_default = default_branch_ref.as_deref() == Some(r.name.as_str());
            RefResponse { name: r.name, target: r.target.to_string(), is_default }
        })
        .collect();
    Json(refs).into_response()
}

/// `GET /repos/{id}/blame` — full-file blame of `path` at `ref` (or the
/// default branch, same optional-ref convention `browse.rs` uses).
pub async fn get_blame(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>, Query(query): Query<BlamePathQuery>) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(e) = state.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Read).await {
        return authn::forbidden(e);
    }
    let oid = match resolve_ref(state.git_backend.as_ref(), repo_id, &query.rref).await {
        Ok(oid) => oid,
        Err(response) => return response,
    };
    match state.git_backend.blame(repo_id, oid, &query.path).await {
        Ok(Some(lines)) => {
            let lines: Vec<BlameLineResponse> = lines.into_iter().map(BlameLineResponse::from).collect();
            Json(lines).into_response()
        }
        Ok(None) => (StatusCode::NOT_FOUND, "path not found").into_response(),
        Err(e) => {
            tracing::error!(error = %e, repo_id = %repo_id, path = %query.path, "blame failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "failed to compute blame").into_response()
        }
    }
}

#[derive(Debug, Serialize)]
pub struct CommitDiffResponse {
    pub oid: String,
    /// The first real parent, or Git's canonical empty-tree oid for a root
    /// commit (which has no parent). This keeps root diffs in the same stable
    /// response shape as ordinary commit diffs.
    pub parent_oid: String,
    pub files: Vec<FileChangeResponse>,
    /// "Наброски" idea #3 (`tasks/impr_and_errors.md`, user-reported gap):
    /// opening a commit only ever showed its diff, never the commit's own
    /// full message -- the data was already fetched here (`commit_log_page`
    /// below), just never returned. Reuses `CommitInfoResponse` wholesale
    /// rather than flattening `message`/`author`/etc. onto this struct, so
    /// the two routes' shapes for "one commit's own metadata" never drift
    /// apart independently.
    pub commit: CommitInfoResponse,
}

/// `GET /repos/{id}/commits/{sha}/diff` (UI-2d) — this commit's own real
/// changes, diffed against its first real parent. See this module's own
/// doc for the merge-commit and root-commit conventions.
pub async fn get_commit_diff(State(state): State<AppState>, headers: HeaderMap, Path((id, sha)): Path<(Uuid, String)>) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(e) = state.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Read).await {
        return authn::forbidden(e);
    }
    let sha_oid = match Oid::new(sha.clone()) {
        Ok(oid) => oid,
        Err(_) => return (StatusCode::BAD_REQUEST, format!("{sha:?} is not a valid commit oid")).into_response(),
    };

    let commit = match state.git_backend.commit_log_page(repo_id, sha_oid.clone(), 1).await {
        Ok(commits) => match commits.into_iter().next() {
            Some(commit) => commit,
            None => return (StatusCode::NOT_FOUND, "no such commit").into_response(),
        },
        Err(e) => {
            tracing::error!(error = %e, repo_id = %repo_id, sha = %sha_oid, "commit_log_page failed");
            return (StatusCode::INTERNAL_SERVER_ERROR, "failed to load commit").into_response();
        }
    };
    let parent_oid = commit
        .parents
        .first()
        .cloned()
        .unwrap_or_else(|| Oid::new(git::EMPTY_TREE_OID.to_string()).expect("canonical empty tree oid is valid"));
    let commit_response = CommitInfoResponse::from(commit);

    match state.git_backend.diff_tree(repo_id, parent_oid.clone(), sha_oid.clone(), git::DiffBudget::unlimited()).await {
        Ok(diff) => {
            let files: Vec<FileChangeResponse> = diff.files.into_iter().map(FileChangeResponse::from).collect();
            Json(CommitDiffResponse { oid: sha_oid.to_string(), parent_oid: parent_oid.to_string(), files, commit: commit_response }).into_response()
        }
        Err(e) => {
            tracing::error!(error = %e, repo_id = %repo_id, sha = %sha_oid, "diff_tree failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "failed to compute the commit diff").into_response()
        }
    }
}

/// Resolved once per response, not once per ref — `resolve_head` opens the
/// repo and walks HEAD's own reference chain, real work no caller here has
/// a reason to repeat per entry. Shared by `get_refs` and `get_commit_graph`,
/// the two handlers that both need to mark exactly one `refs/heads/*` name
/// as the repository's real default branch.
#[allow(clippy::result_large_err)]
async fn resolve_default_branch_ref(state: &AppState, repo_id: RepoId) -> Result<Option<String>, Response> {
    match state.git_backend.resolve_head(repo_id).await {
        Ok(Some(branch)) => Ok(Some(format!("refs/heads/{branch}"))),
        Ok(None) => Ok(None),
        Err(e) => {
            tracing::error!(error = %e, repo_id = %repo_id, "resolve_head failed");
            Err((StatusCode::INTERNAL_SERVER_ERROR, "failed to resolve the default branch").into_response())
        }
    }
}

const DEFAULT_GRAPH_LIMIT: usize = 300;
const MAX_GRAPH_LIMIT: usize = 1000;

#[derive(Debug, Deserialize)]
pub struct CommitGraphQuery {
    pub limit: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct RefLabelResponse {
    pub name: String,
    pub is_default: bool,
    pub is_tag: bool,
}

#[derive(Debug, Serialize)]
pub struct CommitGraphNode {
    #[serde(flatten)]
    pub commit: CommitInfoResponse,
    /// Every branch/tag that points directly at this commit — empty for
    /// the overwhelming majority of nodes, since most commits are nobody's
    /// tip.
    pub refs: Vec<RefLabelResponse>,
}

#[derive(Debug, Serialize)]
pub struct CommitGraphResponse {
    pub commits: Vec<CommitGraphNode>,
    /// `true` when the repository's real combined history (every branch
    /// and tag tip merged into one walk) is longer than the requested
    /// `limit` — i.e. this is a window onto the most recent activity, not
    /// the repo's entire graph. There is deliberately no cursor to page
    /// past this (see `GitBackend::commit_graph_page`'s own doc) — a
    /// caller wanting more history re-requests with a larger `limit`.
    pub truncated: bool,
}

/// `GET /repos/{id}/commit-graph` — backlog item 10 (`tasks/impove_05_09.md`):
/// the data behind a Bitbucket-style branch/commit network graph. Walks
/// every branch and tag tip at once via `GitBackend::commit_graph_page`
/// (one merged, newest-first-by-commit-time result, not one page per ref),
/// and attaches each commit its own branch/tag labels so a frontend can
/// draw both the DAG and the ref markers from a single response. Pure
/// presentation (lane/column layout) is deliberately left to the frontend,
/// same "backend returns primitives, UI computes layout" split this
/// codebase already draws for diffs and blame.
pub async fn get_commit_graph(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>, Query(query): Query<CommitGraphQuery>) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(e) = state.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Read).await {
        return authn::forbidden(e);
    }

    let refs = match state.git_backend.list_refs(repo_id).await {
        Ok(refs) => refs,
        Err(e) => {
            tracing::error!(error = %e, repo_id = %repo_id, "list_refs failed");
            return (StatusCode::INTERNAL_SERVER_ERROR, "failed to list refs").into_response();
        }
    };
    let default_branch_ref = match resolve_default_branch_ref(&state, repo_id).await {
        Ok(name) => name,
        Err(response) => return response,
    };

    // Several branches/tags can share the same tip -- dedup so a fork-heavy
    // repo doesn't pay for the same commit-time walk work twice.
    let mut seen = std::collections::HashSet::new();
    let tips: Vec<Oid> = refs.iter().filter(|r| seen.insert(r.target.clone())).map(|r| r.target.clone()).collect();

    let limit = query.limit.unwrap_or(DEFAULT_GRAPH_LIMIT).clamp(1, MAX_GRAPH_LIMIT);
    let mut commits = match state.git_backend.commit_graph_page(repo_id, tips, limit + 1).await {
        Ok(commits) => commits,
        Err(e) => {
            tracing::error!(error = %e, repo_id = %repo_id, "commit_graph_page failed");
            return (StatusCode::INTERNAL_SERVER_ERROR, "failed to load the commit graph").into_response();
        }
    };
    let truncated = commits.len() > limit;
    commits.truncate(limit);

    // oid -> every ref pointing at exactly that commit.
    let mut labels: std::collections::HashMap<String, Vec<RefLabelResponse>> = std::collections::HashMap::new();
    for r in refs {
        let is_tag = r.name.starts_with("refs/tags/");
        let is_default = default_branch_ref.as_deref() == Some(r.name.as_str());
        let name = r.name.strip_prefix("refs/heads/").or_else(|| r.name.strip_prefix("refs/tags/")).unwrap_or(&r.name).to_string();
        labels.entry(r.target.to_string()).or_default().push(RefLabelResponse { name, is_default, is_tag });
    }

    let commits: Vec<CommitGraphNode> = commits
        .into_iter()
        .map(|c| {
            let refs = labels.remove(c.oid.as_str()).unwrap_or_default();
            CommitGraphNode { commit: CommitInfoResponse::from(c), refs }
        })
        .collect();

    Json(CommitGraphResponse { commits, truncated }).into_response()
}
