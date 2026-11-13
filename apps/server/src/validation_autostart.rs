//! The repository setting that starts `agent/validate` on its own for a pushed branch with an open merge request.
//! Read needs read access; changing it needs repository admin. The setting is off until an administrator turns it on.

use crate::{authn, state::AppState};
use auth::authz::{Action, Resource};
use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};
use common::{Error, RepoId};
use metadata::{PostgresValidationAutostartRepository, ValidationAutostart};
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
pub struct SetValidationAutostartRequest {
    pub enabled: bool,
    pub image: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct ValidationAutostartResponse {
    pub repo_id: uuid::Uuid,
    pub enabled: bool,
    pub image: Option<String>,
}

fn error_response(error: Error) -> axum::response::Response {
    match error {
        Error::NotFound(message) => (StatusCode::NOT_FOUND, message).into_response(),
        Error::InvalidInput(message) => (StatusCode::BAD_REQUEST, message).into_response(),
        Error::Forbidden(_) => authn::forbidden(error),
        other => {
            tracing::error!(error = %other, "validation autostart API request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

#[allow(clippy::result_large_err)]
async fn authorize(state: &AppState, headers: &HeaderMap, id: RepoId, action: Action) -> Result<auth::Claims, axum::response::Response> {
    let claims = authn::authenticate(state, headers).await?;
    state.authorizer.enforce(&claims, Resource::Repository(id), action).await.map_err(authn::forbidden)?;
    Ok(claims)
}

async fn current(state: &AppState, id: uuid::Uuid) -> Result<ValidationAutostartResponse, Error> {
    let setting = PostgresValidationAutostartRepository::new(state.db_pool.clone()).get(RepoId::new(id)).await?;
    Ok(ValidationAutostartResponse { repo_id: id, enabled: setting.enabled, image: setting.image })
}

pub async fn get(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<uuid::Uuid>) -> impl IntoResponse {
    if let Err(response) = authorize(&state, &headers, RepoId::new(id), Action::Read).await {
        return response;
    }
    match current(&state, id).await {
        Ok(value) => Json(value).into_response(),
        Err(error) => error_response(error),
    }
}

pub async fn set(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<uuid::Uuid>,
    Json(request): Json<SetValidationAutostartRequest>,
) -> impl IntoResponse {
    let claims = match authorize(&state, &headers, RepoId::new(id), Action::Admin).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let setting = ValidationAutostart { enabled: request.enabled, image: request.image.map(|image| image.trim().to_owned()).filter(|image| !image.is_empty()) };
    // The same server-wide allowlist `start_validation` obeys: an image the platform would refuse at run time is refused here, not
    // accepted now and found out at the first push. An empty allowlist allows every image.
    if let Some(image) = &setting.image
        && !state.validation_image_allowlist.is_empty()
        && !state.validation_image_allowlist.iter().any(|allowed| allowed == image)
    {
        return (StatusCode::BAD_REQUEST, "the image is not on the validation image allowlist").into_response();
    }
    if let Err(error) = PostgresValidationAutostartRepository::new(state.db_pool.clone()).set(RepoId::new(id), setting, &claims.subject).await {
        return error_response(error);
    }
    tracing::info!(actor = %claims.subject, repo_id = %id, enabled = request.enabled, "repository validation autostart changed");
    match current(&state, id).await {
        Ok(value) => Json(value).into_response(),
        Err(error) => error_response(error),
    }
}

pub async fn clear(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<uuid::Uuid>) -> impl IntoResponse {
    let claims = match authorize(&state, &headers, RepoId::new(id), Action::Admin).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    if let Err(error) = PostgresValidationAutostartRepository::new(state.db_pool.clone()).clear(RepoId::new(id)).await {
        return error_response(error);
    }
    tracing::info!(actor = %claims.subject, repo_id = %id, "repository validation autostart cleared");
    StatusCode::NO_CONTENT.into_response()
}
