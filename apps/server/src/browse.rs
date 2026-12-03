//! Repo content browse API (UI-1a, `tasks/ui-workstream.md`): `GET
//! /repos/{id}/tree` and `GET /repos/{id}/blob` — the read-only HTTP
//! surface a file-tree/blob-view UI needs. Wires `GitBackend::list_tree`
//! (new, this task) and `GitBackend::read_blob_at_path` (P2-5, previously
//! internal-only — CODEOWNERS resolution was its only caller) to real
//! routes for the first time.
//!
//! Both routes take a `ref` query param that is **either** a branch/tag
//! short name (resolved via `list_refs`, the same lookup a real UI's
//! branch switcher needs) **or** a raw commit sha directly — a UI needs
//! both (the common case: browse the current branch; the other case:
//! view a specific historical commit, e.g. from a commit-history page).
//!
//! **`Action::Read`-gated, same as clone/fetch** — browsing a repository's
//! content is exactly as privileged as cloning it (`git_http::handler`'s
//! own gate for `GET .../info/refs?service=git-upload-pack`), never
//! looser just because this is a JSON API instead of the git protocol.

use crate::authn;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use common::{Oid, RepoId};
use git::GitBackend;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Deserialize)]
pub struct RefPathQuery {
    /// Absent (or empty) means "this repository's own default branch" —
    /// resolved via `GitBackend::resolve_head`, the same real HEAD-branch
    /// lookup P2-6's own indexer already established, not a guessed
    /// `"main"`/`"master"` convention. **Deliberately optional, not just
    /// for UX**: a required field here would fail axum's own `Query`
    /// extraction on a request with no query string at all, short-
    /// circuiting *before* this handler's own auth check ever runs —
    /// which would have broken `GATED_ROUTES`'s "every gated route 401s
    /// when unauthenticated" sweep (`main.rs`'s own test), since that
    /// sweep never appends a query string.
    #[serde(rename = "ref", default)]
    pub rref: String,
    #[serde(default)]
    pub path: String,
}

#[derive(Debug, Serialize)]
pub struct TreeEntryResponse {
    pub name: String,
    pub oid: String,
    pub is_dir: bool,
    pub is_submodule: bool,
}

#[derive(Debug, Serialize)]
pub struct BlobResponse {
    pub path: String,
    pub size: usize,
    pub is_binary: bool,
    /// Present only when the content is valid UTF-8 text — a syntax-
    /// highlighted blob view has nothing useful to render for binary
    /// content anyway, and shipping it base64-encoded "just in case"
    /// would be a real, unused capability this task's own DoD doesn't
    /// ask for (a download/raw-bytes route is real, future scope, not
    /// silently done here under a different name).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
}

/// A branch/tag short name (`"main"`), a full ref name
/// (`"refs/heads/main"`), or a raw commit sha — resolved against a real
/// `list_refs` call so a UI's branch switcher and "view this commit" both
/// work through the same query parameter. An empty `rref` (the query
/// param was omitted) resolves to this repository's own real default
/// branch via `resolve_head`, the same lookup P2-6's indexer already
/// uses to answer "what does HEAD actually point to."
// Deliberate: see authn.rs's own note on this idiom.
#[allow(clippy::result_large_err)]
pub(crate) async fn resolve_ref(git_backend: &dyn GitBackend, id: RepoId, rref: &str) -> Result<Oid, Response> {
    let rref = if rref.is_empty() {
        match git_backend.resolve_head(id).await {
            Ok(Some(branch)) => branch,
            Ok(None) => {
                return Err((StatusCode::NOT_FOUND, "this repository has no commits yet (HEAD is unborn)").into_response())
            }
            Err(e) => {
                tracing::error!(error = %e, repo_id = %id, "failed to resolve HEAD while resolving a browse request");
                return Err((StatusCode::INTERNAL_SERVER_ERROR, "failed to resolve the default branch").into_response());
            }
        }
    } else {
        rref.to_string()
    };

    let refs = match git_backend.list_refs(id).await {
        Ok(refs) => refs,
        Err(e) => {
            tracing::error!(error = %e, repo_id = %id, "failed to list refs while resolving a browse request");
            return Err((StatusCode::INTERNAL_SERVER_ERROR, "failed to resolve ref").into_response());
        }
    };
    for candidate in [format!("refs/heads/{rref}"), format!("refs/tags/{rref}"), rref.clone()] {
        if let Some(r) = refs.iter().find(|r| r.name == candidate) {
            return Ok(r.target.clone());
        }
    }
    // Not a known ref -- the caller may have passed a raw commit sha
    // directly (a real, ordinary case, not a fallback for a bug).
    Oid::new(rref.clone()).map_err(|_| (StatusCode::BAD_REQUEST, format!("{rref:?} is not a known ref or a valid oid")).into_response())
}

