//! The model catalog, its images and credentials.

use crate::*;
use axum::routing::{get, post, put};
use axum::Router;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/orgs/{id}/model-catalog", get(model_catalog::list).post(model_catalog::create))
        .route("/orgs/{id}/model-catalog/providers/{slug}/models", get(model_catalog::provider_models))
        .route("/orgs/{id}/mcp-connections", get(crate::external_mcp::list).post(crate::external_mcp::create))
        .route("/mcp-connections/{id}", get(crate::external_mcp::get))
        .route("/mcp-connections/{id}/probe", post(crate::external_mcp::probe))
        .route("/orgs/{id}/model-catalog/import", post(model_catalog_import::import))
        .route("/orgs/{id}/agent-images", get(model_catalog::list_images))
        .route("/orgs/{id}/agent-images/register", post(model_catalog::register_image))
        .route("/model-catalog/{id}/discover", get(model_catalog::discover_images))
        .route("/orgs/{id}/stack-tags", get(model_catalog::get_stack_tags).put(model_catalog::put_stack_tags))
        .route("/orgs/{id}/model-catalog-secrets", get(model_catalog::list_secrets))
        .route("/orgs/{id}/model-catalog-secrets/{name}", put(model_catalog::put_secret).delete(model_catalog::delete_secret))
        .route("/orgs/{id}/mirror-credentials", get(crate::mirror_credentials::list).post(crate::mirror_credentials::create))
        .route("/orgs/{id}/mirror-credentials/{credential_id}", put(crate::mirror_credentials::rotate).delete(crate::mirror_credentials::revoke))
        .route("/model-catalog/{id}", get(model_catalog::get).put(model_catalog::new_version).delete(model_catalog::delete))
        .route("/model-catalog/{id}/budget", get(model_catalog::budget))
        .route("/model-catalog/{id}/gateway-key", get(model_catalog::gateway_key))
        .route("/model-catalog/{id}/gateway-observations", get(model_gateway_observations::deployment))
        .route("/repos/{id}/agent-runs/{run_id}/gateway-observations", get(model_gateway_observations::run))
        .route("/model-catalog/{id}/history", get(model_catalog::history))
        .route("/model-catalog/{id}/verify", post(model_catalog::verify))
        .route("/model-catalog/{id}/verify-image", post(model_catalog::verify_image_route))
        .route("/model-catalog/{id}/verify-propose", post(model_catalog::verify_propose))
        .route("/model-catalog/{id}/propose-admission", get(model_catalog::propose_admission))
        .route("/model-catalog/{id}/verify-coding", post(model_catalog::verify_coding))
        .route("/model-catalog/{id}/coding-admission", get(model_catalog::coding_admission))
        .route("/repos/{id}/agent-runs/{run_id}/registry-pull-credential", post(model_catalog::registry_pull_credential))
        .route("/model-catalog/{id}/verification", get(model_catalog::verification))
}
