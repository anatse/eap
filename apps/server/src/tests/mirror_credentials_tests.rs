use super::*;

#[tokio::test]
async fn org_admin_can_list_mirror_credentials() {
    let repo_root = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = authz_test_state(
        repo_root.path(),
        format!("http://127.0.0.1:{}", addr.port()),
    )
    .await;
    let pool = state.db_pool.clone();
    let org = common::OrgId::generate();
    state
        .organizations
        .create_organization(
            org,
            None,
            "Mirror Credentials",
            common::OrgSlug::new(format!("mirror_{}", Uuid::new_v4().simple())).unwrap(),
        )
        .await
        .unwrap();
    bind_and_invalidate(
        &state,
        org,
        "mirror-credential-admin",
        metadata::Role::Maintainer,
        metadata::Effect::Allow,
    )
    .await;
    let admin = authenticated_as(&pool, "mirror-credential-admin").await;
    let app = build_app(state);
    let uri = format!("/orgs/{}/mirror-credentials", org.as_uuid());

    let (status, response) = get_json_as(&app, Some(&admin), &uri).await;

    assert_eq!(
        status,
        StatusCode::OK,
        "credential list route response: {response}"
    );
    assert_eq!(response, serde_json::json!([]));
}

#[tokio::test]
async fn mirror_credentials_are_org_scoped_never_read_back_and_rotate_under_a_stable_id() {
    let repo_root = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = authz_test_state(
        repo_root.path(),
        format!("http://127.0.0.1:{}", addr.port()),
    )
    .await;
    let pool = state.db_pool.clone();
    let store = state.secret_store.clone();
    let metadata = state.metadata.clone();
    let organizations = state.organizations.clone();
    let org = common::OrgId::generate();
    state
        .organizations
        .create_organization(
            org,
            None,
            "Mirror Credential Org",
            common::OrgSlug::new(format!("mirror_{}", Uuid::new_v4().simple())).unwrap(),
        )
        .await
        .unwrap();
    let other_org = common::OrgId::generate();
    organizations
        .create_organization(
            other_org,
            None,
            "Other Mirror Org",
            common::OrgSlug::new(format!("other_{}", Uuid::new_v4().simple())).unwrap(),
        )
        .await
        .unwrap();
    bind_and_invalidate(
        &state,
        org,
        "mirror-admin",
        metadata::Role::Maintainer,
        metadata::Effect::Allow,
    )
    .await;
    bind_and_invalidate(
        &state,
        other_org,
        "mirror-admin",
        metadata::Role::Maintainer,
        metadata::Effect::Allow,
    )
    .await;
    bind_and_invalidate(
        &state,
        org,
        "mirror-developer",
        metadata::Role::Developer,
        metadata::Effect::Allow,
    )
    .await;
    let admin = authenticated_as(&pool, "mirror-admin").await;
    let developer = authenticated_as(&pool, "mirror-developer").await;
    let app = build_app(state);
    let uri = format!("/orgs/{}/mirror-credentials", org.as_uuid());
    let first = "mirror-private-token-first";
    let second = "mirror-private-token-second";

    let (status, refused) = post_json_as(
        &app,
        Some(&developer),
        &uri,
        serde_json::json!({"kind":"https_token","label":"upstream","token":first}),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "got {refused}");

    let (status, created) = post_json_as(
        &app,
        Some(&admin),
        &uri,
        serde_json::json!({"kind":"https_token","label":"upstream","token":first}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "got {created}");
    let credential_id = created["id"].as_str().unwrap();
    crate::mirror_credentials::prepare_import_credential(
        &pool,
        store.as_ref(),
        org.as_uuid(),
        common::SecretId::new(Uuid::parse_str(credential_id).unwrap()),
    )
    .await
    .expect("active org credential can be used by import");
    assert_eq!(created["kind"], "https_token");
    assert!(
        !created.to_string().contains(first),
        "credential response must not return the secret"
    );
    let stored_secret: Uuid =
        sqlx::query_scalar("SELECT secret_id FROM mirror_credential WHERE id = $1")
            .bind(Uuid::parse_str(credential_id).unwrap())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        String::from_utf8(
            store
                .resolve(common::SecretId::new(stored_secret))
                .await
                .unwrap()
                .as_bytes()
                .to_vec()
        )
        .unwrap(),
        serde_json::json!({"kind":"https_token","token":first}).to_string()
    );

    let repo_id = common::RepoId::generate();
    metadata
        .create_repository(
            repo_id,
            common::RepoPath::new(format!("mirror-credential-{}", Uuid::new_v4().simple()))
                .unwrap(),
            Some(org.as_uuid()),
            "/tmp/unused",
        )
        .await
        .unwrap();
    let mirror_uri = format!("/repos/{}/mirrors", repo_id.as_uuid());
    let (embedded_url_status, embedded_url_response) = post_json_as(
        &app,
        Some(&admin),
        &mirror_uri,
        serde_json::json!({"remote_url":"https://mirror-user:embedded-token@example.invalid/private.git","direction":"pull"}),
    ).await;
    assert_eq!(
        embedded_url_status,
        StatusCode::BAD_REQUEST,
        "credentials belong in the credential store, never remote_url: {embedded_url_response}"
    );
    let (status, mirror) = post_json_as(
        &app,
        Some(&admin),
        &mirror_uri,
        serde_json::json!({"remote_url":"https://example.invalid/private.git","direction":"pull","credentials_secret_id":credential_id}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "got {mirror}");
    assert_eq!(
        mirror["credentials_secret_id"].as_str(),
        Some(credential_id)
    );
    let attempt = crate::mirror_sync_history::start(
        &pool,
        Uuid::parse_str(mirror["id"].as_str().unwrap()).unwrap(),
        "pull",
    )
    .await
    .unwrap();
    crate::mirror_sync_history::finish(
        &pool,
        attempt,
        "partial",
        &["refs/heads/main".into()],
        &["refs/heads/release".into()],
        Some("non-fast-forward divergence"),
    )
    .await
    .unwrap();
    let (history_status, history) = get_json_as(
        &app,
        Some(&admin),
        &format!("{mirror_uri}/{}/syncs", mirror["id"].as_str().unwrap()),
    )
    .await;
    assert_eq!(history_status, StatusCode::OK, "got {history}");
    assert_eq!(history[0]["status"], "partial");
    assert_eq!(history[0]["updated_refs"][0], "refs/heads/main");
    assert_eq!(history[0]["rejected_refs"][0], "refs/heads/release");
    assert_eq!(history[0]["error"], "non-fast-forward divergence");
    let (history_denied, _) = get_json_as(
        &app,
        Some(&developer),
        &format!("{mirror_uri}/{}/syncs", mirror["id"].as_str().unwrap()),
    )
    .await;
    assert_eq!(
        history_denied,
        StatusCode::FORBIDDEN,
        "history remains admin-only on the repository"
    );
    let resolved = crate::mirror_credentials::resolve_for_repo(
        &pool,
        store.as_ref(),
        repo_id,
        Some(common::SecretId::new(
            Uuid::parse_str(credential_id).unwrap(),
        )),
    )
    .await
    .unwrap();
    assert_eq!(resolved.username.as_deref(), Some("git"));
    assert_eq!(resolved.password_or_token.as_deref(), Some(first));

    let legacy_secret_id = store.put_secret(b"legacy-import-token").await.unwrap();
    crate::mirror_credentials::prepare_import_credential(
        &pool,
        store.as_ref(),
        org.as_uuid(),
        legacy_secret_id,
    )
    .await
    .expect("an existing SecretStore id remains import-compatible");
    let legacy_kind: String =
        sqlx::query_scalar("SELECT kind FROM mirror_credential WHERE id = $1")
            .bind(legacy_secret_id.as_uuid())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(legacy_kind, "legacy");

    let other_repo = common::RepoId::generate();
    metadata
        .create_repository(
            other_repo,
            common::RepoPath::new(format!(
                "other-mirror-credential-{}",
                Uuid::new_v4().simple()
            ))
            .unwrap(),
            Some(other_org.as_uuid()),
            "/tmp/unused",
        )
        .await
        .unwrap();
    let (status, rejected_cross_org) = post_json_as(
        &app,
        Some(&admin),
        &format!("/repos/{}/mirrors", other_repo.as_uuid()),
        serde_json::json!({"remote_url":"https://example.invalid/private.git","direction":"pull","credentials_secret_id":credential_id}),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "credential ids cannot cross organizations: {rejected_cross_org}"
    );

    let rotate_uri = format!("{uri}/{credential_id}");
    let (status, rotated) = put_json_as(
        &app,
        Some(&admin),
        &rotate_uri,
        serde_json::json!({"kind":"https_token","label":"upstream","token":second}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "got {rotated}");
    assert_eq!(
        rotated["id"].as_str(),
        Some(credential_id),
        "rotation must preserve the mirror-facing ID"
    );
    assert!(!rotated.to_string().contains(second));
    let rotated_secret: Uuid =
        sqlx::query_scalar("SELECT secret_id FROM mirror_credential WHERE id = $1")
            .bind(Uuid::parse_str(credential_id).unwrap())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_ne!(stored_secret, rotated_secret);
    let mirror_credential_id: Uuid =
        sqlx::query_scalar("SELECT credentials_secret_id FROM mirror_config WHERE repo_id = $1")
            .bind(repo_id.as_uuid())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        mirror_credential_id,
        Uuid::parse_str(credential_id).unwrap(),
        "rotation must not change the mirror's stable credential reference"
    );
    assert!(
        store
            .resolve(common::SecretId::new(stored_secret))
            .await
            .is_err(),
        "rotation removes the superseded secret value"
    );
    assert!(
        String::from_utf8(
            store
                .resolve(common::SecretId::new(rotated_secret))
                .await
                .unwrap()
                .as_bytes()
                .to_vec()
        )
        .unwrap()
        .contains(second)
    );

    let (_, listed) = get_json_as(&app, Some(&admin), &uri).await;
    assert_eq!(listed.as_array().unwrap().len(), 2);
    assert!(!listed.to_string().contains(second));

    let (status, deleted) = delete_as(&app, Some(&admin), &rotate_uri).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "got {deleted}");
    let revoked_secret: Option<Uuid> =
        sqlx::query_scalar("SELECT secret_id FROM mirror_credential WHERE id = $1")
            .bind(Uuid::parse_str(credential_id).unwrap())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(
        revoked_secret.is_none(),
        "revocation preserves the stable ID but removes its secret pointer"
    );
    let unavailable = crate::mirror_credentials::resolve_for_repo(
        &pool,
        store.as_ref(),
        repo_id,
        Some(common::SecretId::new(
            Uuid::parse_str(credential_id).unwrap(),
        )),
    )
    .await
    .unwrap_err();
    assert!(unavailable.to_string().contains("revoked"));
    assert!(!unavailable.to_string().contains(first));
}
