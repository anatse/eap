//! Web editor write route (task 8b, plan §2.1/§8.6/§10.11): "Save" from
//! the architecture diagram page proposes a new `architecture.yaml`
//! through a real MR, reusing the exact git primitives
//! `crates/agentgw`'s own `propose_file_change`/`open_merge_request` MCP
//! tools already use for an agent — plan's own words, "UI получает тот
//! же путь" (the web gets the same path). One REST call instead of the
//! MCP tool's own two, since a human clicking Save wants one action, not
//! a two-step protocol.
//!
//! **CAS (§2.1): `source_sha` must match the default branch's own
//! current tip.** [`architecture::ArchitectureStore::current_source_sha`]
//! already tracks this exactly — `architecture_import.rs`'s own consumer
//! reimports (or records a parse failure) on *every* default-branch
//! push, `architecture.yaml` touched or not, so this value is always
//! precisely the default branch's current tip, not an approximation.
//! Reused directly as both the CAS anchor and the git `base` this edit
//! is built against; a mismatch means "the model changed since you
//! loaded it, reload" (`1b-W3`), a real `409` returned before any git
//! write happens — a repo that has never declared `architecture.yaml`
//! at all has no `current_source_sha` to match against, so this route
//! only ever edits an existing model, not creates one from scratch (a
//! real, deliberate scope boundary, not an oversight).
//!
//! **Branch-name injection (СРЕД-4/§10.11).** The branch a save creates
//! is named from real caller input — validated ([`validate_branch_name`]:
//! control characters, `..`, and a handful of other real
//! `git check-ref-format` violations rejected outright, never silently
//! sanitized, the same "reject, don't repair" posture `RepoPath::new`
//! already takes for a different string) before it ever reaches
//! `refs/heads/...` (`S-22`).
//!
//! **Two concurrent saves racing the identical branch name resolve for
//! free, no new locking needed (`1b-W4`).** [`git::GitBackend::update_ref`]'s
//! own `old = zero` check for a brand-new ref is a real, atomic
//! compare-and-swap at the storage layer — the loser's own `update_ref`
//! call fails outright, so "exactly one MR" is a structural consequence
//! of reusing that primitive, not something this route serializes
//! itself.
//!
//! **No `RepositoryUpdated` publish for the created commit — a known,
//! shared limitation with `propose_file_change` itself**, not a new gap
//! this route introduces: neither publishes one, so the new commit
//! isn't independently indexed (commit index, code search, task
//! references) until the MR is actually merged, at which point the
//! normal merge path's own real ref update covers it exactly like any
//! other MR. Matching the existing tool's own behavior, not
//! unilaterally improving on it.
//!
//! **Branch protection applies to the branch-creation step itself, not
//! only to the eventual merge (`1b-W2`)** — the same
//! `branch_protection::evaluate_ref_updates` call `branches.rs::create_branch`
//! already runs before its own `update_ref`, reused verbatim here rather
//! than trusting that a freshly chosen edit-branch name coincidentally
//! never matches a protected pattern.

use crate::authn;
use crate::branch_protection::{self, RefUpdate, RefUpdateDecision};
use crate::state::AppState;
use auth::authz::{Action, Resource};
use auth::Claims;
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use common::{Error, Oid, RepoId};
use git::{FileMode, FileOp, Signature};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

const ARCHITECTURE_FILE_PATH: &str = "architecture.yaml";
const ZERO_OID: &str = "0000000000000000000000000000000000000000";

