//! Backup, restore, and cross-store consistency (P3-8, `P3-T8`,
//! `ARCHITECTURE.md` §4.11).
//!
//! **Scoped to the two systems that carry real data in this platform
//! today**: `RepositoryStorage` (git objects, and git's own on-disk refs
//! — the real ref *authority*, §3.3: "Ref authority: git writes the
//! refs ... Postgres mirrors the result") and the `ref` read-model
//! (Postgres's queryable mirror of that authority). §4.11's third system,
//! `BlobStore` (LFS/artifacts), is out of scope — no real LFS feature has
//! landed yet to produce data worth backing up, the same "wired, no real
//! caller yet" precedent P1-9 already set for that trait.
//!
//! **The ordering rule, and why `fsck`-on-restore is required, not
//! optional hardening.** Objects are snapshotted *before* the ref
//! read-model is read (`backup`, below, always does this in that order).
//! git itself never lets a ref point at an object that isn't durable yet
//! (write objects, then CAS-update the ref — §3.3/§4.2), so any ref that
//! existed *at the moment objects were snapshotted* is safe by
//! construction. The residual risk is narrower than "the whole backup
//! window," but it isn't zero: a push whose ref-write lands strictly
//! *after* the object snapshot completes but *before* the ref read-model
//! is read will have its new row captured in the manifest even though its
//! object never made it into the object snapshot. This module's own
//! chaos test (`apps/server/src/main.rs`) manufactures exactly that
//! window for real, rather than assuming the ordering rule alone is
//! sufficient — matching §4.11's own words: "a required, tested step (not
//! prose)."
//!
//! **Quarantine, not silent drop or crash.** A restored ref row whose
//! object doesn't resolve in the restored store is rewritten under
//! [`RECOVERED_PREFIX`] — kept (an operator can see exactly what was
//! lost and when) but out of `refs/heads/*`/`refs/tags/*`, so nothing
//! that queries the `ref` table for real branches/tags can mistake it
//! for a live one.
//!
//! **No caller in the running server yet, by design — real backup
//! procedures run out-of-band (an ops cron/CronJob), not from inside the
//! process serving traffic**, the same "wired and fully tested, no
//! runtime caller yet" precedent P1-9/P1-11 already set for `BlobStore`/
//! `SecretStore`. This module's own chaos test (`apps/server/src/main.rs`)
//! is the real, direct caller and proof this logic works end to end.

#![allow(dead_code)]

use chrono::{DateTime, Utc};
use common::RepoId;
use sqlx::PgPool;
use std::path::{Path, PathBuf};
use storage::RepositoryStorage;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefRow {
    pub repo_id: Uuid,
    pub name: String,
    pub target_oid: String,
}

#[derive(Debug, Clone)]
pub struct BackupManifest {
    pub refs: Vec<RefRow>,
    pub taken_at: DateTime<Utc>,
}

/// A real, filesystem-level snapshot of every repository's real git
/// objects and git's own on-disk refs — a recursive copy, deliberately
/// simple (matching this project's own "shell out for git-shaped
/// operations, don't reinvent" precedent would suggest `tar`/`rsync` for
/// a real deployment's own backup job; a plain recursive copy is enough
/// to prove the *ordering and reconciliation logic* this task is actually
/// about, which is independent of which copy mechanism moves the bytes).
pub async fn snapshot_objects(storage_root: &Path, backup_dir: &Path) -> std::io::Result<()> {
    copy_dir_recursive(storage_root, backup_dir).await
}

async fn copy_dir_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    tokio::fs::create_dir_all(dst).await?;
    let mut entries = tokio::fs::read_dir(src).await?;
    while let Some(entry) = entries.next_entry().await? {
        let file_type = entry.file_type().await?;
        let dst_path = dst.join(entry.file_name());
        if file_type.is_dir() {
            Box::pin(copy_dir_recursive(&entry.path(), &dst_path)).await?;
        } else {
            tokio::fs::copy(entry.path(), &dst_path).await?;
        }
    }
    Ok(())
}

