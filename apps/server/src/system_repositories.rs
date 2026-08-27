//! `system_repository` REST API (Phase 9, task 9a-1, `tasks/phase-9-context.md`
//! decisions D12/D13/D18) — a System's explicit engineering *composition*,
//! **not** the `GET /repos?org_id=` *ownership* listing (`repos::list_repos`).
//! Deliberately a different shape and a different route: reusing
//! `/repos?org_id=` here would blur exactly the distinction this module
//! exists to keep sharp — see `metadata::system_repository`'s own module
//! doc for the full ownership-vs-composition argument.
//!
//! | route | requires |
//! |---|---|
//! | `GET /orgs/{id}/system-repositories` | `read` on the System **and**, per row, `read` on that repository (D18 — ACL-filtered, not a blanket list) |
//! | `POST /orgs/{id}/system-repositories` | `admin` on the System **and** `admin` on the repository being added (D18 — both, not either) |
//! | `DELETE /orgs/{id}/system-repositories/{repo_id}` | `admin` on the System only — removing a repo from a System takes nothing away from its owner |
//!
//! **D18, why `POST` needs `admin` on the repository too.** Direct
//! security consequence of D12: once a System can claim a repository
//! from anywhere in the org tree, membership must convey no authority on
//! its own, or it becomes a privilege-escalation path — an attacker with
//! `admin` on some System pulls a private repository they don't
//! otherwise control into that System's composition and sees it listed.
//! Requiring `admin` on the repository closes that: only someone who
//! already has standing on the repository can hand it to a System.
//!
//! **Every route 400s if `{id}` doesn't name a `kind = 'SYSTEM'` org
//! node.** Enforced here, in the handler — deliberately **not** a
//! database trigger (task 9a-1's own explicit instruction): invisible
//! machinery is worse than an explicit check a cold reader can see.

use crate::authn;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use auth::Claims;
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use common::{Error, OrgId, RepoId};
use metadata::{SystemRepository, SystemRepositoryRole};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

