//! model-catalog-selfservice (REQ-MCS-005): exercise live provider model reads
//! through the server router and a real local HTTP provider.

use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

async fn fake_provider(
    status: StatusCode,
    body: serde_json::Value,
) -> (
    String,
    Arc<AtomicUsize>,
    Arc<tokio::sync::Mutex<Option<String>>>,
) {
    let hits = Arc::new(AtomicUsize::new(0));
    let authorization = Arc::new(tokio::sync::Mutex::new(None));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = {
        let hits = hits.clone();
        let authorization = authorization.clone();
        Router::new().route(
            "/v1/models",
            axum::routing::get(move |headers: axum::http::HeaderMap| {
                let hits = hits.clone();
                let authorization = authorization.clone();
                let body = body.clone();
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    *authorization.lock().await = headers
                        .get(axum::http::header::AUTHORIZATION)
                        .and_then(|value| value.to_str().ok())
                        .map(str::to_owned);
                    (status, axum::Json(body))
                }
            }),
        )
    };
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{address}/v1"), hits, authorization)
}

async fn provider_models_fixture(
    base_url: &str,
    secret_store: &str,
) -> (
    Router,
    String,
    String,
    common::OrgId,
    String,
    tempfile::TempDir,
) {
    let repo_root = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = authz_test_state(
        repo_root.path(),
        format!("http://127.0.0.1:{}", addr.port()),
    )
    .await;
    let pool = state.db_pool.clone();
    let org_id = common::OrgId::generate();
    state
        .organizations
        .create_organization(
            org_id,
            None,
            "Provider model list",
            common::OrgSlug::new(format!("provider_models_{}", Uuid::new_v4().simple())).unwrap(),
        )
        .await
        .unwrap();
    bind_and_invalidate(
        &state,
        org_id,
        "provider-model-admin",
        metadata::Role::Maintainer,
        metadata::Effect::Allow,
    )
    .await;
    bind_and_invalidate(
        &state,
        org_id,
        "provider-model-developer",
        metadata::Role::Developer,
        metadata::Effect::Allow,
    )
    .await;
    let admin = authenticated_as(&pool, "provider-model-admin").await;
    let developer = authenticated_as(&pool, "provider-model-developer").await;
    let app = build_app(state.clone());
    let catalog_uri = format!("/orgs/{}/model-catalog", org_id.as_uuid());
    let secret_ref = if secret_store == "platform" {
        let (status, response) = put_json_as(
            &app,
            Some(&admin),
            &format!(
                "/orgs/{}/model-catalog-secrets/provider-key",
                org_id.as_uuid()
            ),
            serde_json::json!({"value":"provider-test-key"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "secret setup: {response}");
        serde_json::json!({"store":"platform","name":"provider-key","version":1})
    } else {
        serde_json::json!({"store":secret_store,"name":"provider-key","version":1})
    };
    let slug = format!("live-provider-{}", Uuid::new_v4().simple());
    let (status, response) = post_json_as(&app, Some(&admin), &catalog_uri, serde_json::json!({
        "kind":"provider",
        "slug":slug,
        "body":{"display_name":"Live provider","kind":"openai-compatible","base_url":base_url,"secret_ref":secret_ref,"external":true,"enabled":true}
    })).await;
    assert_eq!(status, StatusCode::CREATED, "provider setup: {response}");
    (app, admin, developer, org_id, slug, repo_root)
}

#[tokio::test]
async fn provider_models_are_live_normalized_and_admin_only() {
    let (base_url, hits, authorization) = fake_provider(StatusCode::OK, serde_json::json!({"data":[{"id":"models/gemini-flash"},{"id":"gpt-4o-mini"},{"name":"models/gemini-pro"}]})).await;
    let (app, admin, developer, org_id, slug, _guard) =
        provider_models_fixture(&base_url, "platform").await;
    let uri = format!(
        "/orgs/{}/model-catalog/providers/{slug}/models",
        org_id.as_uuid()
    );

    let (status, models) = get_json_as(&app, Some(&admin), &uri).await;
    assert_eq!(status, StatusCode::OK, "model listing: {models}");
    assert_eq!(
        models["models"],
        serde_json::json!(["gemini-flash", "gpt-4o-mini", "gemini-pro"])
    );
    let (status, again) = get_json_as(&app, Some(&admin), &uri).await;
    assert_eq!(status, StatusCode::OK, "second live model listing: {again}");
    assert_eq!(
        hits.load(Ordering::SeqCst),
        2,
        "every route call reaches the provider; no cached list is returned"
    );
    assert_eq!(
        authorization.lock().await.as_deref(),
        Some("Bearer provider-test-key"),
        "the SecretStore value is used only as the upstream bearer credential"
    );
    let response = app
        .clone()
        .oneshot(Request::builder().uri(&uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::UNAUTHORIZED,
        "the provider route requires authentication"
    );
    assert_eq!(
        hits.load(Ordering::SeqCst),
        2,
        "an unauthenticated request must not reach the provider"
    );
    let (status, refusal) = get_json_as(&app, Some(&developer), &uri).await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "only an administrator may list provider models: {refusal}"
    );
    assert_eq!(
        hits.load(Ordering::SeqCst),
        2,
        "a refused role must not reach the provider"
    );
}

#[tokio::test]
async fn provider_models_name_authentication_and_network_failures() {
    let (unauthorized_url, unauthorized_hits, _) = fake_provider(
        StatusCode::UNAUTHORIZED,
        serde_json::json!({"error":"invalid key"}),
    )
    .await;
    let (app, admin, _, org_id, slug, _guard) =
        provider_models_fixture(&unauthorized_url, "platform").await;
    let uri = format!(
        "/orgs/{}/model-catalog/providers/{slug}/models",
        org_id.as_uuid()
    );
    let (status, refusal) = get_json_as(&app, Some(&admin), &uri).await;
    assert_eq!(
        status,
        StatusCode::BAD_GATEWAY,
        "upstream authentication failure: {refusal}"
    );
    assert!(
        refusal.to_string().contains("401"),
        "response names the upstream HTTP status: {refusal}"
    );
    assert!(
        refusal.to_string().to_lowercase().contains("key"),
        "response names the provider-key failure: {refusal}"
    );
    assert_eq!(unauthorized_hits.load(Ordering::SeqCst), 1);

    let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    let (app, admin, _, org_id, slug, _guard) =
        provider_models_fixture(&format!("http://127.0.0.1:{port}/v1"), "platform").await;
    let uri = format!(
        "/orgs/{}/model-catalog/providers/{slug}/models",
        org_id.as_uuid()
    );
    let (status, refusal) = get_json_as(&app, Some(&admin), &uri).await;
    assert_eq!(
        status,
        StatusCode::BAD_GATEWAY,
        "provider outage: {refusal}"
    );
    assert!(
        refusal.to_string().to_lowercase().contains("unavailable"),
        "response names provider unavailability: {refusal}"
    );
}

#[tokio::test]
async fn provider_models_do_not_call_provider_without_secretstore_key() {
    let (base_url, hits, _) = fake_provider(
        StatusCode::OK,
        serde_json::json!({"data":[{"id":"stale-model"}]}),
    )
    .await;
    let (app, admin, _, org_id, slug, _guard) =
        provider_models_fixture(&base_url, "platform").await;
    let (status, refusal) = delete_as(
        &app,
        Some(&admin),
        &format!(
            "/orgs/{}/model-catalog-secrets/provider-key",
            org_id.as_uuid()
        ),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::NO_CONTENT,
        "revoke the provider key: {refusal}"
    );
    let uri = format!(
        "/orgs/{}/model-catalog/providers/{slug}/models",
        org_id.as_uuid()
    );

    let (status, refusal) = get_json_as(&app, Some(&admin), &uri).await;
    assert_eq!(
        status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "missing SecretStore key: {refusal}"
    );
    assert!(
        refusal.to_string().to_lowercase().contains("key"),
        "response names missing provider key: {refusal}"
    );
    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "the provider must not be called without a SecretStore key"
    );
}
