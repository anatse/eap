//! Per-repository write lease (PFIX-7) — the arbitration half of Finding 1,
//! `ARCHITECTURE.md` §3.3/§4.3.
//!
//! **What this is for.** While transport rides the `git` binary (§6),
//! `receive-pack` performs the ref compare-and-swap itself, on disk. Trusting
//! that to be correct with two nodes writing at once would mean trusting
//! `O_CREAT|O_EXCL` to be atomic across a shared filesystem — historically
//! unreliable on NFS, absent entirely on S3-as-filesystem mounts, and wrong
//! *silently* in both cases. So we don't arbitrate the race; we prevent it.
//! A node claims this lease before it lets git touch a repository, and a
//! second node pushing to the same repository waits its turn.
//!
//! **Scope, deliberately narrow.** Only the operation that actually writes
//! takes a lease — `POST .../git-receive-pack`. Clone, fetch, ref
//! advertisement, and every API read take none, so the read path stays fully
//! stateless across all nodes. Pushes to *different* repositories never
//! contend: the lease key is the repository.
//!
//! **Why a lease and not a held lock.** A push can run for minutes on a large
//! repository. Holding a Postgres transaction open that whole time would pin a
//! pooled connection and interact badly with PgBouncer's transaction-mode
//! pooling (§4.3). Instead the claim is a single short statement, and the
//! *row* — with an expiry — carries ownership across the long operation. This
//! is the same claim-and-lease pattern §4.3 already defines for gc/repack and
//! mirror scheduling, which is why the table is generic over `job_kind`.
//!
//! **Why no advisory lock.** §4.3 describes the claim step as
//! `pg_try_advisory_xact_lock` followed by writing the lease row — two steps,
//! with the lock existing to close the check-then-insert race. A single
//! `INSERT ... ON CONFLICT DO UPDATE ... WHERE expires_at < now()` is atomic
//! by itself, so the advisory lock buys nothing here and is skipped. Same
//! pattern, one statement instead of two.

use sqlx::PgPool;
use std::time::Duration;
use uuid::Uuid;

/// `job_kind` for the push write path.
pub const PUSH: &str = "push";

/// How long a claimed lease stays valid without being released. This is the
/// crash-safety net, not the normal path: a holder releases explicitly when
/// the push finishes. It only matters if the node died mid-push — long enough
/// that a legitimately slow push is never evicted mid-flight, short enough
/// that a crashed node doesn't block a repository for long.
const LEASE_TTL: Duration = Duration::from_secs(300);

/// How long a waiter keeps retrying before giving up and telling the client to
/// retry. Real contention on one repository is rare and brief, so this is
/// almost always satisfied on the first attempt.
const WAIT_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Proof that the caller holds the lease. Deliberately **not** a `Drop`-based
/// guard: releasing needs an `await`, and `Drop` cannot be async — a guard
/// would have to either block or spawn a detached task, both of which hide
/// failures. Callers release explicitly; `expires_at` covers the case where
/// they can't (panic, crash, kill).
#[derive(Debug, Clone)]
pub struct LeaseHandle {
    pub repo_id: Uuid,
    pub job_kind: String,
    pub holder_node: String,
}

/// One attempt to claim the lease. Returns `None` if another holder has it and
/// their claim has not expired.
///
/// Atomic in a single statement: the `ON CONFLICT ... WHERE` clause means an
/// existing, unexpired row blocks the update, while an expired one is taken
/// over. Two nodes racing here cannot both win — Postgres serialises the
/// conflicting upserts, and exactly one sees a `RETURNING` row.
pub async fn try_acquire(
    pool: &PgPool,
    repo_id: Uuid,
    job_kind: &str,
    holder_node: &str,
) -> sqlx::Result<Option<LeaseHandle>> {
    let ttl_secs = LEASE_TTL.as_secs() as i64;
    let row: Option<(String,)> = sqlx::query_as(
        "INSERT INTO job_lease (repo_id, job_kind, holder_node, acquired_at, expires_at) \
         VALUES ($1, $2, $3, now(), now() + make_interval(secs => $4)) \
         ON CONFLICT (repo_id, job_kind) DO UPDATE \
           SET holder_node = EXCLUDED.holder_node, \
               acquired_at = EXCLUDED.acquired_at, \
               expires_at = EXCLUDED.expires_at \
           WHERE job_lease.expires_at < now() \
         RETURNING holder_node",
    )
    .bind(repo_id)
    .bind(job_kind)
    .bind(holder_node)
    .bind(ttl_secs as f64)
    .fetch_optional(pool)
    .await?;

    Ok(row.map(|_| LeaseHandle {
        repo_id,
        job_kind: job_kind.to_string(),
        holder_node: holder_node.to_string(),
    }))
}

