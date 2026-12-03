//! Read-only shadow reconciliation, with the same organization-admin gate as catalog reads.
use crate::{agent_runs, authn, model_catalog, state::AppState};
use axum::{extract::{Path, State}, http::HeaderMap, response::Response, Json};
use common::{Error, RepoId};
use metadata::CatalogKind;
use serde_json::Value;
use uuid::Uuid;

// Ready HTTP error responses follow the existing catalog handler boundary.
#[allow(clippy::result_large_err)]
pub async fn deployment(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Result<Json<Value>, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    let entity = state.model_catalog.get(id).await.map_err(model_catalog::error_response)?;
    model_catalog::require_admin(&state, claims, entity.org_id, Some(&entity)).await?;
    if entity.kind != CatalogKind::Deployment {
        return Err(model_catalog::error_response(Error::NotFound("deployment not found".into())));
    }
    read(&state, entity.org_id, Some(id), None).await
}

// Ready HTTP error responses follow the existing catalog handler boundary.
#[allow(clippy::result_large_err)]
pub async fn run(State(state): State<AppState>, headers: HeaderMap, Path((id, run_id)): Path<(Uuid, Uuid)>) -> Result<Json<Value>, Response> {
    let claims = authn::authenticate(&state, &headers).await?;
    let repo_id = RepoId::new(id);
    let repo = state.metadata.get_repository(repo_id).await.map_err(model_catalog::error_response)?;
    let org_id = repo.org_id.ok_or_else(|| model_catalog::error_response(Error::NotFound("organization not found".into())))?;
    model_catalog::require_admin(&state, claims, org_id, None).await?;
    agent_runs::get_owned(&state, repo_id, run_id).await.map_err(model_catalog::error_response)?;
    read(&state, org_id, None, Some(run_id)).await
}

// Counts and recent rows come from one database snapshot, even while the gateway reconciles pending observations.
#[allow(clippy::result_large_err)]
async fn read(state: &AppState, org_id: Uuid, deployment: Option<Uuid>, run: Option<Uuid>) -> Result<Json<Value>, Response> {
    let report: Value = sqlx::query_scalar(r#"
        WITH scoped AS (
            SELECT o.*, repo.id AS repo_id
            FROM model_gateway_usage_observation o
            JOIN agent_run r ON r.id = o.agent_run_id
            JOIN repository repo ON repo.id = r.repo_id
            JOIN catalog_entity deployment ON deployment.id = o.deployment_catalog_entity_id
            WHERE repo.org_id = $1 AND deployment.org_id = $1
              AND ($2::uuid IS NULL OR o.deployment_catalog_entity_id = $2)
              AND ($3::uuid IS NULL OR o.agent_run_id = $3)
        ), counts AS (
            SELECT jsonb_build_object(
                'match', count(*) FILTER (WHERE comparison = 'match'),
                'mismatch', count(*) FILTER (WHERE comparison = 'mismatch'),
                'worker_not_reported', count(*) FILTER (WHERE comparison = 'worker_not_reported'),
                'not_comparable', count(*) FILTER (WHERE comparison = 'not_comparable'),
                'pending', count(*) FILTER (WHERE comparison = 'pending')
            ) AS value FROM scoped
        ), recent AS (
            SELECT id, deployment_catalog_entity_id, repo_id, agent_run_id, request_key,
                   comparison, gateway_outcome, observed_input_tokens, observed_output_tokens,
                   worker_input_tokens, worker_output_tokens, observed_at, compared_at
            FROM scoped WHERE comparison IN ('mismatch', 'worker_not_reported')
            ORDER BY observed_at DESC, id DESC LIMIT 20
        )
        SELECT jsonb_build_object('counts', (SELECT value FROM counts), 'recent_issues',
            COALESCE((SELECT jsonb_agg(to_jsonb(recent) ORDER BY observed_at DESC, id DESC) FROM recent), '[]'::jsonb))
    "#).bind(org_id).bind(deployment).bind(run).fetch_one(&state.db_pool).await
        .map_err(|error| {
            tracing::error!(%error, "failed to read gateway observations");
            model_catalog::error_response(Error::Other("gateway observations unavailable".into()))
        })?;
    Ok(Json(report))
}
