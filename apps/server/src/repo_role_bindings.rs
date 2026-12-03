//! `POST/GET/DELETE /repos/{id}/role-bindings` (NF-25) — the repo-scoped
//! sibling of `role_bindings.rs`'s org routes, over the *same* underlying
//! `org_role_binding` table and `RoleBindingRepository`: a repo-scoped
//! binding is stored as an ordinary binding whose `org_id` points at the
//! repository's own synthetic node (`organization.repo_id`,
//! `OrganizationRepository::get_or_create_repo_node`) rather than a real
//! org. See `db/changelogs/0039-repo-scoped-role-binding.sql`'s own doc
//! for why that design needs no new authorization dimension at all.
//!
//! | route | requires |
//! |---|---|
//! | `GET /repos/{id}/role-bindings` | `admin` on the repository |
//! | `POST /repos/{id}/role-bindings` | `grant` on the repository |
//! | `DELETE /repos/{id}/role-bindings/{binding_id}` | `grant` on the repository |
//! | `GET /repos/{id}/permissions` | `admin` on the repository |
//!
//! Same admin-reads/grant-writes split `role_bindings.rs` already
//! documents, one level down. `GET .../permissions` (UI-18) is a
//! different read from `GET .../role-bindings`: the latter lists only
//! bindings stored *directly* on this repo's own synthetic node; the
//! former resolves the *effective* picture across the whole ancestor
//! chain plus the repo's own node — "who can reach this repo and why."

use crate::authn;
use crate::role_bindings::{error_response, CreateRoleBindingRequest, RoleBindingResponse};
use crate::state::AppState;
use auth::authz::{Action, Resource};
use auth::Claims;
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use common::RepoId;
use metadata::{Effect, Role};
use uuid::Uuid;

/// Authenticates, then requires `action` on repository `id` — the repo
/// equivalent of `orgs::authorize`.
// Deliberate: see authn.rs's own note on this idiom.
#[allow(clippy::result_large_err)]
async fn authorize(state: &AppState, headers: &HeaderMap, id: RepoId, action: Action) -> Result<Claims, Response> {
    let claims = authn::authenticate(state, headers).await?;
    state.authorizer.enforce(&claims, Resource::Repository(id), action).await.map_err(authn::forbidden)?;
    Ok(claims)
}

pub async fn list_bindings(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Admin).await {
        return response;
    }
    // No node yet means no repo-scoped binding has ever been created for
    // this repo -- a real, ordinary state (most repos), not an error.
    let node = match state.organizations.find_repo_node(repo_id).await {
        Ok(node) => node,
        Err(e) => return error_response(e),
    };
    let Some(node) = node else {
        return Json(Vec::<RoleBindingResponse>::new()).into_response();
    };
    match state.role_bindings.list_bindings_at(node.id).await {
        Ok(bindings) => Json(bindings.into_iter().map(RoleBindingResponse::from).collect::<Vec<_>>()).into_response(),
        Err(e) => error_response(e),
    }
}

pub async fn create_binding(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(req): Json<CreateRoleBindingRequest>,
) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Grant).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    let repository = match state.metadata.get_repository(repo_id).await {
        Ok(r) => r,
        Err(e) => return error_response(e),
    };
    let Some(org_id) = repository.org_id else {
        return (StatusCode::BAD_REQUEST, "cannot bind roles on an org-less repository -- assign it to an organization first")
            .into_response();
    };

    let role = match Role::parse(&req.role) {
        Ok(role) => role,
        Err(e) => return error_response(e),
    };
    let effect = match Effect::parse(req.effect.as_deref().unwrap_or("allow")) {
        Ok(effect) => effect,
        Err(e) => return error_response(e),
    };

    let node = match state.organizations.get_or_create_repo_node(repo_id, common::OrgId::new(org_id)).await {
        Ok(node) => node,
        Err(e) => return error_response(e),
    };

    match state.role_bindings.create_binding(Uuid::new_v4(), node.id, &req.subject, role, effect).await {
        Ok(binding) => {
            tracing::info!(
                actor = %claims.subject, repo_id = %repo_id, subject = %binding.subject,
                role = %binding.role, effect = %binding.effect, "repo-scoped role binding created"
            );
            // Invalidate at the repo's *real* org path, not the (deeper)
            // synthetic node's own path -- `Authorizer::invalidate` purges
            // cache entries whose own resolved path is at-or-*below* the
            // path given, and `CasbinAuthorizer::resource_facts_of` may
            // already hold a stale `Resource::Repository(repo_id) ->
            // {org_path: <the real org's path>}` entry from *before* this
            // node existed (any earlier `enforce` call against this repo).
            // That entry's path is an *ancestor* of the node's own path,
            // so invalidating at the node's path would never reach it —
            // found by hand: a real end-to-end test granted access and
            // then still got 403 on the very next request.
            match state.organizations.get_organization(common::OrgId::new(org_id)).await {
                Ok(real_org) => {
                    crate::policy_relay::notify_policy_changed(state.authorizer.as_ref(), &state.event_producer, &real_org.path)
                        .await;
                }
                Err(e) => tracing::error!(error = %e, repo_id = %repo_id, "failed to resolve the real org path for cache invalidation after a repo-scoped binding write"),
            }
            (StatusCode::CREATED, Json(RoleBindingResponse::from(binding))).into_response()
        }
        Err(e) => error_response(e),
    }
}

