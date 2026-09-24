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
use common::{Error, OrgId, SecretId};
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

pub(crate) fn error_response(error: Error) -> Response {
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
pub(crate) async fn record(state: &AppState, org_id: Uuid, entity: Option<&CatalogEntity>, action: &str, actor: &str) {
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
pub(crate) async fn require_admin(state: &AppState, claims: auth::Claims, org_id: Uuid, entity: Option<&CatalogEntity>) -> Result<auth::Claims, Response> {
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
    require_platform_secret(&state, org_id, kind, &request.body).await?;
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
    require_platform_secret(&state, current.org_id, current.kind, &request.body).await?;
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

// ---- provider keys (REQ-MPA-003) -------------------------------------------
//
// A key is entered once, encrypted into the platform SecretStore, and from then
// on exists only as a name and a version. Nothing below returns it, logs it or
// puts it in the audit event.

#[derive(Debug, Deserialize)]
pub struct PutSecretRequest {
    pub value: String,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct SecretRefResponse {
    pub name: String,
    pub version: i32,
    pub updated_by: String,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

fn valid_secret_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 63
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes.iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

/// A secret event: the name goes in `slug`, there is no entity.
async fn record_secret(state: &AppState, org_id: Uuid, name: &str, version: Option<i32>, action: &str, actor: &str) {
    let event = events::ModelCatalogChanged {
        org_id: org_id.to_string(),
        entity_id: None,
        kind: Some("secret".to_owned()),
        slug: Some(name.to_owned()),
        version,
        action: action.to_owned(),
        actor: actor.to_owned(),
        occurred_at: chrono::Utc::now().to_rfc3339(),
    };
    let payload = serde_json::to_value(&event).expect("ModelCatalogChanged always serializes");
    if let Err(error) = outbox::record_event(&state.db_pool, org_id, events::MODEL_CATALOG_CHANGED_TOPIC, &format!("secret:{name}"), &payload).await {
        tracing::error!(%error, %org_id, action, "failed to record the model catalog secret event in the outbox");
    }
}

pub async fn list_secrets(State(state): State<AppState>, headers: HeaderMap, Path(org_id): Path<Uuid>) -> Result<Json<Vec<SecretRefResponse>>, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    require_admin(&state, claims, org_id, None).await?;
    let rows = sqlx::query_as::<_, SecretRefResponse>("SELECT name, version, updated_by, updated_at FROM catalog_secret WHERE org_id = $1 ORDER BY name")
        .bind(org_id)
        .fetch_all(&state.db_pool)
        .await
        .map_err(|e| error_response(Error::Other(e.to_string())))?;
    Ok(Json(rows))
}

/// Creates the secret, or rotates it: the same name gets a new SecretStore
/// entry and a higher version, and the old entry is deleted after the switch.
pub async fn put_secret(State(state): State<AppState>, headers: HeaderMap, Path((org_id, name)): Path<(Uuid, String)>, Json(request): Json<PutSecretRequest>) -> Result<Json<SecretRefResponse>, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    let claims = require_admin(&state, claims, org_id, None).await?;
    if !valid_secret_name(&name) {
        return Err(error_response(Error::InvalidInput("secret name must be 1-63 characters of lowercase letters, digits and dashes".into())));
    }
    if request.value.is_empty() || request.value.len() > 8 * 1024 {
        return Err(error_response(Error::InvalidInput("secret value must be 1 byte to 8 KiB".into())));
    }
    let new_id = state.secret_store.put_secret(request.value.as_bytes()).await.map_err(error_response)?;
    let mut tx = match state.db_pool.begin().await {
        Ok(tx) => tx,
        Err(e) => {
            let _ = state.secret_store.delete_secret(new_id).await;
            return Err(error_response(Error::Other(e.to_string())));
        }
    };
    let previous: Option<(Uuid,)> = sqlx::query_as("SELECT secret_id FROM catalog_secret WHERE org_id = $1 AND name = $2 FOR UPDATE")
        .bind(org_id)
        .bind(&name)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| error_response(Error::Other(e.to_string())))?;
    let written = sqlx::query_as::<_, SecretRefResponse>(
        "INSERT INTO catalog_secret (org_id, name, secret_id, version, created_by, updated_by) VALUES ($1, $2, $3, 1, $4, $4) \
         ON CONFLICT (org_id, name) DO UPDATE SET secret_id = EXCLUDED.secret_id, version = catalog_secret.version + 1, updated_by = EXCLUDED.updated_by, updated_at = now() \
         RETURNING name, version, updated_by, updated_at",
    )
    .bind(org_id)
    .bind(&name)
    .bind(new_id.as_uuid())
    .bind(&claims.subject)
    .fetch_one(&mut *tx)
    .await;
    let row = match written {
        Ok(row) => row,
        Err(e) => {
            let _ = state.secret_store.delete_secret(new_id).await;
            return Err(error_response(Error::Other(e.to_string())));
        }
    };
    if let Err(e) = tx.commit().await {
        let _ = state.secret_store.delete_secret(new_id).await;
        return Err(error_response(Error::Other(e.to_string())));
    }
    if let Some((old,)) = previous {
        if old != new_id.as_uuid() {
            if let Err(error) = state.secret_store.delete_secret(SecretId::new(old)).await {
                tracing::warn!(%error, "failed to delete a rotated model catalog secret");
            }
        }
    }
    record_secret(&state, org_id, &name, Some(row.version), if row.version == 1 { "secret_set" } else { "secret_rotated" }, &claims.subject).await;
    Ok(Json(row))
}

/// Revokes: the key leaves the SecretStore, so it can no longer be resolved.
pub async fn delete_secret(State(state): State<AppState>, headers: HeaderMap, Path((org_id, name)): Path<(Uuid, String)>) -> Result<StatusCode, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    let claims = require_admin(&state, claims, org_id, None).await?;
    let removed: Option<(Uuid, i32)> = sqlx::query_as("DELETE FROM catalog_secret WHERE org_id = $1 AND name = $2 RETURNING secret_id, version")
        .bind(org_id)
        .bind(&name)
        .fetch_optional(&state.db_pool)
        .await
        .map_err(|e| error_response(Error::Other(e.to_string())))?;
    let Some((secret_id, version)) = removed else {
        return Err(error_response(Error::NotFound(format!("secret {name}"))));
    };
    state.secret_store.delete_secret(SecretId::new(secret_id)).await.map_err(error_response)?;
    record_secret(&state, org_id, &name, Some(version), "secret_revoked", &claims.subject).await;
    Ok(StatusCode::NO_CONTENT)
}

/// A provider that points at a platform-held key must point at one that exists
/// in its own organization: a typo would otherwise surface only when a Job starts.
pub(crate) async fn require_platform_secret(state: &AppState, org_id: Uuid, kind: CatalogKind, body: &Value) -> Result<(), Response> {
    if kind != CatalogKind::Provider {
        return Ok(());
    }
    let secret = &body["secret_ref"];
    if secret["store"].as_str() != Some("platform") {
        return Ok(());
    }
    let name = secret["name"].as_str().unwrap_or_default();
    let found: Option<(i32,)> = sqlx::query_as("SELECT version FROM catalog_secret WHERE org_id = $1 AND name = $2")
        .bind(org_id)
        .bind(name)
        .fetch_optional(&state.db_pool)
        .await
        .map_err(|e| error_response(Error::Other(e.to_string())))?;
    if found.is_none() {
        return Err(error_response(Error::InvalidInput(format!("secret {name} does not exist in this organization: enter the key first"))));
    }
    Ok(())
}
