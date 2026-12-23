//! Conversations, the change view and acceptance.

use crate::*;
use axum::routing::{get, post};
use axum::Router;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/repos/{id}/conversations", get(conversations::list_sessions).post(conversations::create_session))
        .route("/repos/{id}/changes/{change_id}/view", get(change_view::get_change_view))
        .route("/repos/{id}/changes/{change_id}/acceptance", post(mvp_acceptance::accept_change))
        .route("/repos/{id}/conversations/{session_id}", get(conversations::get_session).patch(conversations::update_session).delete(conversations::delete_session))
        .route(
            "/repos/{id}/conversations/{session_id}/events",
            get(conversations::list_events).post(conversations::append_event),
        )
        .route("/repos/{id}/conversations/{session_id}/stream", get(conversations::stream_events))
        .route("/repos/{id}/conversations/{session_id}/actions", post(conversations::submit_action))
        .route("/repos/{id}/conversations/{session_id}/explore", post(conversations::ask_explorer))
        .route("/repos/{id}/conversations/{session_id}/proposal-request", post(conversations::request_proposal))
        .route("/repos/{id}/conversations/{session_id}/publish-version", post(conversations::publish_version))
        .route("/repos/{id}/conversations/{session_id}/version-content", get(conversations::get_version_content))
        .route("/repos/{id}/conversations/{session_id}/questions", get(conversations::list_questions))
        .route("/repos/{id}/conversations/{session_id}/proposal", post(conversations::create_proposal))
}
