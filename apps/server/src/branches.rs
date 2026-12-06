//! Branch management (NF-16, `tasks/new_features_plan.md` §3.4):
//! `GET/POST /repos/{id}/branches`, `DELETE /repos/{id}/branches/{name}`.
//!
//! **Create and delete both route through the exact same
//! `branch_protection::evaluate_ref_updates` (NF-14) a real `git push`
//! does** — this is the entire reason that extraction happened first.
//! Deleting a protected branch through this REST route is refused by the
//! identical rule the `pre-receive` hook enforces, not a second,
//! potentially-diverging copy of it — see
//! `deleting_a_protected_branch_through_the_rest_route_is_refused_by_the_same_rule_the_hook_enforces`.

use crate::authn;
use crate::branch_protection::{self, RefUpdateDecision};
use crate::browse::resolve_ref;
use crate::refs;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use common::{Error, RepoId};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

const ZERO_OID: &str = "0000000000000000000000000000000000000000";

#[derive(Debug, Serialize)]
pub struct BranchResponse {
    pub name: String,
    pub target: String,
    /// NF-16, same read-time-derived contract `history::RefResponse` has —
    /// resolved fresh from `resolve_head`, never from the stale-prone
    /// `branch_metadata` read-model.
    pub is_default: bool,
    /// Commits this branch has that the repo's real default doesn't.
    /// `0`/`0` for the default branch itself, and whenever the repo has
    /// no resolvable default yet (an empty repo).
    pub ahead: i64,
    /// Commits the repo's real default has that this branch doesn't.
    pub behind: i64,
}

// Deliberate: see authn.rs's own note on this idiom.
#[allow(clippy::result_large_err)]
async fn authorize(state: &AppState, headers: &HeaderMap, id: RepoId, action: Action) -> Result<auth::Claims, Response> {
    let claims = authn::authenticate(state, headers).await?;
    state.authorizer.enforce(&claims, Resource::Repository(id), action).await.map_err(authn::forbidden)?;
    Ok(claims)
}

/// `GET /repos/{id}/branches` — every branch (never tags, unlike the more
/// general `GET /refs`), each with real ahead/behind counts against the
/// repo's real current default. `GitBackend::commit_log` is the same
/// range-walk primitive `resolve_mr_diff_tips`'s own callers already
/// reuse for an identical "how many commits between these two tips"
/// question — no new git primitive needed for this.
pub async fn list_branches(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }

    let refs = match state.git_backend.list_refs(repo_id).await {
        Ok(refs) => refs,
        Err(e) => {
            tracing::error!(error = %e, repo_id = %repo_id, "list_refs failed while listing branches");
            return (StatusCode::INTERNAL_SERVER_ERROR, "failed to list branches").into_response();
        }
    };
    let default_branch = match state.git_backend.resolve_head(repo_id).await {
        Ok(default_branch) => default_branch,
        Err(e) => {
            tracing::error!(error = %e, repo_id = %repo_id, "resolve_head failed while listing branches");
            return (StatusCode::INTERNAL_SERVER_ERROR, "failed to resolve the default branch").into_response();
        }
    };
    let default_ref = default_branch.map(|b| format!("refs/heads/{b}"));
    let default_tip = default_ref.as_deref().and_then(|name| refs.iter().find(|r| r.name == name)).map(|r| r.target.clone());

    // One repository open and one count-only walk per branch, instead of two
    // `commit_log` calls per branch (each reopened the repo and loaded every
    // commit's metadata): the branch list stays responsive on a large repo.
    let branches_only: Vec<_> = refs.into_iter().filter(|r| r.name.starts_with("refs/heads/")).collect();
    let non_default: Vec<_> = branches_only.iter().filter(|r| default_ref.as_deref() != Some(r.name.as_str())).collect();
    let divergence: Vec<(i64, i64)> = match &default_tip {
        Some(default_tip) if !non_default.is_empty() => {
            let tips: Vec<_> = non_default.iter().map(|r| r.target.clone()).collect();
            match state.git_backend.branch_divergence(repo_id, default_tip.clone(), tips).await {
                Ok(counts) => counts,
                Err(e) => {
                    tracing::error!(error = %e, repo_id = %repo_id, "branch_divergence failed while listing branches");
                    return (StatusCode::INTERNAL_SERVER_ERROR, "failed to compute ahead/behind").into_response();
                }
            }
        }
        _ => vec![(0, 0); non_default.len()],
    };
    let mut divergence = divergence.into_iter();
    let branches: Vec<BranchResponse> = branches_only.into_iter().map(|r| {
        let is_default = default_ref.as_deref() == Some(r.name.as_str());
        let (ahead, behind): (i64, i64) = if is_default { (0, 0) } else { divergence.next().unwrap_or((0, 0)) };
        BranchResponse { name: r.name, target: r.target.to_string(), is_default, ahead, behind }
    }).collect();
    Json(branches).into_response()
}

