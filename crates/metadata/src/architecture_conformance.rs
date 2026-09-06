//! Shared home for `architecture_conformance_dirty` writes.
//!
//! Moved here from `apps/server/src/architecture_conformance_scheduler.rs`
//! (found live, real bug: an MR opened through MCP -- `open_merge_request`/
//! `open_change_set` in `crates/agentgw` -- never marked its branch dirty,
//! since that scheduler module lives in `apps/server` and `agentgw` cannot
//! depend on it, only the other way around. Only the REST
//! `POST /repos/{id}/merge-requests` route ever triggered a real
//! `architecture/conformance` recheck, so any MR an agent opened over MCP
//! -- the platform's actual primary path -- sat with no check-run at all
//! and stayed gate-blocked forever, indistinguishable from a real failure.
//! `crates/metadata` is a dependency of both `apps/server` and
//! `crates/agentgw`, so this one function now has exactly one real home
//! either side can call.

use common::RepoId;
use sqlx::PgPool;

/// Upserts `(repo_id, branch)` as dirty with `sha`, replacing whatever was
/// there — only the *latest* sha is ever worth checking once things settle
/// (`apps/server/src/architecture_conformance_scheduler.rs`'s own debounce
/// flusher claims and clears these on its coalescing schedule).
pub async fn mark_dirty(pool: &PgPool, repo_id: RepoId, branch: &str, sha: &str) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO architecture_conformance_dirty (repo_id, branch, sha, marked_at) VALUES ($1, $2, $3, now()) \
         ON CONFLICT (repo_id, branch) DO UPDATE SET sha = EXCLUDED.sha, marked_at = EXCLUDED.marked_at",
    )
    .bind(repo_id.as_uuid())
    .bind(branch)
    .bind(sha)
    .execute(pool)
    .await?;
    Ok(())
}
