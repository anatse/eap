//! Retain a revoked Agent Run grant long enough for the owner-facing token
//! list, then move its non-secret attribution into an audit-only table.
//! The archival insert and PAT deletion share one transaction; a failure
//! leaves the authenticating row intact for a later sweep.

use chrono::{DateTime, Utc};
use sqlx::PgPool;
use std::time::Duration;
use uuid::Uuid;

pub const DEFAULT_RETENTION_DAYS: i32 = 2;
pub const MIN_RETENTION_DAYS: i32 = 2;
pub const MAX_RETENTION_DAYS: i32 = 36_500;
const BATCH_SIZE: i64 = 500;

#[derive(Debug, sqlx::FromRow)]
struct ExpiredGrant {
    id: Uuid,
    subject: String,
    name: String,
    kind: String,
    agent_run_id: Uuid,
    scope_repo_ids: Option<Vec<Uuid>>,
    scope_path_globs: Option<Vec<String>>,
    scope_tool_allowlist: Option<Vec<String>>,
    created_at: DateTime<Utc>,
    expires_at: Option<DateTime<Utc>>,
    revoked_at: DateTime<Utc>,
}

pub fn validate_retention_days(days: i32) -> Result<(), &'static str> {
    if !(MIN_RETENTION_DAYS..=MAX_RETENTION_DAYS).contains(&days) {
        return Err("retention_days must be between 2 and 36500");
    }
    Ok(())
}

pub async fn get_retention_days(pool: &PgPool, subject: &str) -> Result<i32, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT COALESCE((SELECT retention_days FROM agent_run_grant_retention WHERE subject = $1), $2)",
    )
    .bind(subject)
    .bind(DEFAULT_RETENTION_DAYS)
    .fetch_one(pool)
    .await
}

pub async fn set_retention_days(
    pool: &PgPool,
    subject: &str,
    days: i32,
) -> Result<i32, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO agent_run_grant_retention (subject, retention_days) VALUES ($1, $2) \
         ON CONFLICT (subject) DO UPDATE SET retention_days = EXCLUDED.retention_days, updated_at = now() \
         RETURNING retention_days",
    )
    .bind(subject)
    .bind(days)
    .fetch_one(pool)
    .await
}

/// Move at most one bounded batch. Every server node may run this sweep:
/// row locks with SKIP LOCKED partition concurrent batches, while the
/// primary key and one transaction make retries idempotent.
pub async fn archive_and_purge_expired(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let expired: Vec<ExpiredGrant> = sqlx::query_as(
        "SELECT p.id, p.subject, p.name, p.kind, p.agent_run_id, \
                p.scope_repo_ids, p.scope_path_globs, p.scope_tool_allowlist, \
                p.created_at, p.expires_at, p.revoked_at \
         FROM personal_access_token p \
         LEFT JOIN agent_run_grant_retention r ON r.subject = p.subject \
         WHERE p.kind = 'agent' AND p.agent_run_id IS NOT NULL \
           AND p.revoked_at IS NOT NULL \
         AND p.revoked_at <= now() - make_interval(days => COALESCE(r.retention_days, $1)) \
         ORDER BY p.revoked_at, p.id \
         LIMIT $2 FOR UPDATE OF p SKIP LOCKED",
    )
    .bind(DEFAULT_RETENTION_DAYS)
    .bind(BATCH_SIZE)
    .fetch_all(&mut *tx)
    .await?;

    if expired.is_empty() {
        tx.commit().await?;
        return Ok(0);
    }

    let mut ids = Vec::with_capacity(expired.len());
    for grant in expired {
        sqlx::query(
            "INSERT INTO agent_run_grant_audit \
             (grant_id, subject, name, kind, agent_run_id, scope_repo_ids, \
              scope_path_globs, scope_tool_allowlist, created_at, expires_at, revoked_at) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) \
             ON CONFLICT (grant_id) DO NOTHING",
        )
        .bind(grant.id)
        .bind(grant.subject)
        .bind(grant.name)
        .bind(grant.kind)
        .bind(grant.agent_run_id)
        .bind(grant.scope_repo_ids)
        .bind(grant.scope_path_globs)
        .bind(grant.scope_tool_allowlist)
        .bind(grant.created_at)
        .bind(grant.expires_at)
        .bind(grant.revoked_at)
        .execute(&mut *tx)
        .await?;
        ids.push(grant.id);
    }

    // No PAT is removed until every immutable audit snapshot has been
    // inserted successfully in this same transaction.
    let result = sqlx::query("DELETE FROM personal_access_token WHERE id = ANY($1)")
        .bind(&ids)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(result.rows_affected())
}

