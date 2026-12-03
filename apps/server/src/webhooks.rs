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
//! natural key is `(webhook_config_id, event_type, dedup_key)` —
//! `dedup_key` a plain string each event type derives from whatever
//! actually identifies one occurrence of it (`push_dedup_key`/
//! `task_status_dedup_key`, below), not a fixed set of columns
//! (`agent-task-orchestration` task 3.1, design.md, Развилка 14 — this
//! replaced two hand-rolled column tuples that would have kept growing
//! by one per new event type). A retried delivery attempt (the DLQ
//! wrapper's own bounded retry) upserts the *same* row rather than
//! creating a new one, so `attempt_count`/`status` on one row is the
//! whole history for that (webhook, event) pair, not something to sum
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

/// task-webhooks (REQ-TWH-001): the user-facing event vocabulary
/// (`webhook_config.events`) -- kept distinct from the internal Kafka
/// topic slugs (`events::REPOSITORY_UPDATED_TOPIC`/`events::
/// TASK_STATUS_CHANGED_TOPIC`) since a caller subscribes to a *kind* of
/// thing ("push"), not a wire-level topic name. [`deliver`] is the one
/// place that maps a topic back to which of these kinds it is.
const EVENT_PUSH: &str = "push";
const EVENT_TASK_STATUS_CHANGED: &str = "task_status_changed";
/// `agent-task-orchestration` task 3.2. "MR ready for review" in the
/// vocabulary this list already speaks, not `mark_ready` (the tool/route
/// name) -- consistent with `task_status_changed` naming a fact, not the
/// endpoint that causes it.
const EVENT_REVIEW_REQUESTED: &str = "review_requested";
/// `agent-task-orchestration` task 3.3.
const EVENT_COMMENT_POSTED: &str = "comment_posted";
/// The event types a webhook can subscribe to. The one real source of
/// truth `validate_events` checks against -- `webhook_config.events` has
/// no DB-level CHECK anymore (`agent-task-orchestration` task 3.2,
/// db/changelogs/0107: dropped rather than grown one migration per new
/// event type, the same call task 3.1 already made for
/// `webhook_delivery`'s own shape). A future event type is a one-line
/// addition here, nothing else.
const KNOWN_EVENTS: &[&str] = &[EVENT_PUSH, EVENT_TASK_STATUS_CHANGED, EVENT_REVIEW_REQUESTED, EVENT_COMMENT_POSTED];

/// task-webhooks (REQ-TWH-001): rejects an empty subscription or an
/// unrecognized event name with a real 400, rather than letting a typo
/// reach the delivery pipeline and silently match nothing.
fn validate_events(events: &[String]) -> Result<(), Error> {
    if events.is_empty() {
        return Err(Error::InvalidInput("events must not be empty".to_string()));
    }
    for e in events {
        if !KNOWN_EVENTS.contains(&e.as_str()) {
            return Err(Error::InvalidInput(format!("unrecognized event {e:?}; must be one of {}", KNOWN_EVENTS.join(", "))));
        }
    }
    Ok(())
}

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
    /// task-webhooks (REQ-TWH-001): which event types this webhook
    /// should receive. `None` (the default) means `["push"]` -- the
    /// same behavior every webhook already had before this field
    /// existed, so a caller that has never heard of `task_status_changed`
    /// keeps working unchanged.
    #[serde(default)]
    pub events: Option<Vec<String>>,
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
    /// task-webhooks (REQ-TWH-001): the event types this webhook is
    /// actually subscribed to.
    pub events: Vec<String>,
}

