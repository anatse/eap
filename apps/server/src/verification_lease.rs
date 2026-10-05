//! Durable coordination for the shared Dev verification environment.
//!
//! A lease covers the whole deploy -> readiness -> checks interval. Waiting
//! rows are visible queue entries; losing an agent run never releases a row.
//! The monotonically increasing epoch is the fencing token adapters must send
//! with every mutating call.

use axum::{extract::{Path, State}, http::{HeaderMap, StatusCode}, response::IntoResponse, Json};
use chrono::{DateTime, Utc};
use common::{Error, RepoId};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use uuid::Uuid;

use crate::{authn, state::AppState};
use auth::authz::{Action, Resource};

const DEFAULT_DEADLINE_SECS: i64 = 30 * 60;
const MAX_DEADLINE_SECS: i64 = 24 * 60 * 60;

#[derive(Debug, Serialize)]
pub struct VerificationLeaseResponse {
    pub id: Uuid,
    pub repo_id: Uuid,
    pub scope_key: String,
    pub holder_change: String,
    pub holder_run_id: Option<Uuid>,
    pub fencing_epoch: i64,
    pub status: String,
    pub queued_at: DateTime<Utc>,
    pub acquired_at: Option<DateTime<Utc>>,
    pub deadline_at: DateTime<Utc>,
    pub released_at: Option<DateTime<Utc>>,
    pub release_reason: Option<String>,
}

pub(crate) type LeaseRow = (Uuid, Uuid, String, String, Option<Uuid>, i64, String, DateTime<Utc>, Option<DateTime<Utc>>, DateTime<Utc>, Option<DateTime<Utc>>, Option<String>);

pub(crate) fn response(row: LeaseRow) -> VerificationLeaseResponse {
    let (id, repo_id, scope_key, holder_change, holder_run_id, fencing_epoch, status, queued_at, acquired_at, deadline_at, released_at, release_reason) = row;
    VerificationLeaseResponse { id, repo_id, scope_key, holder_change, holder_run_id, fencing_epoch, status, queued_at, acquired_at, deadline_at, released_at, release_reason }
}

pub(crate) async fn read(pool: &PgPool, id: Uuid) -> Result<LeaseRow, Error> {
    sqlx::query_as::<_, LeaseRow>("SELECT id, repo_id, scope_key, holder_change, holder_run_id, fencing_epoch, status, queued_at, acquired_at, deadline_at, released_at, release_reason FROM environment_verification_lease WHERE id = $1")
        .bind(id).fetch_optional(pool).await.map_err(|e| Error::Other(format!("failed to read verification lease: {e}")))?
        .ok_or_else(|| Error::NotFound(format!("verification lease {id}")))
}

/// Atomically enqueue and acquire when the scope is free. The advisory lock
/// serialises queue promotion for one scope; it does not hold a DB lock while
/// an external deploy or test is running.
pub async fn request(pool: &PgPool, repo_id: RepoId, scope_key: &str, holder_change: &str, holder_run_id: Option<Uuid>, deadline_secs: Option<i64>) -> Result<LeaseRow, Error> {
    if scope_key.trim().is_empty() || holder_change.trim().is_empty() { return Err(Error::InvalidInput("scope_key and holder_change must not be empty".into())); }
    let seconds = deadline_secs.unwrap_or(DEFAULT_DEADLINE_SECS).clamp(1, MAX_DEADLINE_SECS);
    let mut tx = pool.begin().await.map_err(|e| Error::Other(format!("failed to begin verification lease transaction: {e}")))?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))").bind(scope_key).execute(&mut *tx).await.map_err(|e| Error::Other(format!("failed to lock verification scope: {e}")))?;
    sqlx::query("UPDATE environment_verification_lease SET status = 'expired', released_at = now(), release_reason = 'deadline elapsed' WHERE scope_key = $1 AND status = 'active' AND deadline_at <= now()")
        .bind(scope_key).execute(&mut *tx).await.map_err(|e| Error::Other(format!("failed to expire verification lease: {e}")))?;
    let id = Uuid::new_v4();
    let active: Option<(Uuid,)> = sqlx::query_as("SELECT id FROM environment_verification_lease WHERE scope_key = $1 AND status = 'active' FOR UPDATE")
        .bind(scope_key).fetch_optional(&mut *tx).await.map_err(|e| Error::Other(format!("failed to inspect verification scope: {e}")))?;
    let status = if active.is_some() { "queued" } else { "active" };
    let epoch: i64 = if active.is_some() { 0 } else { sqlx::query_scalar("SELECT COALESCE(max(fencing_epoch), 0) + 1 FROM environment_verification_lease WHERE scope_key = $1").bind(scope_key).fetch_one(&mut *tx).await.map_err(|e| Error::Other(format!("failed to allocate fencing epoch: {e}")))? };
    sqlx::query("INSERT INTO environment_verification_lease (id, repo_id, scope_key, holder_change, holder_run_id, fencing_epoch, status, deadline_at, acquired_at) VALUES ($1, $2, $3, $4, $5, $6, $7, now() + make_interval(secs => $8), CASE WHEN $7 = 'active' THEN now() ELSE NULL END)")
        .bind(id).bind(repo_id.as_uuid()).bind(scope_key).bind(holder_change).bind(holder_run_id).bind(epoch).bind(status).bind(seconds as f64).execute(&mut *tx).await.map_err(|e| Error::Other(format!("failed to create verification lease: {e}")))?;
    tx.commit().await.map_err(|e| Error::Other(format!("failed to commit verification lease: {e}")))?;
    read(pool, id).await
}

