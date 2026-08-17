//! Outbound webhook delivery (P1-14, `ARCHITECTURE.md` §4.2a — "Notification
//! Service delivers an HMAC-signed HTTP POST... to any URL registered
//! against a repository"). Three parts: the admin CRUD API for
//! `webhook_config` below, [`spawn_consumer`] (the actual delivery
//! pipeline, built on P1-12's `dlq::run_with_dlq`), and the delivery-log
//! query API.
//!
//! **The signing secret is a real `SecretStore` handle**, not a plaintext
//! column — the first real caller of P1-11's `KmsEnvelopeSecretStore`,
//! which named exactly this ("mirror/webhook creds") as its motivating use
//! case ahead of ever having a consumer.
//!
//! **Only `RepositoryUpdated` triggers a delivery in this phase.**
//! §4.2a's own list also names `MergeRequestOpened`/`MergeRequestUpdated`/
//! tag creation, none of which exist as domain events yet (Merge Request
//! is Phase 2's review-service) — this consumer subscribes to exactly the
//! one real event that exists today, not a placeholder for events that
//! don't.
//!
//! **Delivery-row idempotency across retries.** `webhook_delivery`'s
//! natural key is `(webhook_config_id, repo, ref_name, old_oid, new_oid)`
//! — the same four fields that already identify one real push
//! (`RepositoryUpdated`/`outbox`). A retried delivery attempt (the DLQ
//! wrapper's own bounded retry) upserts the *same* row rather than
//! creating a new one, so `attempt_count`/`status` on one row is the
//! whole history for that (webhook, push) pair, not something to sum
//! across several.
//!
//! **The already-delivered guard (`if status == "delivered", skip`) is a
//! real, accepted TOCTOU race, not airtight — named here rather than
//! assumed away.** It's a plain `SELECT` followed later by an `UPDATE`,
//! not a single atomic compare-and-swap, so a genuine Kafka redelivery of
//! the same message *while the first delivery's own `attempt_delivery`
//! HTTP call is still in flight* can read "not yet delivered" twice and
//! call the receiver twice — `attempt_count` ends up one or more higher
//! than the minimum real retry count would need, and the receiver sees
//! one extra (still validly HMAC-signed) request. Found by hand: a real,
//! reproducible extra delivery under genuine consumer-group contention
//! (two independent test consumers competing for real CPU time long
//! enough to trip a session-timeout rebalance mid-delivery). This is the
//! same class of tradeoff `search_indexer.rs`'s own doc already accepts
//! for the identical "Kafka is at-least-once, not exactly-once" reason —
//! a real receiver's own webhook handler already has to tolerate a
//! redelivered `RepositoryUpdated` from Kafka's own contract regardless,
//! so an occasional duplicate outbound POST is a bounded, already-priced-in
//! cost, not silently swept under this module's own "idempotent" framing
//! above. Closing it for real would need an atomic claim (e.g. `UPDATE
//! ... SET status = 'in_progress' WHERE status = 'pending' RETURNING`)
//! before `attempt_delivery` runs — real, deliberately deferred future
//! work, not this phase's own DoD.

use crate::authn;
use crate::dlq::{run_with_dlq, HandlerOutcome};
use crate::events::{self, RepositoryUpdated};
use crate::state::AppState;
use auth::authz::{Action, Resource};
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    Json,
};
use chrono::{DateTime, Utc};
use common::{Error, RepoId};
use hmac::{Hmac, KeyInit, Mac};
use rdkafka::consumer::{Consumer, StreamConsumer};
use secrets::SecretStore;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

const MAX_RETRIES: u32 = 3;
const WEBHOOK_DLQ_TOPIC: &str = "webhook-deliveries.dlq";
const DELIVERY_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_LIMIT: i64 = 50;
const MAX_LIMIT: i64 = 200;
/// P4-2: resource limits for a webhook transform plugin. Generous, not
/// unbounded — a transform runs synchronously in the delivery path and
/// must not be able to hang or exhaust the process, matching
/// `crates/plugin`'s own "prove the limit blocks a runaway module" DoD.
const TRANSFORM_WASM_LIMITS: plugin::WasmLimits = plugin::WasmLimits { fuel: 10_000_000, max_memory_bytes: 16 * 1024 * 1024 };

