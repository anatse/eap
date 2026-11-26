//! Transactional outbox — a real, generic `record_event(topic, key,
//! payload)` (NF-17), not just `RepositoryUpdated`'s own original
//! push-shaped table (Phase FIX, PFIX-4, fixes Finding 3). The old path
//! (`hooks::post_receive` calling `EventProducer::publish_repository_updated`
//! directly, synchronously, inside the HTTP callback) was a dual write
//! with no outbox: a Redpanda hiccup, or a multi-ref push failing
//! partway through publishing, meant some ref updates never produced an
//! event — silently, with no retry and no record. P0-T6's own metric was
//! "published **exactly once** per successful push"; what existed was
//! at-most-once.
//!
//! Now any write path that needs to publish a domain event writes an
//! `outbox` row **in the same transaction as its own real insert** (the
//! whole point — see [`record_event`]'s own doc for the "an MR insert
//! that rolls back publishes nothing" property this makes possible for
//! free), instead of publishing to Kafka synchronously inline. A
//! separate relay ([`drain_once`]/[`spawn_relay`]) drains unsent rows to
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
//! key `(repo_id, id)`; `drain_once`'s per-row `UPDATE` still binds both
//! columns to match, rather than leaning on a UUID's incidental global
//! uniqueness — unaffected by NF-17's own schema generalization
//! (`db/changelogs/0037-outbox-generalize.sql`), which touched only the
//! payload-shape columns, never the key.
//!
//! [`record_push`] is now a thin caller of [`record_event`] — kept as
//! its own function (not inlined at every call site) because it's still
//! the one real place that needs "every ref update from one push, one
//! transaction, all or none," and because `hooks::post_receive` (its
//! only caller) has no reason to know `record_event`'s own generic
//! shape.

use crate::config::OutboxTimingConfig;
use crate::events::EventProducer;
use sqlx::PgPool;
use std::time::Duration;
use uuid::Uuid;

use metadata::outbox::OUTBOX_NOTIFY_CHANNEL;

/// NF-17: writes one generic `outbox` row. Takes `executor: impl
/// PgExecutor` (not a bare `&PgPool`) specifically so a caller that's
/// already inside its own transaction — inserting a real domain row
/// (an MR, a review, whatever `NF-18` adds) — can pass `&mut *tx` and
/// get this row committed or rolled back atomically with that insert,
/// the same real "an MR insert that rolls back publishes nothing"
/// guarantee `record_push` already gives a multi-ref push. A caller with
/// no transaction of its own (there isn't one yet, but a future
/// single-row write path might not need one) can just pass `pool`
/// directly — `&PgPool` implements `PgExecutor` too.
pub async fn record_event<'e, E>(executor: E, repo_id: Uuid, topic: &str, key: &str, payload: &serde_json::Value) -> sqlx::Result<()>
where
    E: sqlx::PgExecutor<'e>,
{
    metadata::outbox::record_event(executor, repo_id, topic, key, payload).await
}

/// Writes one `outbox` row per `(old, new, ref)` update, all inside a
/// single transaction — the all-or-records-all guarantee a multi-ref push
/// needs. Each row is a real `RepositoryUpdated` payload, keyed by
/// `repo_id` — unchanged from before NF-17's own schema generalization,
/// just built through [`record_event`] now instead of a bespoke insert.
pub async fn record_push(pool: &PgPool, repo_id: Uuid, updates: &[(String, String, String)]) -> sqlx::Result<()> {
    record_push_with_origin(pool, repo_id, updates, None, None).await
}

/// Records refs fetched from a mirror and carries provenance through the
/// outbox so the push consumer can avoid sending the same update back.
pub async fn record_mirror_push(pool: &PgPool, repo_id: Uuid, updates: &[(String, String, String)], mirror_id: Uuid, attempt_id: Uuid) -> sqlx::Result<()> {
    record_push_with_origin(pool, repo_id, updates, Some(mirror_id), Some(attempt_id)).await
}

