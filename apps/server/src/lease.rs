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

/// `job_kind` for repository maintenance (P3-3) — real `git gc`, deduped
/// across nodes so two nodes never run gc on the same repository at once
/// (wasteful, not unsafe: git's own `gc.pid` lock file would already
/// prevent two *overlapping* gc's on one directory, but only after both
/// have paid the cost of starting). **Independent of [`PUSH`]** — a push
/// and a gc on the same repository are never mutually exclusive by this
/// table's design; see `apps/server::gc`'s own module doc for why that's
/// the correct design, not an oversight.
pub const GC: &str = "gc";

/// `job_kind` for architecture conformance (Phase 8, `8d-4e`) — one
/// repository-scoped lease shared by *both* real triggers that can run
/// `architecture_conformance::run_and_publish` for a repo's own default
/// branch: the periodic sweep (`architecture_conformance_scheduler::
/// run_once`) and the push-triggered debounce flush
/// (`architecture_conformance_scheduler::flush_dirty`). Deliberately the
/// *same* lease for both, not two — they're the same underlying
/// operation ("run conformance for this repo, right now") reached by two
/// different triggers, and sharing one lease is what makes `3-C9`
/// ("the sweep and the push trigger don't double-publish for the same
/// sha") true by construction rather than by coincidence.
pub const ARCH_CONFORMANCE: &str = "arch-conformance";

/// `job_kind` for one mirror config's scheduled sync (P3-7). Encodes the
/// mirror config's own id, not just `"mirror"` — a repository can have
/// more than one `mirror_config` row (`ARCHITECTURE.md` §4.7:
/// `REPOSITORY ||--o{ MIRROR_CONFIG : has`), and each needs its own,
/// independent lease so an unrelated second mirror on the same
/// repository is never blocked behind the first one's lease.
pub fn mirror_job_kind(mirror_config_id: Uuid) -> String {
    format!("mirror-{mirror_config_id}")
}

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

/// How often a held lease is renewed while a push is in flight (cross-
/// architecture review Finding 4, 2026-07-29) — well under [`LEASE_TTL`]
/// so a transient missed renewal (one slow Postgres round trip) still
/// leaves a wide safety margin before expiry, not a race against it.
pub const RENEW_INTERVAL: Duration = Duration::from_secs(60);

/// Extends a held lease's expiry, scoped to this holder exactly like
/// [`release`] — a stale holder cannot resurrect a lease someone else now
/// owns. `Ok(false)` means this node no longer holds it (evicted by TTL
/// expiry and taken over by another node, or already released): the
/// caller has lost the lease and must not treat the push as still
/// exclusively theirs. See [`git_http`](crate::git_http)'s heartbeat task
/// for the caller, and [`is_held_by`] for the complementary fencing check
/// a `pre-receive` hook makes right before any ref actually lands.
pub async fn renew(pool: &PgPool, handle: &LeaseHandle) -> sqlx::Result<bool> {
    let ttl_secs = LEASE_TTL.as_secs() as i64;
    let row: Option<(String,)> = sqlx::query_as(
        "UPDATE job_lease SET expires_at = now() + make_interval(secs => $4) \
         WHERE repo_id = $1 AND job_kind = $2 AND holder_node = $3 \
         RETURNING holder_node",
    )
    .bind(handle.repo_id)
    .bind(&handle.job_kind)
    .bind(&handle.holder_node)
    .bind(ttl_secs as f64)
    .fetch_optional(pool)
    .await?;
    Ok(row.is_some())
}

