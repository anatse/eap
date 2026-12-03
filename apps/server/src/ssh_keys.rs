//! `POST`/`GET`/`DELETE /ssh-keys` (P3-6) — self-service SSH public-key
//! registration, the SSH-key analogue of `pats.rs`'s `POST /pats`. Same
//! auth shape: a Bearer JWT identifies the caller
//! (`state.identity_provider.verify_token`), never the SSH transport
//! itself (chicken-and-egg — you need a *registered* key to authenticate
//! over SSH at all, so registration has to happen over the browser/JWT
//! path).
//!
//! **The fingerprint is always derived here, server-side, from the
//! submitted `public_key_openssh`** — never accepted as a client-supplied
//! field. A client-supplied fingerprint would let a caller register a
//! fingerprint for a key it doesn't actually hold, defeating the entire
//! point of `ssh_server.rs`'s `auth_publickey` trusting "a registered
//! fingerprint resolves to its owner" (`russh` itself only verifies
//! possession of the *matching* private key at connect time, over the
//! key this endpoint derives the fingerprint from).
//!
//! **Revocation is the only way to retire a key.** An SSH key has no
//! expiry field at all (see the migration's own header comment), unlike
//! a PAT's own `expires_at` — so unlike a PAT, which has a secondary
//! lifecycle control, an SSH key with no route to revoke it would have
//! no way to retire a compromised one at all. (NF-10 has since given
//! `auth::pat::revoke` — pre-existing since P1-3 but unrouted until then
//! — the same real route this module's `revoke_ssh_key` already had.)

use crate::state::AppState;
use axum::{
    extract::{Path, State},
    http::{header::AUTHORIZATION, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use chrono::{DateTime, Utc};
use russh::keys::PublicKey;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Deserialize)]
pub struct RegisterSshKeyRequest {
    pub name: String,
    /// A full `ssh-ed25519 AAAA... comment` line, exactly as it appears in
    /// `~/.ssh/id_ed25519.pub` — never a bare base64 blob, so the caller
    /// can copy-paste the file's contents directly.
    pub public_key_openssh: String,
}

#[derive(Debug, Serialize)]
pub struct SshKeyResponse {
    pub id: Uuid,
    pub name: String,
    pub key_type: String,
    pub fingerprint: String,
    pub created_at: DateTime<Utc>,
    /// `None` for an active key -- `list_ssh_keys` intentionally still
    /// returns revoked ones (`auth::ssh_key::list_for_subject`'s own
    /// doc), so this is the only way a caller can tell them apart.
    pub revoked_at: Option<DateTime<Utc>>,
}

impl From<auth::ssh_key::SshPublicKey> for SshKeyResponse {
    fn from(key: auth::ssh_key::SshPublicKey) -> Self {
        Self { id: key.id, name: key.name, key_type: key.key_type, fingerprint: key.fingerprint, created_at: key.created_at, revoked_at: key.revoked_at }
    }
}

// Deliberate: see authn.rs's own note on this idiom.
#[allow(clippy::result_large_err)]
async fn authenticate_caller(state: &AppState, headers: &HeaderMap) -> Result<auth::Claims, Response> {
    let Some(token) = headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")) else {
        return Err((StatusCode::UNAUTHORIZED, "missing Bearer token").into_response());
    };
    state.identity_provider.verify_token(token).await.map_err(|e| {
        tracing::warn!(error = %e, "JWT verification failed on an /ssh-keys route");
        (StatusCode::UNAUTHORIZED, "invalid token").into_response()
    })
}

pub async fn register_ssh_key(State(state): State<AppState>, headers: HeaderMap, Json(req): Json<RegisterSshKeyRequest>) -> Response {
    let claims = match authenticate_caller(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };

    let public_key = match PublicKey::from_openssh(&req.public_key_openssh) {
        Ok(key) => key,
        Err(e) => {
            tracing::debug!(error = %e, "rejected a malformed SSH public key");
            return (StatusCode::BAD_REQUEST, "not a valid OpenSSH public key").into_response();
        }
    };
    let key_type = public_key.algorithm().as_str().to_string();
    let fingerprint = public_key.fingerprint(russh::keys::HashAlg::Sha256).to_string();

    match auth::ssh_key::register(&state.db_pool, &claims.subject, &req.name, &key_type, &fingerprint, &req.public_key_openssh).await {
        Ok(key) => (StatusCode::CREATED, Json(SshKeyResponse::from(key))).into_response(),
        Err(e @ common::Error::Conflict(_)) => (StatusCode::CONFLICT, e.to_string()).into_response(),
        Err(e) => {
            tracing::error!(error = %e, subject = %claims.subject, "failed to register SSH public key");
            (StatusCode::INTERNAL_SERVER_ERROR, "failed to register SSH public key").into_response()
        }
    }
}

pub async fn list_ssh_keys(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let claims = match authenticate_caller(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    match auth::ssh_key::list_for_subject(&state.db_pool, &claims.subject).await {
        Ok(keys) => Json(keys.into_iter().map(SshKeyResponse::from).collect::<Vec<_>>()).into_response(),
        Err(e) => {
            tracing::error!(error = %e, subject = %claims.subject, "failed to list SSH public keys");
            (StatusCode::INTERNAL_SERVER_ERROR, "failed to list SSH public keys").into_response()
        }
    }
}

pub async fn revoke_ssh_key(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Response {
    let claims = match authenticate_caller(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    match auth::ssh_key::revoke(&state.db_pool, id, &claims.subject).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(common::Error::NotFound(_)) => (StatusCode::NOT_FOUND, "SSH key not found").into_response(),
        Err(e) => {
            tracing::error!(error = %e, subject = %claims.subject, "failed to revoke SSH public key");
            (StatusCode::INTERNAL_SERVER_ERROR, "failed to revoke SSH public key").into_response()
        }
    }
}