fn error_response(e: Error) -> Response {
    match e {
        Error::NotFound(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
        Error::InvalidInput(msg) => (StatusCode::BAD_REQUEST, msg).into_response(),
        other => {
            tracing::error!(error = %other, "system-repository API request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

/// Parses the `role` string of a `POST` request — an unknown role is the
/// caller's mistake, not ours, so it must surface as `400`. Same shape
/// as `orgs::parse_kind`/`agent_tasks::parse_priority`.
#[allow(clippy::result_large_err)]
fn parse_role(s: &str) -> Result<SystemRepositoryRole, Response> {
    SystemRepositoryRole::parse(s).map_err(|_| {
        (
            StatusCode::BAD_REQUEST,
            format!("role must be one of SPEC/IMPLEMENTATION/INFRASTRUCTURE/DOCUMENTATION/TEST/SDK/OTHER, got {s:?}"),
        )
            .into_response()
    })
}

/// Authenticates, then confirms `id` names a real, `kind = 'SYSTEM'` org
/// node before checking `action` on it — every route in this module
/// shares exactly this gate, so a new one can't quietly skip the kind
/// check. `action` is checked *after* the kind check: a caller poking a
/// non-System node with no standing on it at all still learns "this
/// isn't a System" rather than an unrelated 403, matching this
/// module's own DoD (a non-SYSTEM node in the path is a 400, full stop).
///
/// **`Box<Response>`, not the bare `Response` every sibling `authorize`
/// helper elsewhere in this crate returns** (`orgs::authorize`,
/// `repo_role_bindings::authorize`, etc.) — those are pre-existing,
/// accepted `clippy::result_large_err` debt (the workspace's own
/// unchanging baseline of 16). A 17th warning is real, fixable debt this
/// task introduces fresh, so it gets a real fix instead of joining that
/// baseline: `axum::response::Response` is the large `Err` payload
/// clippy is flagging, and `Box<T>`'s blanket `From<T>` impl means every
/// `?`/`map_err` below still reads the same, only the return type
/// changed. Per `IMPLEMENTATION_PRINCIPLES.md` §4a: fix a real warning
/// for real, don't `#[allow]` it away.
async fn authorize_system(state: &AppState, headers: &HeaderMap, id: OrgId, action: Action) -> Result<Claims, Box<Response>> {
    let claims = authn::authenticate(state, headers).await?;
    let org = state.organizations.get_organization(id).await.map_err(|e| Box::new(error_response(e)))?;
    if org.kind != metadata::OrgKind::System {
        return Err(Box::new(
            (
                StatusCode::BAD_REQUEST,
                format!("org {id} is not a System (kind = {:?}) -- system-repositories only apply to a SYSTEM node", org.kind.as_str()),
            )
                .into_response(),
        ));
    }
    state.authorizer.enforce(&claims, Resource::Organization(id), action).await.map_err(|e| Box::new(authn::forbidden(e)))?;
    Ok(claims)
}

#[derive(Debug, Serialize)]
pub struct SystemRepositoryResponse {
    pub system_id: Uuid,
    pub repo_id: Uuid,
    pub role: &'static str,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

impl From<SystemRepository> for SystemRepositoryResponse {
    fn from(m: SystemRepository) -> Self {
        Self { system_id: m.system_id.as_uuid(), repo_id: m.repo_id.as_uuid(), role: m.role.as_str(), created_at: m.created_at }
    }
}

#[derive(Debug, Deserialize)]
pub struct AddSystemRepositoryRequest {
    pub repo_id: Uuid,
    pub role: String,
}

/// `GET /orgs/{id}/system-repositories` — every repository this System
/// is composed of that the caller may individually `Read`. **D18: a
/// member repository the caller cannot read is silently absent from the
/// response, not a 403 for the whole call** — the same per-item
/// `enforce`-then-skip shape `repos::list_repos` and `crates/agentgw`'s
/// own `list_repositories` MCP tool already established, reused rather
/// than re-invented so this route inherits that same, already-tested
/// filtering behavior.
pub async fn list_system_repositories(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Response {
    let system_id = OrgId::new(id);
    let claims = match authorize_system(&state, &headers, system_id, Action::Read).await {
        Ok(claims) => claims,
        Err(response) => return *response,
    };

    let members = match state.system_repositories.list_for_system(system_id).await {
        Ok(members) => members,
        Err(e) => return error_response(e),
    };

    let mut visible = Vec::with_capacity(members.len());
    for member in members {
        if state.authorizer.enforce(&claims, Resource::Repository(member.repo_id), Action::Read).await.is_ok() {
            visible.push(SystemRepositoryResponse::from(member));
        }
    }

    Json(visible).into_response()
}

/// `POST /orgs/{id}/system-repositories` — see the module doc's D18
/// paragraph for why this needs `admin` on *both* the System and the
/// repository being added.
pub async fn add_system_repository(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(req): Json<AddSystemRepositoryRequest>,
) -> Response {
    let system_id = OrgId::new(id);
    let claims = match authorize_system(&state, &headers, system_id, Action::Admin).await {
        Ok(claims) => claims,
        Err(response) => return *response,
    };

    let repo_id = RepoId::new(req.repo_id);
    // D18's whole point: membership must not be mintable by someone with
    // no standing on the repository itself.
    if let Err(e) = state.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Admin).await {
        return authn::forbidden(e);
    }

    let role = match parse_role(&req.role) {
        Ok(role) => role,
        Err(response) => return response,
    };

    // Pre-checked, the same "look before inserting so a duplicate reads
    // as a clean 409, not a raw constraint-violation string" idiom
    // `releases::create_release`'s own `get_by_tag` check already
    // establishes -- both `0064`'s constraints (the PK, and D14's
    // partial unique index) would otherwise surface through `add` as an
    // undifferentiated `Error::Other`.
    let existing = match state.system_repositories.list_for_system(system_id).await {
        Ok(existing) => existing,
        Err(e) => return error_response(e),
    };
    if existing.iter().any(|m| m.repo_id == repo_id) {
        return (StatusCode::CONFLICT, "this repository is already a member of this system").into_response();
    }
    if role == SystemRepositoryRole::Spec && existing.iter().any(|m| m.role == SystemRepositoryRole::Spec) {
        return (StatusCode::CONFLICT, "this system already has a SPEC repository (D14: at most one)").into_response();
    }

    match state.system_repositories.add(system_id, repo_id, role).await {
        Ok(member) => {
            tracing::info!(actor = %claims.subject, system_id = %system_id, repo_id = %repo_id, role = role.as_str(), "repository added to system composition");
            (StatusCode::CREATED, Json(SystemRepositoryResponse::from(member))).into_response()
        }
        Err(e) => error_response(e),
    }
}

/// `DELETE /orgs/{id}/system-repositories/{repo_id}` — `admin` on the
/// System alone. Removing a repository from a System's composition
/// takes nothing away from whoever actually owns/administers that
/// repository, so no second check is needed here (unlike `POST`).
pub async fn remove_system_repository(State(state): State<AppState>, headers: HeaderMap, Path((id, repo_id)): Path<(Uuid, Uuid)>) -> Response {
    let system_id = OrgId::new(id);
    let claims = match authorize_system(&state, &headers, system_id, Action::Admin).await {
        Ok(claims) => claims,
        Err(response) => return *response,
    };

    let repo_id = RepoId::new(repo_id);
    match state.system_repositories.remove(system_id, repo_id).await {
        Ok(()) => {
            tracing::info!(actor = %claims.subject, system_id = %system_id, repo_id = %repo_id, "repository removed from system composition");
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => error_response(e),
    }
}
