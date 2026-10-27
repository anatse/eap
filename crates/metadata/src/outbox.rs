//! The outbox row writer shared by `apps/server` and `crates/agentgw`.
//!
//! `apps/server/src/outbox.rs` owns the relay that delivers rows to Kafka. The row *writer* lives here because the MCP write tools
//! (`crates/agentgw`) cannot depend on `apps/server` yet must publish the same `RepositoryUpdated` event a `git push` does: a ref moved by
//! `git update-ref` fires only the `reference-transaction` hook, which writes no outbox row, so without this call no push consumer
//! (conformance, indexers, webhooks) ever sees the new head.

use uuid::Uuid;

/// Postgres `NOTIFY` channel the relay listens on to wake up before its next poll.
pub const OUTBOX_NOTIFY_CHANNEL: &str = "platform_outbox";

/// Topic of the push event. `apps/server/src/events.rs` re-exports it, so the producer and every consumer name one string.
pub const REPOSITORY_UPDATED_TOPIC: &str = "repository-updated";

/// `evidence-gated-transitions`: one statement about a commit was recorded. Payload `{repo_id, evidence_id, sha}`, keyed by the sha. Its
/// consumer decides again the process transitions that wait for `requires` on that commit; [`crate::evidence::record`] writes it.
pub const EVIDENCE_RECORDED_TOPIC: &str = "evidence-recorded";

/// Writes one generic `outbox` row and wakes the relay. `executor` may be a transaction, so the row commits or rolls back with the
/// caller's own insert. The insert and the notification are one statement: a rolled-back event cannot wake the relay for a row that
/// never existed (`NOTIFY` is delivered only after commit).
pub async fn record_event<'e, E>(executor: E, repo_id: Uuid, topic: &str, key: &str, payload: &serde_json::Value) -> sqlx::Result<()>
where
    E: sqlx::PgExecutor<'e>,
{
    sqlx::query(
        "WITH inserted AS (\
            INSERT INTO outbox (repo_id, topic, event_key, payload) VALUES ($1, $2, $3, $4)\
            RETURNING 1\
        ) SELECT pg_notify($5, $6) FROM inserted",
    )
    .bind(repo_id)
    .bind(topic)
    .bind(key)
    .bind(payload)
    .bind(OUTBOX_NOTIFY_CHANNEL)
    .bind(repo_id.to_string())
    .execute(executor)
    .await?;
    Ok(())
}

/// Writes the `RepositoryUpdated` row for one ref move: payload `{repo, ref, old, new}`, keyed by `repo_id`. A created ref has an
/// all-zero `old`, a deleted one an all-zero `new`, like `post-receive`.
pub async fn record_repository_updated<'e, E>(executor: E, repo_id: Uuid, refname: &str, old: &str, new: &str) -> sqlx::Result<()>
where
    E: sqlx::PgExecutor<'e>,
{
    let payload = serde_json::json!({ "repo": repo_id.to_string(), "ref": refname, "old": old, "new": new });
    record_event(executor, repo_id, REPOSITORY_UPDATED_TOPIC, &repo_id.to_string(), &payload).await
}