// ---------------------------------------------------------------------
// Admin CRUD API
// ---------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct CreateWebhookRequest {
    pub url: String,
    /// The raw HMAC signing key, provided once and never returned —
    /// stored only as a `SecretStore` ciphertext handle from this point
    /// on (`put_secret`), the same "shown/accepted exactly once" shape
    /// `pats::create_pat` already established for a different credential.
    pub secret: String,
    /// P4-2 (`ARCHITECTURE.md` §4.5's own named example, "a custom
    /// webhook transformer"): an optional WASM module, base64-encoded,
    /// run over the outbound payload before it's HMAC-signed and sent.
    /// `None` (the default, and every webhook registered before P4-2)
    /// means "deliver the raw `RepositoryUpdated` JSON," unchanged.
    #[serde(default)]
    pub transform_wasm_base64: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct WebhookConfigResponse {
    pub id: Uuid,
    pub repo_id: Uuid,
    pub url: String,
    pub created_at: DateTime<Utc>,
    /// Whether a transform plugin is configured — the module bytes
    /// themselves are never read back out, the same "write-only secret"
    /// shape `secret`/`transform_wasm_base64` above already has no read
    /// path for either.
    pub has_transform: bool,
}

fn error_response(e: Error) -> axum::response::Response {
    match e {
        Error::NotFound(msg) => (StatusCode::NOT_FOUND, msg).into_response(),
        Error::InvalidInput(msg) => (StatusCode::BAD_REQUEST, msg).into_response(),
        Error::Forbidden(_) => authn::forbidden(e),
        other => {
            tracing::error!(error = %other, "webhook API request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

/// Authenticates, then requires `admin` on repo `id` — mirrors
/// `branch_protection::authorize`. Registering (or reading the delivery
/// history of) a webhook is a structural change to the repository, the
/// same class `admin` already covers for branch protection.
async fn authorize(state: &AppState, headers: &HeaderMap, id: RepoId) -> Result<auth::Claims, axum::response::Response> {
    let claims = authn::authenticate(state, headers).await?;
    state.authorizer.enforce(&claims, Resource::Repository(id), Action::Admin).await.map_err(authn::forbidden)?;
    Ok(claims)
}

pub async fn create_webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(req): Json<CreateWebhookRequest>,
) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id).await {
        return response;
    }
    if req.url.is_empty() || req.secret.is_empty() {
        return error_response(Error::InvalidInput("url and secret must both be non-empty".to_string()));
    }

    // Fail fast, at registration time, if the module doesn't even compile
    // -- catching a bad plugin here, in a synchronous request the caller
    // gets an immediate error from, beats discovering it only once a real
    // push tries to run it and every delivery attempt starts failing.
    let transform_wasm = match req.transform_wasm_base64.as_deref() {
        Some(b64) => {
            use base64::Engine;
            let bytes = match base64::engine::general_purpose::STANDARD.decode(b64) {
                Ok(bytes) => bytes,
                Err(e) => return error_response(Error::InvalidInput(format!("transform_wasm_base64 is not valid base64: {e}"))),
            };
            if let Err(e) = state.wasm_host.load(&bytes, TRANSFORM_WASM_LIMITS) {
                return error_response(Error::InvalidInput(format!("transform_wasm_base64 does not load as a valid plugin module: {e}")));
            }
            Some(bytes)
        }
        None => None,
    };

    let secret_id = match state.secret_store.put_secret(req.secret.as_bytes()).await {
        Ok(id) => id,
        Err(e) => return error_response(e),
    };

    let row: Result<(Uuid, DateTime<Utc>), sqlx::Error> = sqlx::query_as(
        "INSERT INTO webhook_config (repo_id, url, secret_id, transform_wasm) VALUES ($1, $2, $3, $4) RETURNING id, created_at",
    )
    .bind(id)
    .bind(&req.url)
    .bind(secret_id.as_uuid())
    .bind(&transform_wasm)
    .fetch_one(&state.db_pool)
    .await;

    match row {
        Ok((webhook_id, created_at)) => (
            StatusCode::CREATED,
            Json(WebhookConfigResponse { id: webhook_id, repo_id: id, url: req.url, created_at, has_transform: transform_wasm.is_some() }),
        )
            .into_response(),
        Err(e) => error_response(Error::Other(format!("failed to store webhook config: {e}"))),
    }
}

/// `(id, repo_id, url, created_at, transform_wasm)`.
type WebhookRow = (Uuid, Uuid, String, DateTime<Utc>, Option<Vec<u8>>);

pub async fn list_webhooks(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id).await {
        return response;
    }
    let rows: Result<Vec<WebhookRow>, sqlx::Error> = sqlx::query_as(
        "SELECT id, repo_id, url, created_at, transform_wasm FROM webhook_config WHERE repo_id = $1 ORDER BY created_at",
    )
    .bind(id)
    .fetch_all(&state.db_pool)
    .await;
    match rows {
        Ok(rows) => Json(
            rows.into_iter()
                .map(|(id, repo_id, url, created_at, transform_wasm)| WebhookConfigResponse {
                    id,
                    repo_id,
                    url,
                    created_at,
                    has_transform: transform_wasm.is_some(),
                })
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Err(e) => error_response(Error::Other(format!("failed to list webhook configs: {e}"))),
    }
}

pub async fn delete_webhook(State(state): State<AppState>, headers: HeaderMap, Path((id, webhook_id)): Path<(Uuid, Uuid)>) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id).await {
        return response;
    }
    let result = sqlx::query("DELETE FROM webhook_config WHERE id = $1 AND repo_id = $2").bind(webhook_id).bind(id).execute(&state.db_pool).await;
    match result {
        Ok(r) if r.rows_affected() == 0 => error_response(Error::NotFound(format!("webhook {webhook_id} on repo {id}"))),
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error_response(Error::Other(format!("failed to delete webhook config: {e}"))),
    }
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct WebhookDeliveryResponse {
    pub id: Uuid,
    pub repo: String,
    pub ref_name: String,
    pub old_oid: String,
    pub new_oid: String,
    pub status: String,
    pub attempt_count: i32,
    pub last_error: Option<String>,
    pub delivered_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
pub struct ListDeliveriesQuery {
    before: Option<DateTime<Utc>>,
    limit: Option<i64>,
}

/// `GET /repos/{id}/webhooks/{webhook_id}/deliveries` — the admin-visible
/// delivery log the DoD asks for. Same keyset-pagination shape as P1-13's
/// `GET /audit-events`.
pub async fn list_deliveries(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, webhook_id)): Path<(Uuid, Uuid)>,
    Query(query): Query<ListDeliveriesQuery>,
) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id).await {
        return response;
    }
    // Confirms the webhook actually belongs to this repo -- without this,
    // any admin of *any* repo could read any other repo's delivery log by
    // guessing a `webhook_id`, the same cross-tenant hole
    // `role_bindings::delete_binding`/`branch_protection::delete_rule`
    // already close for their own resources.
    let owner: Option<(Uuid,)> = sqlx::query_as("SELECT repo_id FROM webhook_config WHERE id = $1").bind(webhook_id).fetch_optional(&state.db_pool).await.unwrap_or(None);
    if owner.map(|(r,)| r) != Some(id) {
        return error_response(Error::NotFound(format!("webhook {webhook_id} on repo {id}")));
    }

    let limit = query.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let result = match query.before {
        Some(before) => {
            sqlx::query_as::<_, WebhookDeliveryResponse>(
                "SELECT id, repo, ref_name, old_oid, new_oid, status, attempt_count, last_error, delivered_at, created_at \
                 FROM webhook_delivery WHERE webhook_config_id = $1 AND created_at < $2 ORDER BY created_at DESC LIMIT $3",
            )
            .bind(webhook_id)
            .bind(before)
            .bind(limit)
            .fetch_all(&state.db_pool)
            .await
        }
        None => {
            sqlx::query_as::<_, WebhookDeliveryResponse>(
                "SELECT id, repo, ref_name, old_oid, new_oid, status, attempt_count, last_error, delivered_at, created_at \
                 FROM webhook_delivery WHERE webhook_config_id = $1 ORDER BY created_at DESC LIMIT $2",
            )
            .bind(webhook_id)
            .bind(limit)
            .fetch_all(&state.db_pool)
            .await
        }
    };
    match result {
        Ok(rows) => Json(rows).into_response(),
        Err(e) => error_response(Error::Other(format!("failed to list deliveries: {e}"))),
    }
}

