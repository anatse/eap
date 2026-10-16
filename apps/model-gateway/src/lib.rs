//! Model Gateway, the skeleton of task 2.1 (`model-gateway` REQ-MGW-002, REQ-MGW-003, REQ-MGW-007).
//!
//! One route, `POST /v1/deployments/{id}/chat/completions`. A call is taken only with the live run grant of an active run and only for the
//! deployment of that run (or the advisor deployment pinned to it); the provider's key comes from the platform's `SecretStore`; the body goes
//! to the provider as the bytes it came in, and the provider's answer goes back as it arrives. The provider is called through `ModelAdapter`
//! only (`stream_raw`, task 2.2): the state holds no HTTP client of its own, so there is no other way out. Before anything is sent the call is
//! admitted by `model-core`, the code the platform server answers from (task 3.2): a durable record of the request and an atomic reservation of
//! its tokens. When the answer has ended, what it took replaces the reservation (task 3.3).

pub mod accounting;
pub mod admission;

use std::sync::Arc;

use adapter_contracts::{ModelAdapter, OpenAiCompatibleModelAdapter, OpenAiModelConfig};
use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::Router;
use common::{Error, RepoId, SecretId};
use futures_util::StreamExt;
use metadata::{CatalogKind, ModelCatalogRepository};
use model_core::{AdmissionOutcome, ModelLedger};
use secrets::SecretStore;
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// What the gateway shares between requests. It holds no per-run state: any replica serves any call.
pub struct GatewayState {
    pub pool: PgPool,
    pub catalog: Arc<dyn ModelCatalogRepository>,
    pub secrets: Arc<dyn SecretStore>,
    /// The ledger of model requests: the record and the reservation made before a call goes out.
    pub ledger: Arc<dyn ModelLedger>,
}

/// How long a provider may stay silent before its answer is given up, when the deployment names no time (the worker's default).
const DEFAULT_READ_TIMEOUT_SECONDS: u64 = 180;
const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