pub async fn delete_binding(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, binding_id)): Path<(Uuid, Uuid)>,
) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authorize(&state, &headers, repo_id, Action::Grant).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    let node = match state.organizations.find_repo_node(repo_id).await {
        Ok(Some(node)) => node,
        Ok(None) => return (StatusCode::NOT_FOUND, "no such role binding on this repository").into_response(),
        Err(e) => return error_response(e),
    };

    // Same reasoning as `role_bindings::delete_binding`: `binding_id` is a
    // global PK, so confirm it actually belongs to *this* repo's node
    // before deleting -- otherwise `grant` on any repository could revoke
    // a binding anywhere by id alone.
    let bindings = match state.role_bindings.list_bindings_at(node.id).await {
        Ok(bindings) => bindings,
        Err(e) => return error_response(e),
    };
    if !bindings.iter().any(|b| b.id == binding_id) {
        return (StatusCode::NOT_FOUND, "no such role binding on this repository").into_response();
    }

    match state.role_bindings.delete_binding(binding_id).await {
        Ok(()) => {
            tracing::info!(actor = %claims.subject, repo_id = %repo_id, binding_id = %binding_id, "repo-scoped role binding deleted");
            // The repo's real org path, not the (deeper) node's own --
            // see `create_binding`'s identical note for why: the stale
            // cache entry `invalidate` needs to reach is keyed at the
            // real org's own (shallower) path. `node.parent_id` is always
            // `Some` for a repo node (`organization_repo_node_has_parent`).
            match node.parent_id {
                Some(real_org_id) => match state.organizations.get_organization(real_org_id).await {
                    Ok(real_org) => {
                        crate::policy_relay::notify_policy_changed(state.authorizer.as_ref(), &state.event_producer, &real_org.path)
                            .await;
                    }
                    Err(e) => tracing::error!(error = %e, repo_id = %repo_id, "failed to resolve the real org path for cache invalidation after a repo-scoped binding delete"),
                },
                None => tracing::error!(repo_id = %repo_id, "a repo role-binding node had no parent_id -- should be unreachable"),
            }
            // Cheap, atomic no-op if other bindings remain -- see its own
            // doc for why this doesn't need its own "is it empty" query.
            if let Err(e) = state.organizations.delete_repo_node_if_no_bindings_remain(repo_id).await {
                tracing::warn!(error = %e, repo_id = %repo_id, "failed to clean up an emptied repo role-binding node (non-fatal)");
            }
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => error_response(e),
    }
}

#[derive(serde::Serialize)]
pub struct PermissionResponse {
    pub subject: String,
    pub role: String,
    pub effect: String,
    pub org_path: String,
    /// "repo" (bound directly on this repository's own synthetic node,
    /// NF-25), "org" (bound directly at the repository's own containing
    /// org), or "inherited" (bound at some ancestor further up the
    /// tree) — resolved here, not left for the frontend to guess from
    /// `org_path` alone, since that would mean duplicating the exact
    /// same "is this the repo's synthetic node" comparison
    /// `find_repo_node` already answers.
    pub scope: &'static str,
}

/// `GET /repos/{id}/permissions` (UI-18) — "who can reach this repo and
/// why," resolved: every binding that actually applies here, most-
/// specific-first (`MetadataRepository::list_permissions`, extended by
/// NF-25 to include the repo's own synthetic-node bindings), each
/// labeled with *where* it was granted. This is the view UI-18's own DoD
/// names as the actual deliverable — the raw binding tables alone answer
/// nothing a human looking at "can Bob push here" can use directly.
pub async fn list_permissions(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Response {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Admin).await {
        return response;
    }

    let repository = match state.metadata.get_repository(repo_id).await {
        Ok(r) => r,
        Err(e) => return error_response(e),
    };
    let own_org_path = match repository.org_id {
        Some(org_id) => match state.organizations.get_organization(common::OrgId::new(org_id)).await {
            Ok(org) => Some(org.path),
            Err(e) => return error_response(e),
        },
        None => None,
    };
    let repo_node_path = match state.organizations.find_repo_node(repo_id).await {
        Ok(node) => node.map(|n| n.path),
        Err(e) => return error_response(e),
    };

    match state.metadata.list_permissions(repo_id).await {
        Ok(perms) => {
            let responses: Vec<PermissionResponse> = perms
                .into_iter()
                .map(|p| {
                    let scope = if Some(&p.org_path) == repo_node_path.as_ref() {
                        "repo"
                    } else if Some(&p.org_path) == own_org_path.as_ref() {
                        "org"
                    } else {
                        "inherited"
                    };
                    PermissionResponse { subject: p.subject, role: p.role.to_string(), effect: p.effect.to_string(), org_path: p.org_path, scope }
                })
                .collect();
            Json(responses).into_response()
        }
        Err(e) => error_response(e),
    }
}