fn error_response(e: Error) -> Response {
    match e {
        Error::NotFound(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
        Error::InvalidInput(msg) => (StatusCode::BAD_REQUEST, msg).into_response(),
        Error::Conflict(msg) => (StatusCode::CONFLICT, msg).into_response(),
        Error::Forbidden(_) => authn::forbidden(e),
        other => {
            tracing::error!(error = %other, "architecture edit request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

// Deliberate: see authn.rs's own note on this idiom.
#[allow(clippy::result_large_err)]
async fn authorize(state: &AppState, headers: &HeaderMap, repo_id: RepoId, action: Action) -> Result<Claims, Response> {
    let claims = authn::authenticate(state, headers).await?;
    state.authorizer.enforce(&claims, Resource::Repository(repo_id), action).await.map_err(authn::forbidden)?;
    Ok(claims)
}

/// `СРЕД-4`/§10.11: rejects control characters and the real
/// `git check-ref-format` violations that would either corrupt the ref
/// or be interpreted as a CLI option by an invoked `git` process — never
/// silently sanitized, the same "reject, don't repair" posture
/// `RepoPath::new` already takes for a different string (that
/// precedent's own doc, cited directly in the security review that
/// named this finding).
fn validate_branch_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("branch name must not be empty".to_string());
    }
    if name.starts_with('/') || name.ends_with('/') || name.starts_with('-') {
        return Err(format!("branch name {name:?} must not start with '-' or '/', or end with '/'"));
    }
    if name.chars().any(|c| c.is_control() || c == ' ') {
        return Err(format!("branch name {name:?} must not contain control characters or spaces"));
    }
    for segment in name.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(format!("branch name {name:?} must not contain an empty, '.', or '..' path segment"));
        }
        if segment.ends_with(".lock") {
            return Err(format!("branch name {name:?} must not have a segment ending in '.lock'"));
        }
    }
    if ['~', '^', ':', '?', '*', '[', '\\'].iter().any(|c| name.contains(*c)) || name.contains("@{") {
        return Err(format!("branch name {name:?} contains a character git ref names forbid"));
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct ProposeArchitectureEditRequest {
    /// CAS anchor — must match the default branch's own current tip
    /// (`ArchitectureStore::current_source_sha`), the same value
    /// `GET .../architecture`'s own `source_sha` field returned when
    /// this edit was loaded.
    pub source_sha: String,
    /// Explicit browsing branch; omitted callers retain the legacy default-branch target.
    #[serde(default)]
    pub target_ref: Option<String>,
    /// The full, replacement content of `architecture.yaml`.
    pub content: String,
    pub branch: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Serialize)]
pub struct ProposeArchitectureEditResponse {
    pub mr_id: Uuid,
    pub branch: String,
    pub commit: String,
}

pub async fn propose_architecture_edit(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>, Json(req): Json<ProposeArchitectureEditRequest>) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    match propose_file_edit(&state, &claims, repo_id, ARCHITECTURE_FILE_PATH, &req.source_sha, req.target_ref.as_deref(), req.content.into_bytes(), &req.branch, &req.title, &req.description).await {
        Ok(response) => (StatusCode::CREATED, Json(response)).into_response(),
        Err(response) => response,
    }
}

/// Task 8e/8f real user feedback: `environments[].sources[]` were
/// declared but unreachable from the UI — "стенды даже не ссылки на
/// инвентори." Same MR mechanism [`propose_architecture_edit`] already
/// uses, generalized to any `path` — but only one this repo's own
/// currently-declared `environment_source` rows actually name (checked
/// against [`architecture::ArchitectureStore::get_environment_sources_for_repo`]
/// fresh, not trusted from the client) and only when that source is
/// same-repo (`repo_id` absent, or this repo) — a cross-repo source is
/// shown (`architecture_api.rs::SourceResponse`) but never editable
/// from this route, v1's own real, named scope boundary. Refuses any
/// other `path` outright — this is not a general "write any file"
/// route.
#[derive(Debug, Deserialize)]
pub struct ProposeSourceEditRequest {
    pub source_sha: String,
    #[serde(default)]
    pub target_ref: Option<String>,
    pub path: String,
    pub content: String,
    pub branch: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
}

pub async fn propose_source_edit(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>, Json(req): Json<ProposeSourceEditRequest>) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    let sources = match state.architecture.get_environment_sources_for_repo(repo_id).await {
        Ok(v) => v,
        Err(e) => return error_response(e),
    };
    let is_same_repo_source = sources.iter().any(|(_, source)| source.path == req.path && source.repo_id.is_none_or(|r| r == repo_id));
    if !is_same_repo_source {
        return (StatusCode::BAD_REQUEST, format!("{:?} is not one of this repository's own currently-declared, same-repo environment sources", req.path)).into_response();
    }

    match propose_file_edit(&state, &claims, repo_id, &req.path, &req.source_sha, req.target_ref.as_deref(), req.content.into_bytes(), &req.branch, &req.title, &req.description).await {
        Ok(response) => (StatusCode::CREATED, Json(response)).into_response(),
        Err(response) => response,
    }
}

