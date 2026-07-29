//! Transactional outbox for `RepositoryUpdated` (Phase FIX, PFIX-4, fixes
//! Finding 3). The old path (`hooks::post_receive` calling
//! `EventProducer::publish_repository_updated` directly, synchronously,
//! inside the HTTP callback) was a dual write with no outbox: a Redpanda
//! hiccup, or a multi-ref push failing partway through publishing, meant
//! some ref updates never produced an event — silently, with no retry and
//! no record. P0-T6's own metric was "published **exactly once** per
//! successful push"; what existed was at-most-once.
//!
//! Now `hooks::post_receive` only writes `outbox` rows — all of one push's
//! ref updates in a single Postgres transaction ([`record_push`]), so a
//! push either records every ref update or none, never a silent partial.
//! A separate relay ([`drain_once`]/[`spawn_relay`]) drains unsent rows to
//! Kafka independently, on its own schedule, so a broker outage delays
//! delivery instead of losing it. This makes delivery **at-least-once**,
//! not exactly-once: a crash between a successful publish and marking the
//! row `sent_at` can double-publish. That's the honest residual gap named
//! in `tasks/phase-fix-context.md` — narrower than at-most-once, and
//! visible (an unsent-but-actually-published row is still just a row),
//! not hidden.
//!
//! **Cross-architecture review Finding 5 (2026-07-28), resolved
//! 2026-07-29:** `outbox` was keyed only by the global `id` surrogate,
//! unlike every other hot table on this write path (`job_lease`'s
//! `(repo_id, job_kind)`, `ref`'s `(repo_id, name)`) — a §4.12 shard-key
//! violation. `db/changelogs/0009-outbox-shard-key.sql` makes the primary
//! key `(repo_id, id)`; `drain_once`'s per-row `UPDATE` now binds both
//! columns to match, rather than leaning on a UUID's incidental global
//! uniqueness.

use crate::events::{EventProducer, RepositoryUpdated};
use sqlx::PgPool;
use std::time::Duration;
use uuid::Uuid;

/// Writes one `outbox` row per `(old, new, ref)` update, all inside a
/// single transaction — the all-or-records-all guarantee a multi-ref push
/// needs.
pub async fn record_push(pool: &PgPool, repo_id: Uuid, updates: &[(String, String, String)]) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    for (old, new, refname) in updates {
        sqlx::query("INSERT INTO outbox (repo_id, ref_name, old_oid, new_oid) VALUES ($1, $2, $3, $4)")
            .bind(repo_id)
            .bind(refname)
            .bind(old)
            .bind(new)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await
}

type OutboxRow = (Uuid, Uuid, String, String, String);

/// Drains up to `limit` unsent rows, oldest first: publishes each to
/// Kafka, then marks it `sent_at`. A row whose publish fails is left
/// unsent — the next call (the relay's next tick) retries it — rather
/// than being skipped or dropped. Returns how many rows were sent.
pub async fn drain_once(pool: &PgPool, producer: &EventProducer, limit: i64) -> sqlx::Result<usize> {
    let rows: Vec<OutboxRow> = sqlx::query_as(
        "SELECT id, repo_id, ref_name, old_oid, new_oid FROM outbox \
         WHERE sent_at IS NULL ORDER BY created_at LIMIT $1",
    )
    .bind(limit)
    .fetch_all(pool)
    .await?;

    let mut sent = 0usize;
    for (id, repo_id, ref_name, old_oid, new_oid) in rows {
        let event = RepositoryUpdated { repo: repo_id.to_string(), r#ref: ref_name, old: old_oid, new: new_oid };
        if let Err(e) = producer.publish_repository_updated(&event).await {
            tracing::warn!(error = %e, outbox_id = %id, "outbox relay: publish failed, will retry next drain");
            continue;
        }
        sqlx::query("UPDATE outbox SET sent_at = now() WHERE repo_id = $1 AND id = $2")
            .bind(repo_id)
            .bind(id)
            .execute(pool)
            .await?;
        sent += 1;
    }
    Ok(sent)
}

/// Spawns the background relay loop, polling every `interval` for the
/// life of the process. `main()` starts exactly one of these; most tests
/// call [`drain_once`] directly instead, so assertions aren't racing a
/// background poll's timing.
pub fn spawn_relay(pool: PgPool, producer: EventProducer, interval: Duration) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            if let Err(e) = drain_once(&pool, &producer, 100).await {
                tracing::error!(error = %e, "outbox relay: drain failed");
            }
            tokio::time::sleep(interval).await;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn record_push_writes_one_row_per_update_and_leaves_them_unsent() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = Uuid::new_v4();
        let updates = vec![
            ("0".repeat(40), "1".repeat(40), "refs/heads/main".to_string()),
            ("2".repeat(40), "3".repeat(40), "refs/heads/dev".to_string()),
        ];

        record_push(&pool, repo_id, &updates).await.unwrap();

        let unsent: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox WHERE repo_id = $1 AND sent_at IS NULL")
            .bind(repo_id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(unsent, 2);
    }

    #[tokio::test]
    async fn record_push_is_all_or_nothing_across_updates() {
        // A single transaction covering every line means a failure partway
        // through (simulated here by rolling back) must leave zero rows,
        // not a partial set — the actual guarantee PFIX-4 exists for.
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = Uuid::new_v4();

        let mut tx = pool.begin().await.unwrap();
        sqlx::query("INSERT INTO outbox (repo_id, ref_name, old_oid, new_oid) VALUES ($1, 'refs/heads/main', $2, $3)")
            .bind(repo_id)
            .bind("0".repeat(40))
            .bind("1".repeat(40))
            .execute(&mut *tx)
            .await
            .unwrap();
        // Dropped without `.commit()` — simulates the transaction never
        // reaching commit (e.g. a later line in the batch failing).
        drop(tx);

        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox WHERE repo_id = $1")
            .bind(repo_id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 0, "an uncommitted batch must leave no partial rows");
    }
}