async fn record_push_with_origin(
    pool: &PgPool,
    repo_id: Uuid,
    updates: &[(String, String, String)],
    origin_mirror_id: Option<Uuid>,
    sync_attempt_id: Option<Uuid>,
) -> sqlx::Result<()> {
    let mut tx = pool.begin().await?;
    for (old, new, refname) in updates {
        let event = crate::events::RepositoryUpdated { repo: repo_id.to_string(), r#ref: refname.clone(), old: old.clone(), new: new.clone() };
        let mut payload = serde_json::to_value(&event).expect("RepositoryUpdated always serializes to a valid JSON value");
        if let Some(object) = payload.as_object_mut() {
            if let Some(mirror_id) = origin_mirror_id {
                object.insert("origin_mirror_id".to_string(), serde_json::Value::String(mirror_id.to_string()));
            }
            if let Some(attempt_id) = sync_attempt_id {
                object.insert("sync_attempt_id".to_string(), serde_json::Value::String(attempt_id.to_string()));
            }
        }
        record_event(&mut *tx, repo_id, crate::events::REPOSITORY_UPDATED_TOPIC, &repo_id.to_string(), &payload).await?;
    }
    tx.commit().await
}

type OutboxRow = (Uuid, Uuid, String, String, serde_json::Value);

/// Drains up to `limit` unsent rows, oldest first: publishes each's own
/// `payload` verbatim to its own `topic`/`event_key`, then marks it
/// `sent_at`. Generic since NF-17 — no per-event-type parsing here at
/// all, the same "store and forward the raw JSON, no per-type schema
/// coupling" shape `audit::spawn_consumer`'s own module doc already
/// established for the identical reason on the *read* side of the event
/// bus. A row whose publish fails is left unsent — the next call (the
/// relay's next tick) retries it — rather than being skipped or dropped.
/// Returns how many rows were sent.
pub async fn drain_once(pool: &PgPool, producer: &EventProducer, limit: i64) -> sqlx::Result<usize> {
    let rows: Vec<OutboxRow> = sqlx::query_as(
        "SELECT id, repo_id, topic, event_key, payload FROM outbox \
         WHERE sent_at IS NULL ORDER BY created_at LIMIT $1",
    )
    .bind(limit)
    .fetch_all(pool)
    .await?;

    let mut sent = 0usize;
    for (id, repo_id, topic, event_key, payload) in rows {
        let payload_bytes = serde_json::to_vec(&payload).expect("a JSONB column round-trips through serde_json::Value infallibly");
        if let Err(e) = producer.publish(&topic, &event_key, &payload_bytes).await {
            tracing::warn!(error = %e, outbox_id = %id, topic = %topic, "outbox relay: publish failed, will retry next drain");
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

/// Spawns the background relay loop. A committed outbox row wakes the relay
/// through PostgreSQL LISTEN/NOTIFY; the bounded exponential fallback keeps
/// delivery live after a lost notification or listener reconnect. `main()`
/// starts exactly one of these; most tests call [`drain_once`] directly.
pub fn spawn_relay(pool: PgPool, producer: EventProducer, timing: OutboxTimingConfig) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let min_interval = Duration::from_millis(timing.min_idle_interval_ms);
        let max_interval = Duration::from_millis(timing.max_idle_interval_ms.min(timing.max_delivery_delay_ms));
        let mut idle_interval = min_interval;
        let mut listener = match sqlx::postgres::PgListener::connect_with(&pool).await {
            Ok(mut listener) => {
                if let Err(error) = listener.listen(OUTBOX_NOTIFY_CHANNEL).await {
                    tracing::warn!(%error, "outbox relay: LISTEN setup failed; using fallback drain");
                    None
                } else {
                    Some(listener)
                }
            }
            Err(error) => {
                tracing::warn!(%error, "outbox relay: listener connection failed; using fallback drain");
                None
            }
        };
        loop {
            let mut listener_lost = false;
            if let Some(active_listener) = listener.as_mut() {
                tokio::select! {
                    notification = active_listener.recv() => {
                        if let Err(error) = notification {
                            tracing::warn!(%error, "outbox relay: LISTEN connection lost; reconnecting");
                            listener_lost = true;
                        }
                    }
                    _ = tokio::time::sleep(idle_interval) => {}
                }
            } else {
                tokio::time::sleep(idle_interval).await;
            }

            if listener_lost {
                listener = None;
            }
            match drain_once(&pool, &producer, 100).await {
                Ok(sent) if sent > 0 => idle_interval = min_interval,
                Ok(_) => idle_interval = idle_interval.saturating_mul(2).min(max_interval),
                Err(error) => {
                    tracing::error!(%error, "outbox relay: drain failed");
                    idle_interval = idle_interval.saturating_mul(2).min(max_interval);
                }
            }

            if listener.is_none()
                && let Ok(mut next) = sqlx::postgres::PgListener::connect_with(&pool).await
                && next.listen(OUTBOX_NOTIFY_CHANNEL).await.is_ok()
            {
                listener = Some(next);
            }
        }
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)] // see main.rs's own test-module comment for why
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
        record_event(
            &mut *tx,
            repo_id,
            crate::events::REPOSITORY_UPDATED_TOPIC,
            &repo_id.to_string(),
            &serde_json::json!({"repo": repo_id.to_string(), "ref": "refs/heads/main", "old": "0".repeat(40), "new": "1".repeat(40)}),
        )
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

    /// NF-17's own named acceptance test, verbatim from the plan: "an MR
    /// insert that rolls back publishes nothing." Proves `record_event`
    /// genuinely composes inside a *caller's own* transaction across two
    /// different tables (`merge_request`, owned by `crates/metadata`, and
    /// `outbox`) — not just within `outbox` alone, which the two tests
    /// above already covered before NF-17.
    #[tokio::test]
    async fn an_mr_insert_that_rolls_back_publishes_nothing() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = Uuid::new_v4();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id)
            .bind(format!("repo-{repo_id}"))
            .bind(format!("/tmp/repo-{repo_id}"))
            .execute(&pool)
            .await
            .unwrap();

        let mr_id = Uuid::new_v4();
        let mut tx = pool.begin().await.unwrap();
        sqlx::query(
            "INSERT INTO merge_request (id, target_repo_id, target_branch, source_repo_id, source_branch, title, author_subject) \
             VALUES ($1, $2, 'main', $2, 'feature', 'Add feature', 'alice')",
        )
        .bind(mr_id)
        .bind(repo_id)
        .execute(&mut *tx)
        .await
        .unwrap();
        record_event(&mut *tx, repo_id, "merge-request-opened", &mr_id.to_string(), &serde_json::json!({"mr_id": mr_id.to_string()}))
            .await
            .unwrap();
        // Dropped without `.commit()` — the caller's own insert (the MR)
        // and this module's own insert (the outbox row) share one
        // transaction, so rolling back must take both with it.
        drop(tx);

        let mr_count: i64 = sqlx::query_scalar("SELECT count(*) FROM merge_request WHERE id = $1").bind(mr_id).fetch_one(&pool).await.unwrap();
        let outbox_count: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox WHERE event_key = $1").bind(mr_id.to_string()).fetch_one(&pool).await.unwrap();
        assert_eq!(mr_count, 0, "an uncommitted MR insert must not persist");
        assert_eq!(outbox_count, 0, "an uncommitted MR insert's own outbox row must not persist either");
    }

    /// Task 2.3's real Postgres acceptance proof: with a five-second fallback
    /// interval, a committed row must still be delivered promptly because
    /// the transaction's NOTIFY wakes the relay.  A fixed 500ms poller cannot
    /// satisfy this test's configured behavior contract; the fallback is
    /// intentionally much longer than the observed notification budget.
    #[tokio::test]
    async fn committed_row_wakes_relay_before_the_fallback_interval() {
        let pool = test_support::ephemeral_db_pool().await;
        let repo_id = Uuid::new_v4();
        let producer = EventProducer::new("127.0.0.1:9092").await.unwrap();
        let relay = spawn_relay(
            pool.clone(),
            producer,
            crate::config::OutboxTimingConfig {
                min_idle_interval_ms: 5000,
                max_idle_interval_ms: 5000,
                max_delivery_delay_ms: 5000,
            },
        );

        // Give the listener connection time to finish LISTEN before the
        // transaction commits; the relay's fallback remains five seconds.
        tokio::time::sleep(Duration::from_millis(100)).await;
        let inserted_at = std::time::Instant::now();
        record_event(
            &pool,
            repo_id,
            crate::events::REPOSITORY_UPDATED_TOPIC,
            &repo_id.to_string(),
            &serde_json::json!({"repo": repo_id.to_string()}),
        )
        .await
        .unwrap();

        let deadline = inserted_at + Duration::from_secs(2);
        let sent_at = loop {
            let sent_at: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
                "SELECT sent_at FROM outbox WHERE repo_id = $1 ORDER BY created_at DESC LIMIT 1",
            )
            .bind(repo_id)
            .fetch_optional(&pool)
            .await
            .unwrap()
            .flatten();
            if sent_at.is_some() {
                break sent_at;
            }
            assert!(std::time::Instant::now() < deadline, "relay did not deliver the notification-woken row within two seconds");
            tokio::time::sleep(Duration::from_millis(25)).await;
        };
        assert!(sent_at.is_some());
        assert!(inserted_at.elapsed() < Duration::from_secs(2));
        relay.abort();
    }
}