/// Claims the lease, waiting for a current holder to finish. `Ok(None)` means
/// the wait timed out — the caller should tell the client to retry rather than
/// proceed, since proceeding without the lease is exactly the concurrent-write
/// case this exists to prevent.
pub async fn acquire_waiting(
    pool: &PgPool,
    repo_id: Uuid,
    job_kind: &str,
    holder_node: &str,
) -> sqlx::Result<Option<LeaseHandle>> {
    let deadline = tokio::time::Instant::now() + WAIT_TIMEOUT;
    loop {
        if let Some(handle) = try_acquire(pool, repo_id, job_kind, holder_node).await? {
            return Ok(Some(handle));
        }
        if tokio::time::Instant::now() >= deadline {
            return Ok(None);
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

/// Releases the lease. Scoped to this holder (`holder_node` in the `WHERE`) so
/// a node whose lease already expired and was taken over cannot delete the new
/// holder's claim on its way out.
pub async fn release(pool: &PgPool, handle: &LeaseHandle) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM job_lease WHERE repo_id = $1 AND job_kind = $2 AND holder_node = $3")
        .bind(handle.repo_id)
        .bind(&handle.job_kind)
        .bind(&handle.holder_node)
        .execute(pool)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_second_holder_is_blocked_until_the_first_releases() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = Uuid::new_v4();

        let first = try_acquire(&pool, repo_id, PUSH, "node-a").await.unwrap();
        assert!(first.is_some(), "an uncontended lease should be claimable");

        // This is the whole point: while node-a holds it, node-b cannot.
        let blocked = try_acquire(&pool, repo_id, PUSH, "node-b").await.unwrap();
        assert!(blocked.is_none(), "a live lease must block a second holder");

        release(&pool, first.as_ref().unwrap()).await.unwrap();
        let after = try_acquire(&pool, repo_id, PUSH, "node-b").await.unwrap();
        assert!(after.is_some(), "the lease should be claimable once released");
    }

    /// Different repositories must never contend — that property is what keeps
    /// a large cluster viable, since push traffic spreads across repositories.
    #[tokio::test]
    async fn different_repositories_do_not_contend() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_a = Uuid::new_v4();
        let repo_b = Uuid::new_v4();

        let a = try_acquire(&pool, repo_a, PUSH, "node-a").await.unwrap();
        let b = try_acquire(&pool, repo_b, PUSH, "node-b").await.unwrap();
        assert!(a.is_some() && b.is_some(), "leases on different repos are independent");
    }

    /// The crash path: a node that died mid-push must not block the repository
    /// forever, so an expired lease is takeable.
    #[tokio::test]
    async fn an_expired_lease_can_be_taken_over() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = Uuid::new_v4();

        // Simulate a holder that died: a row already past its expiry.
        sqlx::query(
            "INSERT INTO job_lease (repo_id, job_kind, holder_node, acquired_at, expires_at) \
             VALUES ($1, $2, 'dead-node', now() - interval '10 minutes', now() - interval '5 minutes')",
        )
        .bind(repo_id)
        .bind(PUSH)
        .execute(&pool)
        .await
        .unwrap();

        let taken = try_acquire(&pool, repo_id, PUSH, "live-node").await.unwrap();
        assert!(taken.is_some(), "an expired lease must be takeable, or a crash blocks the repo forever");
        assert_eq!(taken.unwrap().holder_node, "live-node");
    }

    /// A stale holder must not delete the lease of whoever took over from it.
    #[tokio::test]
    async fn release_is_scoped_to_the_holder() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = Uuid::new_v4();

        let live = try_acquire(&pool, repo_id, PUSH, "node-live").await.unwrap().unwrap();

        // A stale handle from a previous holder that lost the lease.
        let stale = LeaseHandle {
            repo_id,
            job_kind: PUSH.to_string(),
            holder_node: "node-stale".to_string(),
        };
        release(&pool, &stale).await.unwrap();

        // The live holder still has it.
        let blocked = try_acquire(&pool, repo_id, PUSH, "node-other").await.unwrap();
        assert!(blocked.is_none(), "a stale holder's release must not free the live holder's lease");
        release(&pool, &live).await.unwrap();
    }

    /// The concurrency property stated directly: many simultaneous claimants,
    /// exactly one winner. This is the assertion the whole mechanism exists to
    /// satisfy, so it is tested against the real database rather than reasoned
    /// about.
    #[tokio::test]
    async fn exactly_one_of_many_concurrent_claimants_wins() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = Uuid::new_v4();

        let mut handles = Vec::new();
        for i in 0..8 {
            let pool = pool.clone();
            handles.push(tokio::spawn(async move {
                try_acquire(&pool, repo_id, PUSH, &format!("node-{i}")).await.unwrap().is_some()
            }));
        }

        let mut winners = 0;
        for h in handles {
            if h.await.unwrap() {
                winners += 1;
            }
        }
        assert_eq!(winners, 1, "exactly one concurrent claimant may hold the lease, got {winners}");
    }
}