pub async fn list(pool: &PgPool, repo_id: RepoId) -> Result<Vec<LeaseRow>, Error> {
    sqlx::query_as("SELECT id, repo_id, scope_key, holder_change, holder_run_id, fencing_epoch, status, queued_at, acquired_at, deadline_at, released_at, release_reason FROM environment_verification_lease WHERE repo_id = $1 AND status IN ('queued', 'active') ORDER BY scope_key, queued_at")
        .bind(repo_id.as_uuid()).fetch_all(pool).await.map_err(|e| Error::Other(format!("failed to list verification leases: {e}")))
}

/// Makes the oldest waiting lease of a scope the active one. The time it spent waiting does not count against
/// it: its deadline restarts with the duration it asked for.
async fn promote_next(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>, scope: &str) -> Result<(), Error> {
    if let Some((next,)) = sqlx::query_as::<_, (Uuid,)>("SELECT id FROM environment_verification_lease WHERE scope_key = $1 AND status = 'queued' ORDER BY queued_at, id LIMIT 1 FOR UPDATE SKIP LOCKED").bind(scope).fetch_optional(&mut **tx).await.map_err(|e| Error::Other(format!("failed to promote verification queue: {e}")))? {
        let epoch: i64 = sqlx::query_scalar("SELECT COALESCE(max(fencing_epoch), 0) + 1 FROM environment_verification_lease WHERE scope_key = $1").bind(scope).fetch_one(&mut **tx).await.map_err(|e| Error::Other(format!("failed to allocate promoted fencing epoch: {e}")))?;
        sqlx::query("UPDATE environment_verification_lease SET status = 'active', fencing_epoch = $2, acquired_at = now(), deadline_at = now() + (deadline_at - queued_at) WHERE id = $1").bind(next).bind(epoch).execute(&mut **tx).await.map_err(|e| Error::Other(format!("failed to promote verification lease: {e}")))?;
    }
    Ok(())
}

/// Expires every active lease whose deadline has passed and promotes the next waiting one in its scope, so a
/// queue does not wait on a holder that is gone. Returns how many leases expired.
pub async fn expire_elapsed(pool: &PgPool) -> Result<usize, Error> {
    let scopes: Vec<(Uuid, String)> = sqlx::query_as("SELECT id, scope_key FROM environment_verification_lease WHERE status = 'active' AND deadline_at <= now()").fetch_all(pool).await.map_err(|e| Error::Other(format!("failed to list elapsed verification leases: {e}")))?;
    let mut expired = 0;
    for (id, scope) in scopes {
        let mut tx = pool.begin().await.map_err(|e| Error::Other(format!("failed to begin expiry transaction: {e}")))?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))").bind(&scope).execute(&mut *tx).await.map_err(|e| Error::Other(format!("failed to lock verification scope: {e}")))?;
        let done = sqlx::query("UPDATE environment_verification_lease SET status = 'expired', released_at = now(), release_reason = 'deadline elapsed' WHERE id = $1 AND status = 'active' AND deadline_at <= now()").bind(id).execute(&mut *tx).await.map_err(|e| Error::Other(format!("failed to expire verification lease: {e}")))?.rows_affected();
        if done == 1 { promote_next(&mut tx, &scope).await?; expired += 1; }
        tx.commit().await.map_err(|e| Error::Other(format!("failed to commit verification expiry: {e}")))?;
    }
    Ok(expired)
}

