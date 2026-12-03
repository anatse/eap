use super::*;

    /// 8a-7's own three real scenarios in one push: `1a-R1`/`S-27`
    /// (a readable binding renders with its real repo name and a working
    /// link), `1a-R2`/`S-27` (an unreadable binding's own repo name and
    /// path never leak, but the element -- and the fact that it has *a*
    /// binding at all -- stays, per plan §8.10), and `1a-R3`/`S-26` (the
    /// whole model 403s without project read; shape is visible with
    /// project read *alone*, i.e. even before either binding's own
    /// per-repo check is reached).
    #[tokio::test]
    async fn architecture_read_route_applies_the_three_tier_visibility_rule() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();

        let (org_id, _disk_path, _address) = create_test_repo_in_new_org(&state).await;
        let suffix = Uuid::new_v4().simple().to_string();
        let source_repo = create_repo_in_org(&state, org_id, &format!("source-{suffix}")).await;
        let visible_repo = create_repo_in_org(&state, org_id, &format!("visible-{suffix}")).await;
        let hidden_repo = create_repo_in_org(&state, org_id, &format!("hidden-{suffix}")).await;
        let visible_repo_path = state.metadata.get_repository(visible_repo).await.unwrap().path.to_string();
        let hidden_repo_path = state.metadata.get_repository(hidden_repo).await.unwrap().path.to_string();

        let model = architecture::Model {
            elements: vec![architecture::Element {
                stable_id: Some("ARCH-BILLING".to_string()),
                name: "Billing".to_string(),
                kind: architecture::ElementKind::Container,
                parent: None,
                bindings: vec![
                    architecture::Binding { repo: visible_repo_path.clone(), path_glob: Some("src/**".to_string()) },
                    architecture::Binding { repo: hidden_repo_path.clone(), path_glob: Some("secret/**".to_string()) },
                ],
            }],
            relations: vec![],
            environments: vec![],
        };
        state.architecture.replace_model(source_repo, Some(org_id.as_uuid()), "deadbeef", &model).await.unwrap();

        // alice: project (org) read, plus an explicit repo-scoped deny on
        // `hidden_repo` overriding her own inherited allow from that same
        // org grant.
        let alice = authenticated_as(&pool, "alice").await;
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Reader, metadata::Effect::Allow).await;
        bind_repo_and_invalidate(&state, org_id, hidden_repo, "alice", metadata::Role::Reader, metadata::Effect::Deny).await;

        let app = build_app(state);
        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{source_repo}/architecture")).await;
        assert_eq!(status, StatusCode::OK, "body: {body}");

        let elements = body["elements"].as_array().unwrap();
        assert_eq!(elements.len(), 1, "shape is visible with project read alone -- S-26");
        assert_eq!(elements[0]["stable_id"], "ARCH-BILLING", "the REST projection must expose the external join key");
        assert_eq!(elements[0]["name"], "Billing");
        let bindings = elements[0]["bindings"].as_array().unwrap();
        assert_eq!(bindings.len(), 2, "both bindings still appear as rows -- an element's own binding count is not itself hidden");

        let visible = bindings.iter().find(|b| b["repo"] == visible_repo_path).expect("the readable binding must show its real repo name -- 1a-R1");
        assert_eq!(visible["visible"], true);
        assert_eq!(visible["path_glob"], "src/**");

        let hidden = bindings.iter().find(|b| b["visible"] == false).expect("the unreadable binding must still be present, just redacted -- 1a-R2/S-27");
        assert!(hidden["repo"].is_null(), "the repo name itself must not leak: {hidden}");
        assert!(hidden["path_glob"].is_null(), "{hidden}");

        // bob: authenticated, but no binding anywhere in `org_id` at all.
        let bob = authenticated_as(&pool, "bob").await;
        let (status, body) = get_json_as(&app, Some(&bob), &format!("/repos/{source_repo}/architecture")).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "a caller without read on the project must be refused the whole model -- 1a-R3: {body}");
    }

    /// Task 8b: the architecture read route's own `diagram` field is a
    /// real `architecture::render_diagram(&stored.model)` call, not a
    /// second, independently-derived model — proven by checking the
    /// mermaid source actually names the one real element, and that its
    /// one real node's own `element_name` matches `elements[0].name`
    /// exactly (the join key the frontend uses to scroll a clicked node
    /// to its own details).
    #[tokio::test]
    async fn architecture_read_route_includes_a_real_diagram_rendered_from_the_same_model() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let (repo_id, _disk_path) = create_test_repo(&state, &format!("diagram-repo-{}", Uuid::new_v4().simple())).await;
        let alice = authenticated_as(&state.db_pool, "alice").await;

        let model = architecture::Model {
            elements: vec![architecture::Element { stable_id: None, name: "Billing".to_string(), kind: architecture::ElementKind::Container, parent: None, bindings: vec![] }],
            relations: vec![],
            environments: vec![],
        };
        state.architecture.replace_model(repo_id, None, "deadbeef", &model).await.unwrap();

        let app = build_app(state);
        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/architecture")).await;
        assert_eq!(status, StatusCode::OK, "{body}");

        let diagram = &body["diagram"];
        assert!(diagram["mermaid_source"].as_str().unwrap().contains("Billing"), "{diagram}");
        let nodes = diagram["nodes"].as_array().unwrap();
        assert_eq!(nodes.len(), 1, "{diagram}");
        assert_eq!(nodes[0]["element_name"], "Billing");
        assert_eq!(nodes[0]["href"], format!("#arch-node-{}", nodes[0]["id"].as_str().unwrap()));
    }

    /// Real user feedback on the live architecture UI: `environments:`
    /// declared stands were invisible -- a name with no visible
    /// content, sources that "look like dead links." A same-repo
    /// source (the common case, and the only kind an `architecture.yaml`
    /// declares without an explicit `repo:`) must show up real and
    /// editable.
    #[tokio::test]
    async fn architecture_read_route_lists_a_same_repo_environments_sources_as_editable() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let (org_id, ..) = create_test_repo_in_new_org(&state).await;
        let repo_id = create_repo_in_org(&state, org_id, &format!("svc-{}", Uuid::new_v4().simple())).await;
        let alice = authenticated_as(&state.db_pool, "alice").await;
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Reader, metadata::Effect::Allow).await;

        state.architecture.replace_model(repo_id, Some(org_id.as_uuid()), "deadbeef", &architecture::Model::default()).await.unwrap();
        let env_id = state.architecture.ensure_environment(org_id.as_uuid(), "prod").await.unwrap();
        let source = architecture::NewEnvironmentSource {
            repo_id: None,
            git_ref: None,
            path: "deploy/prod.conf".to_string(),
            overlay: None,
            dialect: "properties".to_string(),
            layer_index: 0,
            source_ref: "repo:sha:deploy/prod.conf".to_string(),
            content_digest: "digest".to_string(),
        };
        state.architecture.replace_environment_sources(env_id, repo_id, &[source]).await.unwrap();

        let app = build_app(state);
        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/architecture")).await;
        assert_eq!(status, StatusCode::OK, "{body}");

        let environments = body["environments"].as_array().unwrap();
        assert_eq!(environments.len(), 1, "{body}");
        assert_eq!(environments[0]["name"], "prod");
        let sources = environments[0]["sources"].as_array().unwrap();
        assert_eq!(sources.len(), 1, "{sources:?}");
        assert_eq!(sources[0]["path"], "deploy/prod.conf");
        assert_eq!(sources[0]["dialect"], "properties");
        assert_eq!(sources[0]["repo"], serde_json::Value::Null, "a same-repo source must not name a repo -- it's implicitly this one");
        assert_eq!(sources[0]["visible"], true);
        assert_eq!(sources[0]["editable"], true);
    }

    /// A cross-repo source is gated by the identical `read`-on-target-
    /// repo rule an element binding already uses -- proven both
    /// directions with the same three-repo-org fixture shape
    /// `1a-R1`/`1a-R2`/`8d-4f`/`8f-3` already established. Never
    /// editable from this route regardless of visibility (v1's own
    /// real, named scope boundary).
    #[tokio::test]
    async fn architecture_read_route_gates_a_cross_repo_environment_source_by_visibility() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let suffix = Uuid::new_v4().simple().to_string();
        let (org_id, ..) = create_test_repo_in_new_org(&state).await;
        let source_repo = create_repo_in_org(&state, org_id, &format!("source-{suffix}")).await;
        let hidden_repo = create_repo_in_org(&state, org_id, &format!("hidden-{suffix}")).await;

        state.architecture.replace_model(source_repo, Some(org_id.as_uuid()), "deadbeef", &architecture::Model::default()).await.unwrap();
        let env_id = state.architecture.ensure_environment(org_id.as_uuid(), "prod").await.unwrap();
        let source = architecture::NewEnvironmentSource {
            repo_id: Some(hidden_repo),
            git_ref: None,
            path: "deploy/prod.conf".to_string(),
            overlay: None,
            dialect: "properties".to_string(),
            layer_index: 0,
            source_ref: "repo:sha:deploy/prod.conf".to_string(),
            content_digest: "digest".to_string(),
        };
        state.architecture.replace_environment_sources(env_id, source_repo, &[source]).await.unwrap();

        let alice = authenticated_as(&pool, "alice").await;
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Reader, metadata::Effect::Allow).await;
        bind_repo_and_invalidate(&state, org_id, hidden_repo, "alice", metadata::Role::Reader, metadata::Effect::Deny).await;

        let bob = authenticated_as(&pool, "bob").await;
        bind_and_invalidate(&state, org_id, "bob", metadata::Role::Reader, metadata::Effect::Allow).await;

        let app = build_app(state);

        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{source_repo}/architecture")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let alice_source = &body["environments"][0]["sources"][0];
        assert_eq!(alice_source["visible"], false, "{body}");
        assert_eq!(alice_source["editable"], false);
        assert_eq!(alice_source["repo"], serde_json::Value::Null, "the target repo's own name must not leak: {alice_source}");
        assert_eq!(alice_source["path"], "deploy/prod.conf", "the fact of a declared source survives, same as an element binding's own visibility rule");

        let (status, body) = get_json_as(&app, Some(&bob), &format!("/repos/{source_repo}/architecture")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let bob_source = &body["environments"][0]["sources"][0];
        assert_eq!(bob_source["visible"], true, "{body}");
        assert_eq!(bob_source["editable"], false, "a cross-repo source is never editable from this route, even when visible");
        assert!(bob_source["repo"].as_str().is_some(), "a caller who can read the target repo must see its real name: {bob_source}");
    }

    /// `3-C8`/plan §A8: the same three-repo visibility fixture
    /// [`architecture_read_route_applies_the_three_tier_visibility_rule`]
    /// already established, applied this time to a real
    /// `architecture/conformance` finding read back through
    /// `check_runs.rs::list_check_runs` — `Billing` bound to a readable
    /// repo, `Ledger` bound to one the caller cannot read, and a single
    /// real L2 finding naming both. Proven both directions: `alice`
    /// (denied `hidden_repo`) never sees it; `bob` (no deny anywhere)
    /// does — the same "prove the redaction isn't just eating everything"
    /// discipline `1a-R1`/`1a-R2` already apply to the plain model read.
    #[tokio::test]
    async fn a_finding_on_an_element_the_caller_cannot_read_is_omitted_from_the_response() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let suffix = Uuid::new_v4().simple().to_string();

        let (org_id, ..) = create_test_repo_in_new_org(&state).await;
        let source_repo = create_repo_in_org(&state, org_id, &format!("source-{suffix}")).await;
        let visible_repo = create_repo_in_org(&state, org_id, &format!("visible-{suffix}")).await;
        let hidden_repo = create_repo_in_org(&state, org_id, &format!("hidden-{suffix}")).await;
        let visible_repo_path = state.metadata.get_repository(visible_repo).await.unwrap().path.to_string();
        let hidden_repo_path = state.metadata.get_repository(hidden_repo).await.unwrap().path.to_string();

        let yaml = format!(
            "elements:\n  - name: Billing\n    kind: component\n    bindings:\n      - repo: \"{visible_repo_path}\"\n  - name: Ledger\n    kind: component\n    bindings:\n      - repo: \"{hidden_repo_path}\"\nenvironments:\n  - name: prod\n    inventory_path: deploy/prod.yaml\n"
        );
        let model = architecture::parse(&yaml).unwrap();

        let source_disk_path = state.storage.repo_dir(source_repo);
        let work_dir = tempfile::tempdir().unwrap();
        let work = work_dir.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], work).await;
        run_git(&["config", "user.email", "test@example.com"], work).await;
        run_git(&["config", "user.name", "Test"], work).await;
        std::fs::write(work_dir.path().join("architecture.yaml"), &yaml).unwrap();
        run_git(&["add", "architecture.yaml"], work).await;
        run_git(&["commit", "-m", "declare Billing and Ledger, bound to two other repos"], work).await;
        run_git(&["push", source_disk_path.to_str().unwrap(), "main"], work).await;
        let output = tokio::process::Command::new("git").args(["rev-parse", "HEAD"]).current_dir(work).output().await.unwrap();
        let sha = String::from_utf8_lossy(&output.stdout).trim().to_string();

        state.architecture.replace_model(source_repo, Some(org_id.as_uuid()), &sha, &model).await.unwrap();
        let prod_env = state.architecture.ensure_environment(org_id.as_uuid(), "prod").await.unwrap();
        let entries = vec![
            architecture::InventoryEntry { element: "Billing".to_string(), address: Some("svc:1".to_string()), version: None, references: vec![] },
            architecture::InventoryEntry { element: "Ledger".to_string(), address: None, version: None, references: vec!["svc:1".to_string()] },
        ];
        state.architecture.replace_deployment_units(source_repo, prod_env, &entries, "ref", "digest").await.unwrap();

        let deps = crate::architecture_conformance::ConformanceDeps {
            git_backend: state.git_backend.clone(),
            metadata: state.metadata.clone(),
            architecture: state.architecture.clone(),
            code_intel: state.code_intel.clone(),
            check_runs: state.check_runs.clone(),
        };
        let oid = common::Oid::new(sha.clone()).unwrap();
        let check_run = crate::architecture_conformance::run_and_publish(&deps, source_repo, &oid).await.unwrap();
        assert_eq!(
            check_run.details["l2"]["findings"].as_array().unwrap().len(),
            1,
            "sanity: the fixture must produce exactly one real finding naming Ledger: {:?}",
            check_run.details
        );

        let alice = authenticated_as(&pool, "alice").await;
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Reader, metadata::Effect::Allow).await;
        bind_repo_and_invalidate(&state, org_id, hidden_repo, "alice", metadata::Role::Reader, metadata::Effect::Deny).await;

        let bob = authenticated_as(&pool, "bob").await;
        bind_and_invalidate(&state, org_id, "bob", metadata::Role::Reader, metadata::Effect::Allow).await;

        let app = build_app(state);

        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{source_repo}/commits/{sha}/check-runs")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let alice_check = body.as_array().unwrap().iter().find(|c| c["context"] == "architecture/conformance").expect("the check run itself must still be listed");
        assert_eq!(
            alice_check["details_json"]["l2"]["findings"].as_array().unwrap().len(),
            0,
            "a finding naming an element bound only to an unreadable repo must be omitted, not just its own repo name: {alice_check}"
        );

        let (status, body) = get_json_as(&app, Some(&bob), &format!("/repos/{source_repo}/commits/{sha}/check-runs")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let bob_check = body.as_array().unwrap().iter().find(|c| c["context"] == "architecture/conformance").unwrap();
        assert_eq!(
            bob_check["details_json"]["l2"]["findings"].as_array().unwrap().len(),
            1,
            "a caller who can read every element's own bound repo must still see the real finding -- redaction must not eat everything indiscriminately: {bob_check}"
        );
    }

    /// `8f-3`'s own sibling to the L2 visibility test above, for an
    /// identity finding instead: a two-layer `prod` stand where the
    /// *lower* layer's own source lives in an unreadable repo -- alice
    /// (denied that repo) must not see the finding at all, even though
    /// it also names a *readable* repo's own source; bob (no deny
    /// anywhere) must still see it, proving redaction isn't eating
    /// everything indiscriminately.
    #[tokio::test]
    async fn an_identity_finding_naming_an_unreadable_source_repo_is_omitted_from_the_response() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let suffix = Uuid::new_v4().simple().to_string();

        let (org_id, ..) = create_test_repo_in_new_org(&state).await;
        let source_repo = create_repo_in_org(&state, org_id, &format!("source-{suffix}")).await;
        let visible_repo = create_repo_in_org(&state, org_id, &format!("visible-{suffix}")).await;
        let hidden_repo = create_repo_in_org(&state, org_id, &format!("hidden-{suffix}")).await;

        let yaml = "environments:\n  - name: prod\n    inventory_path: deploy/prod.yaml\n";
        let model = architecture::parse(yaml).unwrap();

        let source_disk_path = state.storage.repo_dir(source_repo);
        let work_dir = tempfile::tempdir().unwrap();
        let work = work_dir.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], work).await;
        run_git(&["config", "user.email", "test@example.com"], work).await;
        run_git(&["config", "user.name", "Test"], work).await;
        std::fs::write(work_dir.path().join("architecture.yaml"), yaml).unwrap();
        run_git(&["add", "architecture.yaml"], work).await;
        run_git(&["commit", "-m", "declare prod"], work).await;
        run_git(&["push", source_disk_path.to_str().unwrap(), "main"], work).await;
        let output = tokio::process::Command::new("git").args(["rev-parse", "HEAD"]).current_dir(work).output().await.unwrap();
        let sha = String::from_utf8_lossy(&output.stdout).trim().to_string();

        state.architecture.replace_model(source_repo, Some(org_id.as_uuid()), &sha, &model).await.unwrap();
        let env_id = state.architecture.ensure_environment(org_id.as_uuid(), "prod").await.unwrap();
        let new_source = |repo: common::RepoId, path: &str, layer_index: i32| architecture::NewEnvironmentSource {
            repo_id: Some(repo),
            git_ref: None,
            path: path.to_string(),
            overlay: None,
            dialect: "properties".to_string(),
            layer_index,
            source_ref: format!("repo:sha:{path}"),
            content_digest: "digest".to_string(),
        };
        let source_ids = state
            .architecture
            .replace_environment_sources(env_id, source_repo, &[new_source(hidden_repo, "deploy/defaults", 0), new_source(visible_repo, "deploy/prod", 1)])
            .await
            .unwrap();
        state
            .architecture
            .insert_config_keys(
                source_repo,
                env_id,
                &[
                    architecture::NewConfigKey { source_id: source_ids[0], element: None, key: "a".to_string(), value_digest: "d1".to_string(), layer_index: 0 },
                    architecture::NewConfigKey { source_id: source_ids[0], element: None, key: "b".to_string(), value_digest: "d2".to_string(), layer_index: 0 },
                    architecture::NewConfigKey { source_id: source_ids[1], element: None, key: "b".to_string(), value_digest: "d2".to_string(), layer_index: 1 },
                ],
            )
            .await
            .unwrap();

        let deps = crate::architecture_conformance::ConformanceDeps {
            git_backend: state.git_backend.clone(),
            metadata: state.metadata.clone(),
            architecture: state.architecture.clone(),
            code_intel: state.code_intel.clone(),
            check_runs: state.check_runs.clone(),
        };
        let oid = common::Oid::new(sha.clone()).unwrap();
        let check_run = crate::architecture_conformance::run_and_publish(&deps, source_repo, &oid).await.unwrap();
        assert_eq!(
            check_run.details["identity"]["findings"].as_array().unwrap().len(),
            1,
            "sanity: the fixture must produce exactly one real missing-key finding: {:?}",
            check_run.details
        );

        let alice = authenticated_as(&pool, "alice").await;
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Reader, metadata::Effect::Allow).await;
        bind_repo_and_invalidate(&state, org_id, hidden_repo, "alice", metadata::Role::Reader, metadata::Effect::Deny).await;

        let bob = authenticated_as(&pool, "bob").await;
        bind_and_invalidate(&state, org_id, "bob", metadata::Role::Reader, metadata::Effect::Allow).await;

        let app = build_app(state);

        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{source_repo}/commits/{sha}/check-runs")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let alice_check = body.as_array().unwrap().iter().find(|c| c["context"] == "architecture/conformance").expect("the check run itself must still be listed");
        assert_eq!(
            alice_check["details_json"]["identity"]["findings"].as_array().unwrap().len(),
            0,
            "a finding naming a source in an unreadable repo must be omitted: {alice_check}"
        );

        let (status, body) = get_json_as(&app, Some(&bob), &format!("/repos/{source_repo}/commits/{sha}/check-runs")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let bob_check = body.as_array().unwrap().iter().find(|c| c["context"] == "architecture/conformance").unwrap();
        assert_eq!(
            bob_check["details_json"]["identity"]["findings"].as_array().unwrap().len(),
            1,
            "a caller who can read every referenced source's own repo must still see the real finding: {bob_check}"
        );
    }

    /// `S-28`: "the rule is new, the mechanism is old" -- tier 3 (plan
    /// §2.2's deployment row) reuses the exact same per-repository
    /// `enforce` call tier 2 already does, just aggregated with "at least
    /// one" instead of "this one specific repository". No route surfaces
    /// deployment data yet (`deployment_unit` isn't built until `8c`), so
    /// this exercises `any_repo_readable` directly rather than through a
    /// live endpoint -- the mechanism is real and tested now, its first
    /// caller is later.
    #[tokio::test]
    async fn any_repo_readable_is_true_iff_at_least_one_bound_repo_is_readable() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let (org_id, _disk_path, _address) = create_test_repo_in_new_org(&state).await;
        let suffix = Uuid::new_v4().simple().to_string();
        let readable_repo = create_repo_in_org(&state, org_id, &format!("readable-{suffix}")).await;
        let unreadable_repo = create_repo_in_org(&state, org_id, &format!("unreadable-{suffix}")).await;

        let alice = authenticated_as(&pool, "alice").await;
        bind_repo_and_invalidate(&state, org_id, readable_repo, "alice", metadata::Role::Reader, metadata::Effect::Allow).await;

        let mut headers = axum::http::HeaderMap::new();
        headers.insert(axum::http::header::AUTHORIZATION, alice.parse().unwrap());
        let claims = authn::authenticate(&state, &headers).await.expect("alice's own PAT should authenticate");
        assert!(
            architecture_api::any_repo_readable(&state, &claims, &[unreadable_repo, readable_repo]).await,
            "at least one of the two repos is readable, so the whole check must succeed"
        );
        assert!(
            !architecture_api::any_repo_readable(&state, &claims, &[unreadable_repo]).await,
            "none of the repos in this set are readable, so the check must fail"
        );
    }

    // ------------------------------------------------------------------
    // Task 8d-3 — `POST /repos/{id}/commits/{sha}/code-index`.
    // ------------------------------------------------------------------

    fn fixture_scip_bytes() -> Vec<u8> {
        use protobuf::Message;
        use scip::types::{Document, Index, Occurrence as ScipOccurrence, SymbolInformation, SymbolRole};
        let mut occ = ScipOccurrence::new();
        occ.range = vec![1, 0, 1];
        occ.symbol = "test-fixture cargo code-index 0.0.0 Widget#".to_string();
        occ.symbol_roles = SymbolRole::Definition as i32;
        let mut symbol_info = SymbolInformation::new();
        symbol_info.symbol = occ.symbol.clone();
        symbol_info.display_name = "Widget".to_string();
        let mut doc = Document::new();
        doc.relative_path = "src/lib.rs".to_string();
        doc.occurrences = vec![occ];
        doc.symbols = vec![symbol_info];
        let mut index = Index::new();
        index.documents = vec![doc];
        index.write_to_bytes().expect("a freshly built Index should always serialize")
    }

    fn gzip_bytes(raw: &[u8]) -> Vec<u8> {
        use flate2::write::GzEncoder;
        use flate2::Compression;
        use std::io::Write;
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(raw).unwrap();
        encoder.finish().unwrap()
    }

    async fn post_bytes_as(app: &Router, auth: Option<&str>, uri: &str, body: Vec<u8>) -> (StatusCode, Vec<u8>) {
        let mut builder = Request::builder().method("POST").uri(uri).header("content-type", "application/gzip");
        if let Some(auth) = auth {
            builder = builder.header("authorization", auth);
        }
        let response = app.clone().oneshot(builder.body(Body::from(body)).unwrap()).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, bytes.to_vec())
    }

    /// A repo with one real commit, over git's local transport — the
    /// same `seed_bare_repo`-style fixture, but this row's own tests
    /// need the resulting commit sha back, which that helper doesn't
    /// return.
    async fn create_repo_with_one_commit(state: &AppState) -> (RepoId, String) {
        let (repo_id, bare_path) = create_test_repo(state, &format!("code-index-{}", Uuid::new_v4().simple())).await;
        let work_dir = tempfile::tempdir().unwrap();
        let dir = work_dir.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], dir).await;
        run_git(&["config", "user.email", "test@example.com"], dir).await;
        run_git(&["config", "user.name", "Test"], dir).await;
        std::fs::write(work_dir.path().join("lib.rs"), b"fn widget() {}\n").unwrap();
        run_git(&["add", "lib.rs"], dir).await;
        run_git(&["commit", "-m", "c1"], dir).await;
        run_git(&["push", bare_path.to_str().unwrap(), "main"], dir).await;
        let sha = rev_parse(dir, "main").await;
        (repo_id, sha)
    }

    /// `3-S1`: the happy path — a real write-scoped PAT uploads a
    /// gzipped real SCIP index and it becomes queryable through
    /// `find_occurrences`, the same read this route's own write feeds.
    #[tokio::test]
    async fn a_ci_caller_with_a_write_pat_can_upload_a_gzipped_scip_index_and_it_becomes_queryable() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let (repo_id, sha) = create_repo_with_one_commit(&state).await;

        let alice = authenticated_as(&pool, "alice").await;
        // `authenticated_as` mints a PAT with no repo scope at all --
        // this org-less repo's own `AllowedUnscoped` default (any
        // authenticated caller) is what actually grants write here, the
        // same Phase-0 posture every other org-less-repo test in this
        // file already relies on.
        let app = build_app(state.clone());
        let (status, body) = post_bytes_as(&app, Some(&alice), &format!("/repos/{repo_id}/commits/{sha}/code-index"), gzip_bytes(&fixture_scip_bytes())).await;
        assert_eq!(status, StatusCode::OK, "body: {}", String::from_utf8_lossy(&body));

        let found = state.code_intel.find_occurrences(repo_id, "Widget", false).await.unwrap();
        assert_eq!(found.len(), 1, "the uploaded index must be queryable through the same store a real CI upload feeds");
    }

    /// `3-S2`/`S-5`: an index whose *compressed* body exceeds this
    /// route's own `DefaultBodyLimit` override is rejected with `413`,
    /// never silently truncated and accepted as a real (partial) index.
    #[tokio::test]
    async fn an_index_over_the_body_limit_is_rejected_with_413_not_a_truncated_index() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let (repo_id, sha) = create_repo_with_one_commit(&state).await;
        let alice = authenticated_as(&pool, "alice").await;
        let app = build_app(state);

        // Genuinely incompressible-ish random-looking bytes past the
        // route's own compressed-body ceiling -- not a claim about the
        // *uncompressed* size (this is axum's own `DefaultBodyLimit`
        // rejecting the request body itself, before the handler, let
        // alone `decompress_gzip_with_limit`, ever runs).
        let oversized: Vec<u8> = (0..(code_index::MAX_COMPRESSED_BODY_BYTES + 1024)).map(|i| (i % 251) as u8).collect();
        let (status, _) = post_bytes_as(&app, Some(&alice), &format!("/repos/{repo_id}/commits/{sha}/code-index"), oversized).await;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "an oversized body must be refused outright, not truncated and processed");
    }

    /// `3-S3`: the same repo-write control a check-run publish already
    /// gets — a caller with no standing on this specific repo is 403.
    #[tokio::test]
    async fn uploading_an_index_for_a_repo_the_caller_cannot_write_is_403() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let (org_id, _disk_path, _address) = create_test_repo_in_new_org(&state).await;
        let suffix = Uuid::new_v4().simple().to_string();
        let repo_id = create_repo_in_org(&state, org_id, &format!("no-write-{suffix}")).await;
        // Reader, not Write -- deliberately the wrong side of the line
        // this route needs.
        let bob = authenticated_as(&pool, "bob").await;
        bind_repo_and_invalidate(&state, org_id, repo_id, "bob", metadata::Role::Reader, metadata::Effect::Allow).await;
        let app = build_app(state);

        let (status, _) = post_bytes_as(&app, Some(&bob), &format!("/repos/{repo_id}/commits/{}/code-index", "0".repeat(40)), gzip_bytes(&fixture_scip_bytes())).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    /// `3-S4`: a corrupt payload is a `400`, and the previous good index
    /// survives it untouched.
    #[tokio::test]
    async fn a_corrupt_protobuf_payload_is_a_400_and_leaves_the_previous_index_intact() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let (repo_id, sha) = create_repo_with_one_commit(&state).await;
        let alice = authenticated_as(&pool, "alice").await;
        let app = build_app(state.clone());

        let (status, _) = post_bytes_as(&app, Some(&alice), &format!("/repos/{repo_id}/commits/{sha}/code-index"), gzip_bytes(&fixture_scip_bytes())).await;
        assert_eq!(status, StatusCode::OK);

        let (status, body) = post_bytes_as(&app, Some(&alice), &format!("/repos/{repo_id}/commits/{sha}/code-index"), gzip_bytes(b"this is not a scip protobuf message")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "body: {}", String::from_utf8_lossy(&body));

        let found = state.code_intel.find_occurrences(repo_id, "Widget", false).await.unwrap();
        assert_eq!(found.len(), 1, "a corrupt upload must not wipe the previous good index");
    }

    /// `3-S5`: re-uploading the same commit replaces the index
    /// atomically — `index_scip_bytes`'s own delete-then-insert
    /// transaction, exercised here through the real route rather than
    /// only at `crates/intelligence`'s own level.
    #[tokio::test]
    async fn re_uploading_the_same_commit_replaces_the_index_atomically() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let (repo_id, sha) = create_repo_with_one_commit(&state).await;
        let alice = authenticated_as(&pool, "alice").await;
        let app = build_app(state.clone());

        for _ in 0..2 {
            let (status, body) = post_bytes_as(&app, Some(&alice), &format!("/repos/{repo_id}/commits/{sha}/code-index"), gzip_bytes(&fixture_scip_bytes())).await;
            assert_eq!(status, StatusCode::OK, "body: {}", String::from_utf8_lossy(&body));
        }

        let found = state.code_intel.find_occurrences(repo_id, "Widget", false).await.unwrap();
        assert_eq!(found.len(), 1, "re-uploading the identical index for the same commit must not duplicate rows");
    }

    /// `S-14`, plan §10.6: the uploader's own subject and token kind are
    /// recorded — checked directly against `agent_provenance`, the same
    /// `db_inspection_*`-style direct-query proof this file's other
    /// provenance-adjacent tests already use.
    #[tokio::test]
    async fn an_uploaded_index_records_its_uploader_subject_and_token_kind() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let (repo_id, sha) = create_repo_with_one_commit(&state).await;
        let alice = authenticated_as(&pool, "alice").await;
        let app = build_app(state);

        let (status, _) = post_bytes_as(&app, Some(&alice), &format!("/repos/{repo_id}/commits/{sha}/code-index"), gzip_bytes(&fixture_scip_bytes())).await;
        assert_eq!(status, StatusCode::OK);

        let row: (String, String) = sqlx::query_as("SELECT subject, token_kind FROM agent_provenance WHERE repo_id = $1 AND action = 'upload_code_index'")
            .bind(repo_id.as_uuid())
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(row.0, "alice");
        assert_eq!(row.1, "human", "a Basic-auth PAT minted with no agent scope must record as human, not agent");
    }

    /// `S-15`, plan §10.6: an index for a sha that doesn't exist in this
    /// repository is rejected outright, never silently accepted and
    /// attributed to a commit that was never actually pushed.
    #[tokio::test]
    async fn an_index_for_a_sha_that_does_not_exist_in_the_repo_is_rejected() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let (repo_id, _real_sha) = create_repo_with_one_commit(&state).await;
        let alice = authenticated_as(&pool, "alice").await;
        let app = build_app(state);

        let never_pushed_sha = "f".repeat(40);
        let (status, _) = post_bytes_as(&app, Some(&alice), &format!("/repos/{repo_id}/commits/{never_pushed_sha}/code-index"), gzip_bytes(&fixture_scip_bytes())).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
