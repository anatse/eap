//! Organization policy for providers allowed to receive managed-review data.

use chrono::{DateTime, Utc};
use common::{Error, RepoId, Result};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiReviewDataPolicy {
    pub org_id: Uuid,
    pub provider_ids: Vec<Uuid>,
    pub allowed_regions: Vec<String>,
    pub updated_by: String,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiReviewDataPolicyConfig {
    pub provider_ids: Vec<Uuid>,
    pub allowed_regions: Vec<String>,
    pub updated_by: String,
}

#[derive(Clone)]
pub struct PostgresAiReviewDataPolicyRepository {
    pool: PgPool,
}

impl PostgresAiReviewDataPolicyRepository {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn get(&self, org_id: Uuid) -> Result<Option<AiReviewDataPolicy>> {
        let row: Option<(Vec<String>, String, DateTime<Utc>)> = sqlx::query_as(
            "SELECT allowed_regions, updated_by, updated_at FROM ai_review_data_policy WHERE org_id = $1",
        )
        .bind(org_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|error| Error::Other(format!("failed to read AI review data policy: {error}")))?;
        let Some((allowed_regions, updated_by, updated_at)) = row else {
            return Ok(None);
        };
        let provider_ids: Vec<Uuid> = sqlx::query_scalar(
            "SELECT provider_id FROM ai_review_allowed_provider WHERE org_id = $1 ORDER BY provider_id",
        )
        .bind(org_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|error| Error::Other(format!("failed to read AI review provider allowlist: {error}")))?;
        Ok(Some(AiReviewDataPolicy {
            org_id,
            provider_ids,
            allowed_regions,
            updated_by,
            updated_at,
        }))
    }

    pub async fn save(
        &self,
        org_id: Uuid,
        config: AiReviewDataPolicyConfig,
    ) -> Result<AiReviewDataPolicy> {
        if config.provider_ids.is_empty() {
            return Err(Error::InvalidInput(
                "the AI review provider allowlist must not be empty".into(),
            ));
        }
        if config.allowed_regions.is_empty()
            || config
                .allowed_regions
                .iter()
                .any(|region| !valid_region(region))
        {
            return Err(Error::InvalidInput(
                "AI review allowed regions must contain canonical region identifiers".into(),
            ));
        }
        let unique_providers: std::collections::HashSet<_> = config.provider_ids.iter().collect();
        let unique_regions: std::collections::HashSet<_> = config.allowed_regions.iter().collect();
        if unique_providers.len() != config.provider_ids.len()
            || unique_regions.len() != config.allowed_regions.len()
        {
            return Err(Error::InvalidInput(
                "AI review providers and regions must not contain duplicates".into(),
            ));
        }

        let mut tx = self.pool.begin().await.map_err(|error| {
            Error::Other(format!(
                "failed to start AI review policy transaction: {error}"
            ))
        })?;
        let catalog_providers: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM catalog_entity WHERE id = ANY($1) AND org_id = $2 AND kind = 'provider'",
        )
        .bind(&config.provider_ids)
        .bind(org_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|error| Error::Other(format!("failed to validate AI review providers: {error}")))?;
        if catalog_providers != i64::try_from(config.provider_ids.len()).unwrap_or(i64::MAX) {
            return Err(Error::InvalidInput(
                "every allowed AI review provider must belong to this organization".into(),
            ));
        }
        sqlx::query(
            "INSERT INTO ai_review_data_policy (org_id, allowed_regions, updated_by) VALUES ($1, $2, $3) \
             ON CONFLICT (org_id) DO UPDATE SET allowed_regions = EXCLUDED.allowed_regions, \
               updated_by = EXCLUDED.updated_by, updated_at = now()",
        )
        .bind(org_id)
        .bind(&config.allowed_regions)
        .bind(&config.updated_by)
        .execute(&mut *tx)
        .await
        .map_err(|error| Error::Other(format!("failed to save AI review data policy: {error}")))?;
        sqlx::query("DELETE FROM ai_review_allowed_provider WHERE org_id = $1")
            .bind(org_id)
            .execute(&mut *tx)
            .await
            .map_err(|error| {
                Error::Other(format!(
                    "failed to replace AI review provider allowlist: {error}"
                ))
            })?;
        for provider_id in config.provider_ids {
            sqlx::query(
                "INSERT INTO ai_review_allowed_provider (org_id, provider_id) VALUES ($1, $2)",
            )
            .bind(org_id)
            .bind(provider_id)
            .execute(&mut *tx)
            .await
            .map_err(|error| {
                Error::Other(format!(
                    "failed to save allowed AI review provider: {error}"
                ))
            })?;
        }
        tx.commit().await.map_err(|error| {
            Error::Other(format!("failed to commit AI review data policy: {error}"))
        })?;
        self.get(org_id).await?.ok_or_else(|| {
            Error::Other("saved AI review data policy could not be read back".into())
        })
    }
}