/// Releases only the caller's row, then promotes the oldest queued request.
pub async fn release(pool: &PgPool, id: Uuid, reason: &str) -> Result<LeaseRow, Error> {
    let mut tx = pool.begin().await.map_err(|e| Error::Other(format!("failed to begin release transaction: {e}")))?;
    let row: Option<(String, String)> = sqlx::query_as("SELECT scope_key, status FROM environment_verification_lease WHERE id = $1 FOR UPDATE").bind(id).fetch_optional(&mut *tx).await.map_err(|e| Error::Other(format!("failed to lock verification lease: {e}")))?;
    let Some((scope, status)) = row else { return Err(Error::NotFound(format!("verification lease {id}"))); };
    if status == "released" || status == "expired" { return read(pool, id).await; }
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))").bind(&scope).execute(&mut *tx).await.map_err(|e| Error::Other(format!("failed to lock verification scope: {e}")))?;
    sqlx::query("UPDATE environment_verification_lease SET status = 'released', released_at = now(), release_reason = $2 WHERE id = $1").bind(id).bind(reason).execute(&mut *tx).await.map_err(|e| Error::Other(format!("failed to release verification lease: {e}")))?;
    if status == "active" { promote_next(&mut tx, &scope).await?; }
    tx.commit().await.map_err(|e| Error::Other(format!("failed to commit verification release: {e}")))?;
    read(pool, id).await
}

/// Adapter-facing fencing check. A stale epoch or expired deadline is never valid.
#[allow(dead_code)]
pub async fn assert_fence(pool: &PgPool, id: Uuid, scope_key: &str, epoch: i64) -> sqlx::Result<bool> {
    let row: Option<(bool,)> = sqlx::query_as("SELECT true FROM environment_verification_lease WHERE id = $1 AND scope_key = $2 AND fencing_epoch = $3 AND status = 'active' AND deadline_at > now()").bind(id).bind(scope_key).bind(epoch).fetch_optional(pool).await?;
    Ok(row.is_some())
}

#[derive(Debug, Deserialize)]
pub struct RequestLease { pub scope_key: String, pub holder_change: String, pub holder_run_id: Option<Uuid>, pub deadline_seconds: Option<i64> }

fn error_response(e: Error) -> axum::response::Response { match e { Error::InvalidInput(m) => (StatusCode::BAD_REQUEST, m).into_response(), Error::NotFound(m) => (StatusCode::NOT_FOUND, m).into_response(), Error::Conflict(m) => (StatusCode::CONFLICT, m).into_response(), other => { tracing::error!(error = %other, "verification lease request failed"); (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response() } } }

// Axum handlers propagate ready HTTP error responses, matching the existing auth boundary.
#[allow(clippy::result_large_err)]
async fn authorize(state: &AppState, headers: &HeaderMap, repo_id: RepoId, action: Action) -> Result<(), axum::response::Response> { let claims = authn::authenticate(state, headers).await?; state.authorizer.enforce(&claims, Resource::Repository(repo_id), action).await.map(|_| ()).map_err(authn::forbidden) }

pub async fn request_lease(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>, Json(req): Json<RequestLease>) -> impl IntoResponse { let repo = RepoId::new(id); if let Err(r) = authorize(&state, &headers, repo, Action::Write).await { return r; } match request(&state.db_pool, repo, &req.scope_key, &req.holder_change, req.holder_run_id, req.deadline_seconds).await { Ok(row) => (StatusCode::CREATED, Json(response(row))).into_response(), Err(e) => error_response(e) } }

pub async fn list_leases(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> impl IntoResponse { let repo = RepoId::new(id); if let Err(r) = authorize(&state, &headers, repo, Action::Read).await { return r; } match list(&state.db_pool, repo).await { Ok(rows) => Json(rows.into_iter().map(response).collect::<Vec<_>>()).into_response(), Err(e) => error_response(e) } }

#[derive(Debug, Deserialize)]
pub struct ReleaseLease { pub reason: Option<String> }

pub async fn release_lease(State(state): State<AppState>, headers: HeaderMap, Path((_id, lease_id)): Path<(Uuid, Uuid)>, Json(req): Json<ReleaseLease>) -> impl IntoResponse { let reason = req.reason.as_deref().unwrap_or("explicit cleanup"); if let Err(r) = authorize(&state, &headers, RepoId::new(_id), Action::Write).await { return r; } match release(&state.db_pool, lease_id, reason).await { Ok(row) => { crate::dev_verification::launch_pending(&state).await; Json(response(row)).into_response() } Err(e) => error_response(e) } }
