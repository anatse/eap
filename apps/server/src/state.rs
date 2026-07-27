//! Shared application state (P0-4/P0-5). `apps/server` is the composition
//! root (`ARCHITECTURE.md` §4.1, §7) — as of P1-1 this struct is where the
//! five target trait crates (`storage`, `git`, `metadata`, `auth`,
//! `secrets`) actually get wired together into concrete implementations;
//! every handler depends on the traits, never a concrete type directly.

use auth::IdentityProvider;
use crate::events::EventProducer;
use git::GitBackend;
use metadata::MetadataRepository;
use std::sync::Arc;
use storage::RepositoryStorage;

#[derive(Clone)]
pub struct AppState {
    pub storage: Arc<dyn RepositoryStorage>,
    pub git_backend: Arc<dyn GitBackend>,
    pub metadata: Arc<dyn MetadataRepository>,
    /// Verifies Keycloak-issued JWTs on the git HTTP route (P0-6).
    pub identity_provider: Arc<dyn IdentityProvider>,
    /// Publishes domain events (`ARCHITECTURE.md` §4.2) — used by the
    /// outbox relay (`outbox::spawn_relay`, PFIX-4), not by request
    /// handlers directly any more (`hooks::post_receive` only writes
    /// `outbox` rows now).
    pub event_producer: EventProducer,
    /// Raw pool, kept alongside `metadata` because the transactional
    /// outbox (PFIX-4) needs a single Postgres transaction spanning
    /// several `INSERT`s — a shape `MetadataRepository`'s per-call methods
    /// don't (and shouldn't) expose.
    pub db_pool: sqlx::PgPool,
    /// Our own real bound loopback address, e.g. "http://127.0.0.1:54321"
    /// — used as the target for the `post-receive` hook's callback (P0-5).
    /// Deliberately *not* derived from the configured `bind_addr` (which
    /// may be "0.0.0.0") or from any client-facing request — hooks always
    /// run on the same host as this process (they're literal subprocess
    /// descendants), so the real bound loopback address is the only
    /// correct target regardless of how clients reach us externally.
    pub callback_base_url: String,
}
