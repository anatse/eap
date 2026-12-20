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

pub struct GateProjectionLookup {
    pub applicable: bool,
    pub check: Option<metadata::CheckRun>,
}

/// Resolves a projection only through the MR's own repository change and its
/// currently snapshotted target binding. The applicable flag distinguishes a
/// legacy MR (use its ordinary Check Run) from a line-aware MR whose result is
/// still missing (fail closed in the Merge Gate).
pub async fn for_merge_request(
    pool: &PgPool,
    mr_id: Uuid,
    repo_id: common::RepoId,
    sha: &common::Oid,
    target_ref: &str,
    context: &str,
) -> Result<GateProjectionLookup> {
    type ProjectionRow = (Uuid, Option<String>, Option<String>, Option<serde_json::Value>, Option<chrono::DateTime<chrono::Utc>>, Option<chrono::DateTime<chrono::Utc>>);
    let rows: Vec<ProjectionRow> = sqlx::query_as(
        "SELECT DISTINCT rc.id, projection.status, projection.conclusion, projection.details, projection.created_at, projection.updated_at \
         FROM agent_provenance ap \
         JOIN repository_change rc ON rc.id = ap.repository_change_id \
         JOIN spec_change sc ON sc.id = rc.spec_change_id \
         JOIN spec_change_snapshot snapshot ON snapshot.spec_change_id = sc.id AND snapshot.repo_id = rc.repo_id \
         LEFT JOIN repository_change_check_projection projection \
           ON projection.repository_change_id = rc.id \
          AND projection.target_ref = snapshot.target_ref \
          AND projection.binding_generation_id = snapshot.binding_generation_id \
          AND projection.sha = $4 AND projection.context = $5 \
         WHERE ap.merge_request_id = $1 AND rc.repo_id = $2 AND snapshot.target_ref = $3",
    )
    .bind(mr_id)
    .bind(repo_id.as_uuid())
    .bind(target_ref)
    .bind(sha.as_str())
    .bind(context)
    .fetch_all(pool)
    .await
    .map_err(|error| Error::Other(format!("failed to load MR check projection: {error}")))?;
    if rows.is_empty() {
        return Ok(GateProjectionLookup { applicable: false, check: None });
    }
    let mut projected = Vec::with_capacity(rows.len());
    for (change_id, status, conclusion, details, created_at, updated_at) in rows {
        let (Some(status), Some(conclusion), Some(details), Some(created_at), Some(updated_at)) =
            (status, conclusion, details, created_at, updated_at)
        else {
            return Ok(GateProjectionLookup { applicable: true, check: None });
        };
        projected.push((
            change_id,
            metadata::CheckStatus::parse(&status)?,
            metadata::CheckConclusion::parse(&conclusion)?,
            details,
            created_at,
            updated_at,
        ));
    }
    let completed = projected.iter().all(|(_, status, _, _, _, _)| *status == metadata::CheckStatus::Completed);
    let status = if completed {
        metadata::CheckStatus::Completed
    } else if projected.iter().any(|(_, status, _, _, _, _)| *status == metadata::CheckStatus::InProgress) {
        metadata::CheckStatus::InProgress
    } else {
        metadata::CheckStatus::Queued
    };
    let conclusion = completed.then(|| {
        if projected.iter().all(|(_, _, conclusion, _, _, _)| *conclusion == metadata::CheckConclusion::Success) {
            metadata::CheckConclusion::Success
        } else {
            metadata::CheckConclusion::Failure
        }
    });
    let created_at = projected.iter().map(|(_, _, _, _, created_at, _)| *created_at).min()
        .ok_or_else(|| Error::Other("line-aware check projection set is empty".to_owned()))?;
    let updated_at = projected.iter().map(|(_, _, _, _, _, updated_at)| *updated_at).max()
        .ok_or_else(|| Error::Other("line-aware check projection set is empty".to_owned()))?;
    let details = serde_json::json!({
        "check": context,
        "target_ref": target_ref,
        "repository_changes": projected.iter().map(|(change_id, _, _, details, _, _)| {
            serde_json::json!({ "repository_change_id": change_id, "details": details })
        }).collect::<Vec<_>>(),
    });
    let check = metadata::CheckRun {
        id: Uuid::new_v4(),
        repo_id,
        sha: sha.clone(),
        context: context.to_owned(),
        status,
        conclusion,
        details,
        target_url: None,
        annotations: Vec::new(),
        created_at,
        updated_at,
    };
    Ok(GateProjectionLookup { applicable: true, check: Some(check) })
}
