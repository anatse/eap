//! The `REF` read-model (PFIX-3, fixes Finding 1 — `ARCHITECTURE.md` §3.3).
//!
//! **`REF` is a mirror of ref state, not the authority over it.** While
//! transport rides the `git` binary (§6), `receive-pack` performs the ref
//! compare-and-swap itself, on disk, and commits it before our code is
//! consulted at all. The pre-PFIX-3 architecture claimed Postgres held that
//! CAS via `UPDATE ... WHERE old_oid = $1`; no code ever backed the claim,
//! and the transport choice structurally prevented it. This module records
//! what git already did, so §4.4/§4.8 have queryable ref state without
//! anyone walking the object database.
//!
//! Consequences that shape the code below:
//!
//! - **No CAS here, on purpose.** Writes are unconditional upserts. Guarding
//!   on the old value would be inventing a second opinion about state git has
//!   already committed — and losing that race would leave the mirror *more*
//!   wrong, not less.
//! - **Ordering within a transaction is git's, not ours.** One hook
//!   invocation carries one ref transaction; we apply all of its lines in one
//!   database transaction so the mirror never shows half of a multi-ref push.
//! - **Rebuildable.** If the mirror is ever wrong — hook failed, database was
//!   down, rows were lost — `git for-each-ref` is the source of truth and
//!   [`reconcile`] restores agreement. That property, not defensive locking,
//!   is what makes a read-model safe.
//!
//! Cross-node write serialisation is a *different* concern and deliberately
//! not handled here: it is the per-repository write lease (PFIX-7).

use sqlx::PgPool;
use uuid::Uuid;

/// git spells "this ref does not exist" as an all-zero oid — on the `new`
/// side of a transaction line that means the ref was deleted.
fn is_deletion(new_oid: &str) -> bool {
    new_oid.chars().all(|c| c == '0')
}

/// Applies one committed ref transaction to the read-model: upsert for
/// updates/creates, delete for deletions, all in a single database
/// transaction so a multi-ref push is mirrored atomically.
///
/// `updates` is git's raw hook format: `(old_oid, new_oid, ref_name)`.
pub async fn mirror_transaction(
    pool: &PgPool,
    repo_id: Uuid,
    updates: &[(String, String, String)],
) -> sqlx::Result<()> {
    mirror_transaction_with_fast_forwards(pool, repo_id, updates, &[]).await
}

pub async fn mirror_transaction_with_fast_forwards(
    pool: &PgPool,
    repo_id: Uuid,
    updates: &[(String, String, String)],
    fast_forward_refs: &[String],
) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    for (old, new, name) in updates {
        if name.starts_with("refs/heads/") {
            // Several lines may each hold a current generation for the same
            // (repo, ref): an unrelated line's BROKEN leftover must not
            // shadow (and thus silently stale) the CONTINUOUS generation a
            // spec change snapshot is pinned to. The advance/break logic
            // applies to every CONTINUOUS generation; BROKEN ones stay as
            // they are (already broken, nothing to shadow).
            let bindings: Vec<(Uuid, Option<String>, String)> = sqlx::query_as(
                "SELECT id, observed_sha, continuity FROM system_line_binding_generation \
                 WHERE repo_id = $1 AND ref_name = $2 AND is_current FOR UPDATE",
            )
            .bind(repo_id)
            .bind(name)
            .fetch_all(&mut *tx)
            .await?;
            for (id, observed_sha, _) in bindings.into_iter().filter(|(_, _, state)| state == "CONTINUOUS") {
                if observed_sha.as_deref() == Some(new.as_str()) {
                    // Replaying an already mirrored event leaves the binding continuous.
                } else if is_deletion(new)
                    || observed_sha.as_deref() != Some(old.as_str())
                    || !fast_forward_refs.iter().any(|fast_forward_ref| fast_forward_ref == name)
                {
                    sqlx::query("UPDATE system_line_binding_generation SET continuity = 'BROKEN' WHERE id = $1")
                        .bind(id).execute(&mut *tx).await?;
                } else if old != new {
                    sqlx::query("UPDATE system_line_binding_generation SET observed_sha = $2 WHERE id = $1")
                        .bind(id).bind(new).execute(&mut *tx).await?;
                }
            }
        }
        if is_deletion(new) {
            sqlx::query("DELETE FROM ref WHERE repo_id = $1 AND name = $2")
                .bind(repo_id)
                .bind(name)
                .execute(&mut *tx)
                .await?;
        } else {
            sqlx::query(
                "INSERT INTO ref (repo_id, name, target_oid) VALUES ($1, $2, $3) \
                 ON CONFLICT (repo_id, name) DO UPDATE SET target_oid = EXCLUDED.target_oid, updated_at = now()",
            )
            .bind(repo_id)
            .bind(name)
            .bind(new)
            .execute(&mut *tx)
            .await?;
        }
    }
    tx.commit().await
}

