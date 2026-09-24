//! Administrator REST for providers, model deployments and runtimes
//! (`model-provider-admin`, REQ-MPA-001/002).
//!
//! Every route needs `Action::Admin` on the entity's organization -- the role
//! that already governs structural changes inside an organization. A refused
//! attempt is recorded too. The record carries who and what was asked, never a
//! request body: a body could hold a key pasted into the wrong field, and the
//! audit trail must not become where it leaks.

use crate::{authn, events, outbox, state::AppState};
use auth::authz::{Action, Resource};
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use common::{Error, OrgId};
use metadata::{CatalogEntity, CatalogKind};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

#[derive(Debug, Serialize)]
pub struct EntityResponse {
    pub id: Uuid,
    pub org_id: Uuid,
    pub kind: &'static str,
    pub slug: String,
    pub version: i32,
    pub body: Value,
    pub created_by: String,
    pub changed_by: String,
    pub changed_at: chrono::DateTime<chrono::Utc>,
}

impl From<CatalogEntity> for EntityResponse {
    fn from(entity: CatalogEntity) -> Self {
        Self {
            id: entity.id,
            org_id: entity.org_id,
            kind: entity.kind.as_str(),
            slug: entity.slug,
            version: entity.version,
            body: entity.body,
            created_by: entity.created_by,
            changed_by: entity.changed_by,
            changed_at: entity.changed_at,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct CreateRequest {
    pub kind: String,
    pub slug: String,
    pub body: Value,
}

#[derive(Debug, Deserialize)]
pub struct NewVersionRequest {
    pub expected_version: i32,
    pub body: Value,
}

#[derive(Debug, Deserialize)]
pub struct ListQuery {
    #[serde(default)]
    pub kind: Option<String>,
}

fn error_response(error: Error) -> Response {
    match error {
        Error::NotFound(message) => (StatusCode::NOT_FOUND, message).into_response(),
        Error::InvalidInput(message) => (StatusCode::BAD_REQUEST, message).into_response(),
        Error::Conflict(message) => (StatusCode::CONFLICT, message).into_response(),
        Error::Forbidden(_) => (StatusCode::FORBIDDEN, "forbidden").into_response(),
        other => {
            tracing::error!(error = %other, "model catalog request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

/// Best effort, like every other outbox publisher here: the change itself has
/// already committed and must not fail because this write did.
async fn record(state: &AppState, org_id: Uuid, entity: Option<&CatalogEntity>, action: &str, actor: &str) {
    let event = events::ModelCatalogChanged {
        org_id: org_id.to_string(),
        entity_id: entity.map(|e| e.id.to_string()),
        kind: entity.map(|e| e.kind.as_str().to_owned()),
        slug: entity.map(|e| e.slug.clone()),
        version: entity.map(|e| e.version),
        action: action.to_owned(),
        actor: actor.to_owned(),
        occurred_at: chrono::Utc::now().to_rfc3339(),
    };
    let payload = serde_json::to_value(&event).expect("ModelCatalogChanged always serializes");
    let key = entity.map(|e| e.id.to_string()).unwrap_or_else(|| org_id.to_string());
    if let Err(error) = outbox::record_event(&state.db_pool, org_id, events::MODEL_CATALOG_CHANGED_TOPIC, &key, &payload).await {
        tracing::error!(%error, %org_id, action, "failed to record the model catalog event in the outbox");
    }
}

/// Requires `Admin` on the organization. A refusal is audited before it is
/// returned. Callers authenticate first, so that an anonymous request learns
/// nothing -- not even whether an id exists.
async fn require_admin(state: &AppState, claims: auth::Claims, org_id: Uuid, entity: Option<&CatalogEntity>) -> Result<auth::Claims, Response> {
    if let Err(error) = state.authorizer.enforce(&claims, Resource::Organization(OrgId::new(org_id)), Action::Admin).await {
        record(state, org_id, entity, "denied", &claims.subject).await;
        return Err(authn::forbidden(error));
    }
    Ok(claims)
}

pub async fn list(State(state): State<AppState>, headers: HeaderMap, Path(org_id): Path<Uuid>, Query(query): Query<ListQuery>) -> Result<Json<Vec<EntityResponse>>, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    require_admin(&state, claims, org_id, None).await?;
    let kind = query.kind.as_deref().map(CatalogKind::parse).transpose().map_err(error_response)?;
    let entities = state.model_catalog.list(Some(org_id), kind).await.map_err(error_response)?;
    Ok(Json(entities.into_iter().map(EntityResponse::from).collect()))
}

pub async fn create(State(state): State<AppState>, headers: HeaderMap, Path(org_id): Path<Uuid>, Json(request): Json<CreateRequest>) -> Result<(StatusCode, Json<EntityResponse>), Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    let claims = require_admin(&state, claims, org_id, None).await?;
    let kind = CatalogKind::parse(&request.kind).map_err(error_response)?;
    let entity = state.model_catalog.create(org_id, kind, &request.slug, &request.body, &claims.subject).await.map_err(error_response)?;
    record(&state, org_id, Some(&entity), "created", &claims.subject).await;
    Ok((StatusCode::CREATED, Json(entity.into())))
}

pub async fn get(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Result<Json<EntityResponse>, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    let entity = state.model_catalog.get(id).await.map_err(error_response)?;
    require_admin(&state, claims, entity.org_id, Some(&entity)).await?;
    Ok(Json(entity.into()))
}

pub async fn new_version(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>, Json(request): Json<NewVersionRequest>) -> Result<Json<EntityResponse>, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    let current = state.model_catalog.get(id).await.map_err(error_response)?;
    let claims = require_admin(&state, claims, current.org_id, Some(&current)).await?;
    let entity = state.model_catalog.new_version(id, request.expected_version, &request.body, &claims.subject).await.map_err(error_response)?;
    record(&state, entity.org_id, Some(&entity), "versioned", &claims.subject).await;
    Ok(Json(entity.into()))
}

pub async fn history(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Result<Json<Vec<EntityResponse>>, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    let current = state.model_catalog.get(id).await.map_err(error_response)?;
    require_admin(&state, claims, current.org_id, Some(&current)).await?;
    let versions = state.model_catalog.history(id).await.map_err(error_response)?;
    Ok(Json(versions.into_iter().map(EntityResponse::from).collect()))
}