/// Found live (task-webhooks 1.6's own dogfood verification): before this,
/// a URL missing its `http(s)://` scheme (e.g. `127.0.0.1:18099`, a
/// plausible typo -- `Url::parse` reads everything before the first `:`
/// as the scheme, and a scheme cannot start with a digit) was accepted at
/// registration time and only ever surfaced later, as an opaque
/// `request failed: builder error` on every real delivery attempt, dead-
/// lettered after the maximum retries -- reqwest builds and validates the
/// request lazily, so nothing before `.send()` catches a malformed URL.
/// Rejecting it here, at the one place a human can still fix it in one
/// step, is strictly better than a working admin UI that silently stores
/// something that can never deliver.
fn validate_webhook_url(url: &str) -> Result<(), Error> {
    let parsed = reqwest::Url::parse(url).map_err(|e| Error::InvalidInput(format!("url is not a valid absolute URL: {e}")))?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err(Error::InvalidInput(format!("url must use http or https, got scheme {:?}", parsed.scheme())));
    }
    Ok(())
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
// Deliberate: see authn.rs's own note on this idiom.
#[allow(clippy::result_large_err)]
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
    if let Err(e) = validate_webhook_url(&req.url) {
        return error_response(e);
    }
    let webhook_events = req.events.clone().unwrap_or_else(|| vec![EVENT_PUSH.to_string()]);
    if let Err(e) = validate_events(&webhook_events) {
        return error_response(e);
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
        "INSERT INTO webhook_config (repo_id, url, secret_id, transform_wasm, events) VALUES ($1, $2, $3, $4, $5) RETURNING id, created_at",
    )
    .bind(id)
    .bind(&req.url)
    .bind(secret_id.as_uuid())
    .bind(&transform_wasm)
    .bind(&webhook_events)
    .fetch_one(&state.db_pool)
    .await;

    match row {
        Ok((webhook_id, created_at)) => (
            StatusCode::CREATED,
            Json(WebhookConfigResponse { id: webhook_id, repo_id: id, url: req.url, created_at, has_transform: transform_wasm.is_some(), events: webhook_events }),
        )
            .into_response(),
        Err(e) => error_response(Error::Other(format!("failed to store webhook config: {e}"))),
    }
}

/// `(id, repo_id, url, created_at, transform_wasm, events)`.
type WebhookRow = (Uuid, Uuid, String, DateTime<Utc>, Option<Vec<u8>>, Vec<String>);

pub async fn list_webhooks(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id).await {
        return response;
    }
    let rows: Result<Vec<WebhookRow>, sqlx::Error> = sqlx::query_as(
        "SELECT id, repo_id, url, created_at, transform_wasm, events FROM webhook_config WHERE repo_id = $1 ORDER BY created_at",
    )
    .bind(id)
    .fetch_all(&state.db_pool)
    .await;
    match rows {
        Ok(rows) => Json(
            rows.into_iter()
                .map(|(id, repo_id, url, created_at, transform_wasm, events)| WebhookConfigResponse {
                    id,
                    repo_id,
                    url,
                    created_at,
                    has_transform: transform_wasm.is_some(),
                    events,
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

/// NF-13: "edit" — today the only way to fix a typo'd URL was
/// delete-and-recreate, which (unlike this) throws away the delivery
/// log via `webhook_delivery`'s `ON DELETE CASCADE` on `webhook_config`
/// (`0014-webhook.sql:42`). Deliberately URL-only: the signing secret has
/// its own dedicated `rotate_webhook_secret` below (a materially
/// different operation — it mints a new `SecretStore` handle, not a
/// plain column update), and the transform module is a write-once
/// creation-time input with no established "edit in place" need.
#[derive(Debug, Deserialize)]
pub struct PatchWebhookRequest {
    pub url: String,
    /// task-webhooks (REQ-TWH-001): when given, replaces the webhook's
    /// event subscription; when omitted, the existing subscription is
    /// left untouched -- a URL-only edit must not silently reset it back
    /// to `["push"]`.
    #[serde(default)]
    pub events: Option<Vec<String>>,
}

pub async fn patch_webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, webhook_id)): Path<(Uuid, Uuid)>,
    Json(req): Json<PatchWebhookRequest>,
) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id).await {
        return response;
    }
    if req.url.is_empty() {
        return error_response(Error::InvalidInput("url must not be empty".to_string()));
    }
    if let Err(e) = validate_webhook_url(&req.url) {
        return error_response(e);
    }
    if let Some(events) = &req.events
        && let Err(e) = validate_events(events)
    {
        return error_response(e);
    }

    let row: Result<Option<WebhookRow>, sqlx::Error> = sqlx::query_as(
        "UPDATE webhook_config SET url = $1, events = COALESCE($2, events) WHERE id = $3 AND repo_id = $4 \
         RETURNING id, repo_id, url, created_at, transform_wasm, events",
    )
    .bind(&req.url)
    .bind(&req.events)
    .bind(webhook_id)
    .bind(id)
    .fetch_optional(&state.db_pool)
    .await;

    match row {
        Ok(Some((id, repo_id, url, created_at, transform_wasm, events))) => {
            Json(WebhookConfigResponse { id, repo_id, url, created_at, has_transform: transform_wasm.is_some(), events }).into_response()
        }
        Ok(None) => error_response(Error::NotFound(format!("webhook {webhook_id} on repo {id}"))),
        Err(e) => error_response(Error::Other(format!("failed to update webhook config: {e}"))),
    }
}