/// NF-36: `Read` against `repo_id`, tolerating a fully anonymous caller
/// (`authn::authenticate_or_anonymous`) — the one real behavior change
/// this task makes to `get_tree`/`get_blob`/`get_blob_raw`, factored out
/// once rather than repeated three times. An authenticated caller is
/// checked exactly as before (`enforce`, `403` on denial); an anonymous
/// one is checked via `enforce_anonymous` and denied with `401`, not
/// `403` — there is no identity to be "forbidden," and `401` is what
/// correctly invites the caller to try again *with* credentials. This is
/// also why `every_gated_route_rejects_an_unauthenticated_request`'s own
/// sweep (`main.rs`, tested against a random, always-nonexistent repo id)
/// keeps passing unmodified: a credential-less request only ever succeeds
/// against a **real, existing, `public`** repository, which that sweep's
/// synthetic id can never be.
// Deliberate: see authn.rs's own note on this idiom.
#[allow(clippy::result_large_err)]
async fn authorize_read(state: &AppState, headers: &HeaderMap, repo_id: RepoId) -> Result<(), Response> {
    match authn::authenticate_or_anonymous(state, headers).await? {
        Some(claims) => state.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Read).await.map_err(authn::forbidden),
        None => state.authorizer.enforce_anonymous(Resource::Repository(repo_id), Action::Read).await.map_err(|_| authn::unauthorized("this repository requires authentication to read")),
    }
    .map(|_| ())
}

/// A gitlink has a commit oid but no blob content in the parent repository.
/// Keep direct `/blob` requests honest as well: callers that have an old
/// bookmark, or an agent that does not use the tree UI, receive a useful 404
/// instead of the gix object-type error becoming a generic 500.
async fn submodule_oid_at_path(git_backend: &dyn GitBackend, repo_id: RepoId, commit: Oid, path: &str) -> Option<Oid> {
    let (parent, name) = path.rsplit_once('/').map_or(("", path), |(parent, name)| (parent, name));
    let entries = git_backend.list_tree(repo_id, commit, parent).await.ok()??;
    entries.into_iter().find(|entry| entry.name == name && entry.is_submodule).map(|entry| entry.oid)
}

pub async fn get_tree(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>, Query(query): Query<RefPathQuery>) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize_read(&state, &headers, repo_id).await {
        return response;
    }
    let oid = match resolve_ref(state.git_backend.as_ref(), repo_id, &query.rref).await {
        Ok(oid) => oid,
        Err(response) => return response,
    };
    match state.git_backend.list_tree(repo_id, oid, &query.path).await {
        Ok(Some(entries)) => {
            let entries: Vec<TreeEntryResponse> =
                entries.into_iter().map(|e| TreeEntryResponse { name: e.name, oid: e.oid.to_string(), is_dir: e.is_dir, is_submodule: e.is_submodule }).collect();
            Json(entries).into_response()
        }
        Ok(None) => (StatusCode::NOT_FOUND, "path not found, or not a directory").into_response(),
        Err(e) => {
            tracing::error!(error = %e, repo_id = %repo_id, path = %query.path, "list_tree failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "failed to list tree").into_response()
        }
    }
}

