//! Read-only AI-PSLC demo work item cards for the AEP UI.

use crate::*;
use axum::routing::get;
use axum::Router;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/pslc/work-items", get(pslc_work_items::list_pslc_work_items))
        .route("/pslc/work-items/{id}", get(pslc_work_items::get_pslc_work_item))
}