/// The fencing check: does `holder_node` currently, unexpired, hold this
/// lease? Called from the `pre-receive` hook (via
/// `apps/server/src/hooks.rs::fence_check`) **before git applies any ref
/// update** — `pre-receive`'s non-zero exit vetoes the entire push
/// atomically, which is what makes this real fencing rather than an
/// after-the-fact check: unlike `reference-transaction` (PFIX-3,
/// observation-only, `committed` phase, cannot reject), `pre-receive` runs
/// before any lock is even taken, so failing loudly here costs one lookup
/// per push, not one per ref inside a held file lock.
pub async fn is_held_by(pool: &PgPool, repo_id: Uuid, job_kind: &str, holder_node: &str) -> sqlx::Result<bool> {
    let row: Option<(bool,)> = sqlx::query_as(
        "SELECT true FROM job_lease WHERE repo_id = $1 AND job_kind = $2 AND holder_node = $3 AND expires_at > now()",
    )
    .bind(repo_id)
    .bind(job_kind)
    .bind(holder_node)
    .fetch_optional(pool)
    .await?;
    Ok(row.is_some())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)] // see main.rs's own test-module comment for why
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

    /// **P3-2's own DoD**: the same property [`exactly_one_of_many_concurrent_claimants_wins`]
    /// proves, but through the *actual pooled connection setup* —
    /// PgBouncer in transaction-pooling mode (`docker-compose.yml`'s
    /// `pgbouncer` service), not a direct connection. `try_acquire`'s own
    /// doc already explains why this should hold: it's a single atomic
    /// statement, no advisory-lock-plus-insert two-step, no session state
    /// spanning multiple round trips — nothing here *should* care whether
    /// a transaction pooler sits in between. This is the regression proof
    /// that stays true for real, against a pooler that can reassign which
    /// physical Postgres connection serves each transaction.
    ///
    /// Also exercises a *second*, differently-shaped statement
    /// (`renew`'s `UPDATE ... RETURNING`, distinct SQL text from
    /// `try_acquire`'s `INSERT ... ON CONFLICT`) concurrently with more
    /// `try_acquire` traffic on other repos — real production traffic
    /// mixes statement shapes, and each distinct SQL text gets its own
    /// named prepared statement in sqlx's per-connection cache, which is
    /// exactly the surface a transaction pooler's backend reassignment
    /// can break (confirmed by deliberately breaking it during this
    /// task's own spike: PgBouncer's `max_prepared_statements` set to 0
    /// reproduced real "prepared statement ... already exists"/"does not
    /// exist" errors under concurrent load — see `docker-compose.yml`'s
    /// `pgbouncer` service doc for the fix).
    #[tokio::test]
    async fn exactly_one_of_many_concurrent_claimants_wins_through_pgbouncer() {
        let pool = test_support::ephemeral_db_pool_via_pgbouncer().await;
        let repo_id = Uuid::new_v4();

        let mut handles = Vec::new();
        for i in 0..16 {
            let pool = pool.clone();
            handles.push(tokio::spawn(async move { try_acquire(&pool, repo_id, PUSH, &format!("node-{i}")).await.unwrap() }));
        }
        let mut winners = Vec::new();
        for h in handles {
            if let Some(handle) = h.await.unwrap() {
                winners.push(handle);
            }
        }
        assert_eq!(winners.len(), 1, "exactly one concurrent claimant may hold the lease through pgbouncer, got {}", winners.len());
        let winner = winners.into_iter().next().unwrap();

        // Mixed statement shapes, concurrently, still against the pooled
        // connection: a renewal of the real winner racing against a pile
        // of try_acquire attempts on *other* repos (uncontended, so they
        // all succeed) and is_held_by checks on the winner's own repo.
        let mut mixed_handles = Vec::new();
        {
            let pool = pool.clone();
            let winner = winner.clone();
            mixed_handles.push(tokio::spawn(async move { renew(&pool, &winner).await.map(|_| ()) }));
        }
        for _ in 0..8 {
            let pool = pool.clone();
            mixed_handles.push(tokio::spawn(async move {
                try_acquire(&pool, Uuid::new_v4(), PUSH, "other-repo-node").await.map(|_| ())
            }));
        }
        for _ in 0..8 {
            let pool = pool.clone();
            let repo_id = winner.repo_id;
            mixed_handles.push(tokio::spawn(async move { is_held_by(&pool, repo_id, PUSH, "node-winner-check").await.map(|_| ()) }));
        }
        for h in mixed_handles {
            h.await.unwrap().expect("every mixed-statement-shape query must succeed through pgbouncer");
        }

        release(&pool, &winner).await.unwrap();
    }

    /// The renewal half of Finding 4: a live holder can extend its own
    /// lease, and doing so genuinely pushes `expires_at` forward rather
    /// than being a no-op.
    #[tokio::test]
    async fn renew_extends_a_live_holders_expiry() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = Uuid::new_v4();
        let handle = try_acquire(&pool, repo_id, PUSH, "node-a").await.unwrap().unwrap();

        let before: (chrono::DateTime<chrono::Utc>,) =
            sqlx::query_as("SELECT expires_at FROM job_lease WHERE repo_id = $1 AND job_kind = $2")
                .bind(repo_id)
                .bind(PUSH)
                .fetch_one(&pool)
                .await
                .unwrap();

        assert!(renew(&pool, &handle).await.unwrap(), "a live holder's renewal should succeed");

        let after: (chrono::DateTime<chrono::Utc>,) =
            sqlx::query_as("SELECT expires_at FROM job_lease WHERE repo_id = $1 AND job_kind = $2")
                .bind(repo_id)
                .bind(PUSH)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(after.0 > before.0, "renew should push expires_at forward, not leave it unchanged");
    }

    /// The other half: a holder who has already lost the lease (evicted by
    /// TTL and taken over by another node) cannot renew it back into
    /// existence — `renew` must report `false`, not silently succeed.
    #[tokio::test]
    async fn renew_fails_once_the_lease_has_been_taken_over() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = Uuid::new_v4();
        let original = try_acquire(&pool, repo_id, PUSH, "node-a").await.unwrap().unwrap();

        // node-a's lease expires and node-b takes over.
        sqlx::query("UPDATE job_lease SET expires_at = now() - interval '1 second' WHERE repo_id = $1")
            .bind(repo_id)
            .execute(&pool)
            .await
            .unwrap();
        let taken_over = try_acquire(&pool, repo_id, PUSH, "node-b").await.unwrap();
        assert!(taken_over.is_some(), "sanity: node-b should have taken over the expired lease");

        assert!(
            !renew(&pool, &original).await.unwrap(),
            "node-a's renewal must fail once node-b holds the lease, not silently succeed"
        );
    }

    /// The fencing check `pre-receive` makes: true for the live holder,
    /// false for a subject with no lease at all and for a former holder
    /// who has since released it.
    #[tokio::test]
    async fn is_held_by_reflects_the_real_live_holder_only() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = Uuid::new_v4();

        assert!(
            !is_held_by(&pool, repo_id, PUSH, "node-a").await.unwrap(),
            "no lease exists yet -- nothing should be considered held"
        );

        let handle = try_acquire(&pool, repo_id, PUSH, "node-a").await.unwrap().unwrap();
        assert!(is_held_by(&pool, repo_id, PUSH, "node-a").await.unwrap());
        assert!(
            !is_held_by(&pool, repo_id, PUSH, "node-b").await.unwrap(),
            "a different node must never be reported as the holder"
        );

        release(&pool, &handle).await.unwrap();
        assert!(!is_held_by(&pool, repo_id, PUSH, "node-a").await.unwrap(), "a released lease is no longer held");
    }
}
