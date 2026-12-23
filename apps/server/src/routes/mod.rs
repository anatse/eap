//! The HTTP route table of the public listener, one file per area. `api_routes`
//! only assembles them; the layers that wrap every route stay in `build_app`.

use crate::*;
use axum::Router;

mod platform;
mod repositories;
mod review;
mod agents;
mod models;
mod conversations;
mod access;
mod spec;
mod gateways;
mod pslc_work_items;

pub(crate) fn api_routes(state: &AppState) -> Router<AppState> {
    Router::new()
        .merge(platform::routes())
        .merge(repositories::routes())
        .merge(review::routes())
        .merge(agents::routes())
        .merge(models::routes())
        .merge(conversations::routes())
        .merge(access::routes())
        .merge(spec::routes())
        .merge(gateways::routes(state))
        .merge(pslc_work_items::routes())
        .merge(pslc_reference::intake_routes(state.db_pool.clone()))
}
