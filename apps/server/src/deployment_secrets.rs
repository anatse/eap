//! Repository-scoped logical integration-secret registry.
//! The registry stores only an opaque SecretId; plaintext never crosses this
//! module after SecretStore::put_secret, and the identifier is never returned.

use crate::{authn, state::AppState};
use auth::authz::{Action, Resource};
use axum::{extract::{Path, State}, http::{HeaderMap, StatusCode}, response::{IntoResponse, Response}, Json};
use chrono::{DateTime, Utc};
use common::{Error, RepoId, SecretId};
use secrets::SecretValue;
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use uuid::Uuid;

#[derive(Debug, Deserialize)]
pub struct UpsertSecretRefRequest { pub name: String, pub value: String }

#[derive(Debug, Serialize, FromRow)]
pub struct SecretRefResponse { pub name: String, pub version: i64, pub created_at: DateTime<Utc>, pub updated_at: DateTime<Utc> }

fn error_response(error: Error) -> Response {
    match error {
        Error::InvalidInput(message) => (StatusCode::BAD_REQUEST, message).into_response(),
        Error::NotFound(message) => (StatusCode::NOT_FOUND, message).into_response(),
        Error::Conflict(message) => (StatusCode::CONFLICT, message).into_response(),
        other => { tracing::error!(error = %other, "deployment secret registry request failed"); (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response() }
    }
}

async fn authorize(state: &AppState, headers: &HeaderMap, repo_id: RepoId, action: Action) -> Result<(), Response> {
    let claims = authn::authenticate(state, headers).await?;
    state.authorizer.enforce(&claims, Resource::Repository(repo_id), action).await.map(|_| ()).map_err(authn::forbidden)
}

fn validate_name(name: &str) -> Result<(), Error> {
    if name.is_empty() || name.len() > 200 || name.chars().any(|c| c.is_control() || c.is_whitespace()) || name.split('/').any(|part| part.is_empty() || part == "." || part == "..") {
        return Err(Error::InvalidInput("secret ref name must be a non-empty scoped name without whitespace or dot path segments".into()));
    }
    Ok(())
}

pub async fn list(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await { return response; }
    match sqlx::query_as::<_, SecretRefResponse>("SELECT name, version, created_at, updated_at FROM deployment_secret_ref WHERE repo_id = $1 ORDER BY name").bind(id).fetch_all(&state.db_pool).await {
        Ok(rows) => Json(rows).into_response(),
        Err(error) => error_response(Error::Other(format!("failed to list deployment secret refs: {error}"))),
    }
}

pub async fn upsert(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>, Json(request): Json<UpsertSecretRefRequest>) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Write).await { return response; }
    if let Err(error) = validate_name(&request.name) { return error_response(error); }
    let new_id = match state.secret_store.put_secret(request.value.as_bytes()).await { Ok(id) => id, Err(error) => return error_response(error) };
    let mut transaction = match state.db_pool.begin().await { Ok(tx) => tx, Err(error) => { let _ = state.secret_store.delete_secret(new_id).await; return error_response(Error::Other(format!("failed to start secret registry transaction: {error}"))); } };
    let previous: Option<(Uuid,)> = match sqlx::query_as("SELECT secret_id FROM deployment_secret_ref WHERE repo_id = $1 AND name = $2 FOR UPDATE").bind(id).bind(&request.name).fetch_optional(&mut *transaction).await {
        Ok(row) => row, Err(error) => { let _ = state.secret_store.delete_secret(new_id).await; return error_response(Error::Other(format!("failed to lock deployment secret ref: {error}"))); }
    };
    let result = sqlx::query_as::<_, SecretRefResponse>("INSERT INTO deployment_secret_ref (id, repo_id, name, secret_id, version) VALUES ($1, $2, $3, $4, 1) ON CONFLICT (repo_id, name) DO UPDATE SET secret_id = EXCLUDED.secret_id, version = deployment_secret_ref.version + 1, updated_at = now() RETURNING name, version, created_at, updated_at").bind(Uuid::new_v4()).bind(id).bind(&request.name).bind(new_id.as_uuid()).fetch_one(&mut *transaction).await;
    let response = match result { Ok(row) => row, Err(error) => { let _ = state.secret_store.delete_secret(new_id).await; return error_response(Error::Other(format!("failed to store deployment secret ref: {error}"))); } };
    if let Err(error) = transaction.commit().await { let _ = state.secret_store.delete_secret(new_id).await; return error_response(Error::Other(format!("failed to commit deployment secret ref: {error}"))); }
    if let Some((old_id,)) = previous { if old_id != new_id.as_uuid() { if let Err(error) = state.secret_store.delete_secret(SecretId::new(old_id)).await { tracing::warn!(%error, "failed to delete rotated deployment secret"); } } }
    (StatusCode::OK, Json(response)).into_response()
}

/// Resolve a logical ref for an internal adapter, never an HTTP response.
pub async fn resolve_secret_ref(state: &AppState, repo_id: RepoId, name: &str) -> common::Result<SecretValue> {
    validate_name(name)?;
    let secret_id: Option<(Uuid,)> = sqlx::query_as("SELECT secret_id FROM deployment_secret_ref WHERE repo_id = $1 AND name = $2").bind(repo_id.as_uuid()).bind(name).fetch_optional(&state.db_pool).await.map_err(|error| Error::Other(format!("failed to resolve deployment secret ref: {error}")))?;
    let (secret_id,) = secret_id.ok_or_else(|| Error::NotFound(format!("deployment secret ref {name}")))?;
    state.secret_store.resolve(SecretId::new(secret_id)).await
}

#[cfg(test)]
mod tests {
    use super::validate_name;
    #[test]
    fn accepts_scoped_ref() { assert!(validate_name("jenkins/platform-dev").is_ok()); }
    #[test]
    fn rejects_path_traversal_and_whitespace() { assert!(validate_name("jenkins/../dev").is_err()); assert!(validate_name("jenkins/dev token").is_err()); }
}
