use super::*;

    /// Pushes a real, tiny, dependency-free Rust crate -- standalone
    /// (no workspace `Cargo.toml`) so a real `rust-analyzer scip` run
    /// against the exported checkout doesn't need to resolve this whole
    /// project's own workspace graph, confirmed fast (~2s) by hand before
    /// writing this fixture.
    async fn seed_rust_fixture_repo(bare_repo_path: &std::path::Path) {
        let work_dir = tempfile::tempdir().unwrap();
        let dir = work_dir.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], dir).await;
        run_git(&["config", "user.email", "test@example.com"], dir).await;
        run_git(&["config", "user.name", "Test"], dir).await;
        std::fs::write(work_dir.path().join("Cargo.toml"), "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n").unwrap();
        std::fs::create_dir_all(work_dir.path().join("src")).unwrap();
        std::fs::write(
            work_dir.path().join("src").join("lib.rs"),
            "pub struct Widget {\n    pub id: u64,\n}\n\npub fn make_widget(id: u64) -> Widget {\n    Widget { id }\n}\n\npub fn use_widget() {\n    let w = make_widget(42);\n    println!(\"{}\", w.id);\n}\n",
        )
        .unwrap();
        run_git(&["add", "-A"], dir).await;
        run_git(&["commit", "-m", "seed rust fixture"], dir).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "main"], dir).await;
    }

    /// 7B, first slice (2026-08-16): the Code Intelligence Graph proven
    /// end to end -- a real `rust-analyzer scip` subprocess run over a
    /// real checkout (`GitBackend::export_worktree`), the real `.scip`
    /// bytes parsed and stored, then queried back through MCP. The one
    /// external-tool integration this whole session hasn't proven yet,
    /// so this test's real point is that the full chain (checkout →
    /// rust-analyzer → parse → store → query) actually works together,
    /// not just that each piece has its own unit tests.
    #[tokio::test]
    async fn mcp_index_repository_and_find_code_references_tools_work_end_to_end() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "MCP Intel Org", common::OrgSlug::new(format!("mcp_intel_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "mcp-intel-agent", metadata::Role::Reader, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("mcp-intel-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();
        seed_rust_fixture_repo(&state.storage.repo_dir(repo_id)).await;

        let unreadable_org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(unreadable_org_id, None, "MCP Intel Other Org", common::OrgSlug::new(format!("mcp_intel_other_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        let unreadable_repo_id = RepoId::generate();
        state.git_backend.create_repo(unreadable_repo_id).await.unwrap();
        state
            .metadata
            .create_repository(unreadable_repo_id, common::RepoPath::new(format!("mcp-intel-unreadable-{}", Uuid::new_v4().simple())).unwrap(), Some(unreadable_org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();

        let agent_token = auth::pat::create_agent(&pool, "mcp-intel-agent", "intel agent", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let app = build_app(state);

        let session_id = mcp_initialize(&app).await;
        let indexed = mcp_call_tool(&app, &session_id, Some(&bearer), "index_repository", serde_json::json!({ "repo_id": repo_id.as_uuid() })).await;
        let structured = &indexed["result"]["structuredContent"];
        let occurrences_indexed = structured["occurrences_indexed"].as_u64().unwrap_or_else(|| panic!("expected occurrences_indexed, got {indexed}"));
        assert!(occurrences_indexed > 0, "a real rust-analyzer run over a real crate should index at least some occurrences, got {indexed}");

        let session_id = mcp_initialize(&app).await;
        let refs = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "find_code_references",
            serde_json::json!({ "repo_id": repo_id.as_uuid(), "query": "make_widget" }),
        )
        .await;
        let occurrences = refs["result"]["structuredContent"]["occurrences"].as_array().unwrap_or_else(|| panic!("expected an occurrences array, got {refs}"));
        assert!(occurrences.len() >= 2, "expected at least the definition and the one call site of make_widget, got {refs}");
        assert!(occurrences.iter().any(|o| o["is_definition"] == serde_json::json!(true)), "expected a real definition occurrence, got {refs}");
        assert!(occurrences.iter().any(|o| o["is_definition"] == serde_json::json!(false)), "expected a real reference (call-site) occurrence, got {refs}");
        assert!(occurrences.iter().all(|o| o["relative_path"] == serde_json::json!("src/lib.rs")), "got {refs}");

        // definitions_only really narrows the result.
        let session_id = mcp_initialize(&app).await;
        let defs_only = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "find_code_references",
            serde_json::json!({ "repo_id": repo_id.as_uuid(), "query": "make_widget", "only_definitions": true }),
        )
        .await;
        let defs_occurrences = defs_only["result"]["structuredContent"]["occurrences"].as_array().unwrap();
        assert!(defs_occurrences.iter().all(|o| o["is_definition"] == serde_json::json!(true)), "got {defs_only}");
        assert!(defs_occurrences.len() < occurrences.len(), "only_definitions should return strictly fewer rows than the unfiltered query");

        // ACL-filtered: indexing a repo the agent cannot read must be
        // rejected -- not silently indexed and made queryable.
        let session_id = mcp_initialize(&app).await;
        let denied = mcp_call_tool(&app, &session_id, Some(&bearer), "index_repository", serde_json::json!({ "repo_id": unreadable_repo_id.as_uuid() })).await;
        let denied_is_error = denied["error"].is_object() || denied["result"]["isError"] == serde_json::json!(true);
        assert!(denied_is_error, "indexing a repo the agent cannot read must be rejected, got {denied}");
    }

    /// 7D, first slice (2026-08-16): the rationale graph proven end to
    /// end -- `record_decision` attaches one decision record directly to
    /// a commit sha and another to the MR itself, a real review is
    /// submitted, and `explain_commit` resolves the *entire* chain in
    /// one call: the MR that commit was merged through, that MR's own
    /// review, both decision records (kept correctly apart by which one
    /// they're attached to), and the commit's task reference. The merge
    /// commit oid is bogus (same "the DoD doesn't need a real git object
    /// here" reasoning `mcp_open_merge_request_tool_defaults_to_an_unmergeable_draft`
    /// already established) — `find_by_merge_commit` only ever matches
    /// against `merge_request.merge_commit_oid`, never touches git.
    #[tokio::test]
    async fn mcp_explain_commit_and_record_decision_tools_resolve_the_real_rationale_chain() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "MCP Rationale Org", common::OrgSlug::new(format!("mcp_rationale_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "mcp-rationale-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("mcp-rationale-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;

        let unreadable_org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(unreadable_org_id, None, "MCP Rationale Other Org", common::OrgSlug::new(format!("mcp_rationale_other_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        let unreadable_repo_id = RepoId::generate();
        state.git_backend.create_repo(unreadable_repo_id).await.unwrap();
        state
            .metadata
            .create_repository(unreadable_repo_id, common::RepoPath::new(format!("mcp-rationale-unreadable-{}", Uuid::new_v4().simple())).unwrap(), Some(unreadable_org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();

        let agent_token = auth::pat::create_agent(&pool, "mcp-rationale-agent", "rationale agent", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let merge_requests = state.merge_requests.clone();
        let mr_reviews = state.mr_reviews.clone();
        let task_references = state.task_references.clone();
        let app = build_app(state);

        // A real branch + a real, non-draft MR to merge.
        let session_id = mcp_initialize(&app).await;
        let proposed = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "propose_file_change",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "new_branch": "agent-rationale-proposal",
                "files": [{"path": "proposed.txt", "content": "hello\n"}], "message": "propose",
                "author_name": "Rationale Agent", "author_email": "rationale-agent@example.com",
            }),
        )
        .await;
        assert_eq!(proposed["result"]["structuredContent"]["branch"], serde_json::json!("agent-rationale-proposal"), "got {proposed}");

        let session_id = mcp_initialize(&app).await;
        let opened = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "open_merge_request",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "source_branch": "agent-rationale-proposal", "target_branch": "main",
                "title": "An agent-proposed change", "is_draft": false,
            }),
        )
        .await;
        let mr_id = uuid::Uuid::parse_str(opened["result"]["structuredContent"]["id"].as_str().unwrap_or_else(|| panic!("expected an mr id, got {opened}"))).unwrap();

        // Land the "merge" directly at the metadata layer -- same
        // established shortcut the open_merge_request test already uses,
        // since `find_by_merge_commit` only ever reads this column, never
        // touches git.
        let merge_commit_oid = common::Oid::new("a".repeat(40)).unwrap();
        merge_requests.merge_into(mr_id, merge_commit_oid.clone()).await.unwrap();
        mr_reviews.submit_review(uuid::Uuid::new_v4(), mr_id, "bob", metadata::ReviewState::Approved, metadata::ReviewAuthorKind::Human, None).await.unwrap();
        task_references.upsert_reference(uuid::Uuid::new_v4(), repo_id, &merge_commit_oid, "ACME-7", "acme").await.unwrap();

        // Two decision records: one attached directly to the commit sha,
        // one attached to the MR itself -- `explain_commit` must keep
        // them apart.
        let session_id = mcp_initialize(&app).await;
        let commit_decision = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "record_decision",
            serde_json::json!({ "repo_id": repo_id.as_uuid(), "title": "Commit rationale", "body": "why this diff", "commit": merge_commit_oid.as_str() }),
        )
        .await;
        assert!(commit_decision["result"]["structuredContent"]["id"].is_string(), "got {commit_decision}");

        let session_id = mcp_initialize(&app).await;
        let mr_decision = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "record_decision",
            serde_json::json!({ "repo_id": repo_id.as_uuid(), "title": "MR rationale", "body": "why this approach", "mr_id": mr_id }),
        )
        .await;
        assert!(mr_decision["result"]["structuredContent"]["id"].is_string(), "got {mr_decision}");

        // `record_decision` must reject neither commit nor mr_id given --
        // mirrors `decision_record`'s own CHECK constraint.
        let session_id = mcp_initialize(&app).await;
        let orphan = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "record_decision",
            serde_json::json!({ "repo_id": repo_id.as_uuid(), "title": "orphan", "body": "body" }),
        )
        .await;
        let orphan_is_error = orphan["error"].is_object() || orphan["result"]["isError"] == serde_json::json!(true);
        assert!(orphan_is_error, "a decision record attached to neither a commit nor an MR must be rejected, got {orphan}");

        // The real point: one `explain_commit` call resolves the entire
        // chain -- the MR, its review, both decision records (correctly
        // separated), and the task reference.
        let session_id = mcp_initialize(&app).await;
        let explained =
            mcp_call_tool(&app, &session_id, Some(&bearer), "explain_commit", serde_json::json!({ "repo_id": repo_id.as_uuid(), "commit": merge_commit_oid.as_str() })).await;
        let structured = &explained["result"]["structuredContent"];
        assert_eq!(structured["commit_sha"], serde_json::json!(merge_commit_oid.as_str()), "got {explained}");
        assert_eq!(structured["merge_request"]["id"], serde_json::json!(mr_id), "a real merge commit must resolve the MR it came through, got {explained}");
        let mr_reviews_out = structured["mr_reviews"].as_array().unwrap_or_else(|| panic!("expected mr_reviews, got {explained}"));
        assert_eq!(mr_reviews_out.len(), 1);
        assert_eq!(mr_reviews_out[0]["reviewer_subject"], serde_json::json!("bob"));
        let decision_records = structured["decision_records"].as_array().unwrap_or_else(|| panic!("expected decision_records, got {explained}"));
        assert_eq!(decision_records.len(), 1, "only the sha-attached record, got {explained}");
        assert_eq!(decision_records[0]["title"], serde_json::json!("Commit rationale"));
        let mr_decision_records = structured["mr_decision_records"].as_array().unwrap_or_else(|| panic!("expected mr_decision_records, got {explained}"));
        assert_eq!(mr_decision_records.len(), 1, "only the MR-attached record, got {explained}");
        assert_eq!(mr_decision_records[0]["title"], serde_json::json!("MR rationale"));
        let task_refs = structured["task_references"].as_array().unwrap_or_else(|| panic!("expected task_references, got {explained}"));
        assert_eq!(task_refs.len(), 1);
        assert_eq!(task_refs[0]["reference_text"], serde_json::json!("ACME-7"));

        // An ordinary commit (never merged) resolves no MR at all -- the
        // real, honest scope limit named in this crate's own docs.
        let ordinary_sha = common::Oid::new("b".repeat(40)).unwrap();
        let session_id = mcp_initialize(&app).await;
        let ordinary =
            mcp_call_tool(&app, &session_id, Some(&bearer), "explain_commit", serde_json::json!({ "repo_id": repo_id.as_uuid(), "commit": ordinary_sha.as_str() })).await;
        assert!(ordinary["result"]["structuredContent"]["merge_request"].is_null(), "got {ordinary}");

        // ACL-filtered: both tools against a repo the agent cannot read
        // must be rejected.
        let session_id = mcp_initialize(&app).await;
        let denied_explain =
            mcp_call_tool(&app, &session_id, Some(&bearer), "explain_commit", serde_json::json!({ "repo_id": unreadable_repo_id.as_uuid(), "commit": ordinary_sha.as_str() })).await;
        let denied_explain_is_error = denied_explain["error"].is_object() || denied_explain["result"]["isError"] == serde_json::json!(true);
        assert!(denied_explain_is_error, "explaining a commit in a repo the agent cannot read must be rejected, got {denied_explain}");

        let session_id = mcp_initialize(&app).await;
        let denied_record = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "record_decision",
            serde_json::json!({ "repo_id": unreadable_repo_id.as_uuid(), "title": "x", "body": "y", "commit": ordinary_sha.as_str() }),
        )
        .await;
        let denied_record_is_error = denied_record["error"].is_object() || denied_record["result"]["isError"] == serde_json::json!(true);
        assert!(denied_record_is_error, "recording a decision in a repo the agent cannot read must be rejected, got {denied_record}");
    }

    /// User-reported (manual §11.7's former "missing" listing): `get_blame`
    /// closed the gap between REST (`GET /repos/{id}/blame`) and MCP --
    /// same real `GitBackend::blame` call, now reachable by an agent.
    /// Attributes every line of a real file to the real commit that
    /// introduced it, over a real repo/branch created through MCP itself
    /// (`propose_file_change`), and separately proves the Read
    /// authorization gate rejects a repo the caller cannot read.
    #[tokio::test]
    async fn mcp_get_blame_attributes_real_lines_to_the_real_commit_that_introduced_them() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "MCP Blame Org", common::OrgSlug::new(format!("mcp_blame_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "mcp-blame-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("mcp-blame-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;

        let unreadable_org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(unreadable_org_id, None, "MCP Blame Other Org", common::OrgSlug::new(format!("mcp_blame_other_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        let unreadable_repo_id = RepoId::generate();
        state.git_backend.create_repo(unreadable_repo_id).await.unwrap();
        state
            .metadata
            .create_repository(unreadable_repo_id, common::RepoPath::new(format!("mcp-blame-unreadable-{}", Uuid::new_v4().simple())).unwrap(), Some(unreadable_org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();

        let agent_token = auth::pat::create_agent(&pool, "mcp-blame-agent", "blame agent", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let app = build_app(state);

        let session_id = mcp_initialize(&app).await;
        let proposed = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "propose_file_change",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "new_branch": "agent-blame-proposal",
                "files": [{"path": "blamed.txt", "content": "line one\nline two\n"}], "message": "add blamed.txt",
                "author_name": "Blame Agent", "author_email": "blame-agent@example.com",
            }),
        )
        .await;
        let commit_sha = proposed["result"]["structuredContent"]["commit"].as_str().unwrap_or_else(|| panic!("expected a commit sha, got {proposed}")).to_string();

        let session_id = mcp_initialize(&app).await;
        let blamed = mcp_call_tool(&app, &session_id, Some(&bearer), "get_blame", serde_json::json!({ "repo_id": repo_id.as_uuid(), "path": "blamed.txt", "ref": "agent-blame-proposal" })).await;
        let lines = blamed["result"]["structuredContent"]["lines"].as_array().unwrap_or_else(|| panic!("expected a lines array, got {blamed}"));
        assert_eq!(lines.len(), 2, "both real lines of the file must be attributed, got {blamed}");
        for line in lines {
            assert_eq!(line["oid"], serde_json::json!(commit_sha), "every line must attribute to the one real commit that introduced them, got {blamed}");
            assert_eq!(line["author_email"], serde_json::json!("blame-agent@example.com"));
        }
        assert_eq!(lines[0]["line_number"], serde_json::json!(1));
        assert_eq!(lines[0]["content"], serde_json::json!("line one"));
        assert_eq!(lines[1]["line_number"], serde_json::json!(2));
        assert_eq!(lines[1]["content"], serde_json::json!("line two"));

        let session_id = mcp_initialize(&app).await;
        let missing = mcp_call_tool(&app, &session_id, Some(&bearer), "get_blame", serde_json::json!({ "repo_id": repo_id.as_uuid(), "path": "nope.txt", "ref": "agent-blame-proposal" })).await;
        let missing_is_error = missing["error"].is_object() || missing["result"]["isError"] == serde_json::json!(true);
        assert!(missing_is_error, "blaming a path that does not exist must be rejected, got {missing}");

        let session_id = mcp_initialize(&app).await;
        let denied = mcp_call_tool(&app, &session_id, Some(&bearer), "get_blame", serde_json::json!({ "repo_id": unreadable_repo_id.as_uuid(), "path": "blamed.txt" })).await;
        let denied_is_error = denied["error"].is_object() || denied["result"]["isError"] == serde_json::json!(true);
        assert!(denied_is_error, "blaming a file in a repo the agent cannot read must be rejected, got {denied}");
    }

    /// `add-working-agreement-tool`, task 1.2 (REQ-AGENT-SDD-028/030/031).
    /// Real proof of the task's own DoD: two real repositories with two
    /// different real `openspec/config.yaml` files get two different real
    /// agreements, and a third repository that never declared one gets
    /// neither -- an explicit "nothing declared" answer, not a silent
    /// platform default and not the other two repos' content.
    #[tokio::test]
    async fn mcp_get_working_agreement_reads_each_repositorys_own_config_and_never_anothers() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "Working Agreement Org", common::OrgSlug::new(format!("wa_org_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "wa-agent", metadata::Role::Developer, metadata::Effect::Allow).await;

        async fn new_repo(state: &AppState, org_id: common::OrgId, slug_prefix: &str) -> RepoId {
            let repo_id = RepoId::generate();
            state.git_backend.create_repo(repo_id).await.unwrap();
            state
                .metadata
                .create_repository(repo_id, common::RepoPath::new(format!("{slug_prefix}-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
                .await
                .unwrap();
            seed_bare_repo(&state.storage.repo_dir(repo_id)).await;
            repo_id
        }
        let repo_a = new_repo(&state, org_id, "wa-repo-a").await;
        let repo_b = new_repo(&state, org_id, "wa-repo-b").await;
        let repo_bare = new_repo(&state, org_id, "wa-repo-bare").await;

        let agent_token = auth::pat::create_agent(&pool, "wa-agent", "working agreement agent", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let app = build_app(state);

        let config_a = "context: |
  Repo A's own context.
rules:
  proposal: |
    Repo A's proposal rule.
  tasks: |
    Repo A's tasks rule.
";
        let config_b = "context: |
  Repo B's own, different context.
rules:
  proposal: |
    Repo B's own, different proposal rule.
";

        let session_id = mcp_initialize(&app).await;
        mcp_call_tool(
            &app, &session_id, Some(&bearer), "propose_file_change",
            serde_json::json!({
                "repo_id": repo_a.as_uuid(), "new_branch": "wa-config", "files": [{"path": "openspec/config.yaml", "content": config_a}],
                "message": "declare working agreement", "author_name": "WA Agent", "author_email": "wa-agent@example.com",
            }),
        ).await;
        let session_id = mcp_initialize(&app).await;
        mcp_call_tool(
            &app, &session_id, Some(&bearer), "propose_file_change",
            serde_json::json!({
                "repo_id": repo_b.as_uuid(), "new_branch": "wa-config", "files": [{"path": "openspec/config.yaml", "content": config_b}],
                "message": "declare working agreement", "author_name": "WA Agent", "author_email": "wa-agent@example.com",
            }),
        ).await;

        // Repo A: no artifact_type -- general context plus the *names* of
        // declared rule types, not their text (REQ-AGENT-SDD-030).
        let session_id = mcp_initialize(&app).await;
        let a_general = mcp_call_tool(&app, &session_id, Some(&bearer), "get_working_agreement", serde_json::json!({ "repo_id": repo_a.as_uuid(), "ref": "wa-config" })).await;
        let a_general_content = &a_general["result"]["structuredContent"];
        assert_eq!(a_general_content["has_agreement"], serde_json::json!(true), "{a_general}");
        assert_eq!(a_general_content["context"], serde_json::json!("Repo A's own context.
"), "{a_general}");
        assert_eq!(a_general_content["context_source"]["level"], serde_json::json!("repository"), "{a_general}");
        assert_eq!(a_general_content["context_source"]["channel"], serde_json::json!("file"), "{a_general}");
        assert!(a_general_content["rule"].is_null(), "no artifact_type was given, no single rule should be singled out: {a_general}");
        let mut a_types = a_general_content["available_artifact_types"].as_array().unwrap().iter().map(|v| v["artifact_type"].as_str().unwrap()).collect::<Vec<_>>();
        a_types.sort_unstable();
        assert_eq!(a_types, vec!["proposal", "tasks"], "{a_general}");

        // Repo A: scoped to one artifact type -- that type's real rule, and
        // no listing of the other declared types.
        let session_id = mcp_initialize(&app).await;
        let a_scoped = mcp_call_tool(&app, &session_id, Some(&bearer), "get_working_agreement", serde_json::json!({ "repo_id": repo_a.as_uuid(), "ref": "wa-config", "artifact_type": "proposal" })).await;
        let a_scoped_content = &a_scoped["result"]["structuredContent"];
        assert_eq!(a_scoped_content["rule"]["artifact_type"], serde_json::json!("proposal"), "{a_scoped}");
        assert_eq!(a_scoped_content["rule"]["text"], serde_json::json!("Repo A's proposal rule.
"), "{a_scoped}");
        assert_eq!(a_scoped_content["rule"]["source"]["level"], serde_json::json!("repository"), "{a_scoped}");
        assert_eq!(a_scoped_content["rule"]["source"]["channel"], serde_json::json!("file"), "{a_scoped}");
        assert_eq!(a_scoped_content["available_artifact_types"], serde_json::json!([]), "scoped to one type, the full listing must not also appear: {a_scoped}");

        // Repo B: genuinely different content from Repo A, proving this is
        // a live per-repository read, not one cached/shared answer.
        let session_id = mcp_initialize(&app).await;
        let b_general = mcp_call_tool(&app, &session_id, Some(&bearer), "get_working_agreement", serde_json::json!({ "repo_id": repo_b.as_uuid(), "ref": "wa-config" })).await;
        let b_general_content = &b_general["result"]["structuredContent"];
        assert_eq!(b_general_content["context"], serde_json::json!("Repo B's own, different context.
"), "{b_general}");
        assert_ne!(b_general_content["context"], a_general_content["context"], "two repositories with two different declarations must not collapse to the same agreement");
        let b_types = b_general_content["available_artifact_types"].as_array().unwrap().iter().map(|v| v["artifact_type"].as_str().unwrap()).collect::<Vec<_>>();
        assert_eq!(b_types, vec!["proposal"], "{b_general}");

        // Repo without its own openspec/config.yaml at all: an explicit
        // "nothing declared" answer -- never Repo A's or Repo B's content,
        // and never a silent platform default (REQ-AGENT-SDD-031).
        let session_id = mcp_initialize(&app).await;
        let bare = mcp_call_tool(&app, &session_id, Some(&bearer), "get_working_agreement", serde_json::json!({ "repo_id": repo_bare.as_uuid() })).await;
        let bare_content = &bare["result"]["structuredContent"];
        assert_eq!(bare_content["has_agreement"], serde_json::json!(false), "{bare}");
        assert!(bare_content["incomplete_reason"].as_str().is_some_and(|r| !r.is_empty()), "an undeclared repository must say why, not just omit fields: {bare}");
        assert!(bare_content["context"].is_null(), "{bare}");
        assert_eq!(bare_content["available_artifact_types"], serde_json::json!([]), "{bare}");
    }

    /// `add-working-agreement-tool` task 1.4: the working *order* -- which
    /// tool, in which sequence -- reaches an agent through the agreement's
    /// own answer, from the repository's `openspec/config.yaml: context`
    /// (`design.md` Р3), not from a tool description and not from a new
    /// capability. Uses this platform's own real config.yaml as the
    /// fixture, so the test fails if the order is ever dropped from it.
    #[tokio::test]
    async fn mcp_get_working_agreement_carries_the_repositorys_own_working_order() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "Order Org", common::OrgSlug::new(format!("wa_order_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "order-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("wa-order-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;

        let agent_token = auth::pat::create_agent(&pool, "order-agent", "order agent", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let app = build_app(state);

        // This platform's own real config.yaml -- not a hand-written
        // fixture, so dropping the order from the real file fails here.
        let real_config = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../openspec/config.yaml")).expect("this repo's own openspec/config.yaml");
        let session_id = mcp_initialize(&app).await;
        mcp_call_tool(
            &app, &session_id, Some(&bearer), "propose_file_change",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "new_branch": "wa-order", "files": [{"path": "openspec/config.yaml", "content": real_config}],
                "message": "declare the working order", "author_name": "Order Agent", "author_email": "order-agent@example.com",
            }),
        ).await;

        let session_id = mcp_initialize(&app).await;
        let answer = mcp_call_tool(&app, &session_id, Some(&bearer), "get_working_agreement", serde_json::json!({ "repo_id": repo_id.as_uuid(), "ref": "wa-order" })).await;
        let content = &answer["result"]["structuredContent"];
        let context = content["context"].as_str().unwrap_or_else(|| panic!("expected a context, got {answer}"));

        // The order itself, and the two rules that only exist in it.
        assert!(context.contains("ПОРЯДОК РАБОТЫ"), "the working order must reach the agent: {context}");
        assert!(context.contains("СВОЙ MERGE REQUEST НЕ СЛИВАЮТ"), "{context}");
        assert!(context.contains("allocate_requirement_ids"), "{context}");
        assert!(context.contains("Не решать внутри реализации"), "raising a fork rather than deciding it must be in the order: {context}");
        // `agent-writes-carry-their-trace` task 4.1: the trace loop is in the order.
        assert!(context.contains("ensure_operations_change"), "the ad-hoc attribution step must be in the order: {context}");
        assert!(context.contains("create_agent_run"), "opening a run must be in the order: {context}");
        // `propose-onto-existing-branch` 1.4 (REQ-PEB-002): the rule of writing names both modes and no longer says an existing branch is never written.
        assert!(context.contains("update_branch") && context.contains("expected_old_sha"), "appending to the branch of an open merge request must be in the order: {context}");
        assert!(!context.contains("всегда новая ветка"), "the order must not say a branch is always new: {context}");

        // And it arrives beside the artifact rules, not instead of them.
        let mut types = content["available_artifact_types"].as_array().unwrap().iter().map(|v| v["artifact_type"].as_str().unwrap()).collect::<Vec<_>>();
        types.sort_unstable();
        assert_eq!(types, vec!["proposal", "specs", "tasks"], "{answer}");
    }

    /// Commits `openspec/config.yaml` onto an already-seeded bare repo's
    /// default branch (clone, write, commit, push HEAD:main). Re-runnable:
    /// a second call is a second real commit, the way an agent revising
    /// the declared agreement would land it.
    async fn declare_agreement_on_default_branch(bare_repo: &std::path::Path, config_yaml: &str) {
        let work = tempfile::tempdir().unwrap();
        let dir = work.path().to_str().unwrap();
        run_git(&["clone", bare_repo.to_str().unwrap(), "."], dir).await;
        run_git(&["config", "user.email", "wa@example.com"], dir).await;
        run_git(&["config", "user.name", "WA"], dir).await;
        let path = work.path().join("openspec/config.yaml");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, config_yaml).unwrap();
        run_git(&["add", "openspec/config.yaml"], dir).await;
        run_git(&["commit", "-m", "declare working agreement"], dir).await;
        run_git(&["push", "origin", "HEAD:main"], dir).await;
    }

    /// `add-working-agreement-tool` task 1.8 (REQ-AGENT-SDD-028/029): the
    /// whole path a fresh agent walks with no prior knowledge of the
    /// project. `initialize` hands it a pointer before any call; the
    /// `tools/list` it then reads names `get_working_agreement`; and that
    /// one call returns the project context, the artifact rules, and the
    /// working order together. Every step is the tool interface only --
    /// nothing here reads a repository file.
    #[tokio::test]
    async fn mcp_a_naive_agent_reaches_the_rules_and_the_working_order_from_the_tool_interface_alone() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "Naive Agent Org", common::OrgSlug::new(format!("wa_naive_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "naive-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("wa-naive-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;

        // This platform's own real config.yaml, so the working order the
        // agent must reach is the real one, not a hand-written stand-in.
        let real_config = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../openspec/config.yaml")).expect("this repo's own openspec/config.yaml");
        declare_agreement_on_default_branch(&state.storage.repo_dir(repo_id), &real_config).await;

        let agent_token = auth::pat::create_agent(&pool, "naive-agent", "naive agent", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let app = build_app(state);

        // Step 1: the agent connects and does nothing else -- the pointer
        // must already be in its hands.
        let raw_init = {
            let body = serde_json::json!({
                "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "naive", "version": "0" } }
            });
            let request = Request::builder()
                .method("POST").uri("/mcp").header("host", "127.0.0.1")
                .header("content-type", "application/json").header("accept", "application/json, text/event-stream")
                .body(Body::from(body.to_string())).unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let session_id = response.headers().get("mcp-session-id").expect("a session id").to_str().unwrap().to_string();
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let raw = String::from_utf8_lossy(&bytes).to_string();
            let payload = raw
                .lines()
                .find_map(|line| line.strip_prefix("data: ").filter(|rest| !rest.trim().is_empty()))
                .and_then(|json| serde_json::from_str::<serde_json::Value>(json).ok())
                .unwrap_or_else(|| panic!("initialize should answer with a JSON payload, got {raw}"));
            (session_id, payload)
        };
        let (session_id, init_payload) = raw_init;
        let instructions = init_payload["result"]["instructions"].as_str().unwrap_or_else(|| panic!("initialize must carry instructions: {init_payload}"));
        assert!(instructions.contains("get_working_agreement"), "the pointer must name the call: {instructions:?}");
        assert!(!instructions.contains("REQ-AWA"), "the pointer must not carry a copy of any repo's rules: {instructions:?}");

        // Step 2: the agent reads the list of actions available to it.
        // `get_working_agreement` must be discoverable there, described.
        let list_body = serde_json::json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" });
        let list_req = Request::builder()
            .method("POST").uri("/mcp").header("host", "127.0.0.1")
            .header("content-type", "application/json").header("accept", "application/json, text/event-stream")
            .header("mcp-session-id", &session_id).header("authorization", &bearer)
            .body(Body::from(list_body.to_string())).unwrap();
        let list_resp = app.clone().oneshot(list_req).await.unwrap();
        assert_eq!(list_resp.status(), StatusCode::OK);
        let list_bytes = axum::body::to_bytes(list_resp.into_body(), usize::MAX).await.unwrap();
        let list_raw = String::from_utf8_lossy(&list_bytes).to_string();
        let list_payload = list_raw
            .lines()
            .find_map(|line| line.strip_prefix("data: ").filter(|rest| !rest.trim().is_empty()))
            .and_then(|json| serde_json::from_str::<serde_json::Value>(json).ok())
            .unwrap_or_else(|| panic!("tools/list should answer with a JSON payload, got {list_raw}"));
        let tool = list_payload["result"]["tools"]
            .as_array()
            .unwrap_or_else(|| panic!("tools/list must return a tools array: {list_payload}"))
            .iter()
            .find(|t| t["name"] == serde_json::json!("get_working_agreement"))
            .unwrap_or_else(|| panic!("get_working_agreement must appear in the tool list: {list_payload}"));
        assert!(tool["description"].as_str().is_some_and(|d| !d.trim().is_empty()), "the discoverable entry must be described: {tool}");

        // Step 3: the agent makes the one call it just learned about, with
        // nothing but the repo id -- and gets everything it needs.
        let general = mcp_call_tool(&app, &session_id, Some(&bearer), "get_working_agreement", serde_json::json!({ "repo_id": repo_id.as_uuid() })).await;
        let content = &general["result"]["structuredContent"];
        assert_eq!(content["has_agreement"], serde_json::json!(true), "{general}");
        let context = content["context"].as_str().unwrap_or_else(|| panic!("the project context must be in the answer: {general}"));
        assert!(context.contains("ПОРЯДОК РАБОТЫ"), "the working order must reach the agent from the one call: {context}");
        assert!(context.contains("allocate_requirement_ids"), "{context}");
        assert!(context.contains("СВОЙ MERGE REQUEST НЕ СЛИВАЮТ"), "{context}");
        let mut types = content["available_artifact_types"].as_array().unwrap().iter().map(|v| v["artifact_type"].as_str().unwrap()).collect::<Vec<_>>();
        types.sort_unstable();
        assert_eq!(types, vec!["proposal", "specs", "tasks"], "the rule types must be named so the agent knows what it can ask for: {general}");

        // Step 4: naming the artifact it is about to create gets its rule.
        let scoped = mcp_call_tool(&app, &session_id, Some(&bearer), "get_working_agreement", serde_json::json!({ "repo_id": repo_id.as_uuid(), "artifact_type": "proposal" })).await;
        let scoped_content = &scoped["result"]["structuredContent"];
        assert_eq!(scoped_content["rule"]["artifact_type"], serde_json::json!("proposal"), "{scoped}");
        assert!(scoped_content["rule"]["text"].as_str().is_some_and(|t| !t.trim().is_empty()), "the proposal rule text must be there: {scoped}");
    }

    /// `add-working-agreement-tool` task 1.9 (REQ-AGENT-SDD-031/032): the
    /// agreement is read live from one source, never copied. Editing the
    /// declared rule changes both what the MCP tool hands an agent and
    /// what `GET /repos/{id}/working-agreement` hands the MCP setup page,
    /// the two always agree, and the superseded wording is returned
    /// nowhere afterwards.
    #[tokio::test]
    async fn a_change_to_the_declared_agreement_shows_in_the_tool_and_the_setup_page_and_the_old_wording_is_gone() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "Live Read Org", common::OrgSlug::new(format!("wa_live_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "live-read-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("wa-live-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;
        let bare_dir = state.storage.repo_dir(repo_id);

        let agent_token = auth::pat::create_agent(&pool, "live-read-agent", "live read agent", None).await.unwrap();
        // The agent calls MCP over `Bearer`; the setup page is an ordinary
        // authenticated web request. Same token, same identity, same
        // authorization -- only the transport differs.
        let bearer = format!("Bearer {}", agent_token.token);
        let page_auth = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", agent_token.token)));
        let app = build_app(state);

        // The MCP setup page reads exactly this route; both surfaces
        // resolve the same layered agreement.
        async fn read_both(app: &Router, bearer: &str, page_auth: &str, repo_id: RepoId) -> (serde_json::Value, serde_json::Value) {
            let session_id = mcp_initialize(app).await;
            let tool = mcp_call_tool(app, &session_id, Some(bearer), "get_working_agreement", serde_json::json!({ "repo_id": repo_id.as_uuid(), "artifact_type": "proposal" })).await;
            let (status, page) = get_json_as(app, Some(page_auth), &format!("/repos/{repo_id}/working-agreement?artifact_type=proposal")).await;
            assert_eq!(status, StatusCode::OK, "{page}");
            (tool["result"]["structuredContent"].clone(), page)
        }

        let v1 = "context: |\n  Live-read project context.\nrules:\n  proposal: |\n    Proposal rule, first wording.\n";
        declare_agreement_on_default_branch(&bare_dir, v1).await;

        let (tool_v1, page_v1) = read_both(&app, &bearer, &page_auth, repo_id).await;
        assert_eq!(tool_v1["rule"]["text"], serde_json::json!("Proposal rule, first wording.\n"), "{tool_v1}");
        assert_eq!(page_v1["rule"]["text"], tool_v1["rule"]["text"], "the page and the agent must see the same wording: page={page_v1} tool={tool_v1}");

        let v2 = "context: |\n  Live-read project context.\nrules:\n  proposal: |\n    Proposal rule, revised wording.\n";
        declare_agreement_on_default_branch(&bare_dir, v2).await;

        let (tool_v2, page_v2) = read_both(&app, &bearer, &page_auth, repo_id).await;
        assert_eq!(tool_v2["rule"]["text"], serde_json::json!("Proposal rule, revised wording.\n"), "the tool must return the revised wording: {tool_v2}");
        assert_eq!(page_v2["rule"]["text"], tool_v2["rule"]["text"], "the page must track the same change: page={page_v2} tool={tool_v2}");
        for surface in [&tool_v2, &page_v2] {
            assert!(
                !surface.to_string().contains("first wording"),
                "the superseded wording must be returned nowhere after the change: {surface}"
            );
        }
    }

    /// User-reported (manual §11.7's former "missing" listing): `list_comments`
    /// existed as a read-only MCP tool with no way to actually post one --
    /// an agent could see a review's comments but not leave feedback of
    /// its own, so `submit_review`'s own overall verdict was the only
    /// half of a real review reachable over MCP. `post_comment` closes
    /// this: real general and inline (`file_path`+`line`) comments, both
    /// immediately visible through `list_comments` (and the identical
    /// `GET /repos/{id}/commits/{sha}/comments` REST route, since both
    /// read the same `commit_comment` rows), plus the same
    /// both-or-neither `file_path`/`line` validation
    /// `apps/server::commit_comments::create_comment` enforces over REST.
    #[tokio::test]
    async fn mcp_post_comment_creates_real_general_and_inline_comments_visible_via_list_comments() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "MCP Comment Org", common::OrgSlug::new(format!("mcp_comment_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "mcp-comment-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("mcp-comment-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;

        let agent_token = auth::pat::create_agent(&pool, "mcp-comment-agent", "comment agent", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let app = build_app(state);

        let session_id = mcp_initialize(&app).await;
        let proposed = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "propose_file_change",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "new_branch": "agent-comment-proposal",
                "files": [{"path": "reviewed.txt", "content": "hello\n"}], "message": "add reviewed.txt",
                "author_name": "Comment Agent", "author_email": "comment-agent@example.com",
            }),
        )
        .await;
        let commit_sha = proposed["result"]["structuredContent"]["commit"].as_str().unwrap_or_else(|| panic!("expected a commit sha, got {proposed}")).to_string();

        // A general comment (no file_path/line).
        let session_id = mcp_initialize(&app).await;
        let general = mcp_call_tool(&app, &session_id, Some(&bearer), "post_comment", serde_json::json!({ "repo_id": repo_id.as_uuid(), "sha": commit_sha, "body": "looks good overall" })).await;
        assert_eq!(general["result"]["structuredContent"]["body"], serde_json::json!("looks good overall"), "got {general}");
        assert_eq!(general["result"]["structuredContent"]["file_path"], serde_json::Value::Null);

        // An inline comment (file_path + line together).
        let session_id = mcp_initialize(&app).await;
        let inline = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "post_comment",
            serde_json::json!({ "repo_id": repo_id.as_uuid(), "sha": commit_sha, "body": "consider a doc comment here", "file_path": "reviewed.txt", "line": 1 }),
        )
        .await;
        assert_eq!(inline["result"]["structuredContent"]["file_path"], serde_json::json!("reviewed.txt"), "got {inline}");
        assert_eq!(inline["result"]["structuredContent"]["line"], serde_json::json!(1));

        // Both real rows are visible back through list_comments.
        let session_id = mcp_initialize(&app).await;
        let listed = mcp_call_tool(&app, &session_id, Some(&bearer), "list_comments", serde_json::json!({ "repo_id": repo_id.as_uuid(), "sha": commit_sha })).await;
        let comments = listed["result"]["structuredContent"]["comments"].as_array().unwrap_or_else(|| panic!("expected a comments array, got {listed}"));
        assert_eq!(comments.len(), 2, "both the general and inline comment just posted must be listed, got {listed}");

        // file_path without line (and vice versa) must be rejected, the
        // same rule REST enforces.
        let session_id = mcp_initialize(&app).await;
        let half_set = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "post_comment",
            serde_json::json!({ "repo_id": repo_id.as_uuid(), "sha": commit_sha, "body": "x", "file_path": "reviewed.txt" }),
        )
        .await;
        let half_set_is_error = half_set["error"].is_object() || half_set["result"]["isError"] == serde_json::json!(true);
        assert!(half_set_is_error, "file_path without line must be rejected, got {half_set}");

        // An empty body must be rejected.
        let session_id = mcp_initialize(&app).await;
        let empty_body = mcp_call_tool(&app, &session_id, Some(&bearer), "post_comment", serde_json::json!({ "repo_id": repo_id.as_uuid(), "sha": commit_sha, "body": "   " })).await;
        let empty_body_is_error = empty_body["error"].is_object() || empty_body["result"]["isError"] == serde_json::json!(true);
        assert!(empty_body_is_error, "a blank body must be rejected, got {empty_body}");

        // `agent-task-orchestration` task 4.1: category/severity round-trip over MCP too.
        let session_id = mcp_initialize(&app).await;
        let classified = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "post_comment",
            serde_json::json!({ "repo_id": repo_id.as_uuid(), "sha": commit_sha, "body": "this needs a null check", "category": "issue", "severity": "major" }),
        )
        .await;
        assert_eq!(classified["result"]["structuredContent"]["category"], serde_json::json!("issue"), "got {classified}");
        assert_eq!(classified["result"]["structuredContent"]["severity"], serde_json::json!("major"));

        let session_id = mcp_initialize(&app).await;
        let bad_pairing = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "post_comment",
            serde_json::json!({ "repo_id": repo_id.as_uuid(), "sha": commit_sha, "body": "x", "category": "issue" }),
        )
        .await;
        let bad_pairing_is_error = bad_pairing["error"].is_object() || bad_pairing["result"]["isError"] == serde_json::json!(true);
        assert!(bad_pairing_is_error, "category=issue without severity must be rejected over MCP too, got {bad_pairing}");
    }

    /// `propose-onto-existing-branch` 1.1 (REQ-PEB-001): `propose_file_change` appends a commit to an existing branch when it is given the
    /// tip it expects (`update_branch` + `expected_old_sha`). The ref moves by compare-and-swap, so of two calls that expect the same tip
    /// exactly one lands; a stale tip, an unknown branch, the default branch, a missing `expected_old_sha`, and both modes at once are
    /// refused and leave the branch where it was. Through the real MCP route, git backend and `propose_file_change_impl`.
    #[tokio::test]
    async fn mcp_propose_file_change_appends_to_an_existing_branch_only_from_the_tip_it_expects() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "Append Org", common::OrgSlug::new(format!("append_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "append-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("append-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;
        let agent_token = auth::pat::create_agent(&pool, "append-agent", "append agent", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let app = build_app(state);

        let propose = |arguments: serde_json::Value| {
            let (app, bearer) = (app.clone(), bearer.clone());
            async move {
                let session_id = mcp_initialize(&app).await;
                mcp_call_tool(&app, &session_id, Some(&bearer), "propose_file_change", arguments).await
            }
        };
        let is_error = |reply: &serde_json::Value| reply["error"].is_object() || reply["result"]["isError"] == serde_json::json!(true);
        let content_at = |reference: String| {
            let (app, bearer) = (app.clone(), bearer.clone());
            async move {
                let session_id = mcp_initialize(&app).await;
                let file = mcp_call_tool(&app, &session_id, Some(&bearer), "get_file_content", serde_json::json!({ "repo_id": repo_id.as_uuid(), "ref": reference, "path": "notes.txt" })).await;
                file["result"]["structuredContent"]["content"].clone()
            }
        };
        let author = |mut arguments: serde_json::Value| {
            arguments["repo_id"] = serde_json::json!(repo_id.as_uuid());
            arguments["author_name"] = serde_json::json!("Append Agent");
            arguments["author_email"] = serde_json::json!("append-agent@example.com");
            arguments
        };

        let base = propose(author(serde_json::json!({ "new_branch": "append-me", "files": [{"path": "notes.txt", "content": "one\ntwo\n"}], "message": "seed" }))).await;
        let base_commit = base["result"]["structuredContent"]["commit"].as_str().unwrap_or_else(|| panic!("expected a commit sha, got {base}")).to_string();
        // The mode writes only the branch of an open merge request of the caller (1.2).
        let session_id = mcp_initialize(&app).await;
        let opened = mcp_call_tool(&app, &session_id, Some(&bearer), "open_merge_request", serde_json::json!({ "repo_id": repo_id.as_uuid(), "source_branch": "append-me", "target_branch": "main", "title": "append me", "is_draft": false })).await;
        assert!(opened["result"]["structuredContent"]["id"].is_string(), "{opened}");

        // The append: a commit on top of the tip it expects, on the same branch.
        let appended = propose(author(serde_json::json!({ "update_branch": "append-me", "expected_old_sha": base_commit, "files": [{"path": "notes.txt", "old_string": "two", "new_string": "two\nthree"}], "message": "append" }))).await;
        let first = appended["result"]["structuredContent"]["commit"].as_str().unwrap_or_else(|| panic!("an append from the expected tip must land, got {appended}")).to_string();
        assert_eq!(appended["result"]["structuredContent"]["branch"], serde_json::json!("append-me"), "{appended}");
        assert_ne!(first, base_commit);
        assert_eq!(content_at("append-me".into()).await, serde_json::json!("one\ntwo\nthree\n"), "the branch moved to the appended commit");
        assert_eq!(content_at(base_commit.clone()).await, serde_json::json!("one\ntwo\n"), "the old tip is untouched: the commit is on top of it, not instead of it");

        // A second call that expects the same (now stale) tip does not land, and does not overwrite the first.
        let stale = propose(author(serde_json::json!({ "update_branch": "append-me", "expected_old_sha": base_commit, "files": [{"path": "notes.txt", "content": "SHOULD NOT LAND\n"}], "message": "stale" }))).await;
        assert!(is_error(&stale), "a stale expected_old_sha must be refused, got {stale}");
        assert_eq!(content_at("append-me".into()).await, serde_json::json!("one\ntwo\nthree\n"), "the refused call left the branch as the first append made it");

        // The default branch is refused even with its own, correct tip.
        let session_id = mcp_initialize(&app).await;
        let main_file = mcp_call_tool(&app, &session_id, Some(&bearer), "get_file_content", serde_json::json!({ "repo_id": repo_id.as_uuid(), "ref": "main", "path": "seed.txt" })).await;
        let main_tip = main_file["result"]["structuredContent"]["source_sha"].as_str().unwrap_or_else(|| panic!("the default branch tip, got {main_file}")).to_string();
        let on_main = propose(author(serde_json::json!({ "update_branch": "main", "expected_old_sha": main_tip, "files": [{"path": "notes.txt", "content": "x\n"}], "message": "m" }))).await;
        assert!(is_error(&on_main), "the default branch must be refused with its correct tip, got {on_main}");
        assert!(on_main.to_string().contains("default branch"), "and the refusal says why: {on_main}");

        // The other refusals: the tip is not asked for, the branch is not there, both modes, neither.
        for (what, arguments) in [
            ("no expected_old_sha", serde_json::json!({ "update_branch": "append-me", "files": [{"path": "notes.txt", "content": "x\n"}], "message": "m" })),
            ("an unknown branch", serde_json::json!({ "update_branch": "no-such-branch", "expected_old_sha": first, "files": [{"path": "notes.txt", "content": "x\n"}], "message": "m" })),
            ("both modes", serde_json::json!({ "new_branch": "other", "update_branch": "append-me", "expected_old_sha": first, "files": [{"path": "notes.txt", "content": "x\n"}], "message": "m" })),
            ("neither mode", serde_json::json!({ "files": [{"path": "notes.txt", "content": "x\n"}], "message": "m" })),
        ] {
            let refused = propose(author(arguments)).await;
            assert!(is_error(&refused), "{what} must be refused, got {refused}");
        }
        assert_eq!(content_at("append-me".into()).await, serde_json::json!("one\ntwo\nthree\n"), "no refusal moved the branch");

        // The old mode is what it was: a new branch, and an existing name still refused.
        let created = propose(author(serde_json::json!({ "new_branch": "append-me-2", "base_ref": first, "files": [{"path": "notes.txt", "content": "y\n"}], "message": "new" }))).await;
        assert!(created["result"]["structuredContent"]["commit"].is_string(), "{created}");
        let existing = propose(author(serde_json::json!({ "new_branch": "append-me", "files": [{"path": "notes.txt", "content": "z\n"}], "message": "again" }))).await;
        assert!(is_error(&existing), "new_branch still refuses an existing branch, got {existing}");
    }

    /// `propose-onto-existing-branch` 2.1 (REQ-PEB-003): a repository whose `main` the test moves by hand, the way a teammate's merge moves the
    /// target of an open merge request, and whose branches the agent writes through MCP.
    struct MergeFixture {
        app: Router,
        bearer: String,
        repo_id: RepoId,
        org_id: common::OrgId,
        state: AppState,
        // Held for the life of the test: the repositories live in the directory and the state's own URLs point at the listener.
        _root: tempfile::TempDir,
        _listener: tokio::net::TcpListener,
    }

    impl MergeFixture {
        async fn new(label: &str) -> Self {
            let repo_root = tempfile::tempdir().unwrap();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
            let pool = state.db_pool.clone();
            let org_id = common::OrgId::generate();
            state
                .organizations
                .create_organization(org_id, None, "Merge Org", common::OrgSlug::new(format!("merge{label}_{}", Uuid::new_v4().simple())).unwrap())
                .await
                .unwrap();
            let agent = format!("merge-agent-{label}-{}", &Uuid::new_v4().simple().to_string()[..8]);
            bind_and_invalidate(&state, org_id, &agent, metadata::Role::Developer, metadata::Effect::Allow).await;
            let repo_id = RepoId::generate();
            state.git_backend.create_repo(repo_id).await.unwrap();
            state
                .metadata
                .create_repository(repo_id, common::RepoPath::new(format!("merge{label}-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
                .await
                .unwrap();
            seed_bare_repo(&state.storage.repo_dir(repo_id)).await;
            let token = auth::pat::create_agent(&pool, &agent, "merge agent", None).await.unwrap();
            let bearer = format!("Bearer {}", token.token);
            let kept = state.clone();
            Self { app: build_app(state), bearer, repo_id, org_id, state: kept, _root: repo_root, _listener: listener }
        }

        async fn call(&self, tool: &str, arguments: serde_json::Value) -> serde_json::Value {
            let session_id = mcp_initialize(&self.app).await;
            mcp_call_tool(&self.app, &session_id, Some(&self.bearer), tool, arguments).await
        }

        /// `propose_file_change` as the agent, with the repository and the author filled in.
        async fn propose(&self, mut arguments: serde_json::Value) -> serde_json::Value {
            arguments["repo_id"] = serde_json::json!(self.repo_id.as_uuid());
            arguments["author_name"] = serde_json::json!("Merge Agent");
            arguments["author_email"] = serde_json::json!("merge-agent@example.com");
            self.call("propose_file_change", arguments).await
        }

        async fn open_mr(&self, source_branch: &str) -> String {
            let opened = self.call("open_merge_request", serde_json::json!({ "repo_id": self.repo_id.as_uuid(), "source_branch": source_branch, "target_branch": "main", "title": source_branch, "is_draft": false })).await;
            opened["result"]["structuredContent"]["id"].as_str().unwrap_or_else(|| panic!("the merge request of {source_branch} must open, got {opened}")).to_string()
        }

        /// A new branch of `base_ref` holding `files`, with its open merge request into `main`: (tip, merge request id).
        async fn branch_with_mr(&self, name: &str, files: serde_json::Value) -> (String, String) {
            let made = self.propose(serde_json::json!({ "new_branch": name, "base_ref": "main", "files": files, "message": format!("start {name}") })).await;
            let tip = made["result"]["structuredContent"]["commit"].as_str().unwrap_or_else(|| panic!("{name} must be created, got {made}")).to_string();
            (tip, self.open_mr(name).await)
        }

        /// A commit on `branch` made behind the platform's back, as a merge of a teammate would: the new tip.
        async fn advance(&self, branch: &str, ops: Vec<git::FileOp>) -> String {
            let (backend, ref_name) = (&self.state.git_backend, format!("refs/heads/{branch}"));
            let old = backend.list_refs(self.repo_id).await.unwrap().into_iter().find(|r| r.name == ref_name).unwrap().target;
            let tree = backend.write_tree_with_files(self.repo_id, old.clone(), &ops).await.unwrap();
            let commit = backend.create_commit(self.repo_id, tree, std::slice::from_ref(&old), git::Signature { name: "Teammate".into(), email: "teammate@example.com".into() }, "advance").await.unwrap();
            backend.update_ref(self.repo_id, &ref_name, old, commit.clone()).await.unwrap();
            commit.to_string()
        }

        async fn tip(&self, branch: &str) -> String {
            let ref_name = format!("refs/heads/{branch}");
            self.state.git_backend.list_refs(self.repo_id).await.unwrap().into_iter().find(|r| r.name == ref_name).unwrap().target.to_string()
        }

        async fn content_at(&self, reference: &str, path: &str) -> serde_json::Value {
            let file = self.call("get_file_content", serde_json::json!({ "repo_id": self.repo_id.as_uuid(), "ref": reference, "path": path })).await;
            file["result"]["structuredContent"]["content"].clone()
        }

        /// The parents of `commit`, as the real `git` reports them.
        async fn parents(&self, commit: &str) -> Vec<String> {
            let output = tokio::process::Command::new("git")
                .args(["--git-dir", ".", "rev-list", "--parents", "-n", "1", commit])
                .current_dir(self.state.storage.repo_dir(self.repo_id))
                .output()
                .await
                .unwrap();
            String::from_utf8_lossy(&output.stdout).split_whitespace().skip(1).map(str::to_owned).collect()
        }

        async fn mergeability(&self, mr_id: &str) -> String {
            let feedback = self.call("get_merge_request_feedback", serde_json::json!({ "repo_id": self.repo_id.as_uuid(), "mr_id": mr_id })).await;
            feedback["result"]["structuredContent"]["mr"]["mergeability"]["status"].as_str().unwrap_or_else(|| panic!("a mergeability status, got {feedback}")).to_string()
        }
    }

    #[tokio::test]
    async fn mcp_merge_request_tags_round_trip_and_clear() {
        let fx = MergeFixture::new("tags").await;
        let made = fx.propose(serde_json::json!({
            "new_branch": "tagged", "base_ref": "main",
            "files": [{"path": "notes.txt", "content": "notes\n"}], "message": "seed"
        })).await;
        assert!(!is_error(&made), "{made}");
        let opened = fx.call("open_merge_request", serde_json::json!({
            "repo_id": fx.repo_id.as_uuid(), "source_branch": "tagged", "target_branch": "main",
            "title": "Tagged MR", "tags": ["AI Review"], "is_draft": false
        })).await;
        let mr_id = opened["result"]["structuredContent"]["id"].as_str().unwrap_or_else(|| panic!("{opened}"));
        let read = fx.call("get_merge_request", serde_json::json!({ "repo_id": fx.repo_id.as_uuid(), "mr_id": mr_id })).await;
        assert_eq!(read["result"]["structuredContent"]["tags"], serde_json::json!(["AI Review"]));

        let retagged = fx.call("update_merge_request_tags", serde_json::json!({
            "repo_id": fx.repo_id.as_uuid(), "mr_id": mr_id, "tags": ["AI Review: deep"]
        })).await;
        assert_eq!(retagged["result"]["structuredContent"]["tags"], serde_json::json!(["AI Review: deep"]));
        let editor = format!("mr-tag-editor-{}", Uuid::new_v4());
        bind_and_invalidate(&fx.state, fx.org_id, &editor, metadata::Role::Developer, metadata::Effect::Allow).await;
        let editor_pat = auth::pat::create(&fx.state.db_pool, &editor, "MR tag editor", None).await.unwrap();
        let basic = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", editor_pat.token)));
        let (status, renamed) = patch_json_as(
            &fx.app,
            Some(&basic),
            &format!("/repos/{}/merge-requests/{mr_id}", fx.repo_id),
            serde_json::json!({ "title": "Renamed MR" }),
        ).await;
        assert_eq!(status, StatusCode::OK, "{renamed}");
        assert_eq!(renamed["tags"], serde_json::json!(["AI Review: deep"]));
        let cleared = fx.call("update_merge_request_tags", serde_json::json!({
            "repo_id": fx.repo_id.as_uuid(), "mr_id": mr_id, "tags": []
        })).await;
        assert_eq!(cleared["result"]["structuredContent"]["tags"], serde_json::json!([]));
        assert_eq!(cleared["result"]["structuredContent"]["title"], "Renamed MR");
    }

    fn is_error(reply: &serde_json::Value) -> bool {
        reply["error"].is_object() || reply["result"]["isError"] == serde_json::json!(true)
    }

    /// REQ-UVE-011 (EE-1 task 3.2, defect `21dcc54c`): the MCP mergeability
    /// read and the REST mergeability read answer from the *one* server
    /// evaluator — the same gate reasons and the same per-obligation
    /// explanation for the same merge request, on a real blocked MR and
    /// again once the required check reports success.
    #[tokio::test]
    async fn mcp_and_rest_report_the_same_merge_gate_state() {
        let fx = MergeFixture::new("gateparity").await;
        let (_, mr_id) = fx.branch_with_mr("parity", serde_json::json!([{ "path": "parity.txt", "content": "parity\n" }])).await;
        fx.state
            .branch_protection
            .create_rule(Uuid::new_v4(), fx.repo_id, "main", false, false, 0, 0, &["architecture/conformance".to_string()], &[])
            .await
            .unwrap();

        async fn rest_of(fx: &MergeFixture, mr_id: &str) -> serde_json::Value {
            // REST reads accept a human PAT over Basic auth (the agent PAT
            // of the fixture is MCP-only), same as the tag-rename test.
            let user = format!("parity-reader-{}", Uuid::new_v4().simple());
            bind_and_invalidate(&fx.state, fx.org_id, &user, metadata::Role::Developer, metadata::Effect::Allow).await;
            let pat = auth::pat::create(&fx.state.db_pool, &user, "parity reader", None).await.unwrap();
            let basic = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", pat.token)));
            let request = axum::http::Request::builder()
                .method("GET")
                .uri(format!("/repos/{}/merge-requests/{mr_id}", fx.repo_id))
                .header("Authorization", basic)
                .body(axum::body::Body::empty())
                .unwrap();
            let response = fx.app.clone().oneshot(request).await.unwrap();
            let status = response.status();
            let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
            serde_json::from_slice::<serde_json::Value>(&body)
                .unwrap_or_else(|error| panic!("REST GET merge-requests returned {status}: {} ({error})", String::from_utf8_lossy(&body)))["mergeability"].clone()
        }

        async fn mcp_of(fx: &MergeFixture, mr_id: &str) -> serde_json::Value {
            let feedback = fx
                .call("get_merge_request_feedback", serde_json::json!({ "repo_id": fx.repo_id.as_uuid(), "mr_id": mr_id }))
                .await;
            feedback["result"]["structuredContent"]["mr"]["mergeability"].clone()
        }

        // Blocked: identical status, identical reasons, and the obligation
        // explanation names the missing required check with its state.
        let (rest_blocked, mcp_blocked) = (rest_of(&fx, &mr_id).await, mcp_of(&fx, &mr_id).await);
        assert_eq!(rest_blocked["status"], serde_json::json!("GATE_BLOCKED"));
        assert_eq!(rest_blocked, mcp_blocked, "MCP and REST must report the same blocked gate");
        let feedback = fx.call("get_merge_request_feedback", serde_json::json!({ "repo_id": fx.repo_id.as_uuid(), "mr_id": mr_id })).await;
        assert_eq!(feedback["result"]["structuredContent"]["merge_gate"]["allowed"], serde_json::json!(false), "the flat MCP verdict must not contradict its nested gate");
        assert!(!feedback["result"]["structuredContent"]["merge_gate"]["blockers"].as_array().unwrap().is_empty());
        let obligations = &mcp_blocked["obligations"];
        assert_eq!(
            obligations[0]["name"], serde_json::json!("architecture/conformance"),
            "the explanation names the concrete missing context, got {mcp_blocked}"
        );
        assert_eq!(obligations[0]["state"], serde_json::json!("missing"));
        assert_eq!(obligations[0]["kind"], serde_json::json!("required_check"));

        // The required check reports success: both surfaces flip to
        // MERGEABLE together, still from the one evaluator.
        let tip = fx.tip("parity").await;
        fx.state
            .check_runs
            .upsert_check_run(fx.repo_id, &common::Oid::new(tip.clone()).unwrap(), "architecture/conformance", metadata::CheckStatus::Completed, Some(metadata::CheckConclusion::Success), serde_json::json!({}), None, &[])
            .await
            .unwrap();
        let (rest_ok, mcp_ok) = (rest_of(&fx, &mr_id).await, mcp_of(&fx, &mr_id).await);
        assert_eq!(rest_ok["status"], serde_json::json!("MERGEABLE"), "{rest_ok}");
        assert_eq!(rest_ok, mcp_ok, "MCP and REST must report the same mergeable state");
        let feedback = fx.call("get_merge_request_feedback", serde_json::json!({ "repo_id": fx.repo_id.as_uuid(), "mr_id": mr_id })).await;
        assert_eq!(feedback["result"]["structuredContent"]["merge_gate"]["allowed"], serde_json::json!(true));
    }


    fn written(path: &str, content: &[u8]) -> git::FileOp {
        git::FileOp::Write { path: path.into(), mode: git::FileMode::Regular, content: content.to_vec() }
    }

    /// `propose-onto-existing-branch` 2.1 (REQ-PEB-003), the conflict path against the real MCP, database and git backend. Both sides change one
    /// line of `app.txt`, the binary `bin.dat` and `del.txt` (changed on the branch, deleted on `main`), and `main` also changes `other.txt`
    /// alone. A call with an empty `files` is refused with the three conflicting paths and the marker block of the text one. `files` must be
    /// exactly those paths: leaving one out and adding `other.txt` are each refused, and so is a resolution that keeps a marker of this merge.
    /// A fixture line `<<<<<<< ours` is no marker. The accepted call makes a commit with the two parents, `other.txt` is the content of `main`,
    /// not the branch's, and the merge request is `MERGEABLE` again. Every refusal left the branch where it was.
    #[tokio::test]
    async fn mcp_propose_file_change_merges_the_target_into_the_branch_and_resolves_exactly_the_conflicting_paths() {
        use base64::Engine as _;
        let b64 = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
        let fx = MergeFixture::new("conflict").await;
        fx.advance("main", vec![written("app.txt", b"line1\ncanSave = base\nline3\n"), written("other.txt", b"o\n"), written("bin.dat", &[0, 1, 2, 3]), written("del.txt", b"d\n")]).await;
        let (feature_tip, mr_id) = fx
            .branch_with_mr("feature", serde_json::json!([{ "path": "app.txt", "content": "line1\ncanSave = mine\nline3\n" }, { "path": "bin.dat", "content_base64": b64(&[0, 9, 9]) }, { "path": "del.txt", "content": "d-mine\n" }]))
            .await;
        let main_tip = fx.advance("main", vec![written("app.txt", b"line1\ncanSave = theirs\nline3\n"), written("other.txt", b"o2\n"), written("bin.dat", &[0, 7, 7]), git::FileOp::Delete { path: "del.txt".into() }]).await;
        assert_eq!(fx.mergeability(&mr_id).await, "CONFLICT", "the premise: the merge request conflicts with its target");

        let merge = |files: serde_json::Value| fx.propose(serde_json::json!({ "update_branch": "feature", "expected_old_sha": feature_tip, "merge_parent": "main", "files": files, "message": "merge main" }));
        let paths_of = |refusal: &serde_json::Value| -> Vec<String> { refusal["error"]["data"]["unresolved"].as_array().map(|entries| entries.iter().map(|e| e["path"].as_str().unwrap().to_owned()).collect()).unwrap_or_default() };

        // Empty files: refused, and the refusal is what the agent resolves from.
        let bare = merge(serde_json::json!([])).await;
        assert!(is_error(&bare), "a conflicting merge with nothing resolved must be refused, got {bare}");
        assert_eq!(paths_of(&bare), ["app.txt", "bin.dat", "del.txt"], "the refusal names every conflicting path: {bare}");
        let block = bare["error"]["data"]["unresolved"][0]["marker_blocks"][0].as_str().unwrap_or_else(|| panic!("the text conflict carries its marker block: {bare}"));
        assert!(block.starts_with(&format!("<<<<<<< {feature_tip}\n")) && block.ends_with(&format!(">>>>>>> {main_tip}\n")), "the block is labelled with the two oids: {block}");
        assert!(block.contains("canSave = mine") && block.contains("canSave = theirs"), "and holds both sides: {block}");
        assert_eq!(bare["error"]["data"]["unresolved"][1]["marker_blocks"], serde_json::json!([]), "a binary conflict has no marker to show");

        // A path left out (the binary and the changed/deleted one have no marker, only the coverage rule catches them).
        let partial = merge(serde_json::json!([{ "path": "app.txt", "content": "line1\ncanSave = both\nline3\n" }])).await;
        assert!(is_error(&partial), "a resolution that leaves conflicting paths out must be refused, got {partial}");
        assert_eq!(paths_of(&partial), ["bin.dat", "del.txt"], "{partial}");

        // A path that did not conflict: a full write of it would undo the change `main` made.
        let resolution = serde_json::json!([
            { "path": "app.txt", "content": "line1\ncanSave = both\n<<<<<<< ours\n=======\n>>>>>>> theirs\nline3\n" },
            { "path": "bin.dat", "content_base64": b64(&[0, 5, 5]) },
            { "path": "del.txt", "delete": true },
        ]);
        let mut overlapping = resolution.clone();
        overlapping.as_array_mut().unwrap().push(serde_json::json!({ "path": "other.txt", "content": "o-overwritten\n" }));
        let extra = merge(overlapping).await;
        assert!(is_error(&extra), "a file that did not conflict must be refused, got {extra}");
        assert_eq!(extra["error"]["data"]["extra"], serde_json::json!(["other.txt"]), "{extra}");

        // A marker of this merge left in the resolution.
        let mut marked = resolution.clone();
        marked[0]["content"] = serde_json::json!(format!("x\n<<<<<<< {feature_tip}\ny\n"));
        let left = merge(marked).await;
        assert!(is_error(&left), "a resolution that keeps a marker must be refused, got {left}");
        assert!(left.to_string().contains("still holds merge markers"), "{left}");
        assert_eq!(fx.tip("feature").await, feature_tip, "no refusal moved the branch");

        // The resolution: the fixture line `<<<<<<< ours` passes, the commit has the two parents.
        let done = merge(resolution).await;
        let out = &done["result"]["structuredContent"];
        let commit = out["commit"].as_str().unwrap_or_else(|| panic!("the exact resolution must land, got {done}")).to_string();
        assert_eq!(fx.parents(&commit).await, [feature_tip.clone(), main_tip.clone()], "the first parent is the tip it was built on, the second is merge_parent");
        assert_eq!(fx.tip("feature").await, commit);
        assert_eq!((out["merge_parent"].as_str(), out["merge_request_id"].as_str()), (Some(main_tip.as_str()), Some(mr_id.as_str())), "{done}");
        assert_eq!(out["resolved_paths"], serde_json::json!(["app.txt", "bin.dat", "del.txt"]), "{done}");
        assert_eq!((&out["merged_paths"], &out["merged_path_count"]), (&serde_json::json!(["other.txt"]), &serde_json::json!(1)), "the paths the merge brought in without a resolution: {done}");
        assert_eq!(fx.content_at("feature", "other.txt").await, serde_json::json!("o2\n"), "a path only main changed is main's content, not the branch's");
        assert!(fx.content_at("feature", "app.txt").await.as_str().unwrap().contains("<<<<<<< ours\n=======\n>>>>>>> theirs"), "text that looks like a marker is content");
        assert_eq!(fx.mergeability(&mr_id).await, "MERGEABLE", "the merge request is mergeable again");
    }

    /// `propose-onto-existing-branch` 2.1 (REQ-PEB-003): `merge_parent` is refused wherever the call is not a merge of what the target already
    /// holds, and a clean merge needs no `files`. Refused, each leaving the branch where it was: a commit outside the target's history, an
    /// ancestor of the tip, a tip that is an ancestor of `merge_parent`, a branch with no history in common, a merge request from a fork, and
    /// `new_branch` together with `merge_parent`. A clean merge with `files` is refused as well, and without them it makes the two-parent
    /// commit and leaves the branch's own file alone.
    #[tokio::test]
    async fn mcp_propose_file_change_merge_parent_refuses_what_is_not_a_merge_of_the_target_and_takes_a_clean_one() {
        let fx = MergeFixture::new("refuse").await;
        let m0 = fx.advance("main", vec![written("a.txt", b"a\n")]).await;
        let (work_tip, work_mr) = fx.branch_with_mr("work", serde_json::json!([{ "path": "a.txt", "content": "a-work\n" }])).await;
        let (tidy_tip, tidy_mr) = fx.branch_with_mr("tidy", serde_json::json!([{ "path": "t.txt", "content": "t\n" }])).await;
        let side = fx.propose(serde_json::json!({ "new_branch": "side", "base_ref": "main", "files": [{ "path": "side.txt", "content": "s\n" }], "message": "side" })).await;
        let side_tip = side["result"]["structuredContent"]["commit"].as_str().unwrap().to_string();
        let m1 = fx.advance("main", vec![written("b.txt", b"b\n")]).await;

        // The shapes of history the target does not hold, or that merge nothing.
        let backend = fx.state.git_backend.clone();
        let (zero, m0_oid) = (common::Oid::new("0".repeat(40)).unwrap(), common::Oid::new(m0.clone()).unwrap());
        let signature = || git::Signature { name: "T".into(), email: "t@example.com".into() };
        backend.update_ref(fx.repo_id, "refs/heads/behind", zero.clone(), m0_oid.clone()).await.unwrap();
        let root_tree = backend.write_tree_with_files(fx.repo_id, m0_oid.clone(), &[]).await.unwrap();
        let orphan_commit = backend.create_commit(fx.repo_id, root_tree, &[], signature(), "orphan").await.unwrap();
        backend.update_ref(fx.repo_id, "refs/heads/orphan", zero, orphan_commit.clone()).await.unwrap();
        fx.open_mr("behind").await;
        fx.open_mr("orphan").await;
        // A merge request from a fork: its target is another repository.
        let target_repo = RepoId::generate();
        backend.create_repo(target_repo).await.unwrap();
        fx.state.metadata.create_repository(target_repo, common::RepoPath::new(format!("mergetarget-{}", Uuid::new_v4().simple())).unwrap(), Some(fx.org_id.as_uuid()), "/tmp/unused").await.unwrap();
        let fork = fx.propose(serde_json::json!({ "new_branch": "forkbranch", "base_ref": "main", "files": [{ "path": "f.txt", "content": "f\n" }], "message": "fork" })).await;
        let fork_tip = fork["result"]["structuredContent"]["commit"].as_str().unwrap().to_string();
        let author = fx.state.merge_requests.get(Uuid::parse_str(&work_mr).unwrap()).await.unwrap().author_subject;
        fx.state.merge_requests.create(Uuid::new_v4(), target_repo, "main", fx.repo_id, "forkbranch", "fork", "d", &author, false, None).await.unwrap();

        let refused = |name: &'static str, tip: String, merge_parent: String, needle: &'static str| {
            let fx = &fx;
            async move {
                let reply = fx.propose(serde_json::json!({ "update_branch": name, "expected_old_sha": tip, "merge_parent": merge_parent, "files": [], "message": "merge" })).await;
                assert!(is_error(&reply), "{name} with merge_parent {merge_parent} must be refused, got {reply}");
                assert!(reply.to_string().contains(needle), "{name}: the refusal says {needle:?}, got {reply}");
                assert_eq!(fx.tip(name).await, tip, "{name}: the refused call left the branch where it was");
            }
        };
        refused("work", work_tip.clone(), side_tip, "not in the history of the target").await;
        refused("work", work_tip.clone(), m0.clone(), "already contains").await;
        refused("behind", m0.clone(), "main".into(), "ancestor of merge_parent").await;
        refused("orphan", orphan_commit.to_string(), "main".into(), "no common history").await;
        refused("forkbranch", fork_tip, "main".into(), "fork").await;
        let both = fx.propose(serde_json::json!({ "new_branch": "zzz", "base_ref": "main", "merge_parent": "main", "files": [{ "path": "z.txt", "content": "z\n" }], "message": "m" })).await;
        assert!(is_error(&both) && both.to_string().contains("goes with update_branch only"), "merge_parent with new_branch must be refused, got {both}");
        assert_eq!(fx.mergeability(&work_mr).await, "MERGEABLE", "the premise: the target moved without a conflict, so the merge request still merges");

        // A clean merge: files would be a path that did not conflict, and without them the merge needs none.
        let clean_with_files = fx.propose(serde_json::json!({ "update_branch": "tidy", "expected_old_sha": tidy_tip, "merge_parent": "main", "files": [{ "path": "t.txt", "content": "t2\n" }], "message": "merge" })).await;
        assert!(is_error(&clean_with_files) && clean_with_files.to_string().contains("not conflicting"), "a clean merge takes no files, got {clean_with_files}");
        assert_eq!(fx.tip("tidy").await, tidy_tip);
        let clean = fx.propose(serde_json::json!({ "update_branch": "tidy", "expected_old_sha": tidy_tip, "merge_parent": "main", "files": [], "message": "merge main" })).await;
        let out = &clean["result"]["structuredContent"];
        let commit = out["commit"].as_str().unwrap_or_else(|| panic!("a clean merge with no files must land, got {clean}")).to_string();
        assert_eq!(fx.parents(&commit).await, [tidy_tip, m1.clone()], "the two parents of the clean merge");
        assert_eq!((&out["resolved_paths"], &out["merged_paths"], &out["merged_path_count"]), (&serde_json::json!([]), &serde_json::json!(["b.txt"]), &serde_json::json!(1)), "{clean}");
        assert_eq!(fx.content_at("tidy", "t.txt").await, serde_json::json!("t\n"), "the branch's own file is untouched");
        assert_eq!(fx.content_at("tidy", "b.txt").await, serde_json::json!("b\n"), "and main's new file is in");
        assert_eq!(fx.mergeability(&tidy_mr).await, "MERGEABLE");
    }

    /// `propose-onto-existing-branch` 1.5 (REQ-PEB-001): a `propose_file_change` write publishes the push event `git push` publishes, in both modes.
    /// `git update-ref` fires only the `reference-transaction` hook, which writes no outbox row, so before this a new head reached no push
    /// consumer. 1a: `new_branch` writes `RepositoryUpdated` with an all-zero `old`. 1: `update_branch` writes it with `old` = `expected_old_sha`.
    /// 2: in a repository bound to an architecture model, the real conformance trigger consumes that row and the new head gets an
    /// `architecture/conformance` report, so the Merge Gate stops saying the required check has not reported. Kafka transport between the
    /// outbox and the consumer is not part of this test: the stored row is handed to the consumer's own `handle`.
    #[tokio::test]
    async fn mcp_propose_file_change_publishes_the_push_event_so_the_new_head_gets_its_checks() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "Push Event Org", common::OrgSlug::new(format!("pushevent_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "push-event-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("pushevent-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;
        // Bound to an architecture model, and `architecture/conformance` is a required check of the default branch.
        let model = architecture::parse("elements:\n  - name: Billing\n    kind: component\n").unwrap();
        state.architecture.replace_model(repo_id, Some(org_id.as_uuid()), &"1".repeat(40), &model).await.unwrap();
        state.branch_protection.create_rule(Uuid::new_v4(), repo_id, "main", false, false, 0, 0, &["architecture/conformance".to_string()], &[]).await.unwrap();
        let deps = crate::architecture_conformance::ConformanceDeps {
            git_backend: state.git_backend.clone(),
            metadata: state.metadata.clone(),
            architecture: state.architecture.clone(),
            code_intel: state.code_intel.clone(),
            check_runs: state.check_runs.clone(),
        };
        let merge_requests = state.merge_requests.clone();
        let gate_state = state.clone();
        let agent_token = auth::pat::create_agent(&pool, "push-event-agent", "push event agent", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let app = build_app(state);

        let call = |tool: &'static str, mut arguments: serde_json::Value| {
            let (app, bearer) = (app.clone(), bearer.clone());
            arguments["repo_id"] = serde_json::json!(repo_id.as_uuid());
            async move {
                let session_id = mcp_initialize(&app).await;
                mcp_call_tool(&app, &session_id, Some(&bearer), tool, arguments).await
            }
        };
        let propose = |arguments: serde_json::Value| {
            let call = &call;
            async move {
                let mut arguments = arguments;
                arguments["author_name"] = serde_json::json!("Push Event Agent");
                arguments["author_email"] = serde_json::json!("push-event-agent@example.com");
                let reply = call("propose_file_change", arguments).await;
                reply["result"]["structuredContent"]["commit"].as_str().unwrap_or_else(|| panic!("a landed commit, got {reply}")).to_string()
            }
        };
        // Every `RepositoryUpdated` row the repository has in the outbox, oldest first, read back as the consumers' own event type.
        let push_events = || {
            let pool = pool.clone();
            async move {
                let rows: Vec<(String, String, serde_json::Value)> =
                    sqlx::query_as("SELECT topic, event_key, payload FROM outbox WHERE repo_id = $1 ORDER BY created_at, id").bind(repo_id.as_uuid()).fetch_all(&pool).await.unwrap();
                rows.into_iter()
                    .filter(|(topic, ..)| topic == crate::events::REPOSITORY_UPDATED_TOPIC)
                    .map(|(_, key, payload)| {
                        assert_eq!(key, repo_id.to_string(), "keyed by repo_id like every push row");
                        (serde_json::from_value::<crate::events::RepositoryUpdated>(payload.clone()).unwrap(), payload)
                    })
                    .collect::<Vec<_>>()
            }
        };
        let flush = || {
            let (pool, deps) = (pool.clone(), deps.clone());
            async move { crate::architecture_conformance_scheduler::flush_dirty(&pool, &deps, "push-event-test", std::time::Duration::ZERO, Some(repo_id)).await }
        };
        // The real Merge Gate and the head it judges: the REST/merge path's own `evaluate_merge_gate_for`.
        let gate = |mr_id: Uuid| {
            let state = gate_state.clone();
            async move {
                let mr = state.merge_requests.get(mr_id).await.unwrap();
                let tip = state.git_backend.list_refs(mr.source_repo_id).await.unwrap().into_iter().find(|r| r.name == format!("refs/heads/{}", mr.source_branch)).unwrap().target.to_string();
                let reasons = crate::merge_requests::evaluate_merge_gate_for(&state, &mr).await.unwrap().reasons;
                (tip, reasons.join(" | "))
            }
        };

        // 1a: a new branch publishes the creation of a ref, like `git push` of a new branch.
        let zero = "0".repeat(40);
        let base = propose(serde_json::json!({ "new_branch": "push-event", "files": [{"path": "notes.txt", "content": "one\n"}], "message": "seed" })).await;
        let created = push_events().await;
        assert_eq!(created.len(), 1, "the creation of the branch is published once, got {created:?}");
        assert_eq!((created[0].0.r#ref.as_str(), created[0].0.old.as_str(), created[0].0.new.as_str()), ("refs/heads/push-event", zero.as_str(), base.as_str()), "{:?}", created[0]);

        // Opening the merge request marks its head for conformance on its own (not a push event); flushing runs it.
        let opened = call("open_merge_request", serde_json::json!({ "source_branch": "push-event", "target_branch": "main", "title": "push event", "is_draft": false })).await;
        let mr_id = Uuid::parse_str(opened["result"]["structuredContent"]["id"].as_str().unwrap_or_else(|| panic!("an mr, got {opened}"))).unwrap();
        flush().await;
        let (tip, blockers) = gate(mr_id).await;
        assert_eq!(tip, base);
        assert!(!blockers.contains("have not reported"), "the opened head is checked, so the gate sees the report: {blockers}");

        // 1: the append publishes a move from the tip it expected to the commit it made.
        let appended = propose(serde_json::json!({ "update_branch": "push-event", "expected_old_sha": base, "files": [{"path": "notes.txt", "content": "two\n"}], "message": "append" })).await;
        let events = push_events().await;
        assert_eq!(events.len(), 2, "the append is published once more, got {events:?}");
        assert_eq!((events[1].0.r#ref.as_str(), events[1].0.old.as_str(), events[1].0.new.as_str()), ("refs/heads/push-event", base.as_str(), appended.as_str()), "{:?}", events[1]);

        // Before the consumer sees the row, the appended head has no report and the gate says so.
        let (tip, blockers) = gate(mr_id).await;
        assert_eq!(tip, appended);
        assert!(blockers.contains("required check(s) have not reported a result: architecture/conformance"), "the appended head has no report yet: {blockers}");

        // 2: the real trigger consumes the stored row, the flush runs the check, and the gate no longer blames the missing report.
        let outcome = crate::architecture_conformance_trigger::handle(&pool, &deps, merge_requests.as_ref(), &serde_json::to_vec(&events[1].1).unwrap()).await;
        assert!(matches!(outcome, crate::dlq::HandlerOutcome::Handled), "the trigger handles the append row");
        flush().await;
        let (_, blockers) = gate(mr_id).await;
        assert!(!blockers.contains("have not reported"), "the appended head has its architecture/conformance report: {blockers}");
    }

    /// `propose-onto-existing-branch` 1.2 (REQ-PEB-002, decision D2 = C): the append mode writes only the branch of an open merge request of
    /// the caller, and not a branch that branch protection closes. A branch without a merge request, a branch of a closed one, a branch
    /// of someone else's, and a protected branch are refused with their reason and keep their tip; the caller's own open one is not.
    #[tokio::test]
    async fn mcp_propose_file_change_append_is_limited_to_the_branch_of_the_callers_own_open_merge_request() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "Bounds Org", common::OrgSlug::new(format!("bounds_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "bounds-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("bounds-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;
        state.branch_protection.create_rule(Uuid::new_v4(), repo_id, "guarded-*", true, true, 0, 0, &[], &[]).await.unwrap();
        let merge_requests = state.merge_requests.clone();
        let agent_token = auth::pat::create_agent(&pool, "bounds-agent", "bounds agent", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let app = build_app(state);

        let call = |tool: &'static str, mut arguments: serde_json::Value| {
            let (app, bearer) = (app.clone(), bearer.clone());
            arguments["repo_id"] = serde_json::json!(repo_id.as_uuid());
            async move {
                let session_id = mcp_initialize(&app).await;
                mcp_call_tool(&app, &session_id, Some(&bearer), tool, arguments).await
            }
        };
        let is_error = |reply: &serde_json::Value| reply["error"].is_object() || reply["result"]["isError"] == serde_json::json!(true);
        let seed = |branch: &'static str| {
            let call = &call;
            async move {
                let made = call("propose_file_change", serde_json::json!({ "new_branch": branch, "files": [{"path": "notes.txt", "content": "one\n"}], "message": "seed", "author_name": "A", "author_email": "a@example.com" })).await;
                made["result"]["structuredContent"]["commit"].as_str().unwrap_or_else(|| panic!("a seeded branch {branch}, got {made}")).to_string()
            }
        };
        let append = |branch: &'static str, tip: String| {
            let call = &call;
            async move {
                call("propose_file_change", serde_json::json!({ "update_branch": branch, "expected_old_sha": tip, "files": [{"path": "notes.txt", "content": "two\n"}], "message": "append", "author_name": "A", "author_email": "a@example.com" })).await
            }
        };
        let open_mr = |branch: &'static str| {
            let call = &call;
            async move {
                let opened = call("open_merge_request", serde_json::json!({ "source_branch": branch, "target_branch": "main", "title": branch, "is_draft": false })).await;
                uuid::Uuid::parse_str(opened["result"]["structuredContent"]["id"].as_str().unwrap_or_else(|| panic!("an mr for {branch}, got {opened}"))).unwrap()
            }
        };

        // No merge request at all.
        let tip = seed("bare-branch").await;
        let refused = append("bare-branch", tip).await;
        assert!(is_error(&refused) && refused.to_string().contains("has no open merge request"), "a branch without an open merge request must be refused, with its reason: {refused}");

        // A merge request of someone else's.
        let tip = seed("their-branch").await;
        merge_requests.create(Uuid::new_v4(), repo_id, "main", repo_id, "their-branch", "theirs", "", "someone-else", false, None).await.unwrap();
        let refused = append("their-branch", tip).await;
        assert!(is_error(&refused) && refused.to_string().contains("another author"), "the branch of someone else's merge request must be refused, with its reason: {refused}");

        // A merge request that is closed.
        let tip = seed("closed-branch").await;
        let closed = open_mr("closed-branch").await;
        merge_requests.close(closed).await.unwrap();
        let refused = append("closed-branch", tip).await;
        assert!(is_error(&refused) && refused.to_string().contains("has no open merge request"), "the branch of a closed merge request must be refused: {refused}");

        // A branch branch protection closes, even with the caller's own open merge request.
        let tip = seed("guarded-branch").await;
        open_mr("guarded-branch").await;
        let refused = append("guarded-branch", tip).await;
        assert!(is_error(&refused) && refused.to_string().contains("branch protection"), "a protected branch must be refused by branch protection: {refused}");

        // The caller's own open merge request: allowed, and the tip moves.
        let tip = seed("own-branch").await;
        open_mr("own-branch").await;
        let landed = append("own-branch", tip.clone()).await;
        let new_tip = landed["result"]["structuredContent"]["commit"].as_str().unwrap_or_else(|| panic!("the caller's own open merge request must be appendable, got {landed}"));
        assert_ne!(new_tip, tip);
    }

    /// `propose_file_change`'s diff mode (`old_string`/`new_string`,
    /// architectural gap named live during `mvp-ai-programming-path`): a
    /// real commit that changes one exact, unique occurrence in a file's
    /// current content, without the caller ever sending the rest of the
    /// file. Also proves the two real error shapes -- an `old_string` the
    /// current content does not contain, and one it contains more than
    /// once -- are refused with a named 400-equivalent (`invalid_request`),
    /// never silently guessed and never a 500.
    #[tokio::test]
    async fn mcp_propose_file_change_diff_mode_patches_one_unique_occurrence_and_refuses_ambiguity() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "Diff Mode Org", common::OrgSlug::new(format!("diff_mode_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "diff-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("diff-mode-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;

        let agent_token = auth::pat::create_agent(&pool, "diff-agent", "diff mode agent", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let app = build_app(state);

        let session_id = mcp_initialize(&app).await;
        let base = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "propose_file_change",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "new_branch": "diff-mode-base",
                "files": [{"path": "notes.txt", "content": "one\ntwo\nthree\n"}], "message": "seed",
                "author_name": "Diff Agent", "author_email": "diff-agent@example.com",
            }),
        )
        .await;
        let base_commit = base["result"]["structuredContent"]["commit"].as_str().unwrap_or_else(|| panic!("expected a commit sha, got {base}")).to_string();

        // The real diff-mode change: only `old_string` and `new_string`,
        // never the file's own untouched lines.
        let session_id = mcp_initialize(&app).await;
        let patched = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "propose_file_change",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "base_ref": base_commit, "new_branch": "diff-mode-patch",
                "files": [{"path": "notes.txt", "old_string": "two", "new_string": "TWO CHANGED"}], "message": "patch line 2",
                "author_name": "Diff Agent", "author_email": "diff-agent@example.com",
            }),
        )
        .await;
        let patched_commit = patched["result"]["structuredContent"]["commit"].as_str().unwrap_or_else(|| panic!("expected a commit sha, got {patched}")).to_string();

        let session_id = mcp_initialize(&app).await;
        let file = mcp_call_tool(&app, &session_id, Some(&bearer), "get_file_content", serde_json::json!({ "repo_id": repo_id.as_uuid(), "ref": patched_commit, "path": "notes.txt" })).await;
        assert_eq!(
            file["result"]["structuredContent"]["content"],
            serde_json::json!("one\nTWO CHANGED\nthree\n"),
            "only the matched line should change, the rest of the file must survive untouched: {file}"
        );

        // `old_string` absent from the current content: a named error, not
        // a silent no-op and not a 500.
        let session_id = mcp_initialize(&app).await;
        let missing = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "propose_file_change",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "base_ref": base_commit, "new_branch": "diff-mode-missing",
                "files": [{"path": "notes.txt", "old_string": "never appears anywhere", "new_string": "x"}], "message": "should fail",
                "author_name": "Diff Agent", "author_email": "diff-agent@example.com",
            }),
        )
        .await;
        let missing_is_error = missing["error"].is_object() || missing["result"]["isError"] == serde_json::json!(true);
        assert!(missing_is_error, "old_string absent from the current content must be refused, got {missing}");

        // `old_string` ambiguous (matches more than once): also a named
        // error, never a silent first-match guess.
        let session_id = mcp_initialize(&app).await;
        let dup_base = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "propose_file_change",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "new_branch": "diff-mode-dup-base",
                "files": [{"path": "dup.txt", "content": "dup\ndup\n"}], "message": "seed dup",
                "author_name": "Diff Agent", "author_email": "diff-agent@example.com",
            }),
        )
        .await;
        let dup_base_commit = dup_base["result"]["structuredContent"]["commit"].as_str().unwrap_or_else(|| panic!("expected a commit sha, got {dup_base}")).to_string();
        let session_id = mcp_initialize(&app).await;
        let ambiguous = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "propose_file_change",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "base_ref": dup_base_commit, "new_branch": "diff-mode-ambiguous",
                "files": [{"path": "dup.txt", "old_string": "dup", "new_string": "x"}], "message": "should fail",
                "author_name": "Diff Agent", "author_email": "diff-agent@example.com",
            }),
        )
        .await;
        let ambiguous_is_error = ambiguous["error"].is_object() || ambiguous["result"]["isError"] == serde_json::json!(true);
        assert!(ambiguous_is_error, "old_string matching twice must be refused, not silently pick the first: {ambiguous}");

        // Mixing diff mode with full-content mode on the same file entry
        // is refused too -- the two shapes are mutually exclusive.
        let session_id = mcp_initialize(&app).await;
        let mixed = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "propose_file_change",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "base_ref": base_commit, "new_branch": "diff-mode-mixed",
                "files": [{"path": "notes.txt", "content": "whole new file\n", "old_string": "two", "new_string": "TWO"}], "message": "should fail",
                "author_name": "Diff Agent", "author_email": "diff-agent@example.com",
            }),
        )
        .await;
        let mixed_is_error = mixed["error"].is_object() || mixed["result"]["isError"] == serde_json::json!(true);
        assert!(mixed_is_error, "content and old_string/new_string together on one file must be refused, got {mixed}");
    }

    /// The MCP `delete_branch` tool: a real branch is really gone from
    /// `list_refs` afterward (not just reported deleted), and a branch
    /// matching a real protection rule with `block_direct_push` set is
    /// refused by the *same* `auth::branch_protection::evaluate_ref_updates`
    /// the REST `DELETE /repos/{id}/branches/{name}` route and a real
    /// `pre-receive` push already run through -- not a second, potentially-
    /// diverging copy of the rule.
    #[tokio::test]
    async fn mcp_delete_branch_removes_a_real_ref_and_refuses_a_protected_one() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "Delete Branch Org", common::OrgSlug::new(format!("delete_branch_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "delete-branch-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("delete-branch-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;

        // A real rule protecting `release/*` against direct pushes -- the
        // identical rule shape the REST route's own equivalent test uses.
        state
            .branch_protection
            .create_rule(Uuid::new_v4(), repo_id, "release/*", true, true, 0, 0, &[], &[])
            .await
            .unwrap();

        let agent_token = auth::pat::create_agent(&pool, "delete-branch-agent", "delete branch agent", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let git_backend = state.git_backend.clone();
        let merge_requests = state.merge_requests.clone();
        let app = build_app(state);
        let human = authenticated_as(&pool, "delete-branch-agent").await;

        let session_id = mcp_initialize(&app).await;
        let ok_base = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "propose_file_change",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "new_branch": "agent/delete-me", "files": [{"path": "x.txt", "content": "x\n"}], "message": "throwaway",
                "author_name": "Delete Branch Agent", "author_email": "delete-branch-agent@example.com",
            }),
        )
        .await;
        assert!(ok_base["result"]["structuredContent"]["commit"].is_string(), "seed branch must be created, got {ok_base}");

        let session_id = mcp_initialize(&app).await;
        let protected_base = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "propose_file_change",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "new_branch": "release/v1", "files": [{"path": "x.txt", "content": "x\n"}], "message": "throwaway",
                "author_name": "Delete Branch Agent", "author_email": "delete-branch-agent@example.com",
            }),
        )
        .await;
        assert!(protected_base["result"]["structuredContent"]["commit"].is_string(), "protected seed branch must be created, got {protected_base}");

        // An open merge request keeps its branch: deleting it is refused over
        // both MCP and the REST route, and works only after the MR is closed.
        let session_id = mcp_initialize(&app).await;
        let opened = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "open_merge_request",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "source_branch": "agent/delete-me", "target_branch": "main",
                "title": "keep this branch", "is_draft": false,
            }),
        )
        .await;
        let mr_id = opened["result"]["structuredContent"]["id"].as_str().unwrap_or_else(|| panic!("{opened}")).to_owned();
        let session_id = mcp_initialize(&app).await;
        let refused_by_mcp = mcp_call_tool(&app, &session_id, Some(&bearer), "delete_branch", serde_json::json!({ "repo_id": repo_id.as_uuid(), "branch": "agent/delete-me" })).await;
        assert!(
            refused_by_mcp["error"].is_object() || refused_by_mcp["result"]["isError"] == serde_json::json!(true),
            "MCP must refuse deleting the source branch of an open MR: {refused_by_mcp}"
        );
        let (status, body) = delete_as(&app, Some(&human), &format!("/repos/{repo_id}/branches/agent%2Fdelete-me")).await;
        assert_eq!(status, StatusCode::CONFLICT, "REST must refuse it too: {body}");
        let refs = git_backend.list_refs(repo_id).await.unwrap();
        assert!(refs.iter().any(|r| r.name == "refs/heads/agent/delete-me"), "the branch is still there after both refusals");
        merge_requests.close(Uuid::parse_str(&mr_id).unwrap()).await.unwrap();

        // The real delete: the unprotected branch is really gone afterward.
        let session_id = mcp_initialize(&app).await;
        let deleted = mcp_call_tool(&app, &session_id, Some(&bearer), "delete_branch", serde_json::json!({ "repo_id": repo_id.as_uuid(), "branch": "agent/delete-me" })).await;
        assert!(deleted["result"]["structuredContent"]["deleted_commit"].is_string(), "got {deleted}");

        let refs = git_backend.list_refs(repo_id).await.unwrap();
        assert!(!refs.iter().any(|r| r.name == "refs/heads/agent/delete-me"), "the deleted branch must be really gone from list_refs, got {refs:?}");

        // The protected branch is refused, by the real rule, not deleted.
        let session_id = mcp_initialize(&app).await;
        let refused = mcp_call_tool(&app, &session_id, Some(&bearer), "delete_branch", serde_json::json!({ "repo_id": repo_id.as_uuid(), "branch": "release/v1" })).await;
        let refused_is_error = refused["error"].is_object() || refused["result"]["isError"] == serde_json::json!(true);
        assert!(refused_is_error, "a branch matching a block_direct_push/block_force_push rule must be refused, got {refused}");

        let refs = git_backend.list_refs(repo_id).await.unwrap();
        assert!(refs.iter().any(|r| r.name == "refs/heads/release/v1"), "the protected branch must still be there after the refusal, got {refs:?}");
    }