#[derive(Debug, Deserialize)]
pub struct CreateBranchRequest {
    pub name: String,
    /// A ref name or a raw commit sha to branch from — the same
    /// resolution `browse.rs::resolve_ref` already gives `GET
    /// .../commits`/`GET .../tree`, reused here rather than
    /// re-implemented.
    pub from: String,
}

/// `POST /repos/{id}/branches` — `write` (the same standing a real `git
/// push` creating a branch needs), then `branch_protection::
/// evaluate_ref_updates` (`NF-14`) — creating a branch matching a
/// fully-locked protection rule through this route is refused exactly
/// like creating it via `git push` would be.
pub async fn create_branch(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>, Json(req): Json<CreateBranchRequest>) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    if req.name.is_empty() {
        return (StatusCode::BAD_REQUEST, "name must not be empty").into_response();
    }
    let refname = format!("refs/heads/{}", req.name);

    let refs = match state.git_backend.list_refs(repo_id).await {
        Ok(refs) => refs,
        Err(e) => {
            tracing::error!(error = %e, repo_id = %repo_id, "list_refs failed while creating a branch");
            return (StatusCode::INTERNAL_SERVER_ERROR, "failed to create branch").into_response();
        }
    };
    if refs.iter().any(|r| r.name == refname) {
        return (StatusCode::CONFLICT, format!("branch {:?} already exists", req.name)).into_response();
    }

    let target = match resolve_ref(state.git_backend.as_ref(), repo_id, &req.from).await {
        Ok(oid) => oid,
        Err(response) => return response,
    };

    let update = branch_protection::RefUpdate { old: ZERO_OID.to_string(), new: target.to_string(), refname: refname.clone() };
    match branch_protection::evaluate_ref_updates(&state, repo_id, &claims.subject, std::slice::from_ref(&update), None).await {
        Ok(RefUpdateDecision::Allowed) => {}
        Ok(RefUpdateDecision::Denied(rejection)) => {
            return (
                StatusCode::FORBIDDEN,
                format!("branch protection: {} matches protected pattern {:?}; admin required", rejection.refname, rejection.pattern),
            )
                .into_response();
        }
        Err(e) => {
            tracing::error!(error = %e, repo_id = %repo_id, "failed to evaluate branch protection for create_branch");
            return (StatusCode::INTERNAL_SERVER_ERROR, "failed to evaluate branch protection").into_response();
        }
    }

    let _ref_lock = match metadata::ref_lock::acquire(&state.db_pool, repo_id.as_uuid()).await {
        Ok(lock) => lock,
        Err(error) => {
            tracing::error!(error = %error, repo_id = %repo_id, "failed to lock repository refs");
            return (StatusCode::SERVICE_UNAVAILABLE, "cannot serialize repository ref update").into_response();
        }
    };
    let zero = common::Oid::new(ZERO_OID).expect("ZERO_OID is a constant, always valid hex");
    if let Err(e) = state.git_backend.update_ref(repo_id, &refname, zero, target.clone()).await {
        return match e {
            Error::InvalidInput(msg) => (StatusCode::BAD_REQUEST, msg).into_response(),
            other => {
                tracing::error!(error = %other, repo_id = %repo_id, branch = %req.name, "update_ref failed for create_branch");
                (StatusCode::INTERNAL_SERVER_ERROR, "failed to create branch").into_response()
            }
        };
    }
    if let Err(error) = refs::mirror_transaction(&state.db_pool, repo_id.as_uuid(), &[(ZERO_OID.into(), target.to_string(), refname.clone())]).await {
        tracing::error!(error = %error, repo_id = %repo_id, branch = %refname, "branch created but ref continuity mirror failed");
    }

    tracing::info!(actor = %claims.subject, repo_id = %repo_id, branch = %req.name, "branch created");
    (StatusCode::CREATED, Json(BranchResponse { name: refname, target: target.to_string(), is_default: false, ahead: 0, behind: 0 })).into_response()
}

