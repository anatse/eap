use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

/// Serializes platform ref writes for one repository across HTTP Git, REST, and MCP.
pub async fn acquire(pool: &PgPool, repo_id: Uuid) -> sqlx::Result<Transaction<'static, Postgres>> {
    acquire_many(pool, &[repo_id]).await
}

pub async fn acquire_many(pool: &PgPool, repo_ids: &[Uuid]) -> sqlx::Result<Transaction<'static, Postgres>> {
    let mut transaction = pool.begin().await?;
    let mut repo_ids = repo_ids.to_vec();
    repo_ids.sort_unstable();
    repo_ids.dedup();
    for repo_id in repo_ids {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(repo_id.to_string())
            .execute(&mut *transaction)
            .await?;
    }
    Ok(transaction)
}
