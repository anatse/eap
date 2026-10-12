use super::*;

    /// `review-work-items` task 2.6 (design.md "Атрибуция", REQ-CR-012):
    /// the "два агента одного владельца" scenario, exercised for real
    /// over both REST and MCP -- two different agent grants owned by the
    /// exact same human `subject` must show up as two distinct, real
    /// identities (their own real `grant_name_snapshot`), never
    /// collapsed into "the same author twice" just because
    /// `author_subject` is identical. Also proves REST is no longer
    /// kind-blind: before this task, `PlatformIdentityProvider::
    /// authenticate` discarded the PAT's own real kind entirely (its own
    /// doc comment said so), so a REST-posted agent comment could only
    /// ever have shown up as attribution-less at best.
    #[tokio::test]
    async fn two_agent_grants_of_the_same_owner_are_distinguishable_over_both_rest_and_mcp() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "Attribution Org", common::OrgSlug::new(format!("attribution_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        let owner = "attribution-owner";
        bind_and_invalidate(&state, org_id, owner, metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("attribution-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;
        let head_branch = state.git_backend.resolve_head(repo_id).await.unwrap().unwrap();
        let commit_sha = state.git_backend.list_refs(repo_id).await.unwrap().into_iter().find(|r| r.name == format!("refs/heads/{head_branch}")).unwrap().target;

        // The REST-posting grant, authenticated exactly like a real
        // agent-token REST caller would be -- Basic auth, same as
        // `authenticated_as`, but agent-kind (that helper only ever
        // mints human-kind tokens).
        let rest_grant = auth::pat::create_agent(&pool, owner, "rest-lint-agent", None).await.unwrap();
        let rest_basic = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", rest_grant.token)));
        let app = build_app(state);
        let (status, rest_comment) = post_json_as(
            &app,
            Some(&rest_basic),
            &format!("/repos/{repo_id}/commits/{commit_sha}/comments"),
            serde_json::json!({ "body": "found this over REST" }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "got {rest_comment}");
        assert_eq!(rest_comment["author_subject"], serde_json::json!(owner));
        assert_eq!(rest_comment["author_kind"], serde_json::json!("agent"), "got {rest_comment}");
        assert_eq!(rest_comment["grant_name_snapshot"], serde_json::json!("rest-lint-agent"));

        // A second, different agent grant of the exact same owner,
        // posting over MCP this time.
        let mcp_grant = auth::pat::create_agent(&pool, owner, "mcp-security-review-agent", None).await.unwrap();
        let mcp_bearer = format!("Bearer {}", mcp_grant.token);
        let session_id = mcp_initialize(&app).await;
        let mcp_comment =
            mcp_call_tool(&app, &session_id, Some(&mcp_bearer), "post_comment", serde_json::json!({ "repo_id": repo_id.as_uuid(), "sha": commit_sha.to_string(), "body": "found this over MCP" }))
                .await;
        let mcp_comment = &mcp_comment["result"]["structuredContent"];
        assert_eq!(mcp_comment["author_subject"], serde_json::json!(owner), "got {mcp_comment}");
        assert_eq!(mcp_comment["author_kind"], serde_json::json!("agent"));
        assert_eq!(mcp_comment["grant_name_snapshot"], serde_json::json!("mcp-security-review-agent"));

        // The whole point: same owner, two really different grants.
        assert_eq!(rest_comment["author_subject"], mcp_comment["author_subject"]);
        assert_ne!(rest_comment["grant_name_snapshot"], mcp_comment["grant_name_snapshot"]);

        // A plain human PAT caller gets real, honest `human` attribution
        // too -- `authenticated_as` mints an ordinary human-kind PAT
        // (`auth::pat::create`, named "test"), and a PAT is a real grant
        // regardless of which kind it is, so its own name is recorded
        // here exactly the same way an agent grant's is. The genuinely
        // grant-less case is a Keycloak-JWT-authenticated caller, which
        // has no PAT row at all -- covered at the unit level instead
        // (`crates/auth::tests`' own `Claims::from_raw` coverage), since
        // this suite deliberately stays independent of a live Keycloak.
        let human_basic = authenticated_as(&pool, owner).await;
        let (status, human_comment) =
            post_json_as(&app, Some(&human_basic), &format!("/repos/{repo_id}/commits/{commit_sha}/comments"), serde_json::json!({ "body": "a plain human review note" })).await;
        assert_eq!(status, StatusCode::CREATED, "got {human_comment}");
        assert_eq!(human_comment["author_kind"], serde_json::json!("human"), "got {human_comment}");
        assert_eq!(human_comment["grant_name_snapshot"], serde_json::json!("test"));
    }

    /// `agent-task-orchestration` task 3.3's own DoD, in exactly these
    /// words: a comment posted through REST and one posted through MCP
    /// must give an indistinguishable delivery form. Checked directly
    /// against the two `comment-posted` outbox rows -- cheaper than
    /// running the full Kafka-to-webhook-receiver round trip twice,
    /// which `webhook_subscribed_to_comment_posted_is_delivered_when_a_comment_is_posted`
    /// above already proves once for the REST path.
    #[tokio::test]
    async fn comment_posted_event_has_the_same_shape_whether_posted_over_rest_or_mcp() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "Comment Shape Org", common::OrgSlug::new(format!("comment_shape_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "shape-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("comment-shape-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;

        let agent_token = auth::pat::create_agent(&pool, "shape-agent", "shape agent", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        // REST authenticates a PAT via Basic (`authn::authenticate`'s own
        // `Bearer` branch is for a Keycloak JWT, not a PAT) -- same
        // underlying agent token as `bearer` above, so both calls really
        // are "the same identity, two protocols."
        let rest_auth = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", agent_token.token)));
        let app = build_app(state);

        let session_id = mcp_initialize(&app).await;
        let proposed = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "propose_file_change",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "new_branch": "shape-proposal",
                "files": [{"path": "x.txt", "content": "hello\n"}], "message": "add x.txt",
                "author_name": "Shape Agent", "author_email": "shape-agent@example.com",
            }),
        )
        .await;
        let commit_sha = proposed["result"]["structuredContent"]["commit"].as_str().unwrap_or_else(|| panic!("expected a commit sha, got {proposed}")).to_string();

        let (status, rest_comment) = post_json_as(
            &app,
            Some(&rest_auth),
            &format!("/repos/{repo_id}/commits/{commit_sha}/comments"),
            serde_json::json!({ "body": "rest comment", "category": "issue", "severity": "blocking" }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{rest_comment}");
        let rest_comment_id = rest_comment["id"].as_str().unwrap().to_string();

        let session_id = mcp_initialize(&app).await;
        let mcp_comment = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "post_comment",
            serde_json::json!({ "repo_id": repo_id.as_uuid(), "sha": commit_sha, "body": "mcp comment", "category": "issue", "severity": "blocking" }),
        )
        .await;
        let mcp_comment_id = mcp_comment["result"]["structuredContent"]["id"].as_str().unwrap_or_else(|| panic!("expected a comment id, got {mcp_comment}")).to_string();

        let (rest_payload,): (serde_json::Value,) =
            sqlx::query_as("SELECT payload FROM outbox WHERE topic = 'comment-posted' AND event_key = $1").bind(&rest_comment_id).fetch_one(&pool).await.unwrap();
        let (mcp_payload,): (serde_json::Value,) =
            sqlx::query_as("SELECT payload FROM outbox WHERE topic = 'comment-posted' AND event_key = $1").bind(&mcp_comment_id).fetch_one(&pool).await.unwrap();

        let mut rest_keys: Vec<&String> = rest_payload.as_object().unwrap().keys().collect();
        let mut mcp_keys: Vec<&String> = mcp_payload.as_object().unwrap().keys().collect();
        rest_keys.sort();
        mcp_keys.sort();
        assert_eq!(rest_keys, mcp_keys, "REST and MCP comment_posted payloads must carry the same set of keys: REST={rest_payload} MCP={mcp_payload}");

        assert_eq!(rest_payload["category"], serde_json::json!("issue"), "{rest_payload}");
        assert_eq!(rest_payload["severity"], serde_json::json!("blocking"));
        assert_eq!(rest_payload["mr_id"], serde_json::Value::Null);
        assert_eq!(mcp_payload["category"], serde_json::json!("issue"), "{mcp_payload}");
        assert_eq!(mcp_payload["severity"], serde_json::json!("blocking"));
        assert_eq!(mcp_payload["mr_id"], serde_json::Value::Null);
    }

    /// NF-4 (`tasks/new_features_plan.md`): `agent_provenance` never
    /// recorded `model_id`/`session_id`/`prompt_hash` until this task.
    /// Proves all three land on a real row through the real MCP call
    /// path -- `model_id`/`prompt_hash` are caller-supplied params
    /// (asserted verbatim), `session_id` is read server-side from the
    /// real `Mcp-Session-Id` transport header (asserted equal to the
    /// session id this test's own `mcp_initialize` was handed, never a
    /// caller-supplied value). Checked directly against the row, the
    /// same "assert on the real stored row" discipline
    /// `pat::tests::db_inspection_a_pat_is_stored_only_as_an_argon2_hash`
    /// already established for an analogous provenance-adjacent column.
    #[tokio::test]
    async fn mcp_write_tools_record_caller_supplied_model_id_and_prompt_hash_and_the_real_session_id() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "MCP Provenance Meta Org", common::OrgSlug::new(format!("mcp_prov_meta_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "mcp-provenance-meta-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("mcp-prov-meta-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;

        let agent_token = auth::pat::create_agent(&pool, "mcp-provenance-meta-agent", "test agent token", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let app = build_app(state);

        let session_id = mcp_initialize(&app).await;
        let proposed = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "propose_file_change",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "new_branch": "provenance-meta-branch",
                "files": [{"path": "f.txt", "content": "hello\n"}], "message": "propose",
                "author_name": "Agent", "author_email": "agent@example.com",
                "model_id": "claude-sonnet-5", "prompt_hash": "sha256:deadbeef",
            }),
        )
        .await;
        assert_eq!(proposed["result"]["structuredContent"]["branch"], serde_json::json!("provenance-meta-branch"), "got {proposed}");

        let row: (Option<String>, Option<String>, Option<String>) =
            sqlx::query_as("SELECT model_id, session_id, prompt_hash FROM agent_provenance WHERE action = 'propose_file_change' AND repo_id = $1")
                .bind(repo_id.as_uuid())
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(row.0.as_deref(), Some("claude-sonnet-5"), "model_id must be the real caller-supplied value");
        assert_eq!(row.1.as_deref(), Some(session_id.as_str()), "session_id must be this call's own real MCP session id, read server-side");
        assert_eq!(row.2.as_deref(), Some("sha256:deadbeef"), "prompt_hash must be the real caller-supplied value");

        // A call that supplies neither must record real NULLs, not an
        // empty string or a fabricated placeholder.
        let session_id_2 = mcp_initialize(&app).await;
        let decided = mcp_call_tool(
            &app,
            &session_id_2,
            Some(&bearer),
            "record_decision",
            serde_json::json!({ "repo_id": repo_id.as_uuid(), "title": "no meta supplied", "body": "b", "commit": "main" }),
        )
        .await;
        assert!(decided["result"]["structuredContent"]["id"].is_string(), "got {decided}");
        let row2: (Option<String>, Option<String>, Option<String>) =
            sqlx::query_as("SELECT model_id, session_id, prompt_hash FROM agent_provenance WHERE action = 'record_decision' AND repo_id = $1")
                .bind(repo_id.as_uuid())
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(row2.0, None, "model_id must be real NULL, not fabricated, when the caller supplies none");
        assert_eq!(row2.1.as_deref(), Some(session_id_2.as_str()), "session_id is still real -- it never depends on the caller supplying anything");
        assert_eq!(row2.2, None, "prompt_hash must be real NULL when the caller supplies none");
    }

    /// UI-8d: `resolve_task_references` returns a real, resolved `url`
    /// (UI-8a) *and* a freshly-fetched `live_title` from a real tracker
    /// double -- deliberately a different title than the cached
    /// `resolved_title` seeded below, so a passing assertion on
    /// `live_title` proves this tool made a real, fresh HTTP call in this
    /// same request rather than just echoing the cached value
    /// `explain_commit`'s own `task_references` already exposes.
    #[tokio::test]
    async fn mcp_resolve_task_references_tool_returns_a_real_link_and_a_live_tracker_title() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        // A real in-process HTTP double speaking `metadata::task_tracker`'s
        // own minimal REST shape -- the same "real bound listener, not a
        // mocked trait impl" pattern that module's own test suite uses.
        let tracker_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        tracker_listener.set_nonblocking(true).unwrap();
        let tracker_addr = tracker_listener.local_addr().unwrap();
        let tracker_app = axum::Router::new().route(
            "/issue/{key}",
            axum::routing::get(|axum::extract::Path(key): axum::extract::Path<String>| async move {
                if key == "ACME-7" {
                    axum::response::IntoResponse::into_response(axum::Json(serde_json::json!({ "title": "Live title from the real tracker" })))
                } else {
                    axum::response::IntoResponse::into_response(StatusCode::NOT_FOUND)
                }
            }),
        );
        let tokio_tracker_listener = tokio::net::TcpListener::from_std(tracker_listener).unwrap();
        tokio::spawn(async move {
            axum::serve(tokio_tracker_listener, tracker_app).await.unwrap();
        });

        let pool = test_support::ephemeral_db_pool().await;
        let state = build_state(
            repo_root.path(),
            &repo_root.path().join(".search-index"),
            pool.clone(),
            EventProducer::new("127.0.0.1:9092").await.expect("failed to construct event producer"),
            format!("http://127.0.0.1:{}", addr.port()),
            internal_tls::HookClientPaths::unused(),
            Arc::new(PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool.clone())),
            test_vault_config(),
            format!("http://127.0.0.1:{}", tracker_addr.port()),
        )
        .await;

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "MCP Task Ref Org", common::OrgSlug::new(format!("mcp_taskref_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "mcp-taskref-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("mcp-taskref-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();

        state
            .task_references
            .create_pattern(Uuid::new_v4(), org_id.as_uuid(), "jira", "[A-Z]+-[0-9]+", Some("https://acme.atlassian.net/browse/{ref}"))
            .await
            .unwrap();
        let sha = common::Oid::new("c".repeat(40)).unwrap();
        state.task_references.upsert_reference(Uuid::new_v4(), repo_id, &sha, "ACME-7", "jira").await.unwrap();
        state.task_references.set_resolved_title(repo_id, &sha, "ACME-7", "Stale cached title").await.unwrap();

        let agent_token = auth::pat::create_agent(&pool, "mcp-taskref-agent", "taskref agent", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let app = build_app(state);

        let session_id = mcp_initialize(&app).await;
        let resolved = mcp_call_tool(&app, &session_id, Some(&bearer), "resolve_task_references", serde_json::json!({ "repo_id": repo_id.as_uuid(), "commit": sha.as_str() })).await;
        let structured = &resolved["result"]["structuredContent"];
        assert_eq!(structured["commit_sha"], serde_json::json!(sha.as_str()), "got {resolved}");
        let refs = structured["references"].as_array().unwrap_or_else(|| panic!("expected references, got {resolved}"));
        assert_eq!(refs.len(), 1, "got {resolved}");
        assert_eq!(refs[0]["reference_text"], serde_json::json!("ACME-7"));
        assert_eq!(refs[0]["tracker_name"], serde_json::json!("jira"));
        assert_eq!(refs[0]["cached_title"], serde_json::json!("Stale cached title"), "got {resolved}");
        assert_eq!(refs[0]["live_title"], serde_json::json!("Live title from the real tracker"), "a real, fresh tracker call must win over the stale cached title, got {resolved}");
        assert_eq!(refs[0]["url"], serde_json::json!("https://acme.atlassian.net/browse/ACME-7"), "got {resolved}");
    }

    /// "Наброски" idea #4, the MCP half: the reverse of
    /// `resolve_task_references` above -- given task text, an agent gets
    /// back every commit that references it, oldest first, with a
    /// resolved link -- exactly the "check whether this task is already
    /// done before starting work on it" query the idea itself asks for.
    #[tokio::test]
    async fn mcp_find_task_references_tool_returns_every_matching_commit_oldest_first() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "MCP Find Task Ref Org", common::OrgSlug::new(format!("mcp_findtaskref_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "mcp-findtaskref-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("mcp-findtaskref-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();

        state
            .task_references
            .create_pattern(Uuid::new_v4(), org_id.as_uuid(), "jira", "[A-Z]+-[0-9]+", Some("https://acme.atlassian.net/browse/{ref}"))
            .await
            .unwrap();
        let sha1 = common::Oid::new("1".repeat(40)).unwrap();
        let sha2 = common::Oid::new("2".repeat(40)).unwrap();
        state.task_references.upsert_reference(Uuid::new_v4(), repo_id, &sha1, "ACME-7", "jira").await.unwrap();
        tokio::time::sleep(Duration::from_millis(5)).await;
        state.task_references.upsert_reference(Uuid::new_v4(), repo_id, &sha2, "ACME-7", "jira").await.unwrap();
        state.task_references.upsert_reference(Uuid::new_v4(), repo_id, &sha1, "ACME-999", "jira").await.unwrap();

        let agent_token = auth::pat::create_agent(&pool, "mcp-findtaskref-agent", "find taskref agent", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let app = build_app(state);

        let session_id = mcp_initialize(&app).await;
        let found =
            mcp_call_tool(&app, &session_id, Some(&bearer), "find_task_references", serde_json::json!({ "repo_id": repo_id.as_uuid(), "reference_text": "ACME-7" })).await;
        let structured = &found["result"]["structuredContent"];
        assert_eq!(structured["reference_text"], serde_json::json!("ACME-7"), "got {found}");
        let matches = structured["matches"].as_array().unwrap_or_else(|| panic!("expected matches, got {found}"));
        assert_eq!(matches.len(), 2, "must find both sha1 and sha2, not the unrelated ACME-999 row: got {found}");
        assert_eq!(matches[0]["sha"], serde_json::json!(sha1.as_str()), "sha1 was referenced first, so it must come first: got {found}");
        assert_eq!(matches[1]["sha"], serde_json::json!(sha2.as_str()));
        assert_eq!(matches[0]["url"], serde_json::json!("https://acme.atlassian.net/browse/ACME-7"), "got {found}");

        let empty =
            mcp_call_tool(&app, &session_id, Some(&bearer), "find_task_references", serde_json::json!({ "repo_id": repo_id.as_uuid(), "reference_text": "NO-SUCH-TASK" })).await;
        assert_eq!(empty["result"]["structuredContent"]["matches"], serde_json::json!([]), "got {empty}");

        let rejected = mcp_call_tool(&app, &session_id, Some(&bearer), "find_task_references", serde_json::json!({ "repo_id": repo_id.as_uuid(), "reference_text": "" })).await;
        let rejected_is_error = rejected["error"].is_object() || rejected["result"]["isError"] == serde_json::json!(true);
        assert!(rejected_is_error, "an empty reference_text must be rejected, not silently return everything: got {rejected}");
    }