/// `DELETE /repos/{id}/branches/{name}` — `write`, then
/// `branch_protection::evaluate_ref_updates` with `new` all-zero (a real
/// deletion): the exact same rejection matrix a real `git push --delete`
/// runs through, since a deletion is never fast-forward and is governed
/// by `block_direct_push` **or** `block_force_push`, whichever a matching
/// rule sets — identical to `hooks::branch_protection_check`'s own
/// handling of a real push's deletion line.
pub async fn delete_branch(State(state): State<AppState>, headers: HeaderMap, Path((id, name)): Path<(Uuid, String)>) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    match delete_branch_ref(&state, repo_id, &claims.subject, &name).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err((status, message)) => (status, message).into_response(),
    }
}

/// Deletes one branch after branch-protection evaluation. `write` on the
/// repository is the caller's responsibility: the REST route checks it, and
/// the merge route only calls this for a same-repository source branch, where
/// its own `write` check already covers it.
pub(crate) async fn delete_branch_ref(
    state: &AppState,
    repo_id: RepoId,
    subject: &str,
    name: &str,
) -> Result<(), (StatusCode, String)> {
    let refname = format!("refs/heads/{name}");
    let refs = state.git_backend.list_refs(repo_id).await.map_err(|e| {
        tracing::error!(error = %e, repo_id = %repo_id, "list_refs failed while deleting a branch");
        (StatusCode::INTERNAL_SERVER_ERROR, "failed to delete branch".to_string())
    })?;
    let Some(current) = refs.iter().find(|r| r.name == refname) else {
        return Err((StatusCode::NOT_FOUND, format!("branch {name:?} not found")));
    };
    let current_target = current.target.clone();

    // Deleting a branch an open merge request still uses as its source or
    // target would break that request; a merged/closed one does not count.
    let open = state.merge_requests.find_open_touching(repo_id, name).await.map_err(|e| {
        tracing::error!(error = %e, repo_id = %repo_id, branch = %name, "find_open_touching failed while deleting a branch");
        (StatusCode::INTERNAL_SERVER_ERROR, "failed to check open merge requests".to_string())
    })?;
    if let Some(mr) = open.first() {
        return Err((
            StatusCode::CONFLICT,
            format!("branch {name:?} is used by open merge request {}; close or merge it first", mr.id),
        ));
    }

    let update = branch_protection::RefUpdate { old: current_target.to_string(), new: ZERO_OID.to_string(), refname: refname.clone() };
    match branch_protection::evaluate_ref_updates(state, repo_id, subject, std::slice::from_ref(&update), None).await {
        Ok(RefUpdateDecision::Allowed) => {}
        Ok(RefUpdateDecision::Denied(rejection)) => {
            return Err((StatusCode::FORBIDDEN, format!("branch protection: {} matches protected pattern {:?}; admin required", rejection.refname, rejection.pattern)));
        }
        Err(e) => {
            tracing::error!(error = %e, repo_id = %repo_id, "failed to evaluate branch protection for delete_branch");
            return Err((StatusCode::INTERNAL_SERVER_ERROR, "failed to evaluate branch protection".to_string()));
        }
    }

    let _ref_lock = metadata::ref_lock::acquire(&state.db_pool, repo_id.as_uuid()).await.map_err(|error| {
        tracing::error!(error = %error, repo_id = %repo_id, "failed to lock repository refs");
        (StatusCode::SERVICE_UNAVAILABLE, "cannot serialize repository ref update".to_string())
    })?;
    let zero = common::Oid::new(ZERO_OID).expect("ZERO_OID is a constant, always valid hex");
    let deleted_oid = current_target.to_string();
    state.git_backend.update_ref(repo_id, &refname, current_target, zero).await.map_err(|e| {
        tracing::error!(error = %e, repo_id = %repo_id, branch = %name, "update_ref failed for delete_branch");
        (StatusCode::INTERNAL_SERVER_ERROR, "failed to delete branch".to_string())
    })?;
    if let Err(error) = refs::mirror_transaction(&state.db_pool, repo_id.as_uuid(), &[(deleted_oid, ZERO_OID.into(), refname.clone())]).await {
        tracing::error!(error = %error, repo_id = %repo_id, branch = %refname, "branch deleted but ref continuity mirror failed");
    }
    tracing::info!(actor = %subject, repo_id = %repo_id, branch = %name, "branch deleted");
    Ok(())
}
