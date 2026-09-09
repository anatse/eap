//! Org CRUD API (P1-4, `P1-T3a`, `ARCHITECTURE.md` §4.4a): create, read,
//! move, rename, and (backlog item 3) delete nodes in the org tree.
//!
//! **P1-5 closes this module's tracked "no auth check" gap.** Every route
//! authenticates, and each one names the action it needs on the node it
//! touches:
//!
//! | route | requires |
//! |---|---|
//! | `GET /orgs/{id}` (+ `/descendants`, `/ancestors`) | `read` on the org |
//! | `POST /orgs` with a `parent_id` | `admin` on the parent |
//! | `POST /orgs` with no `parent_id` (a **root** org) | authentication only |
//! | `POST /orgs/{id}/move` | `admin` on the org **and** on the new parent; `parent_id` must not be null (see Finding 8 below) |
//! | `PATCH /orgs/{id}` (name, and/or rename via `slug`, and/or the "Project" fields `kind`/`architecture_doc` — `PatchOrgRequest`'s own doc) | `admin` on the org |
//! | `DELETE /orgs/{id}` | `admin` on the org; refused (`409`) with children, repositories (directly under it, or — since 2026-09-10 — registered to it as a System via `system_repository`, which lives on a repository under a completely different org), or if the node is itself synthetic — see [`OrganizationRepository::delete_organization`](metadata::OrganizationRepository::delete_organization)'s own doc |
//!
//! **Cross-architecture review Finding 8 (2026-07-28), resolved 2026-07-29
//! — moving a node to the root is forbidden outright.** The original
//! `move_org` only checked `admin` on the *new* parent when one was given,
//! never `grant` (let alone anything) on the node's *current* parent — so
//! `{"parent_id": null}` let a `Maintainer` (who holds `admin` but
//! deliberately not `grant`) unilaterally detach a subtree from its owning
//! org, sometimes into a new root with no principal able to administer it
//! at all (P1-4 exposes no delete, and a detached root has no ancestor to
//! inherit a grant from). The user's call: rather than invent a third
//! governance rule (require `grant` to detach vs. auto-grant `Owner` on
//! detach), moving to the root is simply not an operation this API
//! performs — a root org can only ever be minted by [`create_org`]'s own
//! bootstrap path, which is what actually makes a fresh root governable
//! (the auto-`Owner` grant below).
//!
//! **Why creating a *root* org is open to any authenticated caller, and
//! why the creator is auto-granted `Owner` on it.** A root org has no
//! ancestor, so there is no node on which anyone could hold a grant that
//! would authorize its creation — a strict rule here would make the whole
//! authorization system unbootstrappable (no org could ever be created, so
//! no binding could ever exist). The two honest options were a
//! platform-superuser concept (a second, parallel authority outside the org
//! tree — a bigger design decision than this task should make unilaterally)
//! or GitLab's model: anyone may create a top-level group and owns what
//! they create. This takes the second, and the auto-`Owner` binding is what
//! makes it a *closed* system rather than an open one — the creator, and
//! only the creator, can act inside the new tree until they grant someone
//! else in.
//!
//! **Delete (backlog item 3) refuses rather than cascades or reparents.**
//! P1-4 deliberately left this unbuilt pending a real design decision;
//! the user's call, made now: a delete never silently destroys a subtree
//! or orphans a repository. `delete_org` is a thin route wrapper —
//! `OrganizationRepository::delete_organization`'s own doc lists exactly
//! what it refuses and why (a child org, a repository still pointing at
//! it via `org_id`, or the node being a synthetic per-repo node), each as
//! `409 Conflict`, not a bare cascade.

use crate::authn;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    Json,
};
use common::{Error, OrgId, OrgSlug};
use metadata::{Effect, OrgKind, Organization, Role};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Parses the `kind` string of a `PATCH /orgs/{id}` request -- an unknown
/// kind is the caller's mistake, not ours, so it must surface as `400`,
/// not fall through to `update_project_fields`' own `Error::Other` path
/// (which `error_response` maps to `500`). Same shape as
/// `agent_tasks::parse_priority`.
// Deliberate: see authn.rs's own note on this idiom.
#[allow(clippy::result_large_err)]
fn parse_kind(s: &str) -> Result<OrgKind, axum::response::Response> {
    OrgKind::parse(s).map_err(|_| (StatusCode::BAD_REQUEST, format!("kind must be one of ORGANIZATION/GROUP/SYSTEM, got {s:?}")).into_response())
}

