use crate::*;
use auth::authz::{Action, Resource};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use common::{Error, OrgId};
use uuid::Uuid;

pub(crate) async fn enqueue_attempts(state: &AppState, claims: &auth::Claims) -> common::Result<()> {
    let repositories: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT attempt.execution_project_id
           FROM pslc_workflow_attempt attempt
           JOIN pslc_workflow_instance instance ON instance.id = attempt.instance_id
           JOIN pslc_work_item item ON item.id = attempt.request_id AND item.status = 'bound'
           JOIN repository repo ON repo.id = attempt.execution_project_id AND repo.org_id = item.organization_id
          WHERE instance.limits ?& ARRAY['model_tokens', 'profile_pin', 'deployment_pin']
            AND attempt.agent_run_id IS NULL
            AND NOT EXISTS (SELECT 1 FROM agent_task task WHERE task.id = attempt.id)",
    )
    .fetch_all(&state.db_pool)
    .await
    .map_err(|error| Error::Other(error.to_string()))?;
    for id in repositories {
        let repo = common::RepoId::new(id);
        if state.authorizer.enforce(claims, Resource::Repository(repo), Action::Write).await.is_err() {
            continue;
        }
        let change = state.spec.ensure_operations_change(repo).await?;
        sqlx::query(
            "INSERT INTO agent_task (id, repo_id, title, description, author_subject, repository_change_id, skill_tags)
             SELECT attempt.id, $1, 'Prepare PSLC configuration proposal',
                    'Inspect the authorized repository context. Give the proposed positive concurrency limit on the first line as value=<integer>, followed by the source references.',
                    $2, $3, ARRAY['explore', 'pslc-prepare',
                       'product-process-profile:' || (instance.limits->>'profile_pin'),
                       'product-process-deployment:' || (instance.limits->>'deployment_pin')]
               FROM pslc_workflow_attempt attempt
               JOIN pslc_workflow_instance instance ON instance.id = attempt.instance_id
               JOIN pslc_work_item item ON item.id = attempt.request_id AND item.status = 'bound'
               JOIN repository repo ON repo.id = attempt.execution_project_id AND repo.org_id = item.organization_id
               JOIN pslc_demo_stand stand ON stand.stand_id = item.stand_id AND stand.environment = item.environment
                 AND stand.object_id = item.object_id AND stand.current_show_id = item.show_id
               JOIN pslc_environment_access access ON access.environment = item.environment
                 AND access.allowed AND access.valid_until > now()
              WHERE attempt.execution_project_id = $1 AND attempt.agent_run_id IS NULL
                AND instance.state = 'running' AND instance.environment = item.environment
                AND instance.context_expires_at > now()
                AND instance.limits ?& ARRAY['model_tokens', 'profile_pin', 'deployment_pin']
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(id)
        .bind(&claims.subject)
        .bind(change.id)
        .execute(&state.db_pool)
        .await
        .map_err(|error| Error::Other(error.to_string()))?;
    }
    Ok(())
}

pub(crate) async fn list_pslc_work_items(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let cards = match pslc_reference::list_work_items(&state.db_pool).await {
        Ok(cards) => cards,
        Err(_) => return (StatusCode::INTERNAL_SERVER_ERROR, "database failure").into_response(),
    };
    let mut visible = Vec::new();
    for card in cards {
        if state
            .authorizer
            .enforce(&claims, Resource::Organization(OrgId::new(card.organization_id)), Action::Read)
            .await
            .is_ok()
        {
            visible.push(card);
        }
    }
    Json(visible).into_response()
}

pub(crate) async fn get_pslc_work_item(State(state): State<AppState>, headers: HeaderMap, Path(id): Path<Uuid>) -> Response {
    let claims = match authn::authenticate(&state, &headers).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let card = match pslc_reference::get_work_item(&state.db_pool, id).await {
        Ok(Some(card)) => card,
        Ok(None) => return (StatusCode::NOT_FOUND, "work item not found").into_response(),
        Err(_) => return (StatusCode::INTERNAL_SERVER_ERROR, "database failure").into_response(),
    };
    if state
        .authorizer
        .enforce(&claims, Resource::Organization(OrgId::new(card.organization_id)), Action::Read)
        .await
        .is_err()
    {
        return (StatusCode::NOT_FOUND, "work item not found").into_response();
    }
    Json(card).into_response()
}
