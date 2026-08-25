//! `GET /repos/{id}/architecture` (task 8a-7, `ARCHITECTURE.md` §4.14,
//! plan §2.2's three-tier read). Reads the stored projection
//! (`architecture::ArchitectureStore::get_model`, not a fresh git parse
//! — the whole point of `8a-5`'s projection is that a read never touches
//! git) and applies the two tiers this route actually surfaces:
//!
//! | tier | requires | this route's own behavior on denial |
//! |---|---|---|
//! | shape (element names, the relation graph) | `read` on the model's own project node | the whole request 403s — `1a-R3` |
//! | one binding's own repo name + path glob | `read` on *that* specific repository | that one binding's `repo`/`path_glob` come back `null`, `visible: false` — the element itself, and the fact that it has *a* binding, stays; `1a-R1`/`1a-R2`, plan §8.10 |
//!
//! **Tier 3 (deployment `address`/`deployed_version`, plan §2.2's third
//! row) has no data to gate yet** — `deployment_unit` isn't built until
//! `8c`. [`any_repo_readable`] exists and is tested (`S-28`: "the rule is
//! new, the mechanism is old") so the *mechanism* — read on at least one
//! of an element's bound repos — is ready for whichever future route
//! needs it, without this route calling it on nothing.
//!
//! **A caller with an org-less source repo** (`arch_source.org_id IS
//! NULL` — the repo had no org at import time, per `8a-5`'s own import
//! path, which never requires one) has no project node to check tier 1
//! against; falls back to `read` on the source repository itself, the
//! same `Decision::AllowedUnscoped` Phase-0 default `Authorizer::enforce`
//! already applies to any org-less resource.
//!
//! **`S-29`** ("the UI, this route, and `locate_component` apply the
//! same visibility rule") holds by construction today, not by a second
//! implementation staying in sync with this one: [`binding_is_visible`]
//! and [`any_repo_readable`] are the only code that ever decides binding/
//! deployment visibility, and nothing else exists yet to diverge from
//! them — `crates/agentgw`'s own `locate_component` and a future UI page
//! are expected to call these same functions once they're built, not
//! reimplement the check (see `tasks/phase-8-context.md`'s 2026-08-25
//! entry for why this is recorded as a real, revisit-worthy expectation
//! rather than something enforced by any test today).

use crate::authn;
use crate::role_bindings::error_response;
use crate::state::AppState;
use auth::authz::{Action, Resource};
use auth::Claims;
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use common::{OrgId, RepoId, RepoPath};
use serde::Serialize;
use uuid::Uuid;

