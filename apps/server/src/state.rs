//! Shared application state (P0-4). Deliberately one small struct rather
//! than per-module state types — nothing here justifies the extra
//! indirection yet (rule of three, `IMPLEMENTATION_PRINCIPLES.md` §2).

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
}