pub async fn get_blob(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>, Query(query): Query<RefPathQuery>) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize_read(&state, &headers, repo_id).await {
        return response;
    }
    let oid = match resolve_ref(state.git_backend.as_ref(), repo_id, &query.rref).await {
        Ok(oid) => oid,
        Err(response) => return response,
    };
    match state.git_backend.read_blob_at_path(repo_id, oid.clone(), &query.path).await {
        Ok(Some(bytes)) => {
            // Same heuristic `crates/git`'s own diff engine uses (a NUL
            // byte anywhere, OR a known binary/preview-only extension --
            // `git::has_binary_extension`, see its own doc for why content
            // sniffing alone isn't enough: an uncompressed, mostly-ASCII
            // PDF or a tiny PNG can pass both the NUL and UTF-8-validity
            // checks) -- deliberately the identical rule so a file's
            // "binary" classification never disagrees between the diff
            // view and this one.
            let looks_binary = git::has_binary_extension(&query.path) || bytes.contains(&0);
            let content = if looks_binary { None } else { String::from_utf8(bytes.clone()).ok() };
            let is_binary = looks_binary || content.is_none();
            Json(BlobResponse { path: query.path.clone(), size: bytes.len(), is_binary, content }).into_response()
        }
        Ok(None) => (StatusCode::NOT_FOUND, "path not found").into_response(),
        Err(e) => {
            if let Some(submodule_oid) = submodule_oid_at_path(state.git_backend.as_ref(), repo_id, oid, &query.path).await {
                return (StatusCode::NOT_FOUND, format!("path is a submodule pinned at {submodule_oid}, not a file blob")).into_response();
            }
            tracing::error!(error = %e, repo_id = %repo_id, path = %query.path, "read_blob_at_path failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "failed to read blob").into_response()
        }
    }
}

/// UI-20: a real extension→mime table, not general-purpose sniffing — this
/// only ever needs to cover the finite set of types the preview registry
/// (`web/src/lib/previewRegistry.ts`) and a plain "download this file"
/// affordance actually care about. Case-insensitive on the extension,
/// matching every other extension-driven dispatch in this codebase
/// (`web/src/highlight.ts`'s own `EXTENSION_TO_LANG`).
fn content_type_for_path(path: &str) -> &'static str {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "avif" => "image/avif",
        "pdf" => "application/pdf",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        _ => "application/octet-stream",
    }
}

/// UI-20: the raw-bytes route `get_blob`'s own doc named as deliberate
/// future scope ("a download/raw-bytes route is real, future scope, not
/// silently done here under a different name") — now real. Same
/// `Action::Read` gate as every other browse route; a real `Content-Type`
/// (not `application/octet-stream` always) is what lets the browser's own
/// native image/PDF decoders and the frontend's `mammoth`/`xlsx` viewers
/// work directly against a `blob:` URL built from this response, and
/// doubles as a genuine "download this file" affordance for everything
/// else.
pub async fn get_blob_raw(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>, Query(query): Query<RefPathQuery>) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize_read(&state, &headers, repo_id).await {
        return response;
    }
    let oid = match resolve_ref(state.git_backend.as_ref(), repo_id, &query.rref).await {
        Ok(oid) => oid,
        Err(response) => return response,
    };
    match state.git_backend.read_blob_at_path(repo_id, oid.clone(), &query.path).await {
        Ok(Some(bytes)) => ([(header::CONTENT_TYPE, content_type_for_path(&query.path))], bytes).into_response(),
        Ok(None) => (StatusCode::NOT_FOUND, "path not found").into_response(),
        Err(e) => {
            if let Some(submodule_oid) = submodule_oid_at_path(state.git_backend.as_ref(), repo_id, oid, &query.path).await {
                return (StatusCode::NOT_FOUND, format!("path is a submodule pinned at {submodule_oid}, not a file blob")).into_response();
            }
            tracing::error!(error = %e, repo_id = %repo_id, path = %query.path, "read_blob_at_path failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "failed to read blob").into_response()
        }
    }
}