#[derive(Debug, Serialize)]
pub struct BindingResponse {
    pub visible: bool,
    pub repo: Option<String>,
    pub path_glob: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ElementResponse {
    pub name: String,
    pub kind: architecture::ElementKind,
    pub parent: Option<String>,
    pub bindings: Vec<BindingResponse>,
}

#[derive(Debug, Serialize)]
pub struct RelationResponse {
    pub from: String,
    pub to: String,
    pub kind: Option<String>,
}

/// Task 8b: one `architecture::DiagramNode`, plus its own `node_href`
/// (task 8a-6) — an internal `#arch-node-{id}` anchor, never a link into
/// code (that's `ElementResponse::bindings`' own job, already gated by
/// tier 2). `element_name` is what the frontend matches a clicked node
/// back to its own entry in `ArchitectureResponse::elements`.
#[derive(Debug, Serialize)]
pub struct DiagramNodeResponse {
    pub id: String,
    pub href: String,
    pub element_name: String,
}

#[derive(Debug, Serialize)]
pub struct DiagramResponse {
    pub mermaid_source: String,
    pub nodes: Vec<DiagramNodeResponse>,
}

#[derive(Debug, Serialize)]
pub struct ArchitectureResponse {
    pub source_sha: String,
    pub parse_error: Option<String>,
    pub elements: Vec<ElementResponse>,
    pub relations: Vec<RelationResponse>,
    pub diagram: DiagramResponse,
}

/// Tier 1: `read` on the model's own project node, or — for an org-less
/// source repo — `read` on the source repository itself (see this
/// module's own doc for why).
///
/// `Result<(), Response>`'s `Err` is the same `>=128`-byte
/// `axum::response::Response` every other `authorize`-shaped helper in
/// `apps/server` already returns (`repo_role_bindings::authorize`,
/// `branch_protection::authorize`, `orgs::authorize`, ...) — the accepted,
/// unchanging `clippy::result_large_err` baseline this workspace already
/// carries; matching that shape here rather than being the one function
/// that boxes it.
#[allow(clippy::result_large_err)]
async fn authorize_shape(state: &AppState, claims: &Claims, repo_id: RepoId, org_id: Option<Uuid>) -> Result<(), Response> {
    let resource = match org_id {
        Some(org_id) => Resource::Organization(OrgId::new(org_id)),
        None => Resource::Repository(repo_id),
    };
    state.authorizer.enforce(claims, resource, Action::Read).await.map(|_| ()).map_err(authn::forbidden)
}

/// Tier 2: whether `claims` may see one binding's own `repo`/`path_glob`
/// — `read` on the repository that name resolves to, scoped to the same
/// org the architecture model itself belongs to (`org_id`; `None` for an
/// org-less model, matching `MetadataRepository::resolve_path`'s own
/// narrowing). An unparseable or unresolvable repo name is simply not
/// visible — the same "skip, don't reject" posture `codeowners.rs`/
/// `git::glob` already take for a pattern or path they can't use, applied
/// here to a name instead of a glob.
pub(crate) async fn binding_is_visible(state: &AppState, claims: &Claims, org_id: Option<Uuid>, repo_name: &str) -> bool {
    let Ok(path) = RepoPath::new(repo_name) else {
        return false;
    };
    let Ok(resolved_id) = state.metadata.resolve_path(path, org_id).await else {
        return false;
    };
    state.authorizer.enforce(claims, Resource::Repository(resolved_id), Action::Read).await.is_ok()
}

/// Tier 3 (plan §2.2's third row): whether `claims` has `read` on *at
/// least one* of `repo_ids` — the same `enforce`-per-repository mechanism
/// tier 2 already uses, aggregated with "any" instead of "this one
/// specific repository". See this module's own doc for why no route
/// calls it yet.
#[allow(dead_code)]
pub(crate) async fn any_repo_readable(state: &AppState, claims: &Claims, repo_ids: &[RepoId]) -> bool {
    for id in repo_ids {
        if state.authorizer.enforce(claims, Resource::Repository(*id), Action::Read).await.is_ok() {
            return true;
        }
    }
    false
}

pub async fn get_architecture(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Response {
    let repo_id = RepoId::new(id);
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    let stored = match state.architecture.get_model(repo_id).await {
        Ok(Some(stored)) => stored,
        Ok(None) => return (StatusCode::NOT_FOUND, "this repository has never declared an architecture.yaml").into_response(),
        Err(e) => return error_response(e),
    };

    if let Err(response) = authorize_shape(&state, &claims, repo_id, stored.org_id).await {
        return response;
    }

    let mut elements = Vec::with_capacity(stored.model.elements.len());
    for element in &stored.model.elements {
        let mut bindings = Vec::with_capacity(element.bindings.len());
        for binding in &element.bindings {
            if binding_is_visible(&state, &claims, stored.org_id, &binding.repo).await {
                bindings.push(BindingResponse { visible: true, repo: Some(binding.repo.clone()), path_glob: binding.path_glob.clone() });
            } else {
                bindings.push(BindingResponse { visible: false, repo: None, path_glob: None });
            }
        }
        elements.push(ElementResponse { name: element.name.clone(), kind: element.kind, parent: element.parent.clone(), bindings });
    }
    let relations = stored.model.relations.iter().map(|r| RelationResponse { from: r.from.clone(), to: r.to.clone(), kind: r.kind.clone() }).collect();

    // Task 8b: the same `stored.model` `elements`/`relations` were just
    // built from, rendered through `8a-6`'s own diagram module -- never
    // a second, independently-derived model. A `parse_error` with no
    // prior good model (`1a-I7`) naturally renders an empty diagram, not
    // a special case here: `stored.model.elements` is already empty in
    // that state.
    let rendered = architecture::render_diagram(&stored.model);
    let diagram = DiagramResponse {
        mermaid_source: rendered.mermaid_source,
        nodes: rendered.nodes.into_iter().map(|n| DiagramNodeResponse { href: architecture::node_href(&n.id), id: n.id, element_name: n.element_name }).collect(),
    };

    Json(ArchitectureResponse { source_sha: stored.source_sha, parse_error: stored.parse_error, elements, relations, diagram }).into_response()
}
