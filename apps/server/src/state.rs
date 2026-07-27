//! Shared application state (P0-4/P0-5). `apps/server` is the composition
//! root (`ARCHITECTURE.md` §4.1, §7) — as of P1-1 this struct is where the
//! five target trait crates (`storage`, `git`, `metadata`, `auth`,
//! `secrets`) actually get wired together into concrete implementations;
//! every handler depends on the traits, never a concrete type directly.

use auth::IdentityProvider;
use crate::events::EventProducer;
use git::GitBackend;
use metadata::MetadataRepository;
use std::path::PathBuf;
use std::sync::Arc;
use storage::RepositoryStorage;

#[derive(Clone)]
pub struct AppState {
    /// `GIT_PROJECT_ROOT` — directory containing bare repositories. Kept
    /// directly (not only reachable via `storage`) because
    /// `git::smart_http::serve_smart_http` needs the raw root path for the
    /// CGI subprocess env var, independent of any `RepositoryStorage` impl.
    pub repo_root: PathBuf,
    pub storage: Arc<dyn RepositoryStorage>,
    pub git_backend: Arc<dyn GitBackend>,
    pub metadata: Arc<dyn MetadataRepository>,
    /// Verifies Keycloak-issued JWTs on the git HTTP route (P0-6).
    pub identity_provider: Arc<dyn IdentityProvider>,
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
}