/// Every mirrored ref for a repository, as `(name, target_oid)` sorted by
/// name — the shape `git for-each-ref` produces, so the two are directly
/// comparable.
///
/// No production caller yet: the read-model exists so §4.4/§4.8 (branch
/// listing, the commit indexer) can query ref state without walking the
/// object database, and those land in Phase 2. Implemented for real rather
/// than stubbed, on the same reasoning `crates/storage` recorded for its
/// own unexercised methods — it is a three-line query, and a read-model
/// nothing can read is not a read-model.
#[allow(dead_code)]
pub async fn list_refs(pool: &PgPool, repo_id: Uuid) -> sqlx::Result<Vec<(String, String)>> {
    sqlx::query_as("SELECT name, target_oid FROM ref WHERE repo_id = $1 ORDER BY name")
        .bind(repo_id)
        .fetch_all(pool)
        .await
}

/// Restores agreement between the mirror and the repository on disk, which
/// git owns. This is the answer to a lost hook, a database outage, or any
/// other mirror divergence — and the reason the read-model can be lossy
/// without being unsafe.
///
/// Takes the truth as `(name, target_oid)` pairs (from `git for-each-ref`
/// or `GitBackend::list_refs`) rather than reading the repository itself,
/// so this module stays free of any dependency on `git`/`storage` and the
/// caller decides which engine produced the truth.
///
/// No production caller yet — nothing schedules reconciliation on its own.
/// It exists now because it is the property that makes a lossy mirror
/// *safe*, and §3.3 asserts that property in writing; an assertion with no
/// implementation is exactly the divergence this whole phase is fixing.
/// The automatic sweep (on startup, or triggered by a mirror failure) is
/// separate work, not smuggled in here.
#[allow(dead_code)]
pub async fn reconcile(pool: &PgPool, repo_id: Uuid, truth: &[(String, String)]) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    // Replace wholesale rather than diffing: the input *is* the complete
    // ref state, so anything left over is by definition stale.
    sqlx::query("DELETE FROM ref WHERE repo_id = $1").bind(repo_id).execute(&mut *tx).await?;
    for (name, target_oid) in truth {
        sqlx::query("INSERT INTO ref (repo_id, name, target_oid) VALUES ($1, $2, $3)")
            .bind(repo_id)
            .bind(name)
            .bind(target_oid)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)] // see main.rs's own test-module comment for why
mod tests {
    use super::*;

    const ZERO: &str = "0000000000000000000000000000000000000000";

    fn oid(byte: char) -> String {
        std::iter::repeat_n(byte, 40).collect()
    }

    #[tokio::test]
    async fn mirror_creates_then_updates_a_ref() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = Uuid::new_v4();

        mirror_transaction(&pool, repo_id, &[(ZERO.into(), oid('a'), "refs/heads/main".into())])
            .await
            .unwrap();
        assert_eq!(list_refs(&pool, repo_id).await.unwrap(), vec![("refs/heads/main".to_string(), oid('a'))]);