/// Reads the `ref` read-model, as it stands *right now* — every real
/// caller of [`backup`] calls this strictly after [`snapshot_objects`]
/// has already completed. Exposed separately (not folded into `backup`)
/// so the chaos test can insert a real push between the two steps,
/// manufacturing the residual gap this module's own doc describes for
/// real instead of asserting the ordering rule closes it.
///
/// `repo_ids`: `None` backs up every repository's refs (a real, whole-
/// database backup); `Some(ids)` scopes to exactly those — the same
/// granularity a real incremental or per-shard backup would also want
/// (P3-9's own shard-readiness audit makes per-repo/per-shard scoping a
/// real, not hypothetical, future need), and the shape this module's own
/// tests use so two tests running concurrently against the same shared
/// ephemeral database (`test_support`'s own "keep row keys unique," not
/// "own the whole table," isolation convention) never observe or
/// restore-and-quarantine each other's unrelated repositories.
pub async fn snapshot_refs(pool: &PgPool, repo_ids: Option<&[Uuid]>) -> sqlx::Result<Vec<RefRow>> {
    let rows: Vec<(Uuid, String, String)> = match repo_ids {
        Some(ids) => {
            sqlx::query_as("SELECT repo_id, name, target_oid FROM ref WHERE repo_id = ANY($1) ORDER BY repo_id, name")
                .bind(ids)
                .fetch_all(pool)
                .await?
        }
        None => sqlx::query_as("SELECT repo_id, name, target_oid FROM ref ORDER BY repo_id, name").fetch_all(pool).await?,
    };
    Ok(rows.into_iter().map(|(repo_id, name, target_oid)| RefRow { repo_id, name, target_oid }).collect())
}

pub async fn backup(storage_root: &Path, pool: &PgPool, backup_dir: &Path, repo_ids: Option<&[Uuid]>) -> std::io::Result<BackupManifest> {
    snapshot_objects(storage_root, backup_dir).await?;
    let refs = snapshot_refs(pool, repo_ids).await.map_err(io_err)?;
    Ok(BackupManifest { refs, taken_at: Utc::now() })
}

fn io_err(e: impl std::fmt::Display) -> std::io::Error {
    std::io::Error::other(e.to_string())
}

/// The namespace a dangling ref's `name` is rewritten under — kept, not
/// deleted, but out of any namespace real code (branch listings, the git
/// HTTP/SSH routes) treats as a live branch or tag.
pub const RECOVERED_PREFIX: &str = "refs/recovered/";

#[derive(Debug, Clone, Default)]
pub struct RestoreReport {
    pub restored_refs: Vec<RefRow>,
    pub quarantined: Vec<RefRow>,
}

/// Restores objects from `backup_dir` into `restore_storage`'s own root,
/// then replays `manifest.refs` into `pool`'s `ref` table — **the
/// `fsck`-on-restore step**: each row is checked against the
/// just-restored object store (`git cat-file -e <oid>` inside that
/// repository's own restored bare directory) before being written back;
/// a row whose object doesn't resolve is quarantined under
/// [`RECOVERED_PREFIX`] instead of being written back as if it were a
/// valid current ref.
pub async fn restore(
    manifest: &BackupManifest,
    backup_dir: &Path,
    restore_storage_root: &Path,
    restore_storage: &dyn RepositoryStorage,
    pool: &PgPool,
) -> std::io::Result<RestoreReport> {
    copy_dir_recursive(backup_dir, restore_storage_root).await?;

    let mut report = RestoreReport::default();
    for row in &manifest.refs {
        let repo_dir: PathBuf = restore_storage.repo_dir(RepoId::new(row.repo_id));
        let resolvable = tokio::process::Command::new("git")
            .args(["--git-dir", ".", "cat-file", "-e", &row.target_oid])
            .current_dir(&repo_dir)
            .status()
            .await
            .map(|status| status.success())
            .unwrap_or(false);

        let stored_row = if resolvable {
            row.clone()
        } else {
            RefRow {
                repo_id: row.repo_id,
                name: format!("{RECOVERED_PREFIX}{}", row.name.trim_start_matches("refs/")),
                target_oid: row.target_oid.clone(),
            }
        };

        sqlx::query(
            "INSERT INTO ref (repo_id, name, target_oid) VALUES ($1, $2, $3) \
             ON CONFLICT (repo_id, name) DO UPDATE SET target_oid = EXCLUDED.target_oid, updated_at = now()",
        )
        .bind(stored_row.repo_id)
        .bind(&stored_row.name)
        .bind(&stored_row.target_oid)
        .execute(pool)
        .await
        .map_err(io_err)?;

        if resolvable {
            report.restored_refs.push(stored_row);
        } else {
            report.quarantined.push(stored_row);
        }
    }
    Ok(report)
}