// ---------------------------------------------------------------------
// Delivery pipeline
// ---------------------------------------------------------------------

/// Spawns the background consumer loop — the same shape as
/// `audit::spawn_consumer`/`policy_relay::spawn_consumer`. `group_id` is
/// shared (not per-node): a delivery must happen exactly once per
/// (webhook, push), not once per node. Real production always passes the
/// literal `"webhook-notifier"` (`main()`'s own call) so every real
/// cluster node shares one group as designed; see `audit::spawn_consumer`'s
/// own doc for why a test must instead pass its own fresh, unique id —
/// the identical class of Kafka-rebalance flakiness found and fixed
/// there applies here too (two of this module's own tests shared one
/// hardcoded literal the same way).
pub fn spawn_consumer(
    brokers: &str,
    db_pool: PgPool,
    secret_store: Arc<dyn SecretStore>,
    wasm_host: Arc<plugin::WasmHost>,
    http: reqwest::Client,
    group_id: &str,
) -> tokio::task::JoinHandle<()> {
    let consumer: StreamConsumer = rdkafka::ClientConfig::new()
        .set("bootstrap.servers", brokers)
        .set("group.id", group_id)
        .set("auto.offset.reset", "earliest")
        .set("enable.auto.commit", "false")
        .create()
        .unwrap_or_else(|e| panic!("failed to create the webhook notifier consumer: {e}"));
    consumer.subscribe(&[events::REPOSITORY_UPDATED_TOPIC]).expect("failed to subscribe to the repository-updated topic");

    let brokers = brokers.to_string();
    tokio::spawn(async move {
        run_with_dlq(consumer, &brokers, WEBHOOK_DLQ_TOPIC.to_string(), MAX_RETRIES, move |_topic, payload, attempt| {
            let db_pool = db_pool.clone();
            let secret_store = secret_store.clone();
            let wasm_host = wasm_host.clone();
            let http = http.clone();
            async move { deliver(&db_pool, &secret_store, &wasm_host, &http, &payload, attempt).await }
        })
        .await;
    })
}