pub fn spawn_scheduler(pool: PgPool, interval: Duration) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(interval).await;
            match archive_and_purge_expired(&pool).await {
                Ok(0) => tracing::debug!("Agent Run grant retention sweep found nothing expired"),
                Ok(deleted) => {
                    tracing::info!(deleted, "archived and purged expired Agent Run grants")
                }
                Err(error) => {
                    tracing::error!(%error, "Agent Run grant retention sweep failed; rows are retained for retry")
                }
            }
        }
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use std::sync::OnceLock;

    static TEST_LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();

    async fn insert_run_grant(pool: &PgPool, subject: &str, age_days: i32) -> (Uuid, Uuid) {
        let repo_id = Uuid::new_v4();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id)
            .bind(format!("retention-{}", repo_id.simple()))
            .bind(format!("/tmp/retention-{}", repo_id.simple()))
            .execute(pool)
            .await
            .unwrap();
        let run_id = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_run (id, repo_id, subject, token_kind, harness) VALUES ($1, $2, $3, 'agent', 'retention-test')")
            .bind(run_id)
            .bind(repo_id)
            .bind(subject)
            .execute(pool)
            .await
            .unwrap();
        let grant_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO personal_access_token \
             (id, subject, name, token_hash, kind, agent_run_id, scope_repo_ids, revoked_at) \
             VALUES ($1, $2, 'agent-run-test', 'argon2-not-a-live-secret', 'agent', $3, ARRAY[$4]::uuid[], now() - make_interval(days => $5))",
        )
        .bind(grant_id)
        .bind(subject)
        .bind(run_id)
        .bind(repo_id)
        .bind(age_days)
        .execute(pool)
        .await
        .unwrap();
        (grant_id, run_id)
    }

    #[tokio::test]
    async fn archives_old_run_grant_without_hash_and_preserves_comment_attribution() {
        let _guard = TEST_LOCK.get_or_init(Default::default).lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        let subject = format!("retention-owner-{}", Uuid::new_v4());
        let (grant_id, run_id) = insert_run_grant(&pool, &subject, 3).await;
        let comment_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO commit_comment (id, repo_id, sha, author_subject, body, grant_id, grant_name_snapshot, agent_run_id) \
             VALUES ($1, (SELECT repo_id FROM agent_run WHERE id = $2), repeat('a', 40), $3, 'audit attribution', $4, 'agent-run-test', $2)",
        )
        .bind(comment_id)
        .bind(run_id)
        .bind(&subject)
        .bind(grant_id)
        .execute(&pool)
        .await
        .unwrap();

        assert_eq!(archive_and_purge_expired(&pool).await.unwrap(), 1);
        assert_eq!(archive_and_purge_expired(&pool).await.unwrap(), 0);
        let archive: (String, String, Uuid, Vec<Uuid>, bool) = sqlx::query_as(
            "SELECT subject, name, agent_run_id, scope_repo_ids, \
                    to_jsonb(agent_run_grant_audit) ? 'token_hash' \
             FROM agent_run_grant_audit WHERE grant_id = $1",
        )
        .bind(grant_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(archive.0, subject);
        assert_eq!(archive.1, "agent-run-test");
        assert_eq!(archive.2, run_id);
        assert_eq!(archive.3.len(), 1);
        assert!(!archive.4, "the audit archive must never store token_hash");
        let mutation =
            sqlx::query("UPDATE agent_run_grant_audit SET name = 'rewritten' WHERE grant_id = $1")
                .bind(grant_id)
                .execute(&pool)
                .await;
        assert!(mutation.is_err(), "audit records must be append-only");
        let pat_exists: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM personal_access_token WHERE id = $1)")
                .bind(grant_id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(!pat_exists);
        let attribution: (Option<Uuid>, Option<String>, Option<Uuid>) = sqlx::query_as(
            "SELECT grant_id, grant_name_snapshot, agent_run_id FROM commit_comment WHERE id = $1",
        )
        .bind(comment_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(attribution.0, None);
        assert_eq!(attribution.1.as_deref(), Some("agent-run-test"));
        assert_eq!(attribution.2, Some(run_id));
    }

    #[tokio::test]
    async fn retention_defaults_to_two_days_and_is_owner_scoped() {
        let _guard = TEST_LOCK.get_or_init(Default::default).lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        let alice = format!("alice-{}", Uuid::new_v4());
        let bob = format!("bob-{}", Uuid::new_v4());
        assert_eq!(get_retention_days(&pool, &alice).await.unwrap(), 2);
        assert_eq!(set_retention_days(&pool, &alice, 14).await.unwrap(), 14);
        assert_eq!(get_retention_days(&pool, &alice).await.unwrap(), 14);
        assert_eq!(get_retention_days(&pool, &bob).await.unwrap(), 2);
        assert!(validate_retention_days(1).is_err());
        assert!(validate_retention_days(36_501).is_err());
    }

    #[tokio::test]
    async fn sweep_applies_owner_retention_and_ignores_unbound_agent_tokens() {
        let _guard = TEST_LOCK.get_or_init(Default::default).lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        let subject = format!("configured-retention-{}", Uuid::new_v4());
        set_retention_days(&pool, &subject, 4).await.unwrap();
        let (recent_id, _) = insert_run_grant(&pool, &subject, 3).await;
        let (old_id, _) = insert_run_grant(&pool, &subject, 5).await;
        let unbound_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO personal_access_token (id, subject, name, token_hash, kind, revoked_at) \
             VALUES ($1, $2, 'manual-agent-token', 'hash-not-secret', 'agent', now() - interval '5 days')",
        )
        .bind(unbound_id)
        .bind(&subject)
        .execute(&pool)
        .await
        .unwrap();

        assert_eq!(archive_and_purge_expired(&pool).await.unwrap(), 1);
        for (id, expected) in [(recent_id, true), (old_id, false), (unbound_id, true)] {
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM personal_access_token WHERE id = $1)",
            )
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(exists, expected, "unexpected PAT retention for {id}");
        }
    }

    #[tokio::test]
    async fn failed_archive_insert_rolls_back_and_keeps_the_pat() {
        let _guard = TEST_LOCK.get_or_init(Default::default).lock().await;
        let pool = test_support::ephemeral_db_pool().await;
        let subject = format!("archive-failure-{}", Uuid::new_v4());
        let (grant_id, _) = insert_run_grant(&pool, &subject, 3).await;
        sqlx::query(
            "CREATE FUNCTION reject_agent_run_grant_audit_insert() RETURNS trigger \
             LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'injected archive failure'; END $$",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "CREATE TRIGGER reject_agent_run_grant_audit_insert \
             BEFORE INSERT ON agent_run_grant_audit \
             FOR EACH ROW EXECUTE FUNCTION reject_agent_run_grant_audit_insert()",
        )
        .execute(&pool)
        .await
        .unwrap();

        assert!(archive_and_purge_expired(&pool).await.is_err());
        let remaining: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM personal_access_token WHERE id = $1)")
                .bind(grant_id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(
            remaining,
            "archive failure must leave the credential row untouched"
        );
        let archived: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM agent_run_grant_audit WHERE grant_id = $1)",
        )
        .bind(grant_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(!archived);
        sqlx::query("DROP TRIGGER reject_agent_run_grant_audit_insert ON agent_run_grant_audit")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("DROP FUNCTION reject_agent_run_grant_audit_insert()")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("DELETE FROM personal_access_token WHERE id = $1")
            .bind(grant_id)
            .execute(&pool)
            .await
            .unwrap();
    }
}
