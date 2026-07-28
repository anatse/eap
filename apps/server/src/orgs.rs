//! Org CRUD API (P1-4, `P1-T3a`, `ARCHITECTURE.md` §4.4a): create, read,
//! move, and rename nodes in the org tree. No bespoke auth check here —
//! same known, deliberately tracked gap as `POST /repos` (`repos.rs`):
//! Phase 1's real authorization (P1-5) closes it for every structural
//! resource at once, and unlike `POST /pats` (which mints a *credential*
//! as a given identity — privilege escalation by construction if
//! unauthenticated), creating or moving an org node is not a different
//! kind of gap than creating a repo, so it doesn't get a different,
//! inconsistent rule ahead of P1-5.
//!
//! **Delete is deliberately not exposed.** What "delete an org" should even
//! mean — refuse if it has children or repos, cascade, reparent orphans —
//! is a real design decision `ARCHITECTURE.md` §4.4a doesn't make and
//! P1-4's DoD doesn't require; adding one now would be guessing at a shape
//! no test drives.

use crate::state::AppState;
use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::IntoResponse,
    Json,
};
use common::{Error, OrgId, OrgSlug};
use metadata::Organization;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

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

#[derive(Debug, Deserialize)]
pub struct RenameOrgRequest {
    pub slug: String,
}

#[derive(Debug, Serialize)]
pub struct OrgResponse {
    pub id: Uuid,
    pub parent_id: Option<Uuid>,
    pub name: String,
    pub slug: String,
    pub path: String,
}

impl From<Organization> for OrgResponse {
    fn from(org: Organization) -> Self {
        Self {
            id: org.id.as_uuid(),
            parent_id: org.parent_id.map(|p| p.as_uuid()),
            name: org.name,
            slug: org.slug.to_string(),
            path: org.path,
        }
    }
}

fn error_response(e: Error) -> axum::response::Response {
    match e {
        Error::NotFound(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
        Error::InvalidInput(msg) => (StatusCode::BAD_REQUEST, msg).into_response(),
        other => {
            tracing::error!(error = %other, "org API request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

pub async fn create_org(State(state): State<AppState>, Json(req): Json<CreateOrgRequest>) -> impl IntoResponse {
    let slug = match OrgSlug::new(req.slug) {
        Ok(slug) => slug,
        Err(e) => return error_response(e),
    };
    let id = OrgId::generate();
    match state.organizations.create_organization(id, req.parent_id.map(OrgId::new), &req.name, slug).await {
        Ok(org) => (StatusCode::CREATED, Json(OrgResponse::from(org))).into_response(),
        Err(e) => error_response(e),
    }
}

pub async fn get_org(State(state): State<AppState>, Path(id): Path<Uuid>) -> impl IntoResponse {
    match state.organizations.get_organization(OrgId::new(id)).await {
        Ok(org) => Json(OrgResponse::from(org)).into_response(),
        Err(e) => error_response(e),
    }
}

pub async fn list_descendants(State(state): State<AppState>, Path(id): Path<Uuid>) -> impl IntoResponse {
    match state.organizations.list_descendants(OrgId::new(id)).await {
        Ok(orgs) => Json(orgs.into_iter().map(OrgResponse::from).collect::<Vec<_>>()).into_response(),
        Err(e) => error_response(e),
    }
}

pub async fn list_ancestors(State(state): State<AppState>, Path(id): Path<Uuid>) -> impl IntoResponse {
    match state.organizations.list_ancestors(OrgId::new(id)).await {
        Ok(orgs) => Json(orgs.into_iter().map(OrgResponse::from).collect::<Vec<_>>()).into_response(),
        Err(e) => error_response(e),
    }
}

pub async fn move_org(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(req): Json<MoveOrgRequest>,
) -> impl IntoResponse {
    match state.organizations.move_organization(OrgId::new(id), req.parent_id.map(OrgId::new)).await {
        Ok(org) => Json(OrgResponse::from(org)).into_response(),
        Err(e) => error_response(e),
    }
}

pub async fn rename_org(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(req): Json<RenameOrgRequest>,
) -> impl IntoResponse {
    let slug = match OrgSlug::new(req.slug) {
        Ok(slug) => slug,
        Err(e) => return error_response(e),
    };
    match state.organizations.rename_organization(OrgId::new(id), slug).await {
        Ok(org) => Json(OrgResponse::from(org)).into_response(),
        Err(e) => error_response(e),
    }
}
