//! Model Gateway, the skeleton of task 2.1 (`model-gateway` REQ-MGW-002, REQ-MGW-003, REQ-MGW-007).
//!
//! One route, `POST /v1/deployments/{id}/chat/completions`. A call is taken only with the live run grant of an active run and only for the
//! deployment of that run (or the advisor deployment pinned to it); the provider's key comes from the platform's `SecretStore`; the body goes
//! to the provider as the bytes it came in, and the provider's answer goes back as it arrives. Admission, the ledger and the usage of the
//! answer are later tasks (3.x); so is calling the provider through `ModelAdapter` (2.2).

use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::Router;
use common::SecretId;
use metadata::{CatalogKind, ModelCatalogRepository};
use secrets::SecretStore;
use sqlx::PgPool;
use uuid::Uuid;

/// What the gateway shares between requests. It holds no per-run state: any replica serves any call.
pub struct GatewayState {
    pub pool: PgPool,
    pub catalog: Arc<dyn ModelCatalogRepository>,
    pub secrets: Arc<dyn SecretStore>,
    pub client: reqwest::Client,
}

pub fn router(state: Arc<GatewayState>) -> Router {
    Router::new().route("/v1/deployments/{id}/chat/completions", post(chat_completions)).with_state(state)
}

/// The client every gateway call goes through. No total timeout: an answer is a stream that may run long.
pub fn provider_client() -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder().connect_timeout(std::time::Duration::from_secs(10)).build()
}

/// Any problem with the grant looks the same: the caller learns nothing about runs it does not hold.
fn refuse_grant() -> Response {
    (StatusCode::UNAUTHORIZED, axum::Json(serde_json::json!({ "code": "grant_rejected" }))).into_response()
}

/// A deployment that is not the caller's, one that does not exist and one that is switched off answer identically.
fn refuse_deployment() -> Response {
    (StatusCode::NOT_FOUND, axum::Json(serde_json::json!({ "code": "deployment_not_found" }))).into_response()
}

fn refuse(status: StatusCode, code: &str) -> Response {
    (status, axum::Json(serde_json::json!({ "code": code }))).into_response()
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    headers.get(header::AUTHORIZATION)?.to_str().ok()?.strip_prefix("Bearer ")
}

/// `agent_run` columns the gateway decides on: status, owner, the run's deployment and the pinned advisor deployment.
type RunRow = (String, String, Option<Uuid>, Option<Uuid>);

async fn chat_completions(State(state): State<Arc<GatewayState>>, Path(deployment_id): Path<Uuid>, headers: HeaderMap, body: Bytes) -> Response {
    let Some(token) = bearer(&headers) else { return refuse_grant() };
    let Ok(grant) = auth::pat::verify_with_kind(&state.pool, token).await else { return refuse_grant() };
    let Some(run_id) = grant.scope.agent_run_id else { return refuse_grant() };

    let run: Result<Option<RunRow>, sqlx::Error> = sqlx::query_as(
        "SELECT status, subject, deployment_catalog_entity_id, advisor_deployment_catalog_entity_id FROM agent_run WHERE id = $1",
    ).bind(run_id).fetch_optional(&state.pool).await;
    let (status, subject, own_deployment, advisor_deployment) = match run {
        Ok(Some(row)) => row,
        Ok(None) => return refuse_grant(),
        Err(error) => {
            tracing::error!(%error, "gateway could not read the run of a grant");
            return refuse(StatusCode::SERVICE_UNAVAILABLE, "platform_unavailable");
        }
    };
    if !matches!(status.as_str(), "created" | "running") || subject != grant.subject {
        return refuse_grant();
    }
    if own_deployment != Some(deployment_id) && advisor_deployment != Some(deployment_id) {
        return refuse_deployment();
    }

    let Ok(deployment) = state.catalog.get(deployment_id).await else { return refuse_deployment() };
    if deployment.kind != CatalogKind::Deployment || deployment.body["enabled"] != true {
        return refuse_deployment();
    }
    let provider_slug = deployment.body["provider"].as_str().unwrap_or_default();
    let providers = match state.catalog.list(Some(deployment.org_id), Some(CatalogKind::Provider)).await {
        Ok(providers) => providers,
        Err(error) => {
            tracing::error!(%error, "gateway could not read the providers of an organization");
            return refuse(StatusCode::SERVICE_UNAVAILABLE, "platform_unavailable");
        }
    };
    let Some(provider) = providers.iter().find(|provider| provider.slug == provider_slug && provider.body["enabled"] == true) else {
        return refuse(StatusCode::CONFLICT, "provider_unavailable");
    };
    let Some(base_url) = provider.body["base_url"].as_str() else { return refuse(StatusCode::CONFLICT, "provider_unavailable") };

    // REQ-MGW-007: the key is read from the platform's store only. A provider without a key is allowed; one whose key lives elsewhere is not.
    let secret_ref = &provider.body["secret_ref"];
    let key = if secret_ref.is_null() {
        None
    } else if secret_ref["store"].as_str() != Some("platform") {
        return refuse(StatusCode::CONFLICT, "key_outside_platform");
    } else {
        let name = secret_ref["name"].as_str().unwrap_or_default();
        let version = secret_ref["version"].as_i64().and_then(|version| i32::try_from(version).ok());
        let row: Result<Option<(Uuid,)>, sqlx::Error> = sqlx::query_as("SELECT secret_id FROM catalog_secret WHERE org_id = $1 AND name = $2 AND version = $3")
            .bind(deployment.org_id).bind(name).bind(version).fetch_optional(&state.pool).await;
        let secret_id = match row {
            Ok(Some((secret_id,))) => secret_id,
            Ok(None) => return refuse(StatusCode::CONFLICT, "key_missing"),
            Err(error) => {
                tracing::error!(%error, "gateway could not look up a provider key");
                return refuse(StatusCode::SERVICE_UNAVAILABLE, "platform_unavailable");
            }
        };
        match state.secrets.resolve(SecretId::new(secret_id)).await {
            Ok(value) => match String::from_utf8(value.as_bytes().to_vec()) {
                Ok(key) => Some(key),
                Err(_) => return refuse(StatusCode::CONFLICT, "key_unreadable"),
            },
            Err(_) => return refuse(StatusCode::SERVICE_UNAVAILABLE, "secret_store_unavailable"),
        }
    };

    let mut request = state.client.post(format!("{}/chat/completions", base_url.trim_end_matches('/')))
        .header(header::CONTENT_TYPE, "application/json")
        .body(body);
    if let Some(key) = key {
        request = request.bearer_auth(key);
    }
    let upstream = match request.send().await {
        Ok(upstream) => upstream,
        Err(error) => {
            // The error text of the HTTP client names the address, never the key.
            tracing::warn!(%error, %deployment_id, "the provider could not be reached");
            return refuse(StatusCode::BAD_GATEWAY, "provider_unreachable");
        }
    };
    let mut response = Response::builder().status(upstream.status().as_u16());
    if let Some(content_type) = upstream.headers().get(header::CONTENT_TYPE) {
        response = response.header(header::CONTENT_TYPE, content_type.as_bytes());
    }
    // The answer is passed on as it comes, chunk by chunk, and never collected whole (REQ-MGW-003).
    match response.body(Body::from_stream(upstream.bytes_stream())) {
        Ok(response) => response,
        Err(_) => refuse(StatusCode::BAD_GATEWAY, "provider_unreachable"),
    }
}
