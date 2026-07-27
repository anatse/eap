//! Shared application state (P0-4/P0-5). Deliberately one small struct
//! rather than per-module state types — nothing here justifies the extra
//! indirection yet (rule of three, `IMPLEMENTATION_PRINCIPLES.md` §2).

use crate::auth::JwtVerifier;
use crate::events::EventProducer;
use sqlx::PgPool;
use std::path::PathBuf;

#[derive(Clone)]
pub struct AppState {
    /// `GIT_PROJECT_ROOT` — directory containing bare repositories
    /// (`RepositoryStorage`, `ARCHITECTURE.md` §4.9 — local filesystem
    /// for now).
    pub repo_root: PathBuf,
    /// Postgres pool for repository metadata rows.
    pub db_pool: PgPool,
    /// Publishes domain events (`ARCHITECTURE.md` §4.2).
    pub event_producer: EventProducer,
    /// Our own real bound loopback address, e.g. "http://127.0.0.1:54321"
    /// — used as the target for the `post-receive` hook's callback (P0-5).
    /// Deliberately *not* derived from the configured `bind_addr` (which
    /// may be "0.0.0.0") or from any client-facing request — hooks always
    /// run on the same host as this process (they're literal subprocess
    /// descendants), so the real bound loopback address is the only
    /// correct target regardless of how clients reach us externally.
    pub callback_base_url: String,
    /// Verifies Keycloak-issued JWTs on the git HTTP route (P0-6).
    pub jwt_verifier: JwtVerifier,
}
