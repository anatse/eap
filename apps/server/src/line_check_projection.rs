use common::{Error, Result};
use sqlx::PgPool;
use uuid::Uuid;

/// One result is scoped to the change and immutable target coordinates that produced it.
#[allow(clippy::too_many_arguments)]
pub async fn upsert(
    pool: &PgPool,
    repository_change_id: Uuid,
    repo_id: Uuid,
    line_id: Uuid,
    target_ref: &str,
    binding_generation_id: Uuid,
    sha: &str,
    context: &str,
    conclusion: &str,
    details: serde_json::Value,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO repository_change_check_projection \
         (repository_change_id, repo_id, line_id, target_ref, binding_generation_id, sha, context, status, conclusion, details) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, 'completed', $8, $9) \
         ON CONFLICT (repository_change_id, target_ref, binding_generation_id, sha, context) \
         DO UPDATE SET status = EXCLUDED.status, conclusion = EXCLUDED.conclusion, details = EXCLUDED.details, updated_at = now()",
    )
    .bind(repository_change_id)
    .bind(repo_id)
    .bind(line_id)
    .bind(target_ref)
    .bind(binding_generation_id)
    .bind(sha)
    .bind(context)
    .bind(conclusion)
    .bind(details)
    .execute(pool)
    .await
    .map_err(|error| Error::Other(format!("failed to upsert line-aware check projection: {error}")))?;
    Ok(())
}