/// One handler invocation: look up every webhook registered on the
/// pushed-to repository, attempt (or skip, if already delivered by an
/// earlier attempt) delivery to each, and report back whether *every*
/// target is now `delivered` (`Handled`) or at least one still needs
/// another attempt (`Retry`) — `run_with_dlq` decides, from `attempt`
/// alone, whether that means "try again" or "give up," which is exactly
/// why this function also uses `attempt` to know when *it* should mark a
/// still-failing row `dead_lettered` rather than leaving it `pending`
/// forever once the wrapper stops calling back in.
async fn deliver(
    db_pool: &PgPool,
    secret_store: &Arc<dyn SecretStore>,
    wasm_host: &Arc<plugin::WasmHost>,
    http: &reqwest::Client,
    payload: &[u8],
    attempt: u32,
) -> HandlerOutcome {
    let event: RepositoryUpdated = match serde_json::from_slice(payload) {
        Ok(e) => e,
        Err(e) => return HandlerOutcome::Poison(format!("malformed RepositoryUpdated payload: {e}")),
    };
    let Ok(repo_uuid) = Uuid::parse_str(&event.repo) else {
        return HandlerOutcome::Poison(format!("RepositoryUpdated.repo is not a UUID: {}", event.repo));
    };

    let configs: Vec<(Uuid, String, Uuid, Option<Vec<u8>>)> = match sqlx::query_as(
        "SELECT id, url, secret_id, transform_wasm FROM webhook_config WHERE repo_id = $1",
    )
    .bind(repo_uuid)
    .fetch_all(db_pool)
    .await
    {
        Ok(rows) => rows,
        Err(e) => return HandlerOutcome::Retry(format!("failed to list webhook configs for repo {repo_uuid}: {e}")),
    };
    if configs.is_empty() {
        return HandlerOutcome::Handled;
    }

    let mut any_pending = false;
    for (config_id, url, secret_id, transform_wasm) in configs {
        // Idempotent row creation: a retried attempt for the same
        // (config, push) upserts the same row rather than creating a new
        // delivery-log entry.
        if let Err(e) = sqlx::query(
            "INSERT INTO webhook_delivery (webhook_config_id, repo, ref_name, old_oid, new_oid) VALUES ($1, $2, $3, $4, $5) \
             ON CONFLICT (webhook_config_id, repo, ref_name, old_oid, new_oid) DO NOTHING",
        )
        .bind(config_id)
        .bind(&event.repo)
        .bind(&event.r#ref)
        .bind(&event.old)
        .bind(&event.new)
        .execute(db_pool)
        .await
        {
            any_pending = true;
            tracing::error!(error = %e, config_id = %config_id, "failed to record a webhook_delivery row");
            continue;
        }

        let status: Option<(String,)> = sqlx::query_as(
            "SELECT status FROM webhook_delivery WHERE webhook_config_id = $1 AND repo = $2 AND ref_name = $3 AND old_oid = $4 AND new_oid = $5",
        )
        .bind(config_id)
        .bind(&event.repo)
        .bind(&event.r#ref)
        .bind(&event.old)
        .bind(&event.new)
        .fetch_optional(db_pool)
        .await
        .ok()
        .flatten();
        if status.as_ref().map(|(s,)| s.as_str()) == Some("delivered") {
            continue; // an earlier attempt already got this one -- don't redeliver.
        }

        let outcome = attempt_delivery(secret_store, http, wasm_host, &url, secret_id, payload, transform_wasm.as_deref()).await;
        let is_final_attempt = attempt >= MAX_RETRIES;
        match outcome {
            Ok(()) => {
                let _ = sqlx::query(
                    "UPDATE webhook_delivery SET status = 'delivered', delivered_at = now(), attempt_count = attempt_count + 1 \
                     WHERE webhook_config_id = $1 AND repo = $2 AND ref_name = $3 AND old_oid = $4 AND new_oid = $5",
                )
                .bind(config_id)
                .bind(&event.repo)
                .bind(&event.r#ref)
                .bind(&event.old)
                .bind(&event.new)
                .execute(db_pool)
                .await;
            }
            Err(reason) => {
                any_pending = true;
                let new_status = if is_final_attempt { "dead_lettered" } else { "pending" };
                let _ = sqlx::query(
                    "UPDATE webhook_delivery SET attempt_count = attempt_count + 1, last_error = $1, status = $2 \
                     WHERE webhook_config_id = $3 AND repo = $4 AND ref_name = $5 AND old_oid = $6 AND new_oid = $7",
                )
                .bind(&reason)
                .bind(new_status)
                .bind(config_id)
                .bind(&event.repo)
                .bind(&event.r#ref)
                .bind(&event.old)
                .bind(&event.new)
                .execute(db_pool)
                .await;
            }
        }
    }

    if any_pending {
        HandlerOutcome::Retry(format!("at least one webhook delivery for repo {repo_uuid} is still not delivered"))
    } else {
        HandlerOutcome::Handled
    }
}

type HmacSha256 = Hmac<Sha256>;

/// Resolves the signing secret, HMAC-SHA256-signs `payload`, and POSTs it
/// with the signature as `X-Hub-Signature-256: sha256=<hex>` — the same
/// header GitHub/GitLab use, so an existing receiver implementation (or
/// `scripts/webhook-receiver-example.py`) needs no platform-specific
/// verification logic.
async fn attempt_delivery(
    secret_store: &Arc<dyn SecretStore>,
    http: &reqwest::Client,
    wasm_host: &Arc<plugin::WasmHost>,
    url: &str,
    secret_id: Uuid,
    payload: &[u8],
    transform_wasm: Option<&[u8]>,
) -> Result<(), String> {
    // P4-2: run the configured transform, if any, before signing -- the
    // receiver's own signature check must cover exactly the bytes it
    // actually gets, so this has to happen ahead of `mac.update` below,
    // not as a separate post-signing step.
    let payload: std::borrow::Cow<'_, [u8]> = match transform_wasm {
        Some(wasm) => {
            let transformed = wasm_host
                .load(wasm, TRANSFORM_WASM_LIMITS)
                .and_then(|mut module| module.call_bytes_to_bytes(payload))
                .map_err(|e| format!("webhook payload transform failed: {e}"))?;
            std::borrow::Cow::Owned(transformed)
        }
        None => std::borrow::Cow::Borrowed(payload),
    };

    let key = secret_store.resolve(common::SecretId::new(secret_id)).await.map_err(|e| format!("failed to resolve webhook secret: {e}"))?;
    let mut mac = HmacSha256::new_from_slice(key.as_bytes()).map_err(|e| format!("invalid HMAC key: {e}"))?;
    mac.update(&payload);
    let signature = hex_encode(&mac.finalize().into_bytes());

    let response = http
        .post(url)
        .header("content-type", "application/json")
        .header("X-Hub-Signature-256", format!("sha256={signature}"))
        .timeout(DELIVERY_TIMEOUT)
        .body(payload.into_owned())
        .send()
        .await
        .map_err(|e| format!("request failed: {e}"))?;

    if response.status().is_success() {
        Ok(())
    } else {
        Err(format!("receiver returned {}", response.status()))
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