        // A later push moves the same ref — upsert, not a duplicate row.
        mirror_transaction(&pool, repo_id, &[(oid('a'), oid('b'), "refs/heads/main".into())])
            .await
            .unwrap();
        assert_eq!(list_refs(&pool, repo_id).await.unwrap(), vec![("refs/heads/main".to_string(), oid('b'))]);
    }

    #[tokio::test]
    async fn mirror_removes_a_deleted_ref() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = Uuid::new_v4();

        mirror_transaction(&pool, repo_id, &[(ZERO.into(), oid('a'), "refs/heads/doomed".into())])
            .await
            .unwrap();
        // All-zero `new` is git's spelling of a deletion.
        mirror_transaction(&pool, repo_id, &[(oid('a'), ZERO.into(), "refs/heads/doomed".into())])
            .await
            .unwrap();

        assert!(list_refs(&pool, repo_id).await.unwrap().is_empty());
    }

    /// A multi-ref push must never be half-visible in the mirror.
    #[tokio::test]
    async fn a_multi_ref_transaction_is_mirrored_atomically() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = Uuid::new_v4();

        mirror_transaction(
            &pool,
            repo_id,
            &[
                (ZERO.into(), oid('a'), "refs/heads/main".into()),
                (ZERO.into(), oid('b'), "refs/heads/dev".into()),
                (ZERO.into(), oid('c'), "refs/tags/v1".into()),
            ],
        )
        .await
        .unwrap();

        let refs = list_refs(&pool, repo_id).await.unwrap();
        assert_eq!(
            refs,
            vec![
                ("refs/heads/dev".to_string(), oid('b')),
                ("refs/heads/main".to_string(), oid('a')),
                ("refs/tags/v1".to_string(), oid('c')),
            ]
        );
    }

    /// Two lines may each hold a current generation for the same (repo, ref):
    /// one BROKEN (another line's stale leftover) and one CONTINUOUS (the one
    /// a spec change snapshot is pinned to). The mirror must not let the
    /// BROKEN row shadow the continuous one: an ordinary fast-forward
    /// advances the continuous generation every time. Found live when EE-1's
    /// snapshot generation stayed on an old master and then flipped to
    /// BROKEN by ordinary merge commits (2026-12-16).
    #[tokio::test]
    async fn a_broken_generation_on_another_line_does_not_shadow_the_continuous_one() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = Uuid::new_v4();
        let system_id = Uuid::new_v4();
        sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')")
            .bind(system_id).bind(format!("mirror-{}", system_id.simple())).bind(format!("mirror_sys_{}", &system_id.simple().to_string()[..16]))
            .execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO system_line (system_id, line_key) VALUES ($1, 'legacy'), ($1, 'main')")
            .bind(system_id).execute(&pool).await.unwrap();
        let legacy_line: Uuid = sqlx::query_scalar("SELECT id FROM system_line WHERE system_id = $1 AND line_key = 'legacy'")
            .bind(system_id).fetch_one(&pool).await.unwrap();
        let main_line: Uuid = sqlx::query_scalar("SELECT id FROM system_line WHERE system_id = $1 AND line_key = 'main'")
            .bind(system_id).fetch_one(&pool).await.unwrap();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $2)")
            .bind(repo_id).bind(format!("mirror-{}", repo_id.simple())).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO system_line_binding_generation (id, line_id, repo_id, ref_name, observed_sha, is_current, continuity) VALUES ($1, $2, $3, 'refs/heads/master', $4, true, 'BROKEN')")
            .bind(Uuid::new_v4()).bind(legacy_line).bind(repo_id).bind(oid('9')).execute(&pool).await.unwrap();
        let continuous = Uuid::new_v4();
        sqlx::query("INSERT INTO system_line_binding_generation (id, line_id, repo_id, ref_name, observed_sha, is_current, continuity) VALUES ($1, $2, $3, 'refs/heads/master', $4, true, 'CONTINUOUS')")
            .bind(continuous).bind(main_line).bind(repo_id).bind(oid('a')).execute(&pool).await.unwrap();

        mirror_transaction_with_fast_forwards(
            &pool,
            repo_id,
            &[(oid('a'), oid('b'), "refs/heads/master".into())],
            &["refs/heads/master".into()],
        ).await.unwrap();

        let (observed, continuity): (String, String) = sqlx::query_as(
            "SELECT observed_sha, continuity FROM system_line_binding_generation WHERE id = $1",
        ).bind(continuous).fetch_one(&pool).await.unwrap();
        assert_eq!(observed, oid('b'), "the fast-forward must advance the continuous generation");
        assert_eq!(continuity, "CONTINUOUS");
        // The unrelated broken generation stays untouched.
        let (legacy_observed, legacy_continuity): (String, String) = sqlx::query_as(
            "SELECT observed_sha, continuity FROM system_line_binding_generation WHERE line_id = $1 AND repo_id = $2 AND is_current",
        ).bind(legacy_line).bind(repo_id).fetch_one(&pool).await.unwrap();
        assert_eq!(legacy_observed, oid('9'));
        assert_eq!(legacy_continuity, "BROKEN");
    }

    /// The property that makes a lossy mirror acceptable: whatever state the
    /// read-model drifted into, the on-disk truth restores it.
    #[tokio::test]
    async fn reconcile_restores_agreement_after_arbitrary_drift() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = Uuid::new_v4();

        // Drift: a stale ref that no longer exists, and a wrong oid.
        mirror_transaction(
            &pool,
            repo_id,
            &[
                (ZERO.into(), oid('9'), "refs/heads/main".into()),
                (ZERO.into(), oid('9'), "refs/heads/deleted-upstream".into()),
            ],
        )
        .await
        .unwrap();

        let truth = vec![("refs/heads/main".to_string(), oid('a')), ("refs/tags/v1".to_string(), oid('c'))];
        reconcile(&pool, repo_id, &truth).await.unwrap();

        assert_eq!(list_refs(&pool, repo_id).await.unwrap(), truth);
    }

    /// Two repositories with identically-named refs must not collide —
    /// `(repo_id, name)` is the key, and `repo_id` leads it (§4.12).
    #[tokio::test]
    async fn refs_are_scoped_per_repository() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_a = Uuid::new_v4();
        let repo_b = Uuid::new_v4();

        mirror_transaction(&pool, repo_a, &[(ZERO.into(), oid('a'), "refs/heads/main".into())]).await.unwrap();
        mirror_transaction(&pool, repo_b, &[(ZERO.into(), oid('b'), "refs/heads/main".into())]).await.unwrap();

        assert_eq!(list_refs(&pool, repo_a).await.unwrap(), vec![("refs/heads/main".to_string(), oid('a'))]);
        assert_eq!(list_refs(&pool, repo_b).await.unwrap(), vec![("refs/heads/main".to_string(), oid('b'))]);
    }
}