/// The shared git plumbing both edit routes above use: CAS against
/// [`architecture::ArchitectureStore::current_source_sha`] (the default
/// branch's own current tip — used both as the CAS anchor and as the
/// git `base` this edit is built against, `architecture_edit.rs`'s own
/// module doc explains why that's exactly right for *any* file in this
/// repo, not just `architecture.yaml`), a real commit, branch
/// protection, and a real MR. `path` is the caller's own choice —
/// `propose_architecture_edit` always passes `ARCHITECTURE_FILE_PATH`;
/// `propose_source_edit` has already validated its own `path` against a
/// real, currently-declared source before this function ever runs.
#[allow(clippy::too_many_arguments, clippy::result_large_err)]
async fn propose_file_edit(
    state: &AppState,
    claims: &Claims,
    repo_id: RepoId,
    path: &str,
    source_sha: &str,
    target_ref: Option<&str>,
    content: Vec<u8>,
    branch: &str,
    title: &str,
    description: &str,
) -> Result<ProposeArchitectureEditResponse, Response> {
    if let Err(msg) = validate_branch_name(branch) {
        return Err((StatusCode::BAD_REQUEST, msg).into_response());
    }
    if title.trim().is_empty() {
        return Err((StatusCode::BAD_REQUEST, "title must not be empty").into_response());
    }

    let _ref_lock = metadata::ref_lock::acquire(&state.db_pool, repo_id.as_uuid()).await.map_err(|error| error_response(Error::Other(error.to_string())))?;
    let current = if let Some(target_ref) = target_ref {
        Some(crate::spec_api::resolve_line_ref(state, repo_id, target_ref).await.map_err(|response| *response)?.to_string())
    } else {
        state.architecture.current_source_sha(repo_id).await.map_err(error_response)?
    };
    if current.as_deref() != Some(source_sha) {
        return Err((
            StatusCode::CONFLICT,
            format!("the architecture source has changed since source_sha {source_sha:?} was loaded (now {current:?}) -- reload and retry"),
        )
            .into_response());
    }
    let base_oid = Oid::new(source_sha.to_string()).map_err(error_response)?;

    let default_branch = match target_ref {
        Some(target_ref) => target_ref.strip_prefix("refs/heads/").filter(|name| !name.is_empty()).ok_or_else(|| (StatusCode::BAD_REQUEST, "target_ref must be a full refs/heads/... name").into_response())?.to_string(),
        None => state.git_backend.resolve_head(repo_id).await.map_err(error_response)?.ok_or_else(|| (StatusCode::CONFLICT, "this repository has no commits yet").into_response())?,
    };

    let ops = [FileOp::Write { path: path.to_string(), mode: FileMode::Regular, content }];
    let new_tree = state.git_backend.write_tree_with_files(repo_id, base_oid.clone(), &ops).await.map_err(error_response)?;
    let signature = Signature { name: claims.display_name().to_string(), email: format!("{}@platform.local", claims.subject) };
    let commit = state.git_backend.create_commit(repo_id, new_tree, &[base_oid], signature, title).await.map_err(error_response)?;

    let refname = format!("refs/heads/{branch}");
    let update = RefUpdate { old: ZERO_OID.to_string(), new: commit.to_string(), refname: refname.clone() };
    match branch_protection::evaluate_ref_updates(state, repo_id, &claims.subject, std::slice::from_ref(&update), None).await.map_err(error_response)? {
        RefUpdateDecision::Allowed => {}
        RefUpdateDecision::Denied(rejection) => {
            return Err((
                StatusCode::FORBIDDEN,
                format!("branch protection: {} matches protected pattern {:?}; admin required", rejection.refname, rejection.pattern),
            )
                .into_response());
        }
    }

    let zero = Oid::new(ZERO_OID).expect("ZERO_OID is a constant, always valid hex");
    if let Err(e) = state.git_backend.update_ref(repo_id, &refname, zero, commit.clone()).await {
        return Err(match e {
            Error::InvalidInput(msg) => (StatusCode::BAD_REQUEST, msg).into_response(),
            other => {
                tracing::warn!(error = %other, repo_id = %repo_id, branch = %branch, "file edit: update_ref failed, branch may already exist");
                (StatusCode::CONFLICT, format!("failed to create branch {branch:?} (it may already exist): {other}")).into_response()
            }
        });
    }

    let mr = state.merge_requests.create(Uuid::new_v4(), repo_id, &default_branch, repo_id, branch, title, description, &claims.subject, false, None).await.map_err(error_response)?;

    tracing::info!(actor = %claims.subject, repo_id = %repo_id, path = %path, branch = %branch, mr_id = %mr.id, "file edit proposed via a real MR");
    Ok(ProposeArchitectureEditResponse { mr_id: mr.id, branch: branch.to_string(), commit: commit.to_string() })
}
