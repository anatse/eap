//! Phase 9, task 9a-1 (`tasks/phase-9-context.md` D12/D13/D18):
//! `system_repository`'s REST surface. `metadata::system_repository`'s
//! own test suite covers the trait/Postgres layer directly (the
//! D12/D14 constraints, the SPEC uniqueness index); what this module
//! adds is that the *route* wires D18's authorization split correctly
//! end to end — real HTTP, real casbin, real Postgres.
        use super::*;

        // `_`, not `-`: this fixture's own `unique` is used for both repo
        // paths (`[A-Za-z0-9_-]`) and org slugs (`[A-Za-z0-9_]`, no `-`
        // allowed) -- see `common::OrgSlug`'s own doc.
        fn unique(prefix: &str) -> String {
            format!("{prefix}_{}", Uuid::new_v4().simple())
        }

        /// A root org plus a **`kind = SYSTEM`** org node, `owner` bound as
        /// `Owner` directly (bypassing the HTTP auto-grant, which only
        /// fires for `POST /orgs` with no parent -- same reasoning
        /// `create_test_repo_in_new_org`'s own fixtures already accept).
        async fn create_system_org(state: &AppState, owner: &str) -> common::OrgId {
            let suffix = unique("system");
            let id = common::OrgId::generate();
            state
                .organizations
                .create_organization(id, None, "System", common::OrgSlug::new(suffix).unwrap())
                .await
                .expect("failed to create system org fixture");
            state
                .organizations
                .update_project_fields(id, metadata::OrgKind::System, None)
                .await
                .expect("failed to set kind = SYSTEM on the fixture org");
            bind_and_invalidate(state, id, owner, metadata::Role::Owner, metadata::Effect::Allow).await;
            id
        }

        /// A plain (non-SYSTEM) root org, `owner` bound as `Owner` --
        /// `create_system_org`'s sibling for the "repo owned elsewhere in
        /// the tree" half of every D12 test.
        async fn create_plain_org(state: &AppState, owner: &str) -> common::OrgId {
            let suffix = unique("org");
            let id = common::OrgId::generate();
            state
                .organizations
                .create_organization(id, None, "Org", common::OrgSlug::new(suffix).unwrap())
                .await
                .expect("failed to create org fixture");
            bind_and_invalidate(state, id, owner, metadata::Role::Owner, metadata::Effect::Allow).await;
            id
        }

        /// D12's whole point, proven over real HTTP: a repository owned by
        /// a completely different org subtree still joins a System's
        /// composition and is listed there. `alice` is `Owner` of both
        /// trees here only so the `POST` itself (which separately needs
        /// `admin` on the repo, D18) can succeed -- the repository's
        /// *ownership* (`other_org`) is never a descendant of the
        /// System's own node.
        #[tokio::test]
        async fn a_repository_owned_by_a_different_org_subtree_joins_the_system_and_is_listed() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let pool = state.db_pool.clone();
            let alice = authenticated_as(&pool, "alice").await;

            let system_id = create_system_org(&state, "alice").await;
            let other_org = create_plain_org(&state, "alice").await;
            let repo_id = create_repo_in_org(&state, other_org, &unique("far-repo")).await;
            let app = build_app(state);

            let (status, added) = post_json_as(
                &app,
                Some(&alice),
                &format!("/orgs/{system_id}/system-repositories"),
                serde_json::json!({ "repo_id": repo_id.as_uuid(), "role": "IMPLEMENTATION" }),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "body: {added}");

            let (status, listed) = get_json_as(&app, Some(&alice), &format!("/orgs/{system_id}/system-repositories")).await;
            assert_eq!(status, StatusCode::OK, "body: {listed}");
            let listed = listed.as_array().unwrap();
            assert_eq!(listed.len(), 1);
            assert_eq!(listed[0]["repo_id"], repo_id.as_uuid().to_string(), "a repo owned in an unrelated subtree must still be listed");
            assert_eq!(listed[0]["role"], "IMPLEMENTATION");
        }

        /// D12's other half: one repository, two Systems at once --
        /// something membership derived from the org `ltree` could never
        /// express (a tree node has exactly one parent).
        #[tokio::test]
        async fn one_repository_belongs_to_two_systems_at_once() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let pool = state.db_pool.clone();
            let alice = authenticated_as(&pool, "alice").await;

            let system_a = create_system_org(&state, "alice").await;
            let system_b = create_system_org(&state, "alice").await;
            let owning_org = create_plain_org(&state, "alice").await;
            let repo_id = create_repo_in_org(&state, owning_org, &unique("shared-lib")).await;
            let app = build_app(state);

            let (status, _) = post_json_as(
                &app,
                Some(&alice),
                &format!("/orgs/{system_a}/system-repositories"),
                serde_json::json!({ "repo_id": repo_id.as_uuid(), "role": "SDK" }),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED);
            let (status, _) = post_json_as(
                &app,
                Some(&alice),
                &format!("/orgs/{system_b}/system-repositories"),
                serde_json::json!({ "repo_id": repo_id.as_uuid(), "role": "SDK" }),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED);

            let (_, listed_a) = get_json_as(&app, Some(&alice), &format!("/orgs/{system_a}/system-repositories")).await;
            let (_, listed_b) = get_json_as(&app, Some(&alice), &format!("/orgs/{system_b}/system-repositories")).await;
            assert_eq!(listed_a.as_array().unwrap().len(), 1, "{listed_a}");
            assert_eq!(listed_b.as_array().unwrap().len(), 1, "{listed_b}");
            assert_eq!(listed_a[0]["repo_id"], repo_id.as_uuid().to_string());
            assert_eq!(listed_b[0]["repo_id"], repo_id.as_uuid().to_string(), "the same repository must be listed in both systems it belongs to");
        }

        /// D18's decisive test: `admin` on the System is not enough on its
        /// own. Without the repository's own `admin` check, a System
        /// becomes a way to pull someone else's private repository into
        /// view -- **broken deliberately and watched fail** per
        /// `self-ident.md`: commenting out the repo-admin `enforce` call in
        /// `system_repositories::add_system_repository` turned this 403
        /// into a 201. Restored before committing.
        #[tokio::test]
        async fn adding_a_repository_without_admin_on_it_is_forbidden_even_with_admin_on_the_system() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let pool = state.db_pool.clone();
            let alice = authenticated_as(&pool, "alice").await;

            // alice: Owner (admin+) on the System, nothing at all on
            // mallory's own repository or org.
            let system_id = create_system_org(&state, "alice").await;
            let mallorys_org = create_plain_org(&state, "mallory").await;
            let mallorys_repo = create_repo_in_org(&state, mallorys_org, &unique("mallorys-secret")).await;
            let app = build_app(state);

            let (status, body) = post_json_as(
                &app,
                Some(&alice),
                &format!("/orgs/{system_id}/system-repositories"),
                serde_json::json!({ "repo_id": mallorys_repo.as_uuid(), "role": "IMPLEMENTATION" }),
            )
            .await;
            assert_eq!(status, StatusCode::FORBIDDEN, "admin on the System alone must not be enough to claim someone else's repository: {body}");

            let (status, listed) = get_json_as(&app, Some(&alice), &format!("/orgs/{system_id}/system-repositories")).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(listed.as_array().unwrap().len(), 0, "the forbidden add must not have landed a row");
        }

        /// D18's other half: membership conveys no authority. A caller who
        /// can `Read` the System itself but not one particular member
        /// repository never sees that repository in the listing; a caller
        /// who *can* read it, does. Same System, two callers, two
        /// different results -- **broken deliberately**: removing the
        /// per-item `enforce` loop in `list_system_repositories` (returning
        /// every member unconditionally) turns bob's empty list into a
        /// full one, restored before committing.
        #[tokio::test]
        async fn a_caller_who_cannot_read_a_member_repository_never_sees_it_while_one_who_can_does() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let pool = state.db_pool.clone();
            let alice = authenticated_as(&pool, "alice").await;
            let bob = authenticated_as(&pool, "bob").await;
            let carol = authenticated_as(&pool, "carol").await;

            let system_id = create_system_org(&state, "alice").await;
            let owning_org = create_plain_org(&state, "alice").await;
            let repo_id = create_repo_in_org(&state, owning_org, &unique("member-repo")).await;

            // bob: `Read` on the System node itself, nothing at all on the
            // repository or its owning org.
            bind_and_invalidate(&state, system_id, "bob", metadata::Role::Reader, metadata::Effect::Allow).await;
            // carol: the same `Read` on the System, **plus** `Read` on the
            // member repository's own owning org.
            bind_and_invalidate(&state, system_id, "carol", metadata::Role::Reader, metadata::Effect::Allow).await;
            bind_and_invalidate(&state, owning_org, "carol", metadata::Role::Reader, metadata::Effect::Allow).await;

            let app = build_app(state);
            let (status, _) = post_json_as(
                &app,
                Some(&alice),
                &format!("/orgs/{system_id}/system-repositories"),
                serde_json::json!({ "repo_id": repo_id.as_uuid(), "role": "IMPLEMENTATION" }),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED);

            let (status, bobs_view) = get_json_as(&app, Some(&bob), &format!("/orgs/{system_id}/system-repositories")).await;
            assert_eq!(status, StatusCode::OK, "bob can read the System node itself: {bobs_view}");
            assert_eq!(bobs_view.as_array().unwrap().len(), 0, "bob cannot read the member repository, so it must be absent, not merely redacted: {bobs_view}");

            let (status, carols_view) = get_json_as(&app, Some(&carol), &format!("/orgs/{system_id}/system-repositories")).await;
            assert_eq!(status, StatusCode::OK);
            let carols_view = carols_view.as_array().unwrap();
            assert_eq!(carols_view.len(), 1, "carol can read the member repository too, so it must appear: {carols_view:?}");
            assert_eq!(carols_view[0]["repo_id"], repo_id.as_uuid().to_string());
        }

        /// D14: at most one `SPEC` repository per System -- **broken
        /// deliberately**: temporarily removing the handler's pre-check
        /// (falling through to the bare `add` call) still 500s on the
        /// underlying partial-unique-index violation rather than landing a
        /// second row, but loses the clean 409 this test actually pins;
        /// restored before committing.
        #[tokio::test]
        async fn a_second_spec_repository_in_one_system_is_rejected() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let pool = state.db_pool.clone();
            let alice = authenticated_as(&pool, "alice").await;

            let system_id = create_system_org(&state, "alice").await;
            let org = create_plain_org(&state, "alice").await;
            let spec_repo_1 = create_repo_in_org(&state, org, &unique("spec-1")).await;
            let spec_repo_2 = create_repo_in_org(&state, org, &unique("spec-2")).await;
            let app = build_app(state);

            let (status, _) = post_json_as(
                &app,
                Some(&alice),
                &format!("/orgs/{system_id}/system-repositories"),
                serde_json::json!({ "repo_id": spec_repo_1.as_uuid(), "role": "SPEC" }),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED);

            let (status, body) = post_json_as(
                &app,
                Some(&alice),
                &format!("/orgs/{system_id}/system-repositories"),
                serde_json::json!({ "repo_id": spec_repo_2.as_uuid(), "role": "SPEC" }),
            )
            .await;
            assert_eq!(status, StatusCode::CONFLICT, "a second SPEC repository on the same system must be rejected: {body}");

            let (_, listed) = get_json_as(&app, Some(&alice), &format!("/orgs/{system_id}/system-repositories")).await;
            assert_eq!(listed.as_array().unwrap().len(), 1, "the rejected second SPEC add must not have landed a row");
        }

        /// Every route 400s if `{id}` doesn't name a `kind = SYSTEM` org
        /// node -- enforced in the handler (`system_repositories::
        /// authorize_system`), not a database trigger, per this task's own
        /// explicit instruction.
        #[tokio::test]
        async fn a_non_system_org_node_in_the_path_is_rejected_with_400() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let pool = state.db_pool.clone();
            let alice = authenticated_as(&pool, "alice").await;

            let plain_org = create_plain_org(&state, "alice").await;
            let repo_id = create_repo_in_org(&state, plain_org, &unique("some-repo")).await;
            let app = build_app(state);

            let (status, body) = get_json_as(&app, Some(&alice), &format!("/orgs/{plain_org}/system-repositories")).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

            let (status, body) = post_json_as(
                &app,
                Some(&alice),
                &format!("/orgs/{plain_org}/system-repositories"),
                serde_json::json!({ "repo_id": repo_id.as_uuid(), "role": "IMPLEMENTATION" }),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

            let (status, body) = delete_as(&app, Some(&alice), &format!("/orgs/{plain_org}/system-repositories/{repo_id}")).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        }

        /// registry-auth-followups 4.1 (FU-D4, REQ-ARI-008): the run that resumes a checkpoint carries the profile of the run it continues, as that run
        /// pinned it (id and version), so the credentials of the registry of the profile's image can be issued to it like to any run. A run that had
        /// no profile (made before the catalog of images) resumes as before, with none.
        #[tokio::test]
        async fn a_resumed_run_carries_the_profile_its_parent_pinned() {
            let repo_root = tempfile::tempdir().unwrap();
            let mut state = test_state_real_db(repo_root.path()).await;
            let pool = state.db_pool.clone();
            let alice = authenticated_as(&pool, "resume-profile-alice").await;
            let blob_root = tempfile::tempdir().unwrap();
            state.blob_store = Arc::new(storage::OpenDalBlobStore::new(&storage::BlobStoreConfig::Fs { root: blob_root.path().to_string_lossy().to_string() }).unwrap());
            let org_id = create_plain_org(&state, "resume-profile-alice").await;
            let repo_id = create_repo_in_org(&state, org_id, &format!("resume-profile-{}", Uuid::new_v4().simple())).await;
            seed_bare_repo(&state.storage.repo_dir(repo_id)).await;
            let source_sha = state.git_backend.list_refs(repo_id).await.unwrap().into_iter().find(|reference| reference.name == "refs/heads/main").expect("a real source commit").target.to_string();
            let repository_change_id = Uuid::new_v4();
            sqlx::query("INSERT INTO repository_change (id, repo_id, status, kind) VALUES ($1, $2, 'IN_PROGRESS', 'operations')")
                .bind(repository_change_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
            let app = build_app(state.clone());
            for (label, profile) in [("with a profile", Some(("coder", 3_i32))), ("without a profile", None)] {
                let (task_id, run_id) = (Uuid::new_v4(), Uuid::new_v4());
                sqlx::query("INSERT INTO agent_task (id, repo_id, title, author_subject, repository_change_id) VALUES ($1, $2, 'resume profile', $3, $4)")
                    .bind(task_id).bind(repo_id.as_uuid()).bind("resume-profile-alice").bind(repository_change_id).execute(&pool).await.unwrap();
                let advisor_id = Uuid::new_v4();
                sqlx::query("INSERT INTO catalog_entity (id, org_id, kind, slug, current_version, created_by) VALUES ($1, $2, 'deployment', $3, 1, 'test')")
                    .bind(advisor_id).bind(org_id.as_uuid()).bind(format!("resume-advisor-{}", Uuid::new_v4().simple())).execute(&pool).await.unwrap();
                sqlx::query("INSERT INTO agent_run (id, repo_id, agent_task_id, repository_change_id, subject, token_kind, harness, profile_id, profile_version, deployment_id, deployment_version, advisor_deployment_catalog_entity_id, advisor_deployment_version, context_mode, model_secret_store, model_secret_name, model_secret_version) VALUES ($1, $2, $3, $4, $5, 'human', 'resume-profile-test', $6, $7, 'resume-model', 2, $8, 3, 'compiled', 'platform', 'resume-key', 1)")
                    .bind(run_id).bind(repo_id.as_uuid()).bind(task_id).bind(repository_change_id).bind("resume-profile-alice").bind(profile.map(|p| p.0)).bind(profile.map(|p| p.1)).bind(advisor_id).execute(&pool).await.unwrap();
                let (status, created) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/agent-runs/{run_id}/checkpoints"), serde_json::json!({ "task_id": task_id, "schema_version": 1, "manifest": { "next": "verify", "task_prompt": "resume this checkpoint", "repository": { "source_sha": source_sha } }, "artifacts": [{ "path": "bin.dat", "content_base64": base64::engine::general_purpose::STANDARD.encode([0, 255, 1]), "required": true }] })).await;
                assert_eq!(status, StatusCode::CREATED, "{label}: {created}");
                let checkpoint_id = created["id"].as_str().unwrap();
                let (status, resumed) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/agent-runs/{run_id}/checkpoints/{checkpoint_id}/resume"), serde_json::json!({})).await;
                assert_eq!(status, StatusCode::CREATED, "{label}: {resumed}");
                let child: Uuid = resumed["run_id"].as_str().unwrap().parse().unwrap();
                let (child_profile, child_version): (Option<String>, Option<i32>) = sqlx::query_as("SELECT profile_id, profile_version FROM agent_run WHERE id = $1").bind(child).fetch_one(&pool).await.unwrap();
                assert_eq!((child_profile.as_deref(), child_version), (profile.map(|p| p.0), profile.map(|p| p.1)), "the resumed run {label} carries what its parent pinned");
                let (child_deployment, child_deployment_version, child_advisor, child_advisor_version, child_context): (Option<String>, Option<i32>, Option<Uuid>, Option<i32>, String) = sqlx::query_as(
                    "SELECT deployment_id, deployment_version, advisor_deployment_catalog_entity_id, advisor_deployment_version, context_mode FROM agent_run WHERE id = $1",
                ).bind(child).fetch_one(&pool).await.unwrap();
                assert_eq!((child_deployment.as_deref(), child_deployment_version, child_advisor, child_advisor_version, child_context.as_str()), (Some("resume-model"), Some(2), Some(advisor_id), Some(3), "compiled"), "the resumed run {label} keeps the effective execution configuration");
                assert_eq!((resumed["profile_id"].as_str(), resumed["profile_version"].as_i64()), (profile.map(|p| p.0), profile.map(|p| i64::from(p.1))), "and the answer says so, for the controller");
            }
        }

        #[tokio::test]
        async fn checkpoint_http_route_enforces_real_acl_and_rejects_traversal() {
            let repo_root = tempfile::tempdir().unwrap();
            let mut state = test_state_real_db(repo_root.path()).await;
            let pool = state.db_pool.clone();
            let alice = authenticated_as(&pool, "checkpoint-alice").await;
            let bob = authenticated_as(&pool, "checkpoint-bob").await;
            let blob_root = tempfile::tempdir().unwrap();
            state.blob_store = Arc::new(storage::OpenDalBlobStore::new(&storage::BlobStoreConfig::Fs { root: blob_root.path().to_string_lossy().to_string() }).unwrap());
            let org_id = create_plain_org(&state, "checkpoint-alice").await;
            let repo_id = create_repo_in_org(&state, org_id, &format!("checkpoint-{}", Uuid::new_v4().simple())).await;
            seed_bare_repo(&state.storage.repo_dir(repo_id)).await;
            let source_sha = state
                .git_backend
                .list_refs(repo_id)
                .await
                .unwrap()
                .into_iter()
                .find(|reference| reference.name == "refs/heads/main")
                .expect("checkpoint fixture needs a real source commit")
                .target
                .to_string();
            let task_id = Uuid::new_v4();
            let run_id = Uuid::new_v4();
            let repository_change_id = Uuid::new_v4();
            sqlx::query("INSERT INTO repository_change (id, repo_id, status, kind) VALUES ($1, $2, 'IN_PROGRESS', 'operations')")
                .bind(repository_change_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
            sqlx::query("INSERT INTO agent_task (id, repo_id, title, author_subject, repository_change_id) VALUES ($1, $2, 'checkpoint HTTP', $3, $4)")
                .bind(task_id).bind(repo_id.as_uuid()).bind("checkpoint-alice").bind(repository_change_id).execute(&pool).await.unwrap();
            let deployment_id = Uuid::new_v4();
            sqlx::query("INSERT INTO catalog_entity (id, org_id, kind, slug, current_version, created_by) VALUES ($1, $2, 'deployment', $3, 1, 'test')")
                .bind(deployment_id).bind(org_id.as_uuid()).bind(format!("checkpoint-{}", Uuid::new_v4().simple())).execute(&pool).await.unwrap();
            sqlx::query("INSERT INTO agent_run (id, repo_id, agent_task_id, repository_change_id, subject, token_kind, harness, gateway_mode, deployment_catalog_entity_id) VALUES ($1, $2, $3, $4, $5, 'human', 'checkpoint-test', 'enforce', $6)")
                .bind(run_id).bind(repo_id.as_uuid()).bind(task_id).bind(repository_change_id).bind("checkpoint-alice").bind(deployment_id).execute(&pool).await.unwrap();
            sqlx::query("INSERT INTO agent_run_policy_decision (id, agent_run_id, policy_version, risk_class, facts, decision) VALUES ($1, $2, 3, 'MEDIUM', '{\"task\":\"checkpoint\"}'::jsonb, '{\"action\":\"allow\"}'::jsonb)")
                .bind(Uuid::new_v4()).bind(run_id).execute(&pool).await.unwrap();
            let app = build_app(state.clone());
            let (status, created) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/agent-runs/{run_id}/checkpoints"), serde_json::json!({ "task_id": task_id, "schema_version": 1, "manifest": { "next": "verify", "task_prompt": "resume this checkpoint", "repository": { "source_sha": source_sha } }, "artifacts": [{ "path": "bin.dat", "content_base64": base64::engine::general_purpose::STANDARD.encode([0, 255, 1]), "required": true }] })).await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            assert_eq!(created["artifacts"][0]["integrity"], "verified");
            let checkpoint_id = created["id"].as_str().unwrap();
            let (status, _) = get_json_as(&app, Some(&bob), &format!("/repos/{repo_id}/agent-runs/{run_id}/checkpoints/{checkpoint_id}")).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "a subject without repository read ACL must not read checkpoints");
            let (status, _) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/agent-runs/{run_id}/checkpoints"), serde_json::json!({ "task_id": task_id, "schema_version": 1, "manifest": {}, "artifacts": [{ "path": "../escape", "content_base64": "YQ==" }] })).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "checkpoint traversal must be rejected before publication");

            let alice_mcp = format!("Bearer {}", auth::pat::create(&pool, "checkpoint-alice", "checkpoint-mcp", None).await.unwrap().token);
            let bob_mcp = format!("Bearer {}", auth::pat::create(&pool, "checkpoint-bob", "checkpoint-mcp", None).await.unwrap().token);
            let session = mcp_initialize(&app).await;
            let created_mcp = mcp_call_tool(&app, &session, Some(&alice_mcp), "create_checkpoint", serde_json::json!({ "repo_id": repo_id.as_uuid(), "run_id": run_id, "task_id": task_id, "schema_version": 1, "manifest": { "next": "mcp-verify" }, "artifacts": [{ "path": "mcp.bin", "content_base64": "AP8B" }] })).await;
            assert!(created_mcp["result"]["structuredContent"]["id"].is_string(), "MCP checkpoint creation must succeed: {created_mcp}");
            let mcp_checkpoint_id = created_mcp["result"]["structuredContent"]["id"].as_str().unwrap();
            let denied_mcp = mcp_call_tool(&app, &session, Some(&bob_mcp), "get_checkpoint", serde_json::json!({ "repo_id": repo_id.as_uuid(), "checkpoint_id": mcp_checkpoint_id })).await;
            assert!(denied_mcp["result"]["isError"] == true || denied_mcp["error"].is_object(), "MCP must reject checkpoint reads without repository ACL: {denied_mcp}");

            let (status, resumed) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/agent-runs/{run_id}/checkpoints/{checkpoint_id}/resume"), serde_json::json!({})).await;
            assert_eq!(status, StatusCode::CREATED, "checkpoint resume must atomically create a new run: {resumed}");
            assert_eq!(resumed["parent_run_id"], run_id.to_string());
            assert_eq!(resumed["repository_change_id"], repository_change_id.to_string());
            assert_eq!(resumed["task_prompt"], "resume this checkpoint");
            assert_eq!(resumed["organization_id"].as_str(), Some(org_id.to_string().as_str()), "recovery dispatch needs the repository organization: {resumed}");
            let (continuation_mode, continuation_deployment): (String, Option<Uuid>) = sqlx::query_as("SELECT gateway_mode, deployment_catalog_entity_id FROM agent_run WHERE id = $1")
                .bind(Uuid::parse_str(resumed["run_id"].as_str().expect("continuation must return the new run id")).unwrap()).fetch_one(&pool).await.unwrap();
            assert_eq!(continuation_mode, "enforce", "the continuation inherits the interrupted run's gateway binding: {resumed}");
            assert_eq!(continuation_deployment, Some(deployment_id), "the continuation inherits the pinned deployment: {resumed}");
            let continuation_pack_id = resumed["context_pack_id"].as_str().expect("continuation must receive a context pack");
            let continuation_run_id = resumed["run_id"].as_str().expect("continuation must return the new run id");
            let (policy_version, risk_class, facts, decision): (String, String, serde_json::Value, serde_json::Value) = sqlx::query_as(
                "SELECT policy_version, risk_class, facts, decision FROM agent_run_policy_decision WHERE agent_run_id = $1",
            ).bind(Uuid::parse_str(continuation_run_id).unwrap()).fetch_one(&pool).await.expect("the continuation needs the parent's persisted risk boundary to write at all");
            assert_eq!((policy_version.as_str(), risk_class.as_str(), facts["task"].as_str(), decision["action"].as_str()), ("3", "MEDIUM", Some("checkpoint"), Some("allow")));
            let (status, continuation_pack) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/agent-runs/{continuation_run_id}/context-pack")).await;
            assert_eq!(status, StatusCode::OK, "continuation context pack must be readable: {continuation_pack}");
            assert_eq!(continuation_pack["id"].as_str(), Some(continuation_pack_id));
            assert_eq!(continuation_pack["manifest"]["kind"], "continuation");
            let serialized_pack = continuation_pack.to_string();
            assert!(serialized_pack.len() <= 32 * 1024, "continuation context pack must stay bounded");
            assert!(!serialized_pack.contains("grant_token") && !serialized_pack.contains("token_hash"), "continuation context pack must not contain credentials");
            let restored_branch = resumed["workspace"]["branch"].as_str().expect("resume must return the new workspace branch");
            let restored_commit = resumed["workspace"]["commit_sha"].as_str().expect("resume must return the restored commit");
            let restored_refs = state.git_backend.list_refs(repo_id).await.unwrap();
            assert_eq!(restored_refs.iter().find(|reference| reference.name == format!("refs/heads/{restored_branch}" )).map(|reference| reference.target.to_string()).as_deref(), Some(restored_commit), "resume must publish the restored branch atomically after claiming the task");
            let restored_bytes = state.git_backend.read_blob_at_path(repo_id, common::Oid::new(restored_commit.to_string()).unwrap(), "bin.dat").await.unwrap();
            assert_eq!(restored_bytes, Some(vec![0, 255, 1]), "the continuation workspace must contain the checkpoint artifact");
            let continuation_grant = resumed["grant_token"].as_str().expect("continuation must receive a new grant");
            let continuation_read = mcp_call_tool(&app, &session, Some(&format!("Bearer {continuation_grant}")), "get_checkpoint", serde_json::json!({ "repo_id": repo_id.as_uuid(), "checkpoint_id": checkpoint_id })).await;
            assert!(continuation_read["result"]["structuredContent"]["artifacts"].is_array(), "new run must recover its parent checkpoint: {continuation_read}");
            let late_old_grant = auth::pat::create_agent_scoped_for_run(&pool, "checkpoint-alice", "late-old-run", None, auth::pat::AgentScope::default(), run_id).await.unwrap();
            let fenced_write = mcp_call_tool(&app, &session, Some(&format!("Bearer {}", late_old_grant.token)), "create_checkpoint", serde_json::json!({ "repo_id": repo_id.as_uuid(), "run_id": run_id, "task_id": task_id, "schema_version": 1, "manifest": { "next": "stale" }, "artifacts": [{ "path": "stale.bin", "content_base64": "YQ==" }] })).await;
            assert!(fenced_write["result"]["isError"] == true || fenced_write["error"].is_object(), "a late write from the old fenced epoch must be rejected: {fenced_write}");
            let (status, second) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/agent-runs/{run_id}/checkpoints/{checkpoint_id}/resume"), serde_json::json!({})).await;
            assert_eq!(status, StatusCode::CONFLICT, "a second continuation must not create a second owner");
            assert_eq!(second["run_id"].as_str(), Some(continuation_run_id), "the conflict names the existing continuation for a managed recovery: {second}");
            assert!(second["grant_token"].as_str().is_some_and(|token| !token.is_empty()), "the existing continuation gets a fresh grant: {second}");
            assert_eq!(second["already_resumed"], true, "{second}");
            assert_eq!(second["organization_id"].as_str(), Some(org_id.to_string().as_str()), "the existing continuation keeps its organization for recovery dispatch: {second}");

            let race_task_id = Uuid::new_v4();
            let race_run_id = Uuid::new_v4();
            sqlx::query("INSERT INTO agent_task (id, repo_id, title, author_subject, repository_change_id) VALUES ($1, $2, 'checkpoint race', $3, $4)")
                .bind(race_task_id).bind(repo_id.as_uuid()).bind("checkpoint-alice").bind(repository_change_id).execute(&pool).await.unwrap();
            sqlx::query("INSERT INTO agent_run (id, repo_id, agent_task_id, repository_change_id, subject, token_kind, harness) VALUES ($1, $2, $3, $4, $5, 'human', 'checkpoint-race')")
                .bind(race_run_id).bind(repo_id.as_uuid()).bind(race_task_id).bind(repository_change_id).bind("checkpoint-alice").execute(&pool).await.unwrap();
            let (status, race_checkpoint) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/agent-runs/{race_run_id}/checkpoints"), serde_json::json!({ "task_id": race_task_id, "schema_version": 1, "manifest": { "task_prompt": "resume race checkpoint", "repository": { "source_sha": source_sha } }, "artifacts": [{ "path": "race.bin", "content_base64": "cmFjZQ==" }] })).await;
            assert_eq!(status, StatusCode::CREATED, "race fixture checkpoint must publish: {race_checkpoint}");
            let race_checkpoint_id = race_checkpoint["id"].as_str().unwrap().to_owned();
            let race_url = format!("/repos/{repo_id}/agent-runs/{race_run_id}/checkpoints/{race_checkpoint_id}/resume");
            let (first, second) = tokio::join!(
                post_json_as(&app, Some(&alice), &race_url, serde_json::json!({})),
                post_json_as(&app, Some(&alice), &race_url, serde_json::json!({})),
            );
            let race_statuses = [first.0, second.0];
            assert!(race_statuses.contains(&StatusCode::CREATED), "one concurrent resume must win: {race_statuses:?}");
            assert!(race_statuses.contains(&StatusCode::CONFLICT), "one concurrent resume must lose with conflict: {race_statuses:?}");
            let child_count: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_run WHERE parent_run_id = $1")
                .bind(race_run_id).fetch_one(&pool).await.unwrap();
            assert_eq!(child_count, 1, "concurrent resume must create exactly one child run");
        }