pub fn valid_region(region: &str) -> bool {
    !region.is_empty()
        && region.len() <= 64
        && region.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_')
        })
}

/// Resolves the deployment within the MR repository's organization and fails closed unless its
/// provider and declared data region are allowed by that organization's current policy.
pub async fn resolve_deployment(
    pool: &PgPool,
    repo_id: RepoId,
    model: &str,
    version: Option<i32>,
) -> std::result::Result<(Uuid, Uuid, String), String> {
    let org_id: Option<Uuid> = sqlx::query_scalar("SELECT org_id FROM repository WHERE id = $1")
        .bind(repo_id.as_uuid())
        .fetch_optional(pool)
        .await
        .map_err(|error| format!("the review organization could not be read: {error}"))?
        .flatten();
    let org_id = org_id.ok_or_else(|| "managed review requires an organization-owned repository".to_owned())?;
    let deployment_id = Uuid::parse_str(model.trim()).ok();
    let deployment: Option<(Uuid, serde_json::Value)> = if let Some(deployment_id) = deployment_id {
        sqlx::query_as(
            "SELECT e.id, v.body FROM catalog_entity e \
             JOIN catalog_entity_version v ON v.entity_id = e.id AND v.version = COALESCE($3, e.current_version) \
             WHERE e.org_id = $1 AND e.kind = 'deployment' AND e.id = $2",
        )
        .bind(org_id)
        .bind(deployment_id)
        .bind(version)
        .fetch_optional(pool)
        .await
    } else {
        sqlx::query_as(
            "SELECT e.id, v.body FROM catalog_entity e \
             JOIN catalog_entity_version v ON v.entity_id = e.id AND v.version = COALESCE($3, e.current_version) \
             WHERE e.org_id = $1 AND e.kind = 'deployment' AND e.slug = $2",
        )
        .bind(org_id)
        .bind(model.trim())
        .bind(version)
        .fetch_optional(pool)
        .await
    }
    .map_err(|error| format!("the organization model catalog could not be read: {error}"))?;
    let (deployment_id, deployment_body) = deployment
        .ok_or_else(|| "the selected review deployment does not belong to the repository organization".to_owned())?;
    if deployment_body.get("enabled").and_then(serde_json::Value::as_bool) != Some(true) {
        return Err("the selected review deployment is disabled".to_owned());
    }
    let provider_slug = deployment_body
        .get("provider")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "the review deployment has no provider".to_owned())?;
    let provider: Option<(Uuid, serde_json::Value)> = sqlx::query_as(
        "SELECT e.id, v.body FROM catalog_entity e \
         JOIN catalog_entity_version v ON v.entity_id = e.id AND v.version = e.current_version \
         WHERE e.org_id = $1 AND e.kind = 'provider' AND e.slug = $2",
    )
    .bind(org_id)
    .bind(provider_slug)
    .fetch_optional(pool)
    .await
    .map_err(|error| format!("the organization provider catalog could not be read: {error}"))?;
    let (provider_id, provider_body) = provider.ok_or_else(|| "the review provider is missing".to_owned())?;
    if provider_body.get("enabled").and_then(serde_json::Value::as_bool) != Some(true) {
        return Err("the review provider is disabled".to_owned());
    }
    let region = provider_body
        .get("data_residency")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "the review provider has no declared data residency".to_owned())?;
    let policy: Option<(Vec<String>,)> = sqlx::query_as(
        "SELECT allowed_regions FROM ai_review_data_policy WHERE org_id = $1",
    )
    .bind(org_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| format!("the organization review policy could not be read: {error}"))?;
    let Some((allowed_regions,)) = policy else {
        return Err("the organization has no AI review data policy".to_owned());
    };
    if !allowed_regions.iter().any(|allowed| allowed == region) {
        return Err("the review provider data residency is not allowed".to_owned());
    }
    let provider_allowed: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM ai_review_allowed_provider WHERE org_id = $1 AND provider_id = $2)",
    )
    .bind(org_id)
    .bind(provider_id)
    .fetch_one(pool)
    .await
    .map_err(|error| format!("the organization review provider allowlist could not be read: {error}"))?;
    if !provider_allowed {
        return Err("the review provider is not allowed by the organization".to_owned());
    }
    Ok((deployment_id, provider_id, region.to_owned()))
}
