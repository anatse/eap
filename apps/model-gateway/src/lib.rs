//! Model Gateway, the skeleton of task 2.1 (`model-gateway` REQ-MGW-002, REQ-MGW-003, REQ-MGW-007).
//!
//! One route, `POST /v1/deployments/{id}/chat/completions`. A call is taken only with the live run grant of an active run and only for the
//! deployment of that run (or the advisor deployment pinned to it); the provider's key comes from the platform's `SecretStore`; the body goes
//! to the provider as the bytes it came in, and the provider's answer goes back as it arrives. The provider is called through `ModelAdapter`
//! only (`stream_raw`, task 2.2): the state holds no HTTP client of its own, so there is no other way out. Before anything is sent the call is
//! admitted by `model-core`, the code the platform server answers from (task 3.2): a durable record of the request and an atomic reservation of
//! its tokens. When the answer has ended, what it took replaces the reservation (task 3.3).
//!
//! A run is pinned to `shadow` or `enforce` when it is created (REQ-MGW-008). In `enforce` the gateway admits and settles every call as above. In
//! `shadow` the worker still admits and reports on its own and the ledger stays the worker's: the gateway passes the call on, writes what the
//! stream carried into `model_gateway_usage_observation`, and compares it with the worker's report when that arrives.
//!
//! The control plane asks the model through the gateway too (task 3.5, REQ-MGW-009): its model verifications and probes belong to no run, so they
//! come with the service token of the control plane and name the operation that makes them. They are admitted against the same quota in the
//! diagnostic ledger of the deployment, and the control plane never holds or reads the provider's key.

pub mod accounting;
pub mod admission;
pub mod output_cap;

use std::sync::Arc;

use adapter_contracts::{ModelAdapter, OpenAiCompatibleModelAdapter, OpenAiModelConfig};
use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use common::{Error, RepoId, SecretId};
use futures_util::StreamExt;
use metadata::{CatalogEntity, CatalogKind, ModelCatalogRepository};
use model_core::{AdmissionOutcome, ModelLedger};
use secrets::SecretStore;
use sha2::{Digest, Sha256};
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
    /// The secret the control plane presents for its diagnostics (`APP_GATEWAY_SERVICE_TOKEN`). Without it the diagnostic routes refuse everyone.
    pub service_token: Option<String>,
    /// How long a shadow call waits for the worker's report to compare it with (`APP_GATEWAY_SHADOW_RECONCILE_SECONDS`, 20 s by default).
    pub shadow_reconcile_wait: std::time::Duration,
}

/// How long a provider may stay silent before its answer is given up, when the deployment names no time (the worker's default).
const DEFAULT_READ_TIMEOUT_SECONDS: u64 = 180;
const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

pub fn router(state: Arc<GatewayState>) -> Router {
    Router::new()
        .route("/readyz", get(readyz))
        .route("/healthz", get(healthz))
        .route("/v1/deployments/{id}/chat/completions", post(chat_completions))
        .route("/v1/deployments/{id}/diagnostics/{operation_id}/{origin}/chat/completions", post(diagnostic_chat_completions))
        .route("/v1/deployments/{id}/diagnostics/{operation_id}/{origin}/models", get(diagnostic_models))
        .with_state(state)
}

/// Readiness includes acquiring a connection and querying the platform database within one second.
async fn readyz(State(state): State<Arc<GatewayState>>) -> StatusCode {
    match tokio::time::timeout(std::time::Duration::from_secs(1), sqlx::query("SELECT 1").execute(&state.pool)).await {
        Ok(Ok(_)) => StatusCode::OK,
        _ => StatusCode::SERVICE_UNAVAILABLE,
    }
}

/// Liveness stays independent of platform dependencies.
async fn healthz() -> StatusCode {
    StatusCode::OK
}

