//! model-catalog-selfservice (REQ-MCS-001, task 1.1): REST and the internal
//! write service are one path. The trap this guards: a second, quietly drifting
//! copy of the validation / versioning / gate / audit chain for the MCP surface
//! -- the divergence by copy that `model-provider-admin` already had with two
//! catalog readers, and that nobody would notice until the two surfaces
//! disagree about what an administrator may write.

use super::*;

/// One state, two organizations. The same catalog writes are driven once
/// through the REST surface and once through the write service, and both must
/// leave the same effects -- version numbering, `created_by`/`changed_by`, the
/// outbox trail -- and refuse the same overreach with the same words: the
/// enable gate, the version conflict.
#[tokio::test]
async fn rest_and_the_write_service_leave_identical_effects() {
    let repo_root = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
    let pool = state.db_pool.clone();
    let (org_rest, org_service) = (common::OrgId::generate(), common::OrgId::generate());
    for (org, name) in [(org_rest, "Write Rest"), (org_service, "Write Service")] {
        state.organizations.create_organization(org, None, name, common::OrgSlug::new(format!("parity_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
    }
    bind_and_invalidate(&state, org_rest, "parity-rest-admin", metadata::Role::Maintainer, metadata::Effect::Allow).await;
    bind_and_invalidate(&state, org_service, "parity-svc-admin", metadata::Role::Maintainer, metadata::Effect::Allow).await;
    let admin = authenticated_as(&pool, "parity-rest-admin").await;
    let provider = |url: &str| {
        serde_json::json!({"display_name": "Local Ollama", "kind": "openai-compatible", "base_url": url, "secret_ref": {"store": "kubernetes", "name": "model-credentials", "version": 1}, "external": false, "enabled": true})
    };

    // The service side first, while `state` is still owned here: a provider and
    // a dormant deployment written the way the MCP tools will (task 2.2) --
    // through the one write service, never through a private copy of the chain.
    let service_entity = crate::model_catalog_write::create_catalog_entity(
        &state,
        "parity-svc-admin",
        crate::model_catalog_write::CatalogCreateSpec {
            org_id: org_service.as_uuid(),
            kind: metadata::CatalogKind::Provider,
            slug: "parity-svc-ollama".to_owned(),
            body: provider("http://svc/v1"),
            accept_unverified: false,
            reason: None,
            actor_kind: crate::model_catalog_write::CatalogActorKind::Human,
        },
    )
    .await
    .expect("the service writes what REST writes");
    assert_eq!(
        (service_entity.version, service_entity.created_by.as_str(), service_entity.changed_by.as_str()),
        (1, "parity-svc-admin", "parity-svc-admin")
    );
    // Catalog slugs are platform-global (model-catalog-global-slugs), so the
    // two sides of the comparison carry their own names end to end.
    let service_deployment_body = serde_json::json!({"provider": "parity-svc-ollama", "model_id": "qwen2.5-coder:7b-instruct", "compatibility_profile": "openai-chat-completions-v1", "capabilities": [], "max_concurrency": 1, "enabled": false});
    let service_deployment = crate::model_catalog_write::create_catalog_entity(
        &state,
        "parity-svc-admin",
        crate::model_catalog_write::CatalogCreateSpec {
            org_id: org_service.as_uuid(),
            kind: metadata::CatalogKind::Deployment,
            slug: "parity-svc-worker".to_owned(),
            body: service_deployment_body.clone(),
            accept_unverified: false,
            reason: None,
            actor_kind: crate::model_catalog_write::CatalogActorKind::Human,
        },
    )
    .await
    .expect("the service writes what REST writes");

    // The REST side of the comparison, over the very same state: a provider and
    // a dormant deployment of its own organization.
    let app = build_app(state.clone());
    let list_uri = format!("/orgs/{}/model-catalog", org_rest.as_uuid());
    let (status, created) = post_json_as(&app, Some(&admin), &list_uri, serde_json::json!({"kind": "provider", "slug": "parity-rest-ollama", "body": provider("http://rest/v1")})).await;
    assert_eq!(
        (status, created["version"].as_i64(), created["created_by"].as_str()),
        (StatusCode::CREATED, Some(1), Some("parity-rest-admin")),
        "got {created}"
    );
    let entity_uri = format!("/model-catalog/{}", created["id"].as_str().unwrap());
    let rest_deployment_body = serde_json::json!({"provider": "parity-rest-ollama", "model_id": "qwen2.5-coder:7b-instruct", "compatibility_profile": "openai-chat-completions-v1", "capabilities": [], "max_concurrency": 1, "enabled": false});
    let (status, rest_deployment) = post_json_as(&app, Some(&admin), &list_uri, serde_json::json!({"kind": "deployment", "slug": "parity-rest-worker", "body": rest_deployment_body.clone()})).await;
    assert_eq!(status, StatusCode::CREATED, "got {rest_deployment}");
    let rest_deployment_uri = format!("/model-catalog/{}", rest_deployment["id"].as_str().unwrap());

    // Both surfaces leave one `created` event with the administrator who wrote.
    let trail = |org: uuid::Uuid| {
        let pool = &pool;
        async move {
            sqlx::query_as::<_, (serde_json::Value,)>("SELECT payload FROM outbox WHERE topic = $1 AND repo_id = $2 ORDER BY created_at, id")
                .bind(events::MODEL_CATALOG_CHANGED_TOPIC)
                .bind(org)
                .fetch_all(pool)
                .await
                .unwrap()
                .into_iter()
                .map(|(p,)| (p["action"].as_str().unwrap_or_default().to_owned(), p["actor"].as_str().unwrap_or_default().to_owned()))
                .collect::<Vec<_>>()
        }
    };
    let rest_trail = trail(org_rest.as_uuid()).await;
    let service_trail = trail(org_service.as_uuid()).await;
    assert_eq!(rest_trail.first(), Some(&("created".to_owned(), "parity-rest-admin".to_owned())), "{rest_trail:?}");
    assert_eq!(service_trail.first(), Some(&("created".to_owned(), "parity-svc-admin".to_owned())), "{service_trail:?}");

    // An edit through both surfaces: version 2 of each entity, audited as
    // 'versioned' with its actor on the event.
    let (status, edited) = put_json_as(&app, Some(&admin), &entity_uri, serde_json::json!({"expected_version": 1, "body": provider("http://rest/v2")})).await;
    assert_eq!((status, edited["version"].as_i64()), (StatusCode::OK, Some(2)), "got {edited}");

    // The service edit reads the current version first -- the CAS base and the
    // gate's `previous` are one and the same fetch, so the MCP tool (task 1.2)
    // cannot quietly check one row and write over another.
    let current = state.model_catalog.get(service_entity.id).await.expect("the service entity is there");
    let service_edited = crate::model_catalog_write::new_catalog_entity_version(
        &state,
        "parity-svc-admin",
        &current,
        crate::model_catalog_write::CatalogVersionSpec {
            expected_version: 1,
            body: provider("http://svc/v2"),
            accept_unverified: false,
            reason: None,
            actor_kind: crate::model_catalog_write::CatalogActorKind::Human,
        },
    )
    .await
    .expect("the service edits like REST edits");
    assert_eq!((service_edited.version, service_edited.changed_by.as_str()), (2, "parity-svc-admin"));
    let rest_trail = trail(org_rest.as_uuid()).await;
    let service_trail = trail(org_service.as_uuid()).await;
    assert!(rest_trail.contains(&("versioned".to_owned(), "parity-rest-admin".to_owned())), "{rest_trail:?}");
    assert!(service_trail.contains(&("versioned".to_owned(), "parity-svc-admin".to_owned())), "{service_trail:?}");

    // A stale edit is a conflict on both surfaces, never a silent overwrite.
    let (status, _) = put_json_as(&app, Some(&admin), &entity_uri, serde_json::json!({"expected_version": 1, "body": provider("http://rest/v3")})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let stale = crate::model_catalog_write::new_catalog_entity_version(
        &state,
        "parity-svc-admin",
        &current,
        crate::model_catalog_write::CatalogVersionSpec {
            expected_version: 1,
            body: provider("http://svc/v3"),
            accept_unverified: false,
            reason: None,
            actor_kind: crate::model_catalog_write::CatalogActorKind::Human,
        },
    )
    .await;
    assert!(matches!(stale, Err(common::Error::Conflict(_))), "{stale:?}");

    // The enable gate says the same sentence on both surfaces: a deployment is
    // enabled only after its configuration has passed verification, or with an
    // explicitly recorded risk acceptance.
    let enabled = |mut body: serde_json::Value| {
        body["enabled"] = serde_json::Value::Bool(true);
        body
    };
    let (status, refusal) = put_json_as(&app, Some(&admin), &rest_deployment_uri, serde_json::json!({"expected_version": 1, "body": enabled(rest_deployment_body.clone())})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "got {refusal}");
    let rest_refusal = refusal.as_str().expect("a text refusal about verification");
    let service_current = state.model_catalog.get(service_deployment.id).await.expect("the service deployment is there");
    let service_refusal = match crate::model_catalog_write::new_catalog_entity_version(
        &state,
        "parity-svc-admin",
        &service_current,
        crate::model_catalog_write::CatalogVersionSpec {
            expected_version: 1,
            body: enabled(service_deployment_body),
            accept_unverified: false,
            reason: None,
            actor_kind: crate::model_catalog_write::CatalogActorKind::Human,
        },
    )
    .await
    {
        Err(refusal) => refusal,
        Ok(_) => panic!("the service refuses the same enablement"),
    };
    match (&service_refusal, rest_refusal) {
        (common::Error::InvalidInput(message), body) => {
            assert_eq!(message.as_str(), body, "the gate's words must not drift between the surfaces");
        }
        (other, _) => panic!("the gate is an invalid-input refusal, got {other:?}"),
    }
}
