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

    let mut branches = Vec::new();
    for r in refs.into_iter().filter(|r| r.name.starts_with("refs/heads/")) {
        let is_default = default_ref.as_deref() == Some(r.name.as_str());
        let (ahead, behind) = if is_default {
            (0, 0)
        } else if let Some(default_tip) = &default_tip {
            let ahead = match state.git_backend.commit_log(repo_id, Some(default_tip.clone()), r.target.clone()).await {
                Ok(commits) => commits.len() as i64,
                Err(e) => {
                    tracing::error!(error = %e, repo_id = %repo_id, r#ref = %r.name, "commit_log (ahead) failed while listing branches");
                    return (StatusCode::INTERNAL_SERVER_ERROR, "failed to compute ahead/behind").into_response();
                }
            };
            let behind = match state.git_backend.commit_log(repo_id, Some(r.target.clone()), default_tip.clone()).await {
                Ok(commits) => commits.len() as i64,
                Err(e) => {
                    tracing::error!(error = %e, repo_id = %repo_id, r#ref = %r.name, "commit_log (behind) failed while listing branches");
                    return (StatusCode::INTERNAL_SERVER_ERROR, "failed to compute ahead/behind").into_response();
                }
            };
            (ahead, behind)
        } else {
            (0, 0)
        };
        branches.push(BranchResponse { name: r.name, target: r.target.to_string(), is_default, ahead, behind });
    }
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

    let zero = match common::Oid::new(ZERO_OID) {
        Ok(oid) => oid,
        Err(_) => unreachable!("ZERO_OID is a constant, always valid hex"),
    };
    if let Err(e) = state.git_backend.update_ref(repo_id, &refname, zero, target.clone()).await {
        return match e {
            Error::InvalidInput(msg) => (StatusCode::BAD_REQUEST, msg).into_response(),
            other => {
                tracing::error!(error = %other, repo_id = %repo_id, branch = %req.name, "update_ref failed for create_branch");
                (StatusCode::INTERNAL_SERVER_ERROR, "failed to create branch").into_response()
            }
        };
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

    let refname = format!("refs/heads/{name}");
    let refs = match state.git_backend.list_refs(repo_id).await {
        Ok(refs) => refs,
        Err(e) => {
            tracing::error!(error = %e, repo_id = %repo_id, "list_refs failed while deleting a branch");
            return (StatusCode::INTERNAL_SERVER_ERROR, "failed to delete branch").into_response();
        }
    };
    let Some(current) = refs.iter().find(|r| r.name == refname) else {
        return (StatusCode::NOT_FOUND, format!("branch {name:?} not found")).into_response();
    };
    let current_target = current.target.clone();

    let update = branch_protection::RefUpdate { old: current_target.to_string(), new: ZERO_OID.to_string(), refname: refname.clone() };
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
            tracing::error!(error = %e, repo_id = %repo_id, "failed to evaluate branch protection for delete_branch");
            return (StatusCode::INTERNAL_SERVER_ERROR, "failed to evaluate branch protection").into_response();
        }
    }

    let zero = match common::Oid::new(ZERO_OID) {
        Ok(oid) => oid,
        Err(_) => unreachable!("ZERO_OID is a constant, always valid hex"),
    };
    if let Err(e) = state.git_backend.update_ref(repo_id, &refname, current_target, zero).await {
        tracing::error!(error = %e, repo_id = %repo_id, branch = %name, "update_ref failed for delete_branch");
        return (StatusCode::INTERNAL_SERVER_ERROR, "failed to delete branch").into_response();
    }

    tracing::info!(actor = %claims.subject, repo_id = %repo_id, branch = %name, "branch deleted");
    StatusCode::NO_CONTENT.into_response()
}