/// The origins a diagnostic may name: what the control plane's verifications call themselves in the diagnostic ledger.
// `ai_review` is the managed AI review's read-only reviewer calls: the control plane's own
// diagnostic path, admitted against the deployment's quota, not a run grant.
const DIAGNOSTIC_ORIGINS: [&str; 4] = ["model_verification", "propose_verification", "coding_verification", "ai_review"];

/// Whether the caller is the control plane. The comparison takes the same time whatever the guess, so the token cannot be found out by timing.
fn is_control_plane(state: &GatewayState, headers: &HeaderMap) -> bool {
    let (Some(expected), Some(given)) = (state.service_token.as_deref().filter(|token| !token.is_empty()), bearer(headers)) else { return false };
    let (expected, given) = (expected.as_bytes(), given.as_bytes());
    let mut difference = expected.len() ^ given.len();
    for (index, byte) in expected.iter().enumerate() {
        difference |= usize::from(byte ^ given.get(index).copied().unwrap_or(0));
    }
    difference == 0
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

/// `agent_run` columns the gateway decides on: status, owner, repository, the run's deployment, the pinned advisor deployment and the mode the run
/// was pinned to.
type RunRow = (String, String, Uuid, Option<Uuid>, Option<Uuid>, String);

/// The identity of one model request, which the caller names in headers: the key that makes a repeat recognizable and the origin that says
/// which role of the run is asking (the ledger checks the origin against the deployment of the path).
fn request_identity(headers: &HeaderMap) -> Option<(String, String)> {
    let read = |name: &str| headers.get(name)?.to_str().ok().map(str::trim).filter(|value| !value.is_empty()).map(str::to_owned);
    Some((read("x-request-key")?, read("x-request-origin")?))
}

async fn chat_completions(State(state): State<Arc<GatewayState>>, Path(deployment_id): Path<Uuid>, headers: HeaderMap, body: Bytes) -> Response {
    let Some(token) = bearer(&headers) else { return refuse_grant() };
    // A grant that cannot be checked because the database cannot be reached is not a bad grant: the caller must hear a temporary failure it
    // retries (503), not the 401 that ends its run for good.
    let grant = match auth::pat::verify_with_kind(&state.pool, token).await {
        Ok(grant) => grant,
        Err(Error::Unavailable(error)) => {
            tracing::error!(%error, "gateway could not check a grant");
            return refuse(StatusCode::SERVICE_UNAVAILABLE, "platform_unavailable");
        }
        Err(_) => return refuse_grant(),
    };
    let Some(run_id) = grant.scope.agent_run_id else { return refuse_grant() };

    let run: Result<Option<RunRow>, sqlx::Error> = sqlx::query_as(
        "SELECT status, subject, repo_id, deployment_catalog_entity_id, advisor_deployment_catalog_entity_id, gateway_mode FROM agent_run WHERE id = $1",
    ).bind(run_id).fetch_optional(&state.pool).await;
    let (status, subject, repo_id, own_deployment, advisor_deployment, gateway_mode) = match run {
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

    // A deployment the catalog does not hold is one answer; a catalog that could not be read is another, and a temporary one.
    let deployment = match state.catalog.get(deployment_id).await {
        Ok(deployment) => deployment,
        Err(Error::NotFound(_)) => return refuse_deployment(),
        Err(error) => {
            tracing::error!(%error, %deployment_id, "gateway could not read a deployment");
            return refuse(StatusCode::SERVICE_UNAVAILABLE, "platform_unavailable");
        }
    };
    if deployment.kind != CatalogKind::Deployment || deployment.body["enabled"] != true {
        return refuse_deployment();
    }
    let adapter = match adapter_for(&state, &deployment, OutsideKey::Refuse, true).await {
        Ok(adapter) => adapter,
        Err(response) => return response,
    };

    // REQ-MGW-008: a run pinned to `shadow` is admitted and reported by its worker, as before the gateway. The gateway does not admit it, does
    // not reserve for it and does not write its ledger (a second admission of the worker's request key would be refused as a repeat); it passes the
    // call on and watches the stream.
    if gateway_mode == "shadow" {
        let body = apply_prompt_cache(&deployment, output_cap::OutputCapParameter::from_body(&deployment.body).apply(body));
        let call = accounting::ShadowCall {
            pool: state.pool.clone(),
            deployment_id,
            run_id,
            request_key: headers.get("x-request-key").and_then(|value| value.to_str().ok()).map(str::trim).filter(|value| !value.is_empty()).map(str::to_owned),
            wait: state.shadow_reconcile_wait,
        };
        return match adapter.stream_raw(body, CancellationToken::new()).await {
            Ok(upstream) => stream_and_settle(state.ledger.clone(), upstream, accounting::Settlement::Shadow(call)),
            Err(error) => {
                tracing::warn!(%error, %deployment_id, "the provider could not be reached");
                accounting::Settlement::Shadow(call).settle(state.ledger.as_ref(), "transient_failure", None, None, None).await;
                refuse(StatusCode::BAD_GATEWAY, "provider_unreachable")
            }
        };
    }

    // REQ-MGW-004: everything that can refuse without a side effect has been checked, so what is admitted is sent. The request is recorded and
    // its tokens reserved in one decision, the one the server's admit gives; a refusal has the server's status and code and nothing is sent.
    let Some((request_key, origin)) = request_identity(&headers) else { return refuse(StatusCode::BAD_REQUEST, "request_identity_missing") };
    let calling = admission::CallingRun { run_id, repo_id: RepoId::new(repo_id), subject: grant.subject.clone() };
    match admission::admit_call(state.ledger.as_ref(), &deployment, &calling, &request_key, &origin, &body).await {
        Ok(AdmissionOutcome::Admitted { created: true, .. }) => {}
        // The same key again: the ledger already has the request, and a second paid call is exactly what it must prevent.
        Ok(AdmissionOutcome::Admitted { created: false, .. }) => return refuse(StatusCode::CONFLICT, "request_key_already_admitted"),
        Ok(refusal) => {
            let mut response = admission::outcome_response(&refusal);
            response.headers_mut().insert("x-aep-provider-contact", header::HeaderValue::from_static("not_sent"));
            return response;
        }
        Err(Error::InvalidInput(_)) => return refuse(StatusCode::BAD_REQUEST, "invalid_request"),
        Err(Error::Forbidden(_)) => return refuse(StatusCode::FORBIDDEN, "request_not_allowed"),
        Err(Error::Conflict(_)) => return refuse(StatusCode::CONFLICT, "request_key_conflict"),
        Err(error) => {
            tracing::error!(%error, %deployment_id, "gateway could not admit a model request");
            return refuse(StatusCode::SERVICE_UNAVAILABLE, "platform_unavailable");
        }
    }

    // REQ-MGW-006: what is admitted goes out with the response limit under the name the deployment's provider takes.
    let body = apply_prompt_cache(&deployment, output_cap::OutputCapParameter::from_body(&deployment.body).apply(body));
    let admitted = accounting::AdmittedRequest { deployment_id, repo_id: calling.repo_id, run_id, subject: grant.subject.clone(), request_key, origin };
    let upstream = match adapter.stream_raw(body, CancellationToken::new()).await {
        Ok(upstream) => upstream,
        Err(error) => {
            // The error text names the address of the provider, never the key.
            tracing::warn!(%error, %deployment_id, "the provider could not be reached");
            // A connection that cannot be made is a temporary failure of the provider: it counts for the breaker, and the reservation is settled.
            let (outcome, input, output) = accounting::settlement(0, accounting::Ending::Broken);
            accounting::Settlement::Run(admitted).settle(state.ledger.as_ref(), outcome, input, output, None).await;
            return refuse(StatusCode::BAD_GATEWAY, "provider_unreachable");
        }
    };
    stream_and_settle(state.ledger.clone(), upstream, accounting::Settlement::Run(admitted))
}

/// Configure the supported explicit cache request fields only after the deployment declares that this exact gateway path supports them.
fn apply_prompt_cache(deployment: &CatalogEntity, body: Bytes) -> Bytes {
    let Ok(mut json) = serde_json::from_slice::<serde_json::Value>(&body) else { return body };
    if deployment.body["prompt_cache"]["mode"] != "explicit" {
        return body;
    }
    let Some(messages) = json["messages"].as_array() else { return body };
    let prefix = messages.iter().take_while(|message| matches!(message["role"].as_str(), Some("system" | "developer"))).collect::<Vec<_>>();
    if prefix.is_empty() {
        return body;
    }

    // Dynamic user/tool history follows the stable policy prefix. Hash the prefix, tool permissions, model and deployment identity so
    // any policy/schema/endpoint change selects a different provider cache bucket without exposing prompt text in the cache key.
    let cache_identity = serde_json::json!({
        "deployment_id": deployment.id,
        "model_id": deployment.body["model_id"],
        "compatibility_profile": deployment.body["compatibility_profile"],
        "prefix": prefix,
        "tools": json.get("tools"),
        "tool_choice": json.get("tool_choice"),
    });
    let key = Sha256::digest(cache_identity.to_string().as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect::<String>();
    json["prompt_cache_key"] = serde_json::Value::String(key);
    if deployment.body["prompt_cache"]["retention"] == "24h" {
        json["prompt_cache_retention"] = serde_json::Value::String("24h".to_owned());
    }
    serde_json::to_vec(&json).map(Bytes::from).unwrap_or(body)
}

/// Passes the provider's answer on and settles the call in the ledger when the provider is done.
///
/// The answer is passed on as it comes, chunk by chunk, and never collected whole (REQ-MGW-003). A stream that breaks breaks the connection to
/// the client: the client must not take half an answer for a whole one. The provider's stream is read by a task of its own, not by the client's
/// connection: a client that leaves does not take the usage with it, and the call is settled when the provider is done.
fn stream_and_settle(ledger: Arc<dyn ModelLedger>, upstream: adapter_contracts::RawModelResponse, settlement: accounting::Settlement) -> Response {
    let status = upstream.status;
    let mut response = Response::builder().status(status).header("x-aep-provider-contact", "confirmed");
    if let Some(content_type) = &upstream.content_type {
        response = response.header(header::CONTENT_TYPE, content_type.as_str());
    }
    let (sender, receiver) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(16);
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
        let provider_usage = scanner.provider_usage();
        let (outcome, input, output) = accounting::settlement(status, ending);
        if settlement.lets_the_client_go_first() {
            drop(sender);
            settlement.settle(ledger.as_ref(), outcome, input, output, provider_usage).await;
        } else {
            // The client's stream ends only after this write, so a client that has read the whole answer finds it settled.
            settlement.settle(ledger.as_ref(), outcome, input, output, provider_usage).await;
            drop(sender);
        }
    });
    let stream = futures_util::stream::unfold(receiver, |mut receiver| async move { receiver.recv().await.map(|item| (item, receiver)) });
    match response.body(Body::from_stream(stream)) {
        Ok(response) => response,
        Err(_) => refuse(StatusCode::BAD_GATEWAY, "provider_unreachable"),
    }
}

/// What to do with a provider whose key is held outside the platform.
#[derive(Clone, Copy, PartialEq, Eq)]
enum OutsideKey {
    /// A run's call is refused: the gateway reads the platform's store only (REQ-MGW-007).
    Refuse,
    /// A diagnostic is sent without a key, as the control plane's probe always did for such a provider.
    SendWithout,
}

/// The adapter of the provider of `deployment`, with the key from the platform's store. `Err` is the answer to give.
// The error is the finished answer to the caller, which the handler returns as it is.
#[allow(clippy::result_large_err)]
async fn adapter_for(state: &GatewayState, deployment: &CatalogEntity, outside: OutsideKey, provider_must_be_enabled: bool) -> Result<OpenAiCompatibleModelAdapter, Response> {
    let provider_slug = deployment.body["provider"].as_str().unwrap_or_default();
    let providers = match state.catalog.list(Some(deployment.org_id), Some(CatalogKind::Provider)).await {
        Ok(providers) => providers,
        Err(error) => {
            tracing::error!(%error, "gateway could not read the providers of an organization");
            return Err(refuse(StatusCode::SERVICE_UNAVAILABLE, "platform_unavailable"));
        }
    };
    let Some(provider) = providers.iter().find(|provider| provider.slug == provider_slug && (!provider_must_be_enabled || provider.body["enabled"] == true)) else {
        return Err(refuse(StatusCode::CONFLICT, "provider_unavailable"));
    };
    let Some(base_url) = provider.body["base_url"].as_str() else { return Err(refuse(StatusCode::CONFLICT, "provider_unavailable")) };

    // REQ-MGW-007: the key is read from the platform's store only. A provider without a key is allowed; one whose key lives elsewhere is not.
    // The rule is `model_core::KeySource`, the one the Models page asks too, so the page cannot call a deployment ready that the gateway refuses.
    let key = match model_core::KeySource::of_provider(&provider.body) {
        model_core::KeySource::NoKey => None,
        model_core::KeySource::Outside { .. } => {
            if outside == OutsideKey::Refuse {
                return Err(refuse(StatusCode::CONFLICT, "key_outside_platform"));
            }
            None
        }
        model_core::KeySource::Platform { name, version } => {
            let name = name.as_str();
            let version = version.and_then(|version| i32::try_from(version).ok());
            let row: Result<Option<(Uuid,)>, sqlx::Error> = sqlx::query_as("SELECT secret_id FROM catalog_secret WHERE org_id = $1 AND name = $2 AND ($3::int IS NULL OR version = $3)")
                .bind(deployment.org_id).bind(name).bind(version).fetch_optional(&state.pool).await;
            let secret_id = match row {
                Ok(Some((secret_id,))) => secret_id,
                Ok(None) => return Err(refuse(StatusCode::CONFLICT, "key_missing")),
                Err(error) => {
                    tracing::error!(%error, "gateway could not look up a provider key");
                    return Err(refuse(StatusCode::SERVICE_UNAVAILABLE, "platform_unavailable"));
                }
            };
            match state.secrets.resolve(SecretId::new(secret_id)).await {
                Ok(value) => match String::from_utf8(value.as_bytes().to_vec()) {
                    Ok(key) => Some(key),
                    Err(_) => return Err(refuse(StatusCode::CONFLICT, "key_unreadable")),
                },
                Err(_) => return Err(refuse(StatusCode::SERVICE_UNAVAILABLE, "secret_store_unavailable")),
            }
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
    OpenAiCompatibleModelAdapter::new(config).map_err(|error| {
        tracing::warn!(%error, deployment_id = %deployment.id, "the provider of a deployment cannot be called as configured");
        refuse(StatusCode::CONFLICT, "provider_unavailable")
    })
}

/// A deployment a diagnostic may ask about: any deployment of the catalog, enabled or not (a deployment is verified before it is enabled).
// The error is the finished answer to the caller, which the handler returns as it is.
#[allow(clippy::result_large_err)]
async fn diagnostic_deployment(state: &GatewayState, deployment_id: Uuid) -> Result<CatalogEntity, Response> {
    match state.catalog.get(deployment_id).await {
        Ok(deployment) if deployment.kind == CatalogKind::Deployment => Ok(deployment),
        _ => Err(refuse_deployment()),
    }
}

/// REQ-MGW-009: a request of the control plane's model verification. It is admitted against the quota of the deployment (the diagnostic ledger,
/// the same decision the server gave itself before), sent with the platform's key, and settled by the usage in the stream.
async fn diagnostic_chat_completions(
    State(state): State<Arc<GatewayState>>,
    Path((deployment_id, operation_id, origin)): Path<(Uuid, Uuid, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !is_control_plane(&state, &headers) {
        return refuse_grant();
    }
    if !DIAGNOSTIC_ORIGINS.contains(&origin.as_str()) {
        return refuse(StatusCode::BAD_REQUEST, "invalid_origin");
    }
    let deployment = match diagnostic_deployment(&state, deployment_id).await {
        Ok(deployment) => deployment,
        Err(response) => return response,
    };
    let adapter = match adapter_for(&state, &deployment, OutsideKey::SendWithout, false).await {
        Ok(adapter) => adapter,
        Err(response) => return response,
    };
    let Ok(estimate) = model_core::estimated_input_tokens_of_body(&body) else { return refuse(StatusCode::BAD_REQUEST, "invalid_request") };
    let settings = model_core::DeploymentSettings::from_body(&deployment.body);
    let reserved = i64::try_from(estimate).unwrap_or(i64::MAX).saturating_add(settings.max_output_tokens.unwrap_or_default());
    let request_key = match model_core::admit_diagnostic(state.ledger.as_ref(), &settings, deployment_id, operation_id, &origin, reserved).await {
        Ok(model_core::DiagnosticAdmission::Admitted { request_key }) => request_key,
        Ok(refusal) => {
            let status = StatusCode::from_u16(refusal.refusal_status().unwrap_or(429)).unwrap_or(StatusCode::TOO_MANY_REQUESTS);
            return (status, axum::Json(refusal.refusal_body().unwrap_or_default())).into_response();
        }
        Err(error) => {
            tracing::error!(%error, %deployment_id, "gateway could not admit a diagnostic request");
            return refuse(StatusCode::SERVICE_UNAVAILABLE, "platform_unavailable");
        }
    };
    let body = output_cap::OutputCapParameter::from_body(&deployment.body).apply(body);
    let settlement = accounting::Settlement::Diagnostic { deployment_id, request_key };
    match adapter.stream_raw(body, CancellationToken::new()).await {
        Ok(upstream) => stream_and_settle(state.ledger.clone(), upstream, settlement),
        Err(error) => {
            tracing::warn!(%error, %deployment_id, "the provider could not be reached");
            settlement.settle(state.ledger.as_ref(), "transient_failure", None, None, None).await;
            refuse(StatusCode::BAD_GATEWAY, "provider_unreachable")
        }
    }
}

/// REQ-MGW-009: the list of models the provider of a deployment offers. It costs no tokens, so it is not admitted against the quota.
async fn diagnostic_models(State(state): State<Arc<GatewayState>>, Path((deployment_id, _operation_id, origin)): Path<(Uuid, Uuid, String)>, headers: HeaderMap) -> Response {
    if !is_control_plane(&state, &headers) {
        return refuse_grant();
    }
    if !DIAGNOSTIC_ORIGINS.contains(&origin.as_str()) {
        return refuse(StatusCode::BAD_REQUEST, "invalid_origin");
    }
    let deployment = match diagnostic_deployment(&state, deployment_id).await {
        Ok(deployment) => deployment,
        Err(response) => return response,
    };
    let adapter = match adapter_for(&state, &deployment, OutsideKey::SendWithout, false).await {
        Ok(adapter) => adapter,
        Err(response) => return response,
    };
    match adapter.list_models_raw().await {
        Ok(upstream) => {
            let mut response = Response::builder().status(upstream.status);
            if let Some(content_type) = &upstream.content_type {
                response = response.header(header::CONTENT_TYPE, content_type.as_str());
            }
            let stream = upstream.body.map(|chunk| chunk.map_err(|error| std::io::Error::other(error.to_string())));
            response.body(Body::from_stream(stream)).unwrap_or_else(|_| refuse(StatusCode::BAD_GATEWAY, "provider_unreachable"))
        }
        Err(error) => {
            tracing::warn!(%error, %deployment_id, "the provider could not be reached");
            refuse(StatusCode::BAD_GATEWAY, "provider_unreachable")
        }
    }
}
