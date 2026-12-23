use crate::*;
use auth::authz::{Action, Resource};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use common::OrgId;
use uuid::Uuid;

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