pub fn router(state: Arc<GatewayState>) -> Router {
    Router::new().route("/v1/deployments/{id}/chat/completions", post(chat_completions)).with_state(state)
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

/// `agent_run` columns the gateway decides on: status, owner, repository, the run's deployment and the pinned advisor deployment.
type RunRow = (String, String, Uuid, Option<Uuid>, Option<Uuid>);

/// The identity of one model request, which the caller names in headers: the key that makes a repeat recognizable and the origin that says
/// which role of the run is asking (the ledger checks the origin against the deployment of the path).
fn request_identity(headers: &HeaderMap) -> Option<(String, String)> {
    let read = |name: &str| headers.get(name)?.to_str().ok().map(str::trim).filter(|value| !value.is_empty()).map(str::to_owned);
    Some((read("x-request-key")?, read("x-request-origin")?))
}

async fn chat_completions(State(state): State<Arc<GatewayState>>, Path(deployment_id): Path<Uuid>, headers: HeaderMap, body: Bytes) -> Response {
    let Some(token) = bearer(&headers) else { return refuse_grant() };
    let Ok(grant) = auth::pat::verify_with_kind(&state.pool, token).await else { return refuse_grant() };
    let Some(run_id) = grant.scope.agent_run_id else { return refuse_grant() };

    let run: Result<Option<RunRow>, sqlx::Error> = sqlx::query_as(
        "SELECT status, subject, repo_id, deployment_catalog_entity_id, advisor_deployment_catalog_entity_id FROM agent_run WHERE id = $1",
    ).bind(run_id).fetch_optional(&state.pool).await;
    let (status, subject, repo_id, own_deployment, advisor_deployment) = match run {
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

    // The silence the deployment allows (`request_timeout_seconds`) is read from its current version, like every other setting of it.
    let read_timeout = std::time::Duration::from_secs(deployment.body["request_timeout_seconds"].as_u64().unwrap_or(DEFAULT_READ_TIMEOUT_SECONDS));
    let mut config = OpenAiModelConfig::new(base_url, deployment.body["model_id"].as_str().unwrap_or_default(), key)
        .with_connect_timeout(CONNECT_TIMEOUT)
        .with_read_timeout(read_timeout);
    if let Some(pem) = provider.body["ca_pem"].as_str() {
        config = config.with_private_ca_pem(pem.as_bytes().to_vec());
    }
    let adapter = match OpenAiCompatibleModelAdapter::new(config) {
        Ok(adapter) => adapter,
        Err(error) => {
            tracing::warn!(%error, %deployment_id, "the provider of a deployment cannot be called as configured");
            return refuse(StatusCode::CONFLICT, "provider_unavailable");
        }
    };

    // REQ-MGW-004: everything that can refuse without a side effect has been checked, so what is admitted is sent. The request is recorded and
    // its tokens reserved in one decision, the one the server's admit gives; a refusal has the server's status and code and nothing is sent.
    let Some((request_key, origin)) = request_identity(&headers) else { return refuse(StatusCode::BAD_REQUEST, "request_identity_missing") };
    let calling = admission::CallingRun { run_id, repo_id: RepoId::new(repo_id), subject: grant.subject.clone() };
    match admission::admit_call(state.ledger.as_ref(), &deployment, &calling, &request_key, &origin, &body).await {
        Ok(AdmissionOutcome::Admitted { created: true, .. }) => {}
        // The same key again: the ledger already has the request, and a second paid call is exactly what it must prevent.
        Ok(AdmissionOutcome::Admitted { created: false, .. }) => return refuse(StatusCode::CONFLICT, "request_key_already_admitted"),
        Ok(refusal) => return admission::outcome_response(&refusal),
        Err(Error::InvalidInput(_)) => return refuse(StatusCode::BAD_REQUEST, "invalid_request"),
        Err(Error::Forbidden(_)) => return refuse(StatusCode::FORBIDDEN, "request_not_allowed"),
        Err(Error::Conflict(_)) => return refuse(StatusCode::CONFLICT, "request_key_conflict"),
        Err(error) => {
            tracing::error!(%error, %deployment_id, "gateway could not admit a model request");
            return refuse(StatusCode::SERVICE_UNAVAILABLE, "platform_unavailable");
        }
    }

    let admitted = accounting::AdmittedRequest { deployment_id, repo_id: calling.repo_id, run_id, subject: grant.subject.clone(), request_key, origin };
    let upstream = match adapter.stream_raw(body, CancellationToken::new()).await {
        Ok(upstream) => upstream,
        Err(error) => {
            // The error text names the address of the provider, never the key.
            tracing::warn!(%error, %deployment_id, "the provider could not be reached");
            // A connection that cannot be made is a temporary failure of the provider: it counts for the breaker, and the reservation is settled.
            let (outcome, input, output) = accounting::settlement(0, accounting::Ending::Broken);
            accounting::settle(state.ledger.as_ref(), &admitted, outcome, input, output).await;
            return refuse(StatusCode::BAD_GATEWAY, "provider_unreachable");
        }
    };
    let status = upstream.status;
    let mut response = Response::builder().status(status);
    if let Some(content_type) = &upstream.content_type {
        response = response.header(header::CONTENT_TYPE, content_type.as_str());
    }

    // The answer is passed on as it comes, chunk by chunk, and never collected whole (REQ-MGW-003). A stream that breaks breaks the
    // connection to the client: the client must not take half an answer for a whole one. The provider's stream is read by a task of its own,
    // not by the client's connection: a client that leaves does not take the usage with it, and the call is settled when the provider is done.
    let (sender, receiver) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(16);
    let ledger = state.ledger.clone();
    tokio::spawn(async move {
        let mut scanner = accounting::UsageScanner::default();
        let mut client_open = true;
        let mut provider_body = upstream.body;
        let mut ending = accounting::Ending::Finished(None);
        while let Some(chunk) = provider_body.next().await {
            match chunk {
                Ok(bytes) => {
                    scanner.push(&bytes);
                    if client_open && sender.send(Ok(bytes)).await.is_err() {
                        client_open = false;
                    }
                }
                Err(error) => {
                    ending = accounting::Ending::Broken;
                    if client_open {
                        let _ = sender.send(Err(std::io::Error::other(error.to_string()))).await;
                    }
                    break;
                }
            }
        }
        if let accounting::Ending::Finished(_) = ending {
            ending = accounting::Ending::Finished(scanner.usage());
        }
        let (outcome, input, output) = accounting::settlement(status, ending);
        // The client's stream ends only after this write, so a client that has read the whole answer finds it settled.
        accounting::settle(ledger.as_ref(), &admitted, outcome, input, output).await;
        drop(sender);
    });
    let stream = futures_util::stream::unfold(receiver, |mut receiver| async move { receiver.recv().await.map(|item| (item, receiver)) });
    match response.body(Body::from_stream(stream)) {
        Ok(response) => response,
        Err(_) => refuse(StatusCode::BAD_GATEWAY, "provider_unreachable"),
    }
}