#[derive(Debug, Deserialize)]
pub struct CreateOrgRequest {
    pub name: String,
    pub slug: String,
    #[serde(default)]
    pub parent_id: Option<Uuid>,
}

#[derive(Debug, Deserialize)]
pub struct MoveOrgRequest {
    #[serde(default)]
    pub parent_id: Option<Uuid>,
}

/// `PATCH /orgs/{id}` — every field optional and independently
/// applicable, same "multiple optional fields, apply whichever were
/// sent" shape `repos::PatchRepoRequest` already established, generalized
/// from the old rename-only `RenameOrgRequest`.
#[derive(Debug, Deserialize, Default)]
pub struct PatchOrgRequest {
    /// Backlog item 5: the org's real display `name` -- until this field
    /// existed, nothing in this API could change it at all
    /// (`organization.name` has existed since `0007-organization.sql`,
    /// but no route ever wrote to it after creation). Validated
    /// (non-empty after trimming, a sane max length) by
    /// [`validate_org_name`] -- an invalid value is a `400`, same
    /// "caller's mistake, not ours" split `parse_kind` already
    /// established for `kind`.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub slug: Option<String>,
    /// "Наброски" idea #1 (`tasks/impr_and_errors.md`), typed per Phase 9
    /// decision D1: `ORGANIZATION` (plain), `GROUP` (a department/grouping
    /// level), or `SYSTEM` (a node that owns specs — `Organization::kind`'s
    /// own doc). A pure UI/navigation marker, never consulted by
    /// authorization. An unknown string is a `400`, not a `500` — see
    /// `parse_kind`.
    #[serde(default)]
    pub kind: Option<String>,
    /// The project architecture doc. Present-and-non-empty sets it;
    /// present-and-**empty** (`""`) clears it back to `None`; absent
    /// leaves whatever is already stored untouched — the same
    /// "an empty string is how you clear a free-text field over a PATCH
    /// that also needs to distinguish 'not sent'" convention, chosen
    /// over a nested-`Option` field since nothing else in this codebase's
    /// PATCH handlers needed the extra ceremony yet.
    #[serde(default)]
    pub architecture_doc: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct OrgResponse {
    pub id: Uuid,
    pub parent_id: Option<Uuid>,
    pub name: String,
    pub slug: String,
    pub path: String,
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub architecture_doc: Option<String>,
}

impl From<Organization> for OrgResponse {
    fn from(org: Organization) -> Self {
        Self {
            id: org.id.as_uuid(),
            parent_id: org.parent_id.map(|p| p.as_uuid()),
            name: org.name,
            slug: org.slug.to_string(),
            path: org.path,
            kind: org.kind.as_str(),
            architecture_doc: org.architecture_doc,
        }
    }
}

fn error_response(e: Error) -> axum::response::Response {
    match e {
        Error::NotFound(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
        Error::InvalidInput(msg) => (StatusCode::BAD_REQUEST, msg).into_response(),
        // Backlog item 5: a rename that collides with a sibling's slug
        // (or, item 3, a delete this module itself refuses -- see
        // `delete_org`) used to fall through to the catch-all `500`
        // below. `Error::Conflict` already exists in `common` for
        // exactly this "well-formed, authorized, but the resource's
        // current state rules it out" shape -- it just had no handler
        // here yet.
        Error::Conflict(msg) => (StatusCode::CONFLICT, msg).into_response(),
        other => {
            tracing::error!(error = %other, "org API request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

/// Validates the `name` string of a `PATCH /orgs/{id}` request the same
/// way `parse_kind` validates `kind` -- a caller mistake (empty after
/// trimming, absurdly long) is a `400`, never allowed to reach
/// `OrganizationRepository::set_name` and surface as something else.
/// 255 matches no particular schema constraint (`organization.name` is
/// unbounded `TEXT`) -- picked as a sane display-name ceiling, the same
/// kind of caller-side sanity bound `OrgSlug`'s own charset check is for
/// `slug`.
// Deliberate: see authn.rs's own note on this idiom.
#[allow(clippy::result_large_err)]
fn validate_org_name(raw: String) -> Result<String, axum::response::Response> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "organization name must not be empty").into_response());
    }
    if trimmed.chars().count() > 255 {
        return Err((StatusCode::BAD_REQUEST, "organization name must be at most 255 characters").into_response());
    }
    Ok(trimmed.to_string())
}

/// Authenticates, then requires `action` on org `id`. The one place every
/// org route's gate is written, so a new route can't quietly ship without
/// one.
// Deliberate: see authn.rs's own note on this idiom.
#[allow(clippy::result_large_err)]
pub(crate) async fn authorize(
    state: &AppState,
    headers: &HeaderMap,
    id: OrgId,
    action: Action,
) -> Result<auth::Claims, axum::response::Response> {
    let claims = authn::authenticate(state, headers).await?;
    state
        .authorizer
        .enforce(&claims, Resource::Organization(id), action)
        .await
        .map_err(authn::forbidden)?;
    Ok(claims)
}

pub async fn create_org(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CreateOrgRequest>,
) -> impl IntoResponse {
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let parent_id = req.parent_id.map(OrgId::new);
    // A sub-org needs `admin` on its parent. A root org has no parent to
    // check — see the module doc for why that is open, and why the
    // auto-`Owner` binding below is what keeps it from being a hole.
    if let Some(parent_id) = parent_id {
        if let Err(e) = state.authorizer.enforce(&claims, Resource::Organization(parent_id), Action::Admin).await {
            return authn::forbidden(e);
        }
    }

    let slug = match OrgSlug::new(req.slug) {
        Ok(slug) => slug,
        Err(e) => return error_response(e),
    };
    let id = OrgId::generate();
    let org = match state.organizations.create_organization(id, parent_id, &req.name, slug).await {
        Ok(org) => org,
        Err(e) => return error_response(e),
    };

    if parent_id.is_none() {
        // The bootstrap grant. Without it a freshly created root org would
        // be one no one — including its creator — could do anything in.
        if let Err(e) = state
            .role_bindings
            .create_binding(Uuid::new_v4(), id, &claims.subject, Role::Owner, Effect::Allow)
            .await
        {
            // The org exists but nobody owns it: worth shouting about,
            // because it is unusable and (deliberately, per P1-4) not
            // deletable through the API either.
            tracing::error!(error = %e, org_id = %id, subject = %claims.subject,
                "created a root org but failed to grant its creator Owner");
            return error_response(e);
        }
        // P1-6: a brand-new authorizer instance would pick this up anyway,
        // but *this* process's already-running authorizer has no reason to
        // know a binding just appeared under a node it never saw before.
        crate::policy_relay::notify_policy_changed(state.authorizer.as_ref(), &state.event_producer, &org.path)
            .await;
    }

    (StatusCode::CREATED, Json(OrgResponse::from(org))).into_response()
}

/// `GET /orgs` (UI-3a) — every root org the caller may `Read`, casbin-
/// re-checked per org, the same "ACL-filter at the query boundary" shape
/// `repos::list_repos` (UI-1a) and `search_api::search_commits` (P3-5)
/// already established. The org tree's own entry point: a UI can't call
/// `list_descendants`/`list_ancestors` without already knowing an org id,
/// and nothing before this let a caller discover one from scratch.
/// NF-8 (`tasks/new_features_plan.md`): both fields default to this
/// route's own original behavior (`action=read`, roots only) -- `Option`/
/// `#[serde(default)]` throughout, the same "a required query field
/// would fail extraction before this handler's own auth check runs"
/// reasoning `history::CommitLogQuery`'s own doc already established,
/// so an unauthenticated caller still gets a real 401, not a 400 from
/// query parsing first.
#[derive(Debug, Deserialize)]
pub struct ListOrgsQuery {
    /// Which [`Action`] to filter by. A caller building a "pick an org
    /// to create a repo in" dropdown needs `admin` here -- `POST /repos`
    /// requires `admin` on the chosen org, not merely `read` -- or a
    /// naive dropdown 403s on submit for any org the caller can see but
    /// not administer.
    #[serde(default)]
    pub action: Option<String>,
    /// `true` returns every org at any depth, not only roots -- a
    /// caller who is `admin` on a *sub*-org, never a root, otherwise has
    /// no way to discover it exists at all.
    #[serde(default)]
    pub flat: bool,
}

pub async fn list_orgs(State(state): State<AppState>, headers: HeaderMap, Query(query): Query<ListOrgsQuery>) -> impl IntoResponse {
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    let action = match query.action.as_deref() {
        Some(s) => match Action::parse(s) {
            Some(action) => action,
            None => return error_response(Error::InvalidInput(format!("unknown action {s:?} (expected read, write, admin, or grant)"))),
        },
        None => Action::Read,
    };

    let candidates = if query.flat {
        state.organizations.list_all_organizations().await
    } else {
        state.organizations.list_root_organizations().await
    };
    let candidates = match candidates {
        Ok(candidates) => candidates,
        Err(e) => return error_response(e),
    };

    let mut orgs = Vec::with_capacity(candidates.len());
    for org in candidates {
        if state.authorizer.enforce(&claims, Resource::Organization(org.id), action).await.is_ok() {
            orgs.push(OrgResponse::from(org));
        }
    }

    Json(orgs).into_response()
}

pub async fn get_org(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> impl IntoResponse {
    let id = OrgId::new(id);
    if let Err(response) = authorize(&state, &headers, id, Action::Read).await {
        return response;
    }
    match state.organizations.get_organization(id).await {
        Ok(org) => Json(OrgResponse::from(org)).into_response(),
        Err(e) => error_response(e),
    }
}

pub async fn list_descendants(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> impl IntoResponse {
    let id = OrgId::new(id);
    if let Err(response) = authorize(&state, &headers, id, Action::Read).await {
        return response;
    }
    match state.organizations.list_descendants(id).await {
        Ok(orgs) => Json(orgs.into_iter().map(OrgResponse::from).collect::<Vec<_>>()).into_response(),
        Err(e) => error_response(e),
    }
}

pub async fn list_ancestors(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> impl IntoResponse {
    let id = OrgId::new(id);
    if let Err(response) = authorize(&state, &headers, id, Action::Read).await {
        return response;
    }
    match state.organizations.list_ancestors(id).await {
        Ok(orgs) => Json(orgs.into_iter().map(OrgResponse::from).collect::<Vec<_>>()).into_response(),
        Err(e) => error_response(e),
    }
}

pub async fn move_org(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(req): Json<MoveOrgRequest>,
) -> impl IntoResponse {
    let id = OrgId::new(id);
    // **Both** ends of the move are checked. `admin` on the node being
    // moved is not enough on its own: re-parenting a subtree hands every
    // admin of the *new* parent authority over everything in it, so the
    // caller must already hold that authority rather than acquiring it by
    // the act of moving.
    let claims = match authorize(&state, &headers, id, Action::Admin).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    // Cross-architecture review Finding 8: moving a node to the root is
    // not an operation this API performs at all — see the module doc for
    // why. Checked after authorizing (a caller with no standing on `id`
    // learns "forbidden," not "here's a validation rule about an org you
    // can't touch anyway").
    let Some(new_parent) = req.parent_id.map(OrgId::new) else {
        return (
            StatusCode::BAD_REQUEST,
            "moving an organization to the root is not supported; only creating a new root organization can mint one",
        )
            .into_response();
    };
    if let Err(e) = state.authorizer.enforce(&claims, Resource::Organization(new_parent), Action::Admin).await {
        return authn::forbidden(e);
    }
    // P1-6: a move changes `organization.path`, the exact string every
    // binding attached to this subtree gets baked into the cached policy
    // as — without invalidating *both* addresses, a binding directly on
    // this node (not just an inherited one) would silently stop matching
    // until the next reload. Verified for real while building the cache,
    // not assumed — see `crates/auth/tests/authz_matrix.rs`'s
    // `moving_a_node_keeps_a_binding_attached_directly_to_it_working`.
    let old_path = match state.organizations.get_organization(id).await {
        Ok(org) => org.path,
        Err(e) => return error_response(e),
    };
    match state.organizations.move_organization(id, Some(new_parent)).await {
        Ok(org) => {
            crate::policy_relay::notify_policy_changed(state.authorizer.as_ref(), &state.event_producer, &old_path)
                .await;
            crate::policy_relay::notify_policy_changed(state.authorizer.as_ref(), &state.event_producer, &org.path)
                .await;
            Json(OrgResponse::from(org)).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// Handles the display `name`, the pre-existing rename (via `slug`), and
/// the "Project" fields (`kind`/`architecture_doc`) in one PATCH, each
/// applied only if the caller actually sent it — see `PatchOrgRequest`'s
/// own doc.
pub async fn patch_org(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(req): Json<PatchOrgRequest>,
) -> impl IntoResponse {
    let id = OrgId::new(id);
    if let Err(response) = authorize(&state, &headers, id, Action::Admin).await {
        return response;
    }

    let mut current = match state.organizations.get_organization(id).await {
        Ok(org) => org,
        Err(e) => return error_response(e),
    };

    if let Some(raw_name) = req.name {
        let name = match validate_org_name(raw_name) {
            Ok(name) => name,
            Err(response) => return response,
        };
        // Unlike slug/move, the display name is never part of `path` --
        // no policy invalidation needed, same reasoning `architecture_doc`
        // below already relies on implicitly.
        current = match state.organizations.set_name(id, &name).await {
            Ok(org) => org,
            Err(e) => return error_response(e),
        };
    }

    if let Some(raw_slug) = req.slug {
        let slug = match OrgSlug::new(raw_slug) {
            Ok(slug) => slug,
            Err(e) => return error_response(e),
        };
        // P1-6: a rename changes this node's own path segment, so it
        // needs the same before-and-after invalidation a move does —
        // see `move_org`.
        let old_path = current.path.clone();
        current = match state.organizations.rename_organization(id, slug).await {
            Ok(org) => org,
            Err(e) => return error_response(e),
        };
        crate::policy_relay::notify_policy_changed(state.authorizer.as_ref(), &state.event_producer, &old_path).await;
        crate::policy_relay::notify_policy_changed(state.authorizer.as_ref(), &state.event_producer, &current.path)
            .await;
    }

    if req.kind.is_some() || req.architecture_doc.is_some() {
        let kind = match req.kind {
            Some(raw) => match parse_kind(&raw) {
                Ok(kind) => kind,
                Err(response) => return response,
            },
            None => current.kind,
        };
        let architecture_doc = match req.architecture_doc {
            Some(doc) if doc.is_empty() => None,
            Some(doc) => Some(doc),
            None => current.architecture_doc.clone(),
        };
        current = match state.organizations.update_project_fields(id, kind, architecture_doc.as_deref()).await {
            Ok(org) => org,
            Err(e) => return error_response(e),
        };
    }

    Json(OrgResponse::from(current)).into_response()
}

/// `DELETE /orgs/{id}` — backlog item 3. Requires `admin` on `id`, same
/// gate every other mutating org route uses. The real refusal logic
/// lives in `OrganizationRepository::delete_organization` (its own doc
/// lists exactly what it refuses and why) — this handler is a thin
/// wrapper: authorize, capture the path for cache invalidation (same
/// "a route mutation might leave the authorizer's cache holding stale
/// facts for this path" concern `repos::delete_repo` already handles for
/// a deleted repository), delete, invalidate.
pub async fn delete_org(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> impl IntoResponse {
    let id = OrgId::new(id);
    if let Err(response) = authorize(&state, &headers, id, Action::Admin).await {
        return response;
    }

    let path = match state.organizations.get_organization(id).await {
        Ok(org) => org.path,
        Err(e) => return error_response(e),
    };

    match state.organizations.delete_organization(id).await {
        Ok(()) => {
            crate::policy_relay::notify_policy_changed(state.authorizer.as_ref(), &state.event_producer, &path).await;
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => error_response(e),
    }
}
