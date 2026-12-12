//! Backlog item 9: the agent task queue (`agent_tasks.rs`). Real
//! Postgres, real HTTP -- the REST half of the same `state.agent_tasks`
//! trait object `crates/agentgw`'s own MCP tools use (see the MCP
//! tests near `mcp_open_merge_request_tool_...` for that other half).
        use super::*;

        fn unique(prefix: &str) -> String {
            format!("{prefix}-{}", Uuid::new_v4().simple())
        }

        #[tokio::test]
        async fn create_then_get_then_list_round_trip_over_real_http() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, _) = create_test_repo(&state, &unique("task-repo")).await;
            let app = build_app(state);

            let (status, created) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/tasks"),
                serde_json::json!({ "title": "Fix the flaky test", "description": "Fails on retry #3", "priority": "high" }),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            assert_eq!(created["status"], "open");
            assert_eq!(created["priority"], "high");
            assert!(created["claimed_by"].is_null());
            let task_id = created["id"].as_str().unwrap();

            let (status, fetched) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks/{task_id}")).await;
            assert_eq!(status, StatusCode::OK, "{fetched}");
            assert_eq!(fetched, created);

            let (status, list) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks")).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(list.as_array().unwrap().len(), 1);
        }

        #[tokio::test]
        async fn create_rejects_an_empty_title_and_an_unknown_priority() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, _) = create_test_repo(&state, &unique("task-repo")).await;
            let app = build_app(state);

            let (status, body) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks"), serde_json::json!({ "title": "" })).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

            let (status, body) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks"), serde_json::json!({ "title": "x", "priority": "urgent!!" })).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        }

        #[tokio::test]
        async fn claim_is_atomic_a_second_claim_gets_a_clean_409() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let bob = authenticated_as(&state.db_pool, "bob").await;
            let (repo_id, _) = create_test_repo(&state, &unique("task-repo")).await;
            let app = build_app(state);

            let (_, created) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks"), serde_json::json!({ "title": "Task" })).await;
            let task_id = created["id"].as_str().unwrap();

            let (status, claimed) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks/{task_id}/claim"), serde_json::json!({})).await;
            assert_eq!(status, StatusCode::OK, "{claimed}");
            assert_eq!(claimed["status"], "in_progress");

            let (status, body) = post_json_as(&app, Some(&bob), &format!("/repos/{repo_id}/tasks/{task_id}/claim"), serde_json::json!({})).await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}");
        }

        #[tokio::test]
        async fn release_and_complete_are_restricted_to_the_current_claimant() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let bob = authenticated_as(&state.db_pool, "bob").await;
            let (repo_id, _) = create_test_repo(&state, &unique("task-repo")).await;
            let app = build_app(state);

            let (_, created) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks"), serde_json::json!({ "title": "Task" })).await;
            let task_id = created["id"].as_str().unwrap();
            post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks/{task_id}/claim"), serde_json::json!({})).await;

            let (status, body) = post_json_as(&app, Some(&bob), &format!("/repos/{repo_id}/tasks/{task_id}/release"), serde_json::json!({})).await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            let (status, body) = post_json_as(&app, Some(&bob), &format!("/repos/{repo_id}/tasks/{task_id}/complete"), serde_json::json!({})).await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}");

            let (status, completed) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks/{task_id}/complete"), serde_json::json!({})).await;
            assert_eq!(status, StatusCode::OK, "{completed}");
            assert_eq!(completed["status"], "done");
            assert!(completed["completed_at"].is_string());
        }

        /// A plain task created by hand announces `coding_ready: false`, so
        /// the controller does not start a coding agent for it.
        #[tokio::test]
        async fn a_plain_task_announces_that_it_is_not_coding_ready() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let pool = state.db_pool.clone();
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, _) = create_test_repo(&state, &unique("plain-ready")).await;
            let app = build_app(state);
            let (status, plain) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks"), serde_json::json!({ "title": "plain task" })).await;
            assert_eq!(status, StatusCode::CREATED, "{plain}");
            let payload: serde_json::Value = sqlx::query_scalar("SELECT payload FROM outbox WHERE topic = 'task-status-changed' AND event_key = $1 ORDER BY created_at DESC LIMIT 1")
                .bind(plain["id"].as_str().unwrap())
                .fetch_one(&pool)
                .await
                .unwrap();
            assert_eq!(payload["coding_ready"], serde_json::json!(false), "{payload}");
        }

        /// task-webhooks 1.5 (REQ-TWH-004): `GET .../tasks` and
        /// `GET .../tasks/{id}` resolve and return the same identifying
        /// OpenSpec linkage `RepoSpecPage.tsx` already shows from the
        /// spec side -- a real database join, not a bare id the frontend
        /// would have no way to label -- and a plain task carries none.
        #[tokio::test]
        async fn list_and_get_resolve_openspec_linkage_for_an_adopted_task_and_omit_it_for_a_plain_one() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let pool = state.db_pool.clone();
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, _) = create_test_repo(&state, &unique("twh-task-link")).await;
            let app = build_app(state);

            let system_id = Uuid::new_v4();
            let spec_change_id = Uuid::new_v4();
            let spec_change_task_id = Uuid::new_v4();
            let repository_change_id = Uuid::new_v4();
            sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')")
                .bind(system_id)
                .bind(format!("twh-task-link-system-{system_id}"))
                .bind(format!("twh_task_link_sys_{}", &system_id.simple().to_string()[..16]))
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)")
                .bind(repo_id.as_uuid())
                .bind(system_id)
                .bind("a".repeat(40))
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'twh-task-link-change', $4)")
                .bind(spec_change_id)
                .bind(system_id)
                .bind(repo_id.as_uuid())
                .bind("a".repeat(40))
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO spec_change_task (id, spec_change_id, section, number, text, done, position) \
                 VALUES ($1, $2, 'Delivery', '1.5', 'Show the linkage on the task itself', false, 0)",
            )
            .bind(spec_change_task_id)
            .bind(spec_change_id)
            .execute(&pool)
            .await
            .unwrap();
            sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'PLANNED')")
                .bind(repository_change_id)
                .bind(spec_change_id)
                .bind(repo_id.as_uuid())
                .execute(&pool)
                .await
                .unwrap();
            let adopted_task_id = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO agent_task (id, repo_id, title, author_subject, spec_change_task_id, repository_change_id) \
                 VALUES ($1, $2, 'adopted task', 'alice', $3, $4)",
            )
            .bind(adopted_task_id)
            .bind(repo_id.as_uuid())
            .bind(spec_change_task_id)
            .bind(repository_change_id)
            .execute(&pool)
            .await
            .unwrap();

            // A plain, ad-hoc task, side by side, to prove it gets no linkage.
            let (status, plain) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks"), serde_json::json!({ "title": "plain task" })).await;
            assert_eq!(status, StatusCode::CREATED, "{plain}");

            let (status, listed) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks")).await;
            assert_eq!(status, StatusCode::OK);
            let tasks = listed.as_array().unwrap();
            let adopted_in_list =
                tasks.iter().find(|t| t["id"] == serde_json::json!(adopted_task_id)).unwrap_or_else(|| panic!("adopted task missing from list: {listed}"));
            assert_eq!(adopted_in_list["openspec"]["change_slug"], serde_json::json!("twh-task-link-change"));
            assert_eq!(adopted_in_list["openspec"]["section"], serde_json::json!("Delivery"));
            assert_eq!(adopted_in_list["openspec"]["number"], serde_json::json!("1.5"));
            let plain_in_list = tasks.iter().find(|t| t["title"] == "plain task").unwrap();
            assert!(plain_in_list.get("openspec").is_none(), "a plain task must not carry a made-up linkage: {plain_in_list}");

            let (status, fetched) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks/{adopted_task_id}")).await;
            assert_eq!(status, StatusCode::OK, "{fetched}");
            assert_eq!(fetched["openspec"]["change_slug"], serde_json::json!("twh-task-link-change"));
            assert_eq!(fetched["openspec"]["number"], serde_json::json!("1.5"));
        }

        #[tokio::test]
        async fn a_released_task_can_be_claimed_by_someone_else() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let bob = authenticated_as(&state.db_pool, "bob").await;
            let (repo_id, _) = create_test_repo(&state, &unique("task-repo")).await;
            let app = build_app(state);

            let (_, created) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks"), serde_json::json!({ "title": "Task" })).await;
            let task_id = created["id"].as_str().unwrap();
            post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks/{task_id}/claim"), serde_json::json!({})).await;

            let (status, released) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks/{task_id}/release"), serde_json::json!({})).await;
            assert_eq!(status, StatusCode::OK, "{released}");
            assert_eq!(released["status"], "open");

            let (status, claimed) = post_json_as(&app, Some(&bob), &format!("/repos/{repo_id}/tasks/{task_id}/claim"), serde_json::json!({})).await;
            assert_eq!(status, StatusCode::OK, "{claimed}");
        }

        #[tokio::test]
        async fn cancel_has_no_claimant_restriction() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let bob = authenticated_as(&state.db_pool, "bob").await;
            let (repo_id, _) = create_test_repo(&state, &unique("task-repo")).await;
            let app = build_app(state);

            let (_, created) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks"), serde_json::json!({ "title": "Task" })).await;
            let task_id = created["id"].as_str().unwrap();
            post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks/{task_id}/claim"), serde_json::json!({})).await;

            let (status, cancelled) = post_json_as(&app, Some(&bob), &format!("/repos/{repo_id}/tasks/{task_id}/cancel"), serde_json::json!({})).await;
            assert_eq!(status, StatusCode::OK, "{cancelled}");
            assert_eq!(cancelled["status"], "cancelled");
        }

        #[tokio::test]
        async fn list_filters_by_status_query_param() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, _) = create_test_repo(&state, &unique("task-repo")).await;
            let app = build_app(state);

            let (_, t1) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks"), serde_json::json!({ "title": "Open one" })).await;
            let (_, t2) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks"), serde_json::json!({ "title": "Claimed one" })).await;
            let t2_id = t2["id"].as_str().unwrap();
            post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks/{t2_id}/claim"), serde_json::json!({})).await;

            let (status, open_only) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks?status=open")).await;
            assert_eq!(status, StatusCode::OK);
            let open_ids: Vec<&str> = open_only.as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap()).collect();
            assert_eq!(open_ids, vec![t1["id"].as_str().unwrap()]);

            let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks?status=bogus")).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        }

        /// Backlog item 10 (tasks/improve_25-08.md): `?merge_request_id=`
        /// narrows the same repo-scoped list to one MR's own linked tasks
        /// -- what the MR detail page's Tasks tab calls. The MR row itself
        /// is created directly against the trait (bypassing real git
        /// branches, which aren't what this test is about -- same fixture
        /// shape `architecture_conformance_trigger.rs`'s own tests use).
        #[tokio::test]
        async fn list_filters_by_merge_request_id_query_param() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, _) = create_test_repo(&state, &unique("task-repo")).await;
            let mr = state.merge_requests.create(Uuid::new_v4(), repo_id, "main", repo_id, "feature", "Title", "Desc", "alice", false, None).await.unwrap();
            let app = build_app(state);

            let (_, linked) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/tasks"),
                serde_json::json!({ "title": "Linked", "merge_request_id": mr.id }),
            )
            .await;
            post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks"), serde_json::json!({ "title": "Unlinked" })).await;

            let (status, filtered) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks?merge_request_id={}", mr.id)).await;
            assert_eq!(status, StatusCode::OK, "{filtered}");
            let ids: Vec<&str> = filtered.as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap()).collect();
            assert_eq!(ids, vec![linked["id"].as_str().unwrap()], "the unlinked task must not appear: {filtered}");
        }

        #[tokio::test]
        async fn patch_only_touches_the_field_given() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, _) = create_test_repo(&state, &unique("task-repo")).await;
            let app = build_app(state);

            let (_, created) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks"), serde_json::json!({ "title": "Title", "description": "Desc" })).await;
            let task_id = created["id"].as_str().unwrap();

            let (status, updated) = patch_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks/{task_id}"), serde_json::json!({ "priority": "urgent" })).await;
            assert_eq!(status, StatusCode::OK, "{updated}");
            assert_eq!(updated["priority"], "urgent");
            assert_eq!(updated["title"], "Title", "title should be unchanged when not given");
            assert_eq!(updated["description"], "Desc");
        }

        #[tokio::test]
        async fn delete_removes_the_task() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, _) = create_test_repo(&state, &unique("task-repo")).await;
            let app = build_app(state);

            let (_, created) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks"), serde_json::json!({ "title": "Task" })).await;
            let task_id = created["id"].as_str().unwrap();

            let (status, body) = delete_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks/{task_id}")).await;
            assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

            let (status, _) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks/{task_id}")).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
        }

        #[tokio::test]
        async fn a_task_is_not_reachable_through_a_different_repos_url() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_a, _) = create_test_repo(&state, &unique("task-repo-a")).await;
            let (repo_b, _) = create_test_repo(&state, &unique("task-repo-b")).await;
            let app = build_app(state);

            let (_, created) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_a}/tasks"), serde_json::json!({ "title": "Task" })).await;
            let task_id = created["id"].as_str().unwrap();

            let (status, _) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_b}/tasks/{task_id}")).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
        }

        /// The task queue is paged, searched and counted in the database: a long-lived queue no longer
        /// ships every task and every description to the browser, while the search still sees all of it.
        #[tokio::test]
        async fn task_list_pages_searches_and_counts_without_sending_the_whole_queue() {
            use tower::ServiceExt as _;

            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, _) = create_test_repo(&state, &unique("task-repo-page")).await;
            let app = build_app(state);

            for (title, tags) in [("alpha one", serde_json::json!([])), ("beta two", serde_json::json!([])), ("explore it", serde_json::json!(["explore"]))] {
                let (status, body) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks"), serde_json::json!({ "title": title, "skill_tags": tags })).await;
                assert_eq!(status, StatusCode::CREATED, "{body}");
            }

            // A page is bounded; the totals the page's own filters need come in headers, not as a second list.
            let request = axum::http::Request::builder()
                .uri(format!("/repos/{repo_id}/tasks?limit=2"))
                .header("authorization", &alice)
                .body(axum::body::Body::empty())
                .unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers().get("x-total-count").and_then(|value| value.to_str().ok()), Some("3"));
            let counts: serde_json::Value = serde_json::from_str(
                response.headers().get("x-task-kind-counts").and_then(|value| value.to_str().ok()).expect("kind counts header"),
            )
            .unwrap();
            assert_eq!(counts["explore"], 1, "{counts}");
            assert_eq!(counts["other"], 2, "{counts}");
            let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let page: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(page.as_array().unwrap().len(), 2, "{page}");

            // The search is literal and case-insensitive, and it reaches a task the page does not hold.
            let (status, found) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks?q=BETA")).await;
            assert_eq!(status, StatusCode::OK, "{found}");
            assert_eq!(found.as_array().unwrap().len(), 1, "{found}");
            assert_eq!(found[0]["title"], "beta two");

            // A kind the UI can choose narrows in the database, with the same meaning as the browser's own rule.
            let (status, explore) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks?kind=explore")).await;
            assert_eq!(status, StatusCode::OK, "{explore}");
            assert_eq!(explore.as_array().unwrap().len(), 1, "{explore}");
            assert_eq!(explore[0]["title"], "explore it");
            let (status, without) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks?kind=without_explore")).await;
            assert_eq!(status, StatusCode::OK, "{without}");
            assert_eq!(without.as_array().unwrap().len(), 2, "{without}");

            let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks?kind=bogus")).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        }

        /// REQ-ECI-001/005 (ECI-R1): an agent may edit ordinary skill tags but
        /// may not add, replace or remove the owner-approved execution pin
        /// through the task PATCH path. A person may change it.
        #[tokio::test]
        async fn an_agent_cannot_change_an_execution_pin_but_can_change_ordinary_tags() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let pool = state.db_pool.clone();
            let alice = authenticated_as(&pool, "alice").await;
            let (repo_id, _) = create_test_repo(&state, &unique("pin-task-repo")).await;
            let app = build_app(state.clone());
            let (_, created) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/tasks"),
                serde_json::json!({
                    "title": "pinned task",
                    "skill_tags": ["coding", "product-process-profile:bench@7", "product-process-deployment:d1@1"]
                }),
            ).await;
            let task_id = created["id"].as_str().unwrap();
            let run_id = Uuid::new_v4();
            state.agent_runs.create(metadata::NewAgentRun {
                id: run_id, repo_id, system_id: None, spec_change_id: None,
                agent_task_id: Some(Uuid::parse_str(task_id).unwrap()), repository_change_id: None, parent_run_id: None,
                subject: "pin-agent".into(), token_kind: "agent".into(), harness: "test".into(),
                provider: None, model_id: None, profile_id: None, profile_version: None,
                deployment_id: None, deployment_catalog_entity_id: None, deployment_version: None,
                model_secret_store: None, model_secret_name: None, model_secret_version: None,
            }).await.unwrap();
            let agent = run_grant_as(&pool, "pin-agent", run_id).await;
            let create_path = format!("/repos/{repo_id}/tasks");
            let (status, refused_create) = post_json_as(&app, Some(&agent), &create_path, serde_json::json!({
                "title": "agent pinned task",
                "skill_tags": ["coding", "product-process-profile:bench@7"]
            })).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "an agent adding a pin on create must be refused: {refused_create}");
            let (status, normal) = post_json_as(&app, Some(&agent), &create_path, serde_json::json!({
                "title": "agent ordinary task",
                "skill_tags": ["coding", "docs"]
            })).await;
            assert_eq!(status, StatusCode::CREATED, "ordinary tags still work on create: {normal}");

            let path = format!("/repos/{repo_id}/tasks/{task_id}");

            let (status, refused) = patch_json_as(&app, Some(&agent), &path, serde_json::json!({
                "skill_tags": ["coding", "docs"]
            })).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "an agent removing the pin must be refused: {refused}");
            let (_, unchanged) = get_json_as(&app, Some(&alice), &path).await;
            assert!(unchanged["skill_tags"].as_array().unwrap().iter().any(|tag| tag == "product-process-profile:bench@7"));

            let (status, updated) = patch_json_as(&app, Some(&agent), &path, serde_json::json!({
                "skill_tags": ["coding", "docs", "product-process-profile:bench@7", "product-process-deployment:d1@1"]
            })).await;
            assert_eq!(status, StatusCode::OK, "ordinary tags may still change: {updated}");
            assert!(updated["skill_tags"].as_array().unwrap().iter().any(|tag| tag == "docs"));

            let (status, human) = patch_json_as(&app, Some(&alice), &path, serde_json::json!({
                "skill_tags": ["coding"]
            })).await;
            assert_eq!(status, StatusCode::OK, "a person may change the pin: {human}");
        }

        /// SDEL L1 (REQ-SDEL-004/005): a held task cannot be claimed or start a Run; only a person may hold/release; release
        /// makes it claimable again. The Run-creation guard is the boundary an older controller cannot bypass.
        #[tokio::test]
        async fn a_held_task_cannot_be_claimed_or_start_a_run_until_a_person_releases_it() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let pool = state.db_pool.clone();
            let alice = authenticated_as(&pool, "alice").await;
            let (repo_id, _) = create_test_repo(&state, &unique("sdel-held-repo")).await;
            let app = build_app(state.clone());
            let (_, created) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks"), serde_json::json!({
                "title": "held task", "skill_tags": ["coding"]
            })).await;
            let task_id = created["id"].as_str().unwrap();
            let task_path = format!("/repos/{repo_id}/tasks/{task_id}");

            let (status, held) = post_json_as(&app, Some(&alice), &format!("{task_path}/execution-hold"), serde_json::json!({"reason":"benchmark"})).await;
            assert_eq!(status, StatusCode::OK, "{held}");
            assert_eq!(held["execution_release"], "held");

            let (status, refused) = post_json_as(&app, Some(&alice), &format!("{task_path}/claim"), serde_json::json!({})).await;
            assert_eq!(status, StatusCode::CONFLICT, "a held task must not be claimed: {refused}");

            let (status, refused_run) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/agent-runs"), serde_json::json!({
                "harness": "managed",
                "agent_task_id": task_id,
            })).await;
            assert_eq!(status, StatusCode::CONFLICT, "an older controller cannot bypass the hold by creating a Run: {refused_run}");

            let (status, released) = post_json_as(&app, Some(&alice), &format!("{task_path}/execution-release"), serde_json::json!({})).await;
            assert_eq!(status, StatusCode::OK, "{released}");
            assert_eq!(released["execution_release"], "released");
            let (status, claimed) = post_json_as(&app, Some(&alice), &format!("{task_path}/claim"), serde_json::json!({})).await;
            assert_eq!(status, StatusCode::OK, "a released task is claimable: {claimed}");
        }

        /// SDEL L1 (REQ-SDEL-005): two concurrent claimants cannot both win; the CAS leaves exactly one in_progress task,
        /// so a duplicate Run cannot be justified by a duplicate claim.
        #[tokio::test]
        async fn concurrent_claims_on_a_released_task_leave_exactly_one_winner() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let pool = state.db_pool.clone();
            let alice = authenticated_as(&pool, "alice").await;
            let bob = authenticated_as(&pool, "bob").await;
            let (repo_id, _) = create_test_repo(&state, &unique("sdel-claim-race-repo")).await;
            let app = build_app(state.clone());
            let (_, created) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks"), serde_json::json!({
                "title": "claim race", "skill_tags": ["coding"]
            })).await;
            let task_id = created["id"].as_str().unwrap();
            let path = format!("/repos/{repo_id}/tasks/{task_id}/claim");
            let (first, second) = tokio::join!(
                post_json_as(&app, Some(&alice), &path, serde_json::json!({})),
                post_json_as(&app, Some(&bob), &path, serde_json::json!({})),
            );
            let mut statuses = vec![first.0, second.0];
            statuses.sort();
            assert_eq!(statuses, vec![StatusCode::OK, StatusCode::CONFLICT], "exactly one concurrent claim wins");
        }

        /// SDEL L1 (REQ-SDEL-005/006): a hold after a successful Run does not cancel it, blocks a new Run, and release is a
        /// person's action (an agent token is refused).
        #[tokio::test]
        async fn a_hold_does_not_cancel_an_existing_run_and_release_needs_a_person() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let pool = state.db_pool.clone();
            let alice = authenticated_as(&pool, "alice").await;
            let (repo_id, _) = create_test_repo(&state, &unique("sdel-active-run-repo")).await;
            let app = build_app(state.clone());
            let (_, created) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks"), serde_json::json!({
                "title": "active run task", "skill_tags": ["coding"]
            })).await;
            let task_id = created["id"].as_str().unwrap();
            let task_path = format!("/repos/{repo_id}/tasks/{task_id}");

            let (status, run) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/agent-runs"), serde_json::json!({
                "harness": "opencode",
                "agent_task_id": task_id,
            })).await;
            assert_eq!(status, StatusCode::CREATED, "{run}");
            let run_id = run["id"].as_str().unwrap();

            let (status, held) = post_json_as(&app, Some(&alice), &format!("{task_path}/execution-hold"), serde_json::json!({})).await;
            assert_eq!(status, StatusCode::OK, "{held}");
            let (status, still) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/agent-runs/{run_id}")).await;
            assert_eq!(status, StatusCode::OK, "{still}");
            assert_eq!(still["status"], "created", "an existing Run is not cancelled by a future-task hold");

            let (status, refused) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/agent-runs"), serde_json::json!({
                "harness": "opencode",
                "agent_task_id": task_id,
            })).await;
            assert_eq!(status, StatusCode::CONFLICT, "a held task starts no new Run: {refused}");

            let run_id_for_grant = Uuid::new_v4();
            state.agent_runs.create(metadata::NewAgentRun {
                id: run_id_for_grant, repo_id, system_id: None, spec_change_id: None,
                agent_task_id: Some(Uuid::parse_str(task_id).unwrap()), repository_change_id: None, parent_run_id: None,
                subject: "sdel-agent".into(), token_kind: "agent".into(), harness: "test".into(),
                provider: None, model_id: None, profile_id: None, profile_version: None,
                deployment_id: None, deployment_catalog_entity_id: None, deployment_version: None,
                model_secret_store: None, model_secret_name: None, model_secret_version: None,
            }).await.unwrap();
            let agent = run_grant_as(&pool, "sdel-agent", run_id_for_grant).await;
            let (status, refused) = post_json_as(&app, Some(&agent), &format!("{task_path}/execution-release"), serde_json::json!({})).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "only a person may release execution: {refused}");
        }

        /// REQ-ECU-001 / SDEL L1: the linearization point for a Run's execution authorization is the hold read in
        /// `validate_links` (a per-statement READ COMMITTED snapshot). A hold committed before that read refuses the Run; a
        /// Run authorized before a concurrent hold is not lost (the hold does not retroactively cancel it), and once the
        /// held state is committed every later Run creation is refused.
        #[tokio::test]
        async fn a_run_authorized_before_a_concurrent_hold_is_kept_and_later_runs_are_refused() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let pool = state.db_pool.clone();
            let alice = authenticated_as(&pool, "alice").await;
            let (repo_id, _) = create_test_repo(&state, &unique("ecu-run-race-repo")).await;
            let app = build_app(state.clone());
            let (_, created) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tasks"), serde_json::json!({"title": "race task", "skill_tags": ["coding"]})).await;
            let task_id = created["id"].as_str().unwrap().to_string();
            let task_path = format!("/repos/{repo_id}/tasks/{task_id}");
            let runs_path = format!("/repos/{repo_id}/agent-runs");

            let hold_path = format!("{task_path}/execution-hold");
            let (hold, run) = tokio::join!(
                post_json_as(&app, Some(&alice), &hold_path, serde_json::json!({"reason": "race"})),
                post_json_as(&app, Some(&alice), &runs_path, serde_json::json!({"harness": "opencode", "agent_task_id": task_id})),
            );
            assert_eq!(hold.0, StatusCode::OK, "the hold commits: {}", hold.1);
            // The Run is either authorized before the hold (201) or refused because it read the committed hold (409); never
            // anything else, and never a second Run.
            assert!(matches!(run.0, StatusCode::CREATED | StatusCode::CONFLICT), "unexpected run-creation outcome: {} {}", run.0, run.1);

            // The contract is the read, not a lock: once the held state is committed, a Run creation that reads it is refused.
            let (status, refused) = post_json_as(&app, Some(&alice), &runs_path, serde_json::json!({"harness": "opencode", "agent_task_id": task_id})).await;
            assert_eq!(status, StatusCode::CONFLICT, "after the held state is committed, a new Run is refused: {refused}");
        }

        /// REQ-ECI-001: a deployment pin names the deployment by its real UUID.
        /// That makes a valid Full Pin tag 65 characters, so the form guard
        /// must accept it (create and the human PATCH path) and still refuse a
        /// tag over the cap.
        #[tokio::test]
        async fn a_full_pin_with_a_uuid_deployment_is_accepted_and_stored_unchanged() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let pool = state.db_pool.clone();
            let alice = authenticated_as(&pool, "alice").await;
            let (repo_id, _) = create_test_repo(&state, &unique("uuid-pin-repo")).await;
            let app = build_app(state.clone());
            let create_path = format!("/repos/{repo_id}/tasks");

            let deployment_id = "35d1dfe1-facc-47f8-9bf3-1e8db708fbbd";
            let pin = format!("product-process-deployment:{deployment_id}@2");
            assert_eq!(pin.chars().count(), 65, "a real Full Pin is longer than the old 64-character cap");
            let full = serde_json::json!(["coding", "product-process-profile:bench-calib-coding@1", pin]);
            let (status, created) = post_json_as(&app, Some(&alice), &create_path, serde_json::json!({
                "title": "uuid-pinned task",
                "skill_tags": full,
            })).await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            assert_eq!(created["skill_tags"], full, "the approved pin is stored exactly as written");

            let (_, ordinary) = post_json_as(&app, Some(&alice), &create_path, serde_json::json!({
                "title": "ordinary task",
                "skill_tags": ["coding"],
            })).await;
            let patch_path = format!("{create_path}/{}", ordinary["id"].as_str().unwrap());
            let (status, patched) = patch_json_as(&app, Some(&alice), &patch_path, serde_json::json!({
                "skill_tags": ["coding", "product-process-profile:bench-calib-coding@1", pin],
            })).await;
            assert_eq!(status, StatusCode::OK, "a person may set the full pin on update: {patched}");
            assert_eq!(patched["skill_tags"], full);

            let multi_digit = format!("product-process-deployment:{deployment_id}@17");
            let (status, created) = post_json_as(&app, Some(&alice), &create_path, serde_json::json!({
                "title": "multi-digit pin",
                "skill_tags": ["product-process-profile:bench-calib-coding@1", multi_digit],
            })).await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            assert_eq!(created["skill_tags"][1], multi_digit);

            let (status, refused) = patch_json_as(&app, Some(&alice), &patch_path, serde_json::json!({
                "skill_tags": ["x".repeat(81)],
            })).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "the length cap still refuses an over-long tag: {refused}");
        }