/// NF-13: secret rotation, **in place** — the delete-and-recreate
/// workaround this replaces is the single most actively dangerous of the
/// three gaps this task closes (`tasks/new_features_plan.md`'s own
/// UI-13 row calls this out explicitly): deleting a `webhook_config` row
/// `CASCADE`s to delete every `webhook_delivery` row referencing it
/// (`0014-webhook.sql:42`), so rotating a secret the old way silently
/// erased the entire delivery history. `SecretStore` has no in-place
/// overwrite of an existing handle (`put_secret`/`resolve`/`delete_secret`
/// only — see `crates/secrets/src/lib.rs`), so "in place" here means: the
/// `webhook_config`/`webhook_delivery` *rows* are never touched except
/// one column (`secret_id`) — mint a new secret, point the existing
/// config row at it, then clean up the orphaned old one. The old
/// secret's cleanup is best-effort (logged, not fatal) — an admin who
/// just rotated a leaked secret needs the *new* secret live immediately
/// far more than they need the old row garbage-collected synchronously.
#[derive(Debug, Deserialize)]
pub struct RotateWebhookSecretRequest {
    pub secret: String,
}

pub async fn rotate_webhook_secret(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, webhook_id)): Path<(Uuid, Uuid)>,
    Json(req): Json<RotateWebhookSecretRequest>,
) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id).await {
        return response;
    }
    if req.secret.is_empty() {
        return error_response(Error::InvalidInput("secret must not be empty".to_string()));
    }

    let old: Option<(Uuid,)> =
        sqlx::query_as("SELECT secret_id FROM webhook_config WHERE id = $1 AND repo_id = $2").bind(webhook_id).bind(id).fetch_optional(&state.db_pool).await.unwrap_or(None);
    let Some((old_secret_id,)) = old else {
        return error_response(Error::NotFound(format!("webhook {webhook_id} on repo {id}")));
    };

    let new_secret_id = match state.secret_store.put_secret(req.secret.as_bytes()).await {
        Ok(id) => id,
        Err(e) => return error_response(e),
    };

    let row: Result<Option<WebhookRow>, sqlx::Error> = sqlx::query_as(
        "UPDATE webhook_config SET secret_id = $1 WHERE id = $2 AND repo_id = $3 \
         RETURNING id, repo_id, url, created_at, transform_wasm, events",
    )
    .bind(new_secret_id.as_uuid())
    .bind(webhook_id)
    .bind(id)
    .fetch_optional(&state.db_pool)
    .await;

    let row = match row {
        Ok(Some(row)) => row,
        Ok(None) => return error_response(Error::NotFound(format!("webhook {webhook_id} on repo {id}"))),
        Err(e) => return error_response(Error::Other(format!("failed to rotate webhook secret: {e}"))),
    };

    if let Err(e) = state.secret_store.delete_secret(common::SecretId::new(old_secret_id)).await {
        tracing::warn!(error = %e, webhook_id = %webhook_id, "failed to delete the old webhook secret after rotation (the new one is already live)");
    }

    let (id, repo_id, url, created_at, transform_wasm, events) = row;
    Json(WebhookConfigResponse { id, repo_id, url, created_at, has_transform: transform_wasm.is_some(), events }).into_response()
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct WebhookDeliveryResponse {
    pub id: Uuid,
    /// task-webhooks: `"push"`, `"task_status_changed"`, or a future
    /// event type -- `webhook_delivery.event_type`, always set.
    pub event_type: String,
    /// `agent-task-orchestration` task 3.1 (design.md, Развилка 14): the
    /// actual delivered event, verbatim, for any event type -- replaces
    /// the eight per-shape nullable columns this used to be
    /// (`repo`/`ref_name`/`old_oid`/`new_oid`/`agent_task_id`/
    /// `old_status`/`new_status`/`occurred_at`). A `task_status_changed`
    /// row recorded before this migration carries only the four fields
    /// that were ever stored for it, marked `_reconstructed: true` --
    /// see [`redeliver_delivery`]'s own doc for why that distinction
    /// matters, not just historically.
    pub payload: serde_json::Value,
    pub status: String,
    pub attempt_count: i32,
    pub last_error: Option<String>,
    pub delivered_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    /// NF-13: the real HTTP status code the receiver returned on the
    /// *most recent* attempt — `None` if no attempt has ever gotten a
    /// response back (e.g. every attempt so far failed to even connect).
    pub response_status: Option<i32>,
    /// NF-13: the receiver's response body from the most recent attempt,
    /// truncated to `MAX_RESPONSE_BODY_LEN` bytes — see that constant's
    /// own doc for why this is a debug aid, not a payload archive.
    pub response_body: Option<String>,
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
                "SELECT id, event_type, payload, \
                 status, attempt_count, last_error, delivered_at, created_at, response_status, response_body \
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
                "SELECT id, event_type, payload, \
                 status, attempt_count, last_error, delivered_at, created_at, response_status, response_body \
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

/// NF-13: `POST .../deliveries/{delivery_id}/redeliver` — re-sends a
/// past delivery on demand, over the exact same signing/transform path
/// [`attempt_delivery`] (below) already uses for the real, automatic
/// pipeline, so a manual redelivery is indistinguishable from a real one
/// on the receiver's end (same signature scheme, same transform applied).
/// Re-serializes the stored `payload` column -- the actual delivered
/// event, for any event type (`agent-task-orchestration` task 3.1,
/// design.md, Развилка 14) -- rather than reconstructing it from
/// per-shape columns the way this used to.
///
/// Updates the *same* delivery row in place (never inserts a new one —
/// `webhook_delivery_dedup_uq` wouldn't allow a second row for this
/// event anyway) — a successful manual redelivery marks it `delivered`;
/// a failed one marks it `dead_lettered`, since a manual redelivery is
/// itself the final word (there's no automatic follow-up retry after
/// one, unlike the bounded background retries `deliver` below performs).
///
/// **One real, named exception, not a shape restriction anymore:** a
/// `task_status_changed` row recorded *before* this migration carries
/// only the four columns that were ever stored for it (`_reconstructed:
/// true` in its backfilled `payload`), not the original event — no
/// `title`, `repo_id`, `claimed_by`, `skill_tags`, or OpenSpec linkage.
/// Redelivering it would mean sending a payload missing real fields,
/// worse than a named, honest 400 — the same argument that justified
/// refusing *every* `task_status_changed` redelivery before this
/// migration, now scoped to exactly the rows it actually applies to.
pub async fn redeliver_delivery(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((id, webhook_id, delivery_id)): Path<(Uuid, Uuid, Uuid)>,
) -> impl IntoResponse {
    let repo_id = RepoId::new(id);
    if let Err(response) = authorize(&state, &headers, repo_id).await {
        return response;
    }

    let delivery: Option<(String, serde_json::Value)> = sqlx::query_as(
        "SELECT wd.event_type, wd.payload FROM webhook_delivery wd \
         JOIN webhook_config wc ON wc.id = wd.webhook_config_id \
         WHERE wd.id = $1 AND wd.webhook_config_id = $2 AND wc.repo_id = $3",
    )
    .bind(delivery_id)
    .bind(webhook_id)
    .bind(id)
    .fetch_optional(&state.db_pool)
    .await
    .unwrap_or(None);
    let Some((event_type, payload_json)) = delivery else {
        return error_response(Error::NotFound(format!("delivery {delivery_id} on webhook {webhook_id}")));
    };
    if payload_json.get("_reconstructed").and_then(|v| v.as_bool()) == Some(true) {
        return error_response(Error::InvalidInput(format!(
            "redelivery is not supported for this {event_type} delivery: it predates full payload storage, and its original payload was not preserved"
        )));
    }

    let config: Option<(String, Uuid, Option<Vec<u8>>)> =
        sqlx::query_as("SELECT url, secret_id, transform_wasm FROM webhook_config WHERE id = $1").bind(webhook_id).fetch_optional(&state.db_pool).await.unwrap_or(None);
    let Some((url, secret_id, transform_wasm)) = config else {
        return error_response(Error::NotFound(format!("webhook {webhook_id} on repo {id}")));
    };

    let payload = match serde_json::to_vec(&payload_json) {
        Ok(bytes) => bytes,
        Err(e) => return error_response(Error::Other(format!("failed to re-encode the delivery event: {e}"))),
    };

    let outcome = attempt_delivery(&state.secret_store, &state.http_client, &state.wasm_host, &url, secret_id, &payload, transform_wasm.as_deref()).await;
    let new_status = if outcome.success { "delivered" } else { "dead_lettered" };

    let updated: Result<Option<WebhookDeliveryResponse>, sqlx::Error> = sqlx::query_as(
        "UPDATE webhook_delivery SET status = $1, attempt_count = attempt_count + 1, last_error = $2, \
         response_status = $3, response_body = $4, \
         delivered_at = CASE WHEN $5 THEN now() ELSE delivered_at END \
         WHERE id = $6 \
         RETURNING id, event_type, payload, \
         status, attempt_count, last_error, delivered_at, created_at, response_status, response_body",
    )
    .bind(new_status)
    .bind(&outcome.error)
    .bind(outcome.status)
    .bind(&outcome.body)
    .bind(outcome.success)
    .bind(delivery_id)
    .fetch_optional(&state.db_pool)
    .await;

    match updated {
        Ok(Some(row)) => Json(row).into_response(),
        Ok(None) => error_response(Error::NotFound(format!("delivery {delivery_id} on webhook {webhook_id}"))),
        Err(e) => error_response(Error::Other(format!("failed to record the redelivery attempt: {e}"))),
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
#[allow(clippy::panic, clippy::unwrap_used)] // Deliberate: unrecoverable process/consumer bootstrap failure -- see main.rs's own startup-panic sites for the same reasoning (fail fast and loud, there is no sensible Result-returning caller to hand this to).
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
    consumer
        .subscribe(&[
            events::REPOSITORY_UPDATED_TOPIC,
            events::TASK_STATUS_CHANGED_TOPIC,
            events::REVIEW_REQUESTED_TOPIC,
            events::COMMENT_POSTED_TOPIC,
        ])
        .expect("failed to subscribe to the repository-updated, task-status-changed, review-requested and comment-posted topics");

    let brokers = brokers.to_string();
    tokio::spawn(async move {
        run_with_dlq(consumer, &brokers, WEBHOOK_DLQ_TOPIC.to_string(), MAX_RETRIES, move |topic, payload, attempt| {
            let db_pool = db_pool.clone();
            let secret_store = secret_store.clone();
            let wasm_host = wasm_host.clone();
            let http = http.clone();
            async move { deliver(&db_pool, &secret_store, &wasm_host, &http, &topic, &payload, attempt).await }
        })
        .await;
    })
}

/// task-webhooks (REQ-TWH-001/002), reshaped by `agent-task-orchestration`
/// task 3.1 (design.md, Развилка 14): resolves which repository and
/// dedup key this topic's payload carries, then hands off to
/// [`deliver_generic`] -- the one delivery loop every event type now
/// shares, since `webhook_delivery` no longer has a per-type column
/// shape for that loop to differ over. Only the *parsing* differs per
/// event, which is what the two small `*_dedup_key` functions below
/// exist to isolate.
async fn deliver(
    db_pool: &PgPool,
    secret_store: &Arc<dyn SecretStore>,
    wasm_host: &Arc<plugin::WasmHost>,
    http: &reqwest::Client,
    topic: &str,
    payload: &[u8],
    attempt: u32,
) -> HandlerOutcome {
    let (event_type, repo_uuid, dedup_key) = match topic {
        events::REPOSITORY_UPDATED_TOPIC => match push_dedup_key(payload) {
            Ok((repo_uuid, key)) => (EVENT_PUSH, repo_uuid, key),
            Err(e) => return HandlerOutcome::Poison(e),
        },
        events::TASK_STATUS_CHANGED_TOPIC => match task_status_dedup_key(payload) {
            Ok((repo_uuid, key)) => (EVENT_TASK_STATUS_CHANGED, repo_uuid, key),
            Err(e) => return HandlerOutcome::Poison(e),
        },
        events::REVIEW_REQUESTED_TOPIC => match review_requested_dedup_key(payload) {
            Ok((repo_uuid, key)) => (EVENT_REVIEW_REQUESTED, repo_uuid, key),
            Err(e) => return HandlerOutcome::Poison(e),
        },
        events::COMMENT_POSTED_TOPIC => match comment_posted_dedup_key(payload) {
            Ok((repo_uuid, key)) => (EVENT_COMMENT_POSTED, repo_uuid, key),
            Err(e) => return HandlerOutcome::Poison(e),
        },
        other => return HandlerOutcome::Poison(format!("webhook consumer received an unexpected topic: {other}")),
    };
    deliver_generic(db_pool, secret_store, wasm_host, http, event_type, repo_uuid, &dedup_key, payload, attempt).await
}

/// A push's natural key -- `ref_name:old_oid:new_oid`, the same three
/// fields the pre-task-3.1 `UNIQUE (webhook_config_id, repo, ref_name,
/// old_oid, new_oid)` constraint used (`repo` itself is redundant with
/// `webhook_config_id`, which already names one repository) -- plus the
/// repository id `deliver_generic` needs to find subscribed configs.
fn push_dedup_key(payload: &[u8]) -> Result<(Uuid, String), String> {
    let event: RepositoryUpdated = serde_json::from_slice(payload).map_err(|e| format!("malformed RepositoryUpdated payload: {e}"))?;
    let repo_uuid = Uuid::parse_str(&event.repo).map_err(|_| format!("RepositoryUpdated.repo is not a UUID: {}", event.repo))?;
    Ok((repo_uuid, format!("{}:{}:{}", event.r#ref, event.old, event.new)))
}

/// A task transition's natural key -- `task_id:old_status:new_status:occurred_at`,
/// the same four fields the pre-task-3.1 partial unique index used.
fn task_status_dedup_key(payload: &[u8]) -> Result<(Uuid, String), String> {
    let event: serde_json::Value = serde_json::from_slice(payload).map_err(|e| format!("malformed TaskStatusChanged payload: {e}"))?;
    let repo_uuid = event
        .get("repo_id")
        .and_then(|v| v.as_str())
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| format!("TaskStatusChanged.repo_id missing or not a UUID: {event}"))?;
    let task_id = event.get("task_id").and_then(|v| v.as_str()).ok_or_else(|| format!("TaskStatusChanged.task_id missing: {event}"))?;
    let old_status = event.get("old_status").and_then(|v| v.as_str()).ok_or_else(|| format!("TaskStatusChanged.old_status missing: {event}"))?;
    let new_status = event.get("new_status").and_then(|v| v.as_str()).ok_or_else(|| format!("TaskStatusChanged.new_status missing: {event}"))?;
    let occurred_at = event.get("occurred_at").and_then(|v| v.as_str()).ok_or_else(|| format!("TaskStatusChanged.occurred_at missing: {event}"))?;
    Ok((repo_uuid, format!("{task_id}:{old_status}:{new_status}:{occurred_at}")))
}

/// A review request's natural key -- `mr_id:occurred_at`. `mr_id` alone
/// would already be unique in practice (`MergeRequestRepository::
/// mark_ready` refuses a repeat call, so one MR can only ever produce
/// one real occurrence), but pairing it with `occurred_at` keeps the
/// same shape `task_status_dedup_key` uses rather than leaning on that
/// one-shot behavior as an implicit invariant this function would
/// otherwise silently depend on.
fn review_requested_dedup_key(payload: &[u8]) -> Result<(Uuid, String), String> {
    let event: serde_json::Value = serde_json::from_slice(payload).map_err(|e| format!("malformed ReviewRequested payload: {e}"))?;
    let repo_uuid = event
        .get("repo_id")
        .and_then(|v| v.as_str())
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| format!("ReviewRequested.repo_id missing or not a UUID: {event}"))?;
    let mr_id = event.get("mr_id").and_then(|v| v.as_str()).ok_or_else(|| format!("ReviewRequested.mr_id missing: {event}"))?;
    let occurred_at = event.get("occurred_at").and_then(|v| v.as_str()).ok_or_else(|| format!("ReviewRequested.occurred_at missing: {event}"))?;
    Ok((repo_uuid, format!("{mr_id}:{occurred_at}")))
}

/// `agent-task-orchestration` task 3.3. Unlike the natural keys above,
/// a comment already carries one real, unique primary key per
/// occurrence -- `comment_id` alone is the dedup key, no composing
/// needed.
fn comment_posted_dedup_key(payload: &[u8]) -> Result<(Uuid, String), String> {
    let event: serde_json::Value = serde_json::from_slice(payload).map_err(|e| format!("malformed CommentPosted payload: {e}"))?;
    let repo_uuid = event
        .get("repo_id")
        .and_then(|v| v.as_str())
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| format!("CommentPosted.repo_id missing or not a UUID: {event}"))?;
    let comment_id = event.get("comment_id").and_then(|v| v.as_str()).ok_or_else(|| format!("CommentPosted.comment_id missing: {event}"))?;
    Ok((repo_uuid, comment_id.to_string()))
}

/// One handler invocation, for any event type: look up every webhook
/// registered on the target repository *and subscribed to this event
/// type*, attempt (or skip, if already delivered by an earlier attempt)
/// delivery to each, and report back whether *every* target is now
/// `delivered` (`Handled`) or at least one still needs another attempt
/// (`Retry`) — `run_with_dlq` decides, from `attempt` alone, whether that
/// means "try again" or "give up," which is exactly why this function
/// also uses `attempt` to know when *it* should mark a still-failing row
/// `dead_lettered` rather than leaving it `pending` forever once the
/// wrapper stops calling back in.
///
/// `agent-task-orchestration` task 3.1: replaces the former
/// `deliver_push`/`deliver_task_status` pair, near-identical apart from
/// which columns they upserted -- `webhook_delivery`'s new uniform
/// `(event_type, payload, dedup_key)` shape means there is only one loop
/// to write, parametrized by what the caller already resolved.
#[allow(clippy::too_many_arguments)]
async fn deliver_generic(
    db_pool: &PgPool,
    secret_store: &Arc<dyn SecretStore>,
    wasm_host: &Arc<plugin::WasmHost>,
    http: &reqwest::Client,
    event_type: &str,
    repo_id: Uuid,
    dedup_key: &str,
    payload: &[u8],
    attempt: u32,
) -> HandlerOutcome {
    // Stored as the delivery's own record of what was actually sent —
    // parsed once here, not re-parsed per subscribed config below.
    let payload_json: serde_json::Value = match serde_json::from_slice(payload) {
        Ok(v) => v,
        Err(e) => return HandlerOutcome::Poison(format!("malformed {event_type} payload: {e}")),
    };

    // task-webhooks (REQ-TWH-001): only a webhook that actually opted
    // into this event type gets a delivery.
    let configs: Vec<(Uuid, String, Uuid, Option<Vec<u8>>)> = match sqlx::query_as(
        "SELECT id, url, secret_id, transform_wasm FROM webhook_config WHERE repo_id = $1 AND $2 = ANY(events)",
    )
    .bind(repo_id)
    .bind(event_type)
    .fetch_all(db_pool)
    .await
    {
        Ok(rows) => rows,
        Err(e) => return HandlerOutcome::Retry(format!("failed to list webhook configs for repo {repo_id}: {e}")),
    };
    if configs.is_empty() {
        return HandlerOutcome::Handled;
    }

    let mut any_pending = false;
    for (config_id, url, secret_id, transform_wasm) in configs {
        // Idempotent row creation: a retried attempt for the same
        // (config, event_type, dedup_key) upserts the same row rather
        // than creating a new delivery-log entry.
        if let Err(e) = sqlx::query(
            "INSERT INTO webhook_delivery (webhook_config_id, event_type, payload, dedup_key) VALUES ($1, $2, $3, $4) \
             ON CONFLICT (webhook_config_id, event_type, dedup_key) DO NOTHING",
        )
        .bind(config_id)
        .bind(event_type)
        .bind(&payload_json)
        .bind(dedup_key)
        .execute(db_pool)
        .await
        {
            any_pending = true;
            tracing::error!(error = %e, config_id = %config_id, event_type, "failed to record a webhook_delivery row");
            continue;
        }

        let status: Option<(String,)> =
            sqlx::query_as("SELECT status FROM webhook_delivery WHERE webhook_config_id = $1 AND event_type = $2 AND dedup_key = $3")
                .bind(config_id)
                .bind(event_type)
                .bind(dedup_key)
                .fetch_optional(db_pool)
                .await
                .ok()
                .flatten();
        if status.as_ref().map(|(s,)| s.as_str()) == Some("delivered") {
            continue; // an earlier attempt already got this one -- don't redeliver.
        }

        let outcome = attempt_delivery(secret_store, http, wasm_host, &url, secret_id, payload, transform_wasm.as_deref()).await;
        let is_final_attempt = attempt >= MAX_RETRIES;
        if outcome.success {
            let _ = sqlx::query(
                "UPDATE webhook_delivery SET status = 'delivered', delivered_at = now(), attempt_count = attempt_count + 1, \
                 response_status = $1, response_body = $2 \
                 WHERE webhook_config_id = $3 AND event_type = $4 AND dedup_key = $5",
            )
            .bind(outcome.status)
            .bind(&outcome.body)
            .bind(config_id)
            .bind(event_type)
            .bind(dedup_key)
            .execute(db_pool)
            .await;
        } else {
            any_pending = true;
            let new_status = if is_final_attempt { "dead_lettered" } else { "pending" };
            let _ = sqlx::query(
                "UPDATE webhook_delivery SET attempt_count = attempt_count + 1, last_error = $1, status = $2, \
                 response_status = $3, response_body = $4 \
                 WHERE webhook_config_id = $5 AND event_type = $6 AND dedup_key = $7",
            )
            .bind(&outcome.error)
            .bind(new_status)
            .bind(outcome.status)
            .bind(&outcome.body)
            .bind(config_id)
            .bind(event_type)
            .bind(dedup_key)
            .execute(db_pool)
            .await;
        }
    }

    if any_pending {
        HandlerOutcome::Retry(format!("at least one {event_type} webhook delivery for repo {repo_id} is still not delivered"))
    } else {
        HandlerOutcome::Handled
    }
}

type HmacSha256 = Hmac<Sha256>;

/// NF-13: the real HTTP response a receiver sent back, or the reason
/// none exists — `status`/`body` are both `None` when delivery never
/// reached the point of getting a response at all (a transform failure,
/// a secret-resolve failure, or the request itself erroring out, e.g. a
/// DNS/connection failure). Before this, the delivery log recorded
/// nothing beyond a free-text `last_error` string on failure and nothing
/// at all on success — an admin debugging a receiver had no way to tell
/// "we never reached it" from "it answered 500" from "it answered 200
/// with a body explaining why it still rejected the payload."
struct DeliveryOutcome {
    success: bool,
    status: Option<i32>,
    body: Option<String>,
    /// The free-text reason, same shape `attempt_delivery`'s old
    /// `Err(String)` already had — `None` on success.
    error: Option<String>,
}

/// A response body longer than this is truncated before being stored —
/// this is a debug aid for an admin reading the delivery log, not a
/// payload archive, so an attacker-controlled or misconfigured receiver
/// echoing back megabytes can't bloat `webhook_delivery` rows without
/// bound.
const MAX_RESPONSE_BODY_LEN: usize = 4096;

/// Truncates `body` to at most `max_len` bytes without splitting a
/// multi-byte UTF-8 character (a plain byte-slice on an arbitrary index
/// can panic on a non-char-boundary) — real receiver bodies are not
/// guaranteed ASCII.
fn truncate_response_body(body: &str, max_len: usize) -> String {
    if body.len() <= max_len {
        return body.to_string();
    }
    let mut end = max_len;
    while end > 0 && !body.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}... (truncated)", &body[..end])
}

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
) -> DeliveryOutcome {
    let no_response = |error: String| DeliveryOutcome { success: false, status: None, body: None, error: Some(error) };

    // P4-2: run the configured transform, if any, before signing -- the
    // receiver's own signature check must cover exactly the bytes it
    // actually gets, so this has to happen ahead of `mac.update` below,
    // not as a separate post-signing step.
    let payload: std::borrow::Cow<'_, [u8]> = match transform_wasm {
        Some(wasm) => {
            let transformed = match wasm_host
                .load(wasm, TRANSFORM_WASM_LIMITS)
                .and_then(|mut module| module.call_bytes_to_bytes(payload))
            {
                Ok(bytes) => bytes,
                Err(e) => return no_response(format!("webhook payload transform failed: {e}")),
            };
            std::borrow::Cow::Owned(transformed)
        }
        None => std::borrow::Cow::Borrowed(payload),
    };

    let key = match secret_store.resolve(common::SecretId::new(secret_id)).await {
        Ok(key) => key,
        Err(e) => return no_response(format!("failed to resolve webhook secret: {e}")),
    };
    let mut mac = match HmacSha256::new_from_slice(key.as_bytes()) {
        Ok(mac) => mac,
        Err(e) => return no_response(format!("invalid HMAC key: {e}")),
    };
    mac.update(&payload);
    let signature = hex_encode(&mac.finalize().into_bytes());

    let response = match http
        .post(url)
        .header("content-type", "application/json")
        .header("X-Hub-Signature-256", format!("sha256={signature}"))
        .timeout(DELIVERY_TIMEOUT)
        .body(payload.into_owned())
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => return no_response(format!("request failed: {e}")),
    };

    let status = response.status();
    let status_code = status.as_u16() as i32;
    // A body read can itself fail (connection dropped mid-response) --
    // that's still a real, reportable response (we did get a status
    // line), so this degrades to "no body captured," not to `no_response`.
    let body = response.text().await.ok().map(|b| truncate_response_body(&b, MAX_RESPONSE_BODY_LEN));

    if status.is_success() {
        DeliveryOutcome { success: true, status: Some(status_code), body, error: None }
    } else {
        DeliveryOutcome { success: false, status: Some(status_code), body, error: Some(format!("receiver returned {status}")) }
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
