use super::*;
use intelligence::VectorIndex as _;
use sha2::{Digest as _, Sha256};

    const GEARBOX_TEXT: &str = "GEARBOX-FILE-TEXT calibrate the sprocket\n";
    const SCOPE_FILE: &str = "// COMPILE-SCOPE-FILE\npub fn compiled() {}\n";
    /// About 19 000 characters, 4755 estimated tokens: more than a pack shows of one file (CF-D8).
    fn big_scope_file() -> String {
        format!("// COMPILE-BIG-FILE\n{}", "pub fn filler() {}\n".repeat(1000))
    }

    /// An adopted change with one task, in a real repository and a real database, and the callers around it.
    pub(super) struct Adopted {
        pub(super) state: AppState,
        pub(super) app: axum::Router,
        pub(super) repo_id: RepoId,
        pub(super) org_id: common::OrgId,
        pub(super) spec_change_id: Uuid,
        pub(super) task_id: Uuid,
        pub(super) approved_sha: String,
        pub(super) subject: String,
        pub(super) agent: String,
        pub(super) human: String,
        pub(super) outsider: String,
        pub(super) outsider_agent: String,
        _repo_root: tempfile::TempDir,
        _work: tempfile::TempDir,
    }

    pub(super) async fn adopted() -> Adopted {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        state.embedder = Arc::new(super::explore_search_tests::BagOfWordsEmbedder { calls: std::sync::atomic::AtomicUsize::new(0) });
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Compile Org", common::OrgSlug::new(format!("compile_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("compile-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        let bare = state.storage.repo_dir(repo_id);

        // The change as it was approved, in a real repository.
        let work = tempfile::tempdir().unwrap();
        let dir = work.path().to_str().unwrap();
        for args in [&["init", "--initial-branch=main"][..], &["config", "user.email", "t@example.com"], &["config", "user.name", "T"]] {
            run_git(args, dir).await;
        }
        let write = |path: &str, text: &str| {
            let full = work.path().join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, text).unwrap();
        };
        let scope_file = SCOPE_FILE;
        write("openspec/changes/cmp-change/proposal.md", "# Proposal\nCOMPILE-PROPOSAL-TEXT\n");
        write("openspec/changes/cmp-change/design.md", "# Design\nCOMPILE-DESIGN-TEXT\n");
        write("openspec/changes/cmp-change/specs/cap-a/spec.md", "## ADDED Requirements\n\n### Requirement: Compile\n<!-- id: REQ-CMP-001 -->\nThe platform MUST compile it.\nИсточник: file:crates/scope/src/lib.rs\nИсточник: file:crates/scope/src/big.rs\n\n#### Scenario: s\n- **WHEN** a\n- **THEN** b\n");
        write("crates/scope/src/lib.rs", scope_file);
        write("crates/scope/src/big.rs", &big_scope_file());
        write("docs/gearbox.md", GEARBOX_TEXT);
        write("openspec/changes/cmp-change/tasks.md", "## Work\n\n- [ ] 1.1 Compile step (REQ-CMP-001; proof: COMPILE-PROOF; trap: COMPILE-TRAP)\n");
        run_git(&["add", "."], dir).await;
        run_git(&["commit", "-m", "the approved change"], dir).await;
        run_git(&["push", bare.to_str().unwrap(), "main"], dir).await;
        let approved_sha = String::from_utf8(tokio::process::Command::new("git").args(["rev-parse", "HEAD"]).current_dir(dir).output().await.unwrap().stdout).unwrap().trim().to_owned();

        let system_id = Uuid::new_v4();
        sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')").bind(system_id).bind(format!("cmp-system-{system_id}")).bind(format!("cmp_sys_{}", &system_id.simple().to_string()[..16])).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)").bind(repo_id.as_uuid()).bind(system_id).bind(&approved_sha).execute(&pool).await.unwrap();
        let spec_change_id = Uuid::new_v4();
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'cmp-change', $4)").bind(spec_change_id).bind(system_id).bind(repo_id.as_uuid()).bind(&approved_sha).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_change_delta (id, spec_change_id, capability_key, requirement_key, operation, name, text, position) VALUES ($1, $2, 'cap-a', 'REQ-CMP-001', 'ADDED', 'A', 'x', 0)").bind(Uuid::new_v4()).bind(spec_change_id).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_change_task (id, spec_change_id, section, number, text, done, position) VALUES ($1, $2, 'Work', '1.1', 'Compile step (REQ-CMP-001; proof: COMPILE-PROOF; trap: COMPILE-TRAP)', false, 0)").bind(Uuid::new_v4()).bind(spec_change_id).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'PLANNED')").bind(Uuid::new_v4()).bind(spec_change_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        let proposal_mr = Uuid::new_v4();
        sqlx::query("INSERT INTO merge_request (id, target_repo_id, target_branch, source_repo_id, source_branch, title, author_subject) VALUES ($1, $2, 'main', $2, 'agent/proposal/x/cmp-change', 'proposal', 'someone')").bind(proposal_mr).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_execution_plan (spec_change_id, proposal_merge_request_id, approved_intent_sha, approved_spec_sha, approved_proposal_commit_sha) VALUES ($1, $2, 'i', 's', $3)").bind(spec_change_id).bind(proposal_mr).bind(&approved_sha).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_change_snapshot (spec_change_id, repo_id, base_sha, taken_at) VALUES ($1, $2, $3, now())").bind(spec_change_id).bind(repo_id.as_uuid()).bind(&approved_sha).execute(&pool).await.unwrap();

        let subject = format!("cmp-agent-{}", Uuid::new_v4().simple());
        bind_and_invalidate(&state, org_id, &subject, metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, common::OrgId::new(system_id), &subject, metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let agent = format!("Bearer {}", auth::pat::create_agent(&pool, &subject, "compile agent", None).await.unwrap().token);
        let human = authenticated_as(&pool, &subject).await;
        let outsider_subject = format!("cmp-outsider-{}", Uuid::new_v4().simple());
        let outsider = authenticated_as(&pool, &outsider_subject).await;
        let outsider_agent = format!("Bearer {}", auth::pat::create_agent(&pool, &outsider_subject, "outsider agent", None).await.unwrap().token);
        let app = build_app(state.clone());
        let adopted = mcp_as(&app, &agent, "adopt_spec_change", serde_json::json!({"system_id": system_id, "slug": "cmp-change", "repo_id": repo_id.as_uuid()})).await;
        assert!(adopted["result"]["structuredContent"]["repository_change_id"].is_string(), "adoption failed: {adopted}");
        let task_id: Uuid = sqlx::query_scalar("SELECT t.id FROM agent_task t JOIN spec_change_task s ON s.id = t.spec_change_task_id WHERE t.repo_id = $1 AND s.number = '1.1' AND s.spec_change_id = $2").bind(repo_id.as_uuid()).bind(spec_change_id).fetch_one(&pool).await.unwrap();
        Adopted { state, app, repo_id, org_id, spec_change_id, task_id, approved_sha, subject, agent, human, outsider, outsider_agent, _repo_root: repo_root, _work: work }
    }

    pub(super) async fn mcp_as(app: &axum::Router, bearer: &str, tool: &str, args: serde_json::Value) -> serde_json::Value {
        let session = mcp_initialize(app).await;
        mcp_call_tool(app, &session, Some(bearer), tool, args).await
    }

    /// context-fabric 1.1 (REQ-CFB-001, REQ-CFB-002, REQ-CFB-003): for the task of an adopted change the platform itself
    /// compiles a pack, and every item of it says why it is there, where it comes from, what its content hashes to and
    /// what it costs in tokens. The caller sends the task and a budget and nothing else: no pack is built by the test
    /// (`create_context_pack` is never called), so the manifest checked is the platform's own answer and not the
    /// test's input. The files are real commits in a real repository; the digests are computed here from the bytes
    /// that were committed.
    ///
    /// It was red on a master without compilation (no `compile_context_pack` tool, no `compiled-context` route);
    /// context-fabric 3.1 added both and removed the `ignore`.
    #[tokio::test]
    async fn the_platform_compiles_a_pack_for_an_adopted_task_with_reason_source_digest_and_tokens_for_every_item() {
        let fixture = adopted().await;
        let Adopted { app, repo_id, task_id, approved_sha, agent, human, outsider, outsider_agent, .. } = &fixture;
        let (repo_id, task_id) = (*repo_id, *task_id);
        let scope_file = SCOPE_FILE;
        let call = |bearer: String, tool: &'static str, args: serde_json::Value| {
            let app = app.clone();
            async move { mcp_as(&app, &bearer, tool, args).await }
        };
        let hex = |text: &str| Sha256::digest(text.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect::<String>();

        // The same compilation over the two doors: the MCP tool and the REST route.
        let over_mcp = call(agent.clone(), "compile_context_pack", serde_json::json!({"repo_id": repo_id.as_uuid(), "agent_task_id": task_id, "budget_tokens": 20_000})).await;
        let manifest = over_mcp["result"]["structuredContent"]["manifest"].clone();
        assert!(manifest.is_object(), "the platform returned no compiled manifest: {over_mcp}");
        let uri = format!("/repos/{}/agent-tasks/{task_id}/compiled-context?budget_tokens=20000", repo_id.as_uuid());
        let (status, over_rest) = get_json_as(app, Some(human), &uri).await;
        assert_eq!(status, StatusCode::OK, "{over_rest}");
        let item_keys = |manifest: &serde_json::Value| manifest["items"].as_array().unwrap_or_else(|| panic!("no items in {manifest}")).iter().map(|item| item["key"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        assert_eq!(item_keys(&over_rest["manifest"]), item_keys(&manifest), "REST and MCP compile the same pack");

        assert_eq!(manifest["schema_version"], 3);
        assert_eq!(manifest["budget"]["estimate"]["is_estimate"], true, "the token count is named an estimate: {manifest}");
        assert!(manifest["budget"]["estimate"]["method"].is_string());
        assert!(manifest["index"]["embedding_model"].is_string(), "the embedding model is recorded: {manifest}");
        let items = manifest["items"].as_array().unwrap();
        let by_locator = |locator: &str| items.iter().find(|item| item["source"]["locator"] == locator).unwrap_or_else(|| panic!("no item for {locator} in {manifest}"));
        // The links of the task, found by the platform: the task itself, the file its requirement names, the change text.
        let scope = by_locator("crates/scope/src/lib.rs");
        let proposal = by_locator("openspec/changes/cmp-change/proposal.md");
        by_locator("openspec/changes/cmp-change/design.md");
        by_locator(&format!("task:{task_id}"));
        assert_eq!(scope["digest"], hex(scope_file), "the digest is of the bytes that were committed");
        assert_eq!(scope["tokens"], (scope_file.chars().count() as u64).div_ceil(4), "the estimate is the stated rule over the content");
        assert_eq!(scope["source"]["version"], *approved_sha, "the source names the commit it was read at");
        assert_eq!(proposal["digest"], hex("# Proposal\nCOMPILE-PROPOSAL-TEXT\n"));
        for item in items {
            assert_eq!(item["lane"], "deterministic", "no search was asked for, so no hit is in the pack: {item}");
            assert!(item["reason"].as_str().is_some_and(|reason| !reason.is_empty()), "an item without a reason: {item}");
            assert!(item["source"]["repository_id"].is_string() && item["source"]["locator"].is_string(), "an item without a source: {item}");
            assert!(item["digest"].as_str().is_some_and(|digest| digest.len() == 64 && digest.chars().all(|c| c.is_ascii_hexdigit())), "an item without a digest: {item}");
            assert!(item["tokens"].as_u64().is_some_and(|tokens| tokens > 0), "an item without a token estimate: {item}");
            assert!(item.get("content").is_none(), "the manifest holds a digest, not the content: {item}");
        }
        let total: u64 = items.iter().map(|item| item["tokens"].as_u64().unwrap()).sum();
        assert!(total <= 20_000 && manifest["budget"]["used"] == total, "the estimate of the pack is inside the budget: {manifest}");

        // CF-D8: a file bigger than the cap is shown by its beginning, and the manifest says so; the digest and the tokens are of the shown text.
        let big = by_locator("crates/scope/src/big.rs");
        let shown = over_mcp["result"]["structuredContent"]["contents"]["scope_file:crates/scope/src/big.rs"].as_str().unwrap();
        assert_eq!(shown.chars().count(), 5_000, "the text returned is the cap");
        assert!(big_scope_file().starts_with(shown));
        assert_eq!((big["truncated"].clone(), big["full_tokens"].clone(), big["tokens"].clone()), (serde_json::json!(true), serde_json::json!((big_scope_file().chars().count() as u64).div_ceil(4)), serde_json::json!(1_250)), "{big}");
        assert_eq!(big["digest"], hex(shown), "the digest is of the text shown");
        assert!(scope.get("truncated").is_none() && scope.get("full_tokens").is_none(), "a file shown whole is not marked: {scope}");

        // A budget that cannot hold everything keeps the sum inside it and names what did not fit.
        let tight = call(agent.clone(), "compile_context_pack", serde_json::json!({"repo_id": repo_id.as_uuid(), "agent_task_id": task_id, "budget_tokens": 8})).await;
        let tight = tight["result"]["structuredContent"]["manifest"].clone();
        let kept: u64 = tight["items"].as_array().unwrap().iter().map(|item| item["tokens"].as_u64().unwrap()).sum();
        assert!(kept <= 8, "{tight}");
        let left_out = tight["left_out"].as_array().unwrap();
        assert!(!left_out.is_empty(), "the pack does not hide what it left out: {tight}");
        for gone in left_out {
            assert!(gone["reason"].is_string() && gone["tokens"].as_u64().is_some() && gone["cause"] == "budget", "{gone}");
        }

        // Without access to the repository there is no pack, over either door.
        let denied = call(outsider_agent.clone(), "compile_context_pack", serde_json::json!({"repo_id": repo_id.as_uuid(), "agent_task_id": task_id, "budget_tokens": 20_000})).await;
        assert!(denied["result"]["structuredContent"]["manifest"].is_null(), "{denied}");
        let (status, refused) = get_json_as(app, Some(outsider), &uri).await;
        assert!(status == StatusCode::FORBIDDEN || status == StatusCode::NOT_FOUND, "{status}: {refused}");
    }

    /// context-fabric 3.1 (REQ-CFB-001, REQ-CFB-002, REQ-CFB-003): the search lane of the compilation, over a real index.
    /// The task is the same adopted one; the index holds, in its repository, a code window, a file that exists in the
    /// repository, and a commit that does not. The stand-in embedder is the bag of words of `explore_search_tests`, so the
    /// test proves what the platform does with the hits (lane, reason, content read from git, order, budget, determinism)
    /// and says nothing about how near the real model would find them.
    #[tokio::test]
    async fn the_search_lane_follows_the_links_and_never_displaces_them_and_the_same_input_compiles_to_the_same_pack() {
        let fixture = adopted().await;
        let Adopted { state, app, repo_id, task_id, agent, approved_sha, .. } = &fixture;
        let (repo_id, task_id) = (*repo_id, *task_id);
        let index = state.vector_index.as_ref();
        let model = state.embedder.model_id().to_owned();
        let vector = state.embedder.embed(&["calibrate the sprocket gearbox".to_owned()]).await.unwrap().remove(0);
        let source = common::Oid::new(approved_sha.clone()).unwrap();
        let code_blob = state.git_backend.list_tree(repo_id, source.clone(), "crates/scope/src").await.unwrap().unwrap().into_iter().find(|entry| entry.name == "lib.rs").unwrap().oid.to_string();
        let file_blob = state.git_backend.list_tree(repo_id, source, "docs").await.unwrap().unwrap().into_iter().find(|entry| entry.name == "gearbox.md").unwrap().oid.to_string();
        let phantom_commit = format!("{:040x}", Uuid::new_v4().as_u128());
        let chunk = intelligence::CodeChunkRow { start_line: 2, end_line: 2, preview: "pub fn compiled() {}".to_owned(), is_test: false, embedding: vector.clone() };
        index.replace_code_chunks(repo_id, "crates/scope/src/lib.rs", &approved_sha, &code_blob, &model, &[chunk]).await.unwrap();
        index.upsert_file_embedding(repo_id, "docs/gearbox.md", &approved_sha, &file_blob, &model, &vector).await.unwrap();
        index.upsert_commit_embedding(repo_id, &phantom_commit, &model, &vector).await.unwrap();

        let compile = |args: serde_json::Value| {
            let app = app.clone();
            let agent = agent.clone();
            async move { mcp_as(&app, &agent, "compile_context_pack", args).await["result"]["structuredContent"].clone() }
        };
        let args = |budget: u64, hits: i64| serde_json::json!({"repo_id": repo_id.as_uuid(), "agent_task_id": task_id, "budget_tokens": budget, "hits_per_kind": hits});
        let answer = compile(args(20_000, 5)).await;
        let manifest = &answer["manifest"];
        let items = manifest["items"].as_array().unwrap_or_else(|| panic!("no manifest: {answer}"));
        let lane_of = |lane: &str| items.iter().filter(|item| item["lane"] == lane).collect::<Vec<_>>();
        let retrieved = lane_of("retrieved");

        // The hits are in the pack as retrieved items with the query and the distance for a reason.
        let code = retrieved.iter().find(|item| item["source"]["locator"] == "crates/scope/src/lib.rs#L2-L2").unwrap_or_else(|| panic!("no code hit: {manifest}"));
        assert!(code["reason"].as_str().unwrap().contains("search hit for") && code["reason"].as_str().unwrap().contains("distance"), "{code}");
        assert_eq!(answer["contents"][code["key"].as_str().unwrap()], "pub fn compiled() {}");
        // A file hit carries no text of its own: the platform read it from git, and the digest is of what it read.
        let file = retrieved.iter().find(|item| item["source"]["locator"] == "docs/gearbox.md").unwrap_or_else(|| panic!("no file hit: {manifest}"));
        assert_eq!(answer["contents"][file["key"].as_str().unwrap()], GEARBOX_TEXT);
        assert_eq!(file["digest"], Sha256::digest(GEARBOX_TEXT.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect::<String>());
        // A commit the repository does not hold has no text: it is named, not dropped and not invented.
        let phantom_key = format!("commit:{}:{phantom_commit}", repo_id.as_uuid());
        assert!(manifest["unavailable"].as_array().unwrap().iter().any(|gone| gone["key"] == phantom_key.as_str()), "{manifest}");
        assert!(!items.iter().any(|item| item["key"] == phantom_key.as_str()));
        // Every item of the manifest has its text, and only those.
        let keys: std::collections::BTreeSet<&str> = items.iter().map(|item| item["key"].as_str().unwrap()).collect();
        let contents: std::collections::BTreeSet<&str> = answer["contents"].as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(keys, contents, "the text returned is the text of the items listed");
        // The links come first.
        let first_retrieved = items.iter().position(|item| item["lane"] == "retrieved").unwrap();
        assert!(items[..first_retrieved].iter().all(|item| item["lane"] == "deterministic") && items[first_retrieved..].iter().all(|item| item["lane"] == "retrieved"), "{manifest}");

        // The same input at the same index compiles to the same items in the same order.
        let again = compile(args(20_000, 5)).await;
        let order = |answer: &serde_json::Value| answer["manifest"]["items"].as_array().unwrap().iter().map(|item| item["key"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        assert_eq!(order(&again), order(&answer));

        // A budget that holds the links and not the hits keeps every link and names every hit it left out.
        let linked_tokens: u64 = lane_of("deterministic").iter().map(|item| item["tokens"].as_u64().unwrap()).sum();
        let tight = compile(args(linked_tokens, 5)).await;
        let tight_items = tight["manifest"]["items"].as_array().unwrap();
        assert_eq!(tight_items.len(), lane_of("deterministic").len(), "all the links stay: {tight}");
        assert!(tight_items.iter().all(|item| item["lane"] == "deterministic"));
        let left_out = tight["manifest"]["left_out"].as_array().unwrap();
        assert!(left_out.len() >= 2 && left_out.iter().all(|gone| gone["lane"] == "retrieved" && gone["cause"] == "budget"), "{tight}");

        // The search lane can be turned off: then nothing is retrieved and the links are as before.
        let off = compile(args(20_000, 0)).await;
        assert!(off["manifest"]["items"].as_array().unwrap().iter().all(|item| item["lane"] == "deterministic"), "{off}");
        assert_eq!(off["manifest"]["items"].as_array().unwrap().len(), lane_of("deterministic").len());
    }

    /// REQ-SDC-006: a same-path index entry from another participant version is omitted and named in availability.
    #[tokio::test]
    async fn a_file_hit_from_another_line_is_not_mixed_into_the_execution_context() {
        let fixture = adopted().await;
        let Adopted { state, app, repo_id, task_id, agent, .. } = &fixture;
        let (repo_id, task_id) = (*repo_id, *task_id);
        let vector = state.embedder.embed(&["calibrate the sprocket gearbox".to_owned()]).await.unwrap().remove(0);
        let foreign_blob = format!("{:040x}", Uuid::new_v4().as_u128());
        state.vector_index.upsert_file_embedding(repo_id, "docs/gearbox.md", &fixture.approved_sha, &foreign_blob, state.embedder.model_id(), &vector).await.unwrap();

        let answer = mcp_as(app, agent, "compile_context_pack", serde_json::json!({
            "repo_id": repo_id.as_uuid(), "agent_task_id": task_id, "budget_tokens": 20_000, "hits_per_kind": 20
        })).await["result"]["structuredContent"].clone();
        let key = format!("file:{}:docs/gearbox.md", repo_id.as_uuid());
        let items = answer["manifest"]["items"].as_array().unwrap_or_else(|| panic!("no manifest: {answer}"));
        assert!(!items.iter().any(|item| item["key"] == key), "the foreign projection entered the pack: {answer}");
        assert!(answer["manifest"]["unavailable"].as_array().unwrap().iter().any(|item|
            item["key"] == key && item["reason"].as_str().is_some_and(|reason| reason.contains("pinned source"))
        ), "the omitted projection is not explained in availability: {}", answer["manifest"]);
        assert!(!answer["contents"].to_string().contains("GEARBOX-FILE-TEXT"), "foreign line text leaked into the context: {answer}");
    }

    /// A change the platform has no pinned text for (no approved proposal commit, no snapshot) gives the pack no change
    /// files; the manifest says so in `unavailable` instead of being silent about it (REQ-CFB-003).
    /// context-fabric 3.6 (REQ-CFB-001, CF-D10): a call that names no `hits_per_kind` takes up to 20 hits from an index.
    #[tokio::test]
    async fn a_call_without_hits_per_kind_takes_up_to_twenty_hits_from_an_index() {
        let fixture = adopted().await;
        let Adopted { state, app, repo_id, task_id, agent, .. } = &fixture;
        let (repo_id, task_id) = (*repo_id, *task_id);
        let index = state.vector_index.as_ref();
        let model = state.embedder.model_id().to_owned();
        let vector = state.embedder.embed(&["calibrate the sprocket gearbox".to_owned()]).await.unwrap().remove(0);
        for n in 0..25 {
            let blob = format!("{:040x}", Uuid::new_v4().as_u128());
            let chunk = intelligence::CodeChunkRow { start_line: 1, end_line: 5, preview: format!("fn sprocket_{n}() {{}}"), is_test: false, embedding: vector.clone() };
            index.replace_code_chunks(repo_id, &format!("src/window{n}.rs"), &blob, &blob, &model, &[chunk]).await.unwrap();
        }
        let answer = mcp_as(app, agent, "compile_context_pack", serde_json::json!({"repo_id": repo_id.as_uuid(), "agent_task_id": task_id, "budget_tokens": 200_000})).await["result"]["structuredContent"].clone();
        let windows = answer["manifest"]["unavailable"].as_array().unwrap_or_else(|| panic!("no manifest: {answer}")).iter().filter(|item| item["key"].as_str().is_some_and(|key| key.starts_with(&format!("code:{}:src/window", repo_id.as_uuid()))) && item["reason"].as_str().is_some_and(|reason| reason.contains("pinned source"))).count();
        assert_eq!(windows, 20, "the default is 20 hits per index and rejected hits are named: {}", answer["manifest"]);
    }

    /// context-fabric 3.7 (REQ-CFB-001, CF-D12): a name found in many files leads to the files that define it, and only to them.
    #[tokio::test]
    async fn a_crowded_name_leads_to_the_files_that_define_it_and_to_no_other() {
        let fixture = adopted().await;
        let Adopted { state, app, repo_id, spec_change_id, task_id, agent, .. } = &fixture;
        let dir = fixture._work.path().to_str().unwrap().to_owned();
        let write = |path: &str, text: &str| {
            let full = fixture._work.path().join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, text).unwrap();
        };
        for n in 1..=2 {
            write(&format!("crates/dfn/d{n}.rs"), "pub fn defined_crowd() {} // DEFINING-FILE\n");
        }
        for n in 1..=6 {
            write(&format!("crates/use/u{n}.rs"), "let a = defined_crowd(); // USING-FILE\n");
        }
        run_git(&["add", "."], &dir).await;
        run_git(&["commit", "-m", "a name defined in two files and used in six"], &dir).await;
        run_git(&["push", state.storage.repo_dir(*repo_id).to_str().unwrap(), "main"], &dir).await;
        let sha = String::from_utf8(tokio::process::Command::new("git").args(["rev-parse", "HEAD"]).current_dir(&dir).output().await.unwrap().stdout).unwrap().trim().to_owned();
        sqlx::query("UPDATE spec_change_snapshot SET base_sha = $1 WHERE spec_change_id = $2").bind(&sha).bind(spec_change_id).execute(&state.db_pool).await.unwrap();
        sqlx::query("UPDATE agent_task SET description = 'Change `defined_crowd`.' WHERE id = $1").bind(task_id).execute(&state.db_pool).await.unwrap();

        let answer = mcp_as(app, agent, "compile_context_pack", serde_json::json!({"repo_id": repo_id.as_uuid(), "agent_task_id": task_id, "budget_tokens": 200_000})).await;
        let manifest = &answer["result"]["structuredContent"]["manifest"];
        assert!(manifest.is_object(), "{answer}");
        let keys = |list: &str| -> Vec<String> { manifest[list].as_array().unwrap().iter().map(|entry| entry["key"].as_str().unwrap().to_owned()).collect() };
        let (items, left_out, unavailable) = (keys("items"), keys("left_out"), keys("unavailable"));
        for path in ["crates/dfn/d1.rs", "crates/dfn/d2.rs"] {
            assert!(items.iter().any(|key| *key == format!("scope_file:{path}")), "{path} defines the name and must be in the scope: {items:?}");
        }
        assert!(!items.iter().chain(&left_out).any(|key| key.starts_with("scope_file:crates/use/")), "a file that only uses the name led into the scope: {items:?} {left_out:?}");
        assert!(!unavailable.iter().any(|key| key == "symbol:defined_crowd"), "a name that led to files is not said to be ambiguous: {unavailable:?}");
    }

    #[tokio::test]
    async fn a_change_without_a_pinned_text_is_named_in_the_unavailable_of_the_manifest() {
        let fixture = adopted().await;
        let Adopted { state, app, repo_id, spec_change_id, task_id, agent, .. } = &fixture;
        let with_text = mcp_as(app, agent, "compile_context_pack", serde_json::json!({"repo_id": repo_id.as_uuid(), "agent_task_id": task_id, "budget_tokens": 20_000})).await["result"]["structuredContent"]["manifest"].clone();
        assert!(with_text["items"].as_array().unwrap().iter().any(|item| item["kind"] == "change_file"), "the fixture's change has text: {with_text}");
        assert!(!with_text["unavailable"].as_array().unwrap().iter().any(|gone| gone["key"] == "change_files"), "{with_text}");

        sqlx::query("DELETE FROM spec_execution_plan WHERE spec_change_id = $1").bind(spec_change_id).execute(&state.db_pool).await.unwrap();
        sqlx::query("DELETE FROM spec_change_snapshot WHERE spec_change_id = $1").bind(spec_change_id).execute(&state.db_pool).await.unwrap();
        let answer = mcp_as(app, agent, "compile_context_pack", serde_json::json!({"repo_id": repo_id.as_uuid(), "agent_task_id": task_id, "budget_tokens": 20_000})).await;
        let manifest = &answer["result"]["structuredContent"]["manifest"];
        assert!(manifest.is_object(), "the pack is still compiled for the task: {answer}");
        assert!(!manifest["items"].as_array().unwrap().iter().any(|item| item["kind"] == "change_file"), "{manifest}");
        let gone = manifest["unavailable"].as_array().unwrap().iter().find(|gone| gone["key"] == "change_files").unwrap_or_else(|| panic!("the missing change text is not named: {manifest}"));
        assert!(gone["reason"].as_str().is_some_and(|reason| reason.contains("neither an approved proposal commit nor a snapshot")), "{gone}");
    }

    /// A word in backticks leads to files only when it looks like an identifier, and a name the text search finds in more than
    /// five files points to none of them; the name is said in `unavailable` (CF-D9, REQ-CFB-001). A rare identifier still works.
    #[tokio::test]
    async fn a_plain_word_and_a_crowded_name_do_not_pull_files_into_the_scope_but_a_rare_name_does() {
        let fixture = adopted().await;
        let Adopted { state, app, repo_id, spec_change_id, task_id, agent, .. } = &fixture;
        let dir = fixture._work.path().to_str().unwrap().to_owned();
        let write = |path: &str, text: &str| {
            let full = fixture._work.path().join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, text).unwrap();
        };
        // `digest` is a plain word found in two files: only its shape keeps it out. `crowded_name` has the shape of an identifier
        // and sits in seven files: only its frequency keeps it out. `rare_name` has the shape and sits in two.
        for n in 1..=2 {
            write(&format!("crates/shape/d{n}.rs"), "let digest = 1; // PLAIN-WORD-FILE\n");
        }
        for n in 1..=7 {
            write(&format!("crates/crowd/c{n}.rs"), "let a = crowded_name(); // CROWDED-FILE\n");
        }
        write("crates/rare/r1.rs", "pub fn rare_name() {} // RARE-DEFINITION\n");
        write("crates/rare/r2.rs", "let b = rare_name(); // RARE-USE\n");
        run_git(&["add", "."], &dir).await;
        run_git(&["commit", "-m", "files the task names by their words"], &dir).await;
        run_git(&["push", state.storage.repo_dir(*repo_id).to_str().unwrap(), "main"], &dir).await;
        let sha = String::from_utf8(tokio::process::Command::new("git").args(["rev-parse", "HEAD"]).current_dir(&dir).output().await.unwrap().stdout).unwrap().trim().to_owned();
        sqlx::query("UPDATE spec_change_snapshot SET base_sha = $1 WHERE spec_change_id = $2").bind(&sha).bind(spec_change_id).execute(&state.db_pool).await.unwrap();
        sqlx::query("UPDATE agent_task SET description = 'Change `digest`, `crowded_name` and `rare_name`.' WHERE id = $1").bind(task_id).execute(&state.db_pool).await.unwrap();

        let answer = mcp_as(app, agent, "compile_context_pack", serde_json::json!({"repo_id": repo_id.as_uuid(), "agent_task_id": task_id, "budget_tokens": 200_000})).await;
        let manifest = &answer["result"]["structuredContent"]["manifest"];
        assert!(manifest.is_object(), "{answer}");
        let keys = |list: &str| -> Vec<String> { manifest[list].as_array().unwrap().iter().map(|entry| entry["key"].as_str().unwrap().to_owned()).collect() };
        let (items, left_out, unavailable) = (keys("items"), keys("left_out"), keys("unavailable"));
        let named = |prefix: &str| items.iter().chain(&left_out).any(|key| key.starts_with(prefix));
        assert!(items.iter().any(|key| key == "scope_file:crates/rare/r1.rs"), "a rare identifier must still lead to its definition: {items:?}");
        assert!(!named("scope_file:crates/shape/"), "a plain word led to files: {items:?} {left_out:?}");
        assert!(!named("scope_file:crates/crowd/"), "a name found in seven files led to files: {items:?} {left_out:?}");
        assert!(unavailable.iter().any(|key| key == "symbol:crowded_name"), "the crowded name is not said: {unavailable:?}");
        let said = manifest["unavailable"].as_array().unwrap().iter().find(|gone| gone["key"] == "symbol:crowded_name").unwrap();
        assert_eq!(said["reason"], "ambiguous_symbol", "{said}");
        assert!(!unavailable.iter().any(|key| key.contains("digest")), "a plain word is dropped without a trace: {unavailable:?}");
    }

    /// Commits `files` on top of the fixture's repository and returns the new tip.
    async fn commit_files(fixture: &Adopted, files: &[(&str, &str)]) -> String {
        let dir = fixture._work.path().to_str().unwrap().to_owned();
        for (path, text) in files {
            let full = fixture._work.path().join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, text).unwrap();
        }
        run_git(&["add", "."], &dir).await;
        run_git(&["commit", "-m", "files the ad-hoc task names"], &dir).await;
        run_git(&["push", fixture.state.storage.repo_dir(fixture.repo_id).to_str().unwrap(), "main"], &dir).await;
        String::from_utf8(tokio::process::Command::new("git").args(["rev-parse", "HEAD"]).current_dir(&dir).output().await.unwrap().stdout).unwrap().trim().to_owned()
    }

    /// A task under the operations change of the fixture's repository: it has no adopted change.
    async fn ad_hoc_task(fixture: &Adopted, title: &str, description: &str) -> Uuid {
        let operations = fixture.state.spec.ensure_operations_change(fixture.repo_id).await.unwrap();
        let created = mcp_as(&fixture.app, &fixture.agent, "create_task", serde_json::json!({"repo_id": fixture.repo_id.as_uuid(), "title": title, "description": description, "repository_change_id": operations.id})).await;
        let id = created["result"]["structuredContent"]["id"].as_str().unwrap_or_else(|| panic!("the ad-hoc task was not created: {created}"));
        Uuid::parse_str(id).unwrap()
    }

    /// context-fabric 3.9 (REQ-CFB-001, REQ-CFB-002, CF-D13): a task that has no adopted change is compiled from its own
    /// title and description. The file its text names in backticks is in the pack, read at the tip of the default branch
    /// with the tip as its version; the change it does not have is named in `unavailable`, and nothing of another
    /// change of the repository is taken in its place. The same pack over MCP and over REST.
    ///
    /// It was red on a master that answered `the task has no adopted change to compile a pack from`.
    #[tokio::test]
    async fn a_task_without_an_adopted_change_is_compiled_from_its_title_and_description() {
        let fixture = adopted().await;
        let Adopted { app, repo_id, human, agent, approved_sha, .. } = &fixture;
        let repo_id = *repo_id;
        let text = "pub fn adhoc_probe_name() {} // ADHOC-SCOPE-FILE\n";
        let tip = commit_files(&fixture, &[("crates/adhoc/src/lib.rs", text)]).await;
        assert_ne!(&tip, approved_sha, "the fixture's tip moved past the approved commit of the other change");
        let task_id = ad_hoc_task(&fixture, "Probe the adhoc path", "Change `adhoc_probe_name`.").await;

        let over_mcp = mcp_as(app, agent, "compile_context_pack", serde_json::json!({"repo_id": repo_id.as_uuid(), "agent_task_id": task_id, "budget_tokens": 20_000})).await;
        let answer = over_mcp["result"]["structuredContent"].clone();
        let manifest = &answer["manifest"];
        assert!(manifest.is_object(), "the platform compiled no pack for the task: {over_mcp}");
        let uri = format!("/repos/{}/agent-tasks/{task_id}/compiled-context?budget_tokens=20000", repo_id.as_uuid());
        let (status, over_rest) = get_json_as(app, Some(human), &uri).await;
        assert_eq!(status, StatusCode::OK, "{over_rest}");
        let keys = |manifest: &serde_json::Value| manifest["items"].as_array().unwrap().iter().map(|item| item["key"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        assert_eq!(keys(&over_rest["manifest"]), keys(manifest), "REST and MCP compile the same pack");

        assert_eq!(manifest["schema_version"], 3, "the manifest is the one of the adopted tasks");
        let items = manifest["items"].as_array().unwrap();
        let scope = items.iter().find(|item| item["key"] == "scope_file:crates/adhoc/src/lib.rs").unwrap_or_else(|| panic!("the file the text names is not in the pack: {manifest}"));
        assert_eq!(scope["source"]["version"], tip, "the file is read at the tip and says so: {scope}");
        assert_eq!(scope["digest"], Sha256::digest(text.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect::<String>());
        assert_eq!(answer["contents"]["scope_file:crates/adhoc/src/lib.rs"], text);
        assert!(items.iter().any(|item| item["source"]["locator"] == format!("task:{task_id}")), "the task itself is in the pack: {manifest}");
        assert!(!items.iter().any(|item| item["kind"] == "change_file" || item["source"]["locator"].as_str().is_some_and(|locator| locator.starts_with("openspec/changes/"))), "a file of another change took the place of the missing one: {manifest}");
        let gone = manifest["unavailable"].as_array().unwrap().iter().find(|gone| gone["key"] == "change_files").unwrap_or_else(|| panic!("the missing change is not named: {manifest}"));
        assert!(gone["reason"].as_str().is_some_and(|reason| reason.contains("no adopted change")), "{gone}");
    }

    /// context-fabric 3.9 (REQ-CFB-004): the path scope of the token holds for a task without a change as for an adopted
    /// one. The file the text names outside the scope is in no list of the manifest and in no text, and the entry that says
    /// something is hidden carries no path; the file inside the scope is in the pack, so the test is not vacuous.
    #[tokio::test]
    async fn a_token_scoped_to_some_paths_gets_nothing_from_outside_them_for_a_task_without_a_change() {
        let fixture = adopted().await;
        let Adopted { state, app, repo_id, subject, .. } = &fixture;
        let repo_id = *repo_id;
        commit_files(&fixture, &[
            ("docs/adhoc_inside.md", "adhoc_inside_name ADHOC-INSIDE-TEXT\n"),
            ("crates/adhoc/src/hidden.rs", "pub fn adhoc_hidden_name() {} // ADHOC-HIDDEN-TEXT\n"),
        ]).await;
        let task_id = ad_hoc_task(&fixture, "Probe the scope", "Change `adhoc_inside_name` and `adhoc_hidden_name`.").await;
        let scope = auth::pat::AgentScope { repo_ids: None, path_globs: Some(vec!["docs/**".to_owned()]), tool_allowlist: None, agent_run_id: None , mcp_connections: None};
        let scoped = format!("Bearer {}", auth::pat::create_agent_scoped(&state.db_pool, subject, "scoped ad-hoc agent", None, scope).await.unwrap().token);
        let answer = mcp_as(app, &scoped, "compile_context_pack", serde_json::json!({"repo_id": repo_id.as_uuid(), "agent_task_id": task_id, "budget_tokens": 20_000, "hits_per_kind": 0})).await["result"]["structuredContent"].clone();
        let manifest = &answer["manifest"];
        assert!(manifest.is_object(), "{answer}");
        assert!(manifest["items"].as_array().unwrap().iter().any(|item| item["key"] == "scope_file:docs/adhoc_inside.md"), "the file inside the scope is the one that stays: {manifest}");
        for leaked in ["crates/adhoc", "hidden.rs", "ADHOC-HIDDEN-TEXT"] {
            assert!(!manifest.to_string().contains(leaked) && !answer["contents"].to_string().contains(leaked), "`{leaked}` of a path outside the token's scope is in the answer: {answer}");
        }
        assert!(manifest["unavailable"].as_array().unwrap().iter().any(|gone| gone["reason"] == "path_scope" && gone["key"].as_str().is_some_and(|key| key.starts_with("scope_file:"))), "the hidden file leaves no trace at all: {manifest}");
    }

    /// context-fabric 4.6 (REQ-CFB-003): a path the text of a task without a change names in backticks leads to that file, as
    /// the cited requirement of an adopted task does. The text names no identifier, so before this the pack held no file of
    /// the scope at all (`scope_files: 0` in the live run of 2026-10-25). A named path that is not in the commit is said, with
    /// its path, and is not dropped.
    ///
    /// It was red on a master that took files from the identifiers of the text only.
    #[tokio::test]
    async fn a_path_named_in_backticks_by_a_task_without_a_change_is_in_the_scope_of_its_pack() {
        let fixture = adopted().await;
        let Adopted { app, repo_id, agent, .. } = &fixture;
        let repo_id = *repo_id;
        let text = "pub fn tidy() {} // NAMED-PATH-FILE\n";
        let tip = commit_files(&fixture, &[("crates/adhoc/src/named.rs", text)]).await;
        let task_id = ad_hoc_task(&fixture, "Tidy the helper", "The helper in `crates/adhoc/src/named.rs` is wrong; `crates/adhoc/src/missing.rs` was meant to hold the test.").await;
        let answer = mcp_as(app, agent, "compile_context_pack", serde_json::json!({"repo_id": repo_id.as_uuid(), "agent_task_id": task_id, "budget_tokens": 20_000, "hits_per_kind": 0})).await["result"]["structuredContent"].clone();
        let manifest = &answer["manifest"];
        let item = manifest["items"].as_array().unwrap_or_else(|| panic!("no manifest: {answer}")).iter().find(|item| item["key"] == "scope_file:crates/adhoc/src/named.rs").unwrap_or_else(|| panic!("the file the text names by its path is not in the pack: {manifest}"));
        assert_eq!(item["source"]["version"], tip, "{item}");
        assert!(item["reason"].as_str().is_some_and(|reason| reason.contains("named_path")), "{item}");
        assert_eq!(answer["contents"]["scope_file:crates/adhoc/src/named.rs"], text);
        let gone = manifest["unavailable"].as_array().unwrap().iter().find(|gone| gone["key"] == "scope_file:crates/adhoc/src/missing.rs").unwrap_or_else(|| panic!("the named file that is not there is not said: {manifest}"));
        assert_eq!(gone["reason"], "not_found", "{gone}");
    }

    /// context-fabric 4.6 (REQ-CFB-004): a path the text names that the token may not see is not read and not named: the
    /// entry that says something is hidden carries no path, and the file inside the scope stays, so the test is not vacuous.
    #[tokio::test]
    async fn a_path_named_in_backticks_outside_the_token_scope_is_hidden_and_not_read() {
        let fixture = adopted().await;
        let Adopted { state, app, repo_id, subject, .. } = &fixture;
        let repo_id = *repo_id;
        commit_files(&fixture, &[
            ("docs/named_inside.md", "NAMED-INSIDE-TEXT\n"),
            ("crates/adhoc/src/named_hidden.rs", "pub fn hidden() {} // NAMED-HIDDEN-TEXT\n"),
        ]).await;
        let task_id = ad_hoc_task(&fixture, "Probe the named scope", "Edit `docs/named_inside.md` and `crates/adhoc/src/named_hidden.rs`.").await;
        let scope = auth::pat::AgentScope { repo_ids: None, path_globs: Some(vec!["docs/**".to_owned()]), tool_allowlist: None, agent_run_id: None , mcp_connections: None};
        let scoped = format!("Bearer {}", auth::pat::create_agent_scoped(&state.db_pool, subject, "scoped named-path agent", None, scope).await.unwrap().token);
        let answer = mcp_as(app, &scoped, "compile_context_pack", serde_json::json!({"repo_id": repo_id.as_uuid(), "agent_task_id": task_id, "budget_tokens": 20_000, "hits_per_kind": 0})).await["result"]["structuredContent"].clone();
        let manifest = &answer["manifest"];
        assert!(manifest["items"].as_array().unwrap_or_else(|| panic!("no manifest: {answer}")).iter().any(|item| item["key"] == "scope_file:docs/named_inside.md"), "the file inside the scope is the one that stays: {manifest}");
        assert!(!answer["contents"].to_string().contains("NAMED-HIDDEN-TEXT"), "text of a path outside the token's scope was read: {}", answer["contents"]);
        let unavailable = manifest["unavailable"].as_array().unwrap();
        assert!(unavailable.iter().any(|gone| gone["reason"] == "path_scope" && gone["key"].as_str().is_some_and(|key| key.starts_with("scope_file:"))), "the hidden file leaves no trace at all: {unavailable:?}");
        assert!(!serde_json::Value::Array(unavailable.clone()).to_string().contains("named_hidden"), "the path of a file outside the token's scope is in `unavailable`: {unavailable:?}");
    }

    /// context-fabric 3.9: a task of an adopted change is compiled as before. A newer commit on the default branch does not
    /// move its files off the approved commit, and the change text is still in the pack.
    #[tokio::test]
    async fn a_task_of_an_adopted_change_keeps_reading_the_approved_commit_after_the_tip_moves() {
        let fixture = adopted().await;
        let Adopted { app, repo_id, task_id, agent, approved_sha, .. } = &fixture;
        let (repo_id, task_id) = (*repo_id, *task_id);
        let tip = commit_files(&fixture, &[("crates/scope/src/lib.rs", "// MOVED-ON\npub fn compiled() {}\n")]).await;
        assert_ne!(&tip, approved_sha);
        let answer = mcp_as(app, agent, "compile_context_pack", serde_json::json!({"repo_id": repo_id.as_uuid(), "agent_task_id": task_id, "budget_tokens": 20_000})).await["result"]["structuredContent"].clone();
        let items = answer["manifest"]["items"].as_array().unwrap_or_else(|| panic!("no manifest: {answer}")).clone();
        let scope = items.iter().find(|item| item["key"] == "scope_file:crates/scope/src/lib.rs").unwrap();
        assert_eq!(scope["source"]["version"], *approved_sha, "{scope}");
        assert_eq!(answer["contents"]["scope_file:crates/scope/src/lib.rs"], SCOPE_FILE);
        assert!(items.iter().any(|item| item["kind"] == "change_file"), "the change text of an adopted task stays: {}", answer["manifest"]);
    }

    /// A run of the given arm: a deployment whose catalog body carries `context_mode` (or none), a run created on it the way the
    /// platform creates one (the arm is read from the deployment at creation), and the token of that run, the credential a worker
    /// calls `compile_context_pack` with. Nothing here sets the arm on the run directly.
    async fn run_token_on_deployment(fixture: &Adopted, context_mode: Option<&str>) -> (String, String) {
        let Adopted { state, repo_id, org_id, subject, .. } = fixture;
        let deployment_id = Uuid::new_v4();
        let slug = format!("arm-{}", deployment_id.simple());
        sqlx::query("INSERT INTO catalog_entity (id, org_id, kind, slug, current_version, created_by) VALUES ($1, $2, 'deployment', $3, 1, 'test')")
            .bind(deployment_id).bind(org_id.as_uuid()).bind(&slug).execute(&state.db_pool).await.unwrap();
        let mut body = serde_json::json!({"provider": "ollama", "model_id": "qwen", "enabled": true});
        if let Some(mode) = context_mode {
            body["context_mode"] = serde_json::json!(mode);
        }
        sqlx::query("INSERT INTO catalog_entity_version (entity_id, version, body, changed_by) VALUES ($1, 1, $2, 'test')")
            .bind(deployment_id).bind(&body).execute(&state.db_pool).await.unwrap();
        let run = state.agent_runs.create(metadata::NewAgentRun {
            id: Uuid::new_v4(), repo_id: *repo_id, system_id: None, spec_change_id: None, agent_task_id: None, repository_change_id: None, parent_run_id: None,
            subject: subject.clone(), token_kind: "agent".into(), harness: "claude".into(), provider: None, model_id: None, profile_id: None, profile_version: None,
            deployment_id: Some(slug), deployment_catalog_entity_id: Some(deployment_id), deployment_version: Some(1),
            model_secret_store: Some("platform".into()), model_secret_name: Some("key".into()), model_secret_version: Some(1),
        }).await.unwrap();
        let scope = auth::pat::AgentScope { repo_ids: Some(vec![*repo_id]), path_globs: None, tool_allowlist: None, agent_run_id: Some(run.id) , mcp_connections: None};
        let token = auth::pat::create_agent_scoped(&state.db_pool, subject, "ab arm", None, scope).await.unwrap().token;
        use base64::Engine;
        // The MCP door takes the token as a bearer, the REST door as the password of a git-style basic credential.
        (format!("Bearer {token}"), format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{token}"))))
    }

    /// context-ab-eval 2.1 (REQ-CAB-001, CAB-D2): the arm of the comparison is a setting of the deployment, read when the run is
    /// created and applied when the run asks the platform for its context. A run on a `legacy` deployment is refused the compiled
    /// pack, over both doors (the MCP tool and the REST route), and the refusal names the arm, which is the text the worker puts
    /// in the run journal; a run on a `compiled` deployment and one on a deployment without the setting get the pack as before.
    /// The task, the repository and the token's reach are the same in all three, so the arm is the only difference.
    ///
    /// It was red on a master that does not read the setting: the `legacy` run was given the pack.
    #[tokio::test]
    async fn a_run_on_a_legacy_deployment_is_refused_the_compiled_pack_and_one_on_a_compiled_deployment_gets_it() {
        let fixture = adopted().await;
        let Adopted { app, repo_id, task_id, .. } = &fixture;
        let (repo_id, task_id) = (*repo_id, *task_id);
        let args = serde_json::json!({"repo_id": repo_id.as_uuid(), "agent_task_id": task_id, "budget_tokens": 20_000});
        let rest = format!("/repos/{}/agent-tasks/{task_id}/compiled-context?budget_tokens=20000", repo_id.as_uuid());

        let (legacy, legacy_basic) = run_token_on_deployment(&fixture, Some("legacy")).await;
        let refused = mcp_as(app, &legacy, "compile_context_pack", args.clone()).await;
        assert!(refused["result"]["structuredContent"]["manifest"].is_null(), "a legacy run was given the compiled pack: {refused}");
        assert!(refused.to_string().contains("context_mode=legacy"), "the refusal names the arm: {refused}");
        let (status, over_rest) = get_json_as(app, Some(&legacy_basic), &rest).await;
        assert!(!status.is_success() && over_rest.to_string().contains("context_mode=legacy"), "the REST door refuses it too: {status} {over_rest}");

        for mode in [Some("compiled"), None] {
            let (token, basic) = run_token_on_deployment(&fixture, mode).await;
            let answer = mcp_as(app, &token, "compile_context_pack", args.clone()).await;
            assert!(answer["result"]["structuredContent"]["manifest"]["items"].is_array(), "a run with context_mode {mode:?} must get the pack: {answer}");
            let (status, over_rest) = get_json_as(app, Some(&basic), &rest).await;
            assert_eq!(status, StatusCode::OK, "{over_rest}");
        }
    }

    /// The REST door takes a token as the password of a git-style basic credential; `bearer` is `Bearer <token>`.
    fn basic_of(bearer: &str) -> String {
        use base64::Engine;
        format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", bearer.trim_start_matches("Bearer "))))
    }

    /// A merged merge request in the fixture's repository, as a task of the A/B sample leaves it: a branch of two commits
    /// that adds `src/gadget_reference.rs` and edits `docs/gearbox.md` (a file older than the merge request), merged with a
    /// merge commit. Returns the merge request id, the two branch commits and the merge commit.
    async fn merged_reference(fixture: &Adopted, title: &str) -> (Uuid, String, String, String) {
        let dir = fixture._work.path().to_str().unwrap().to_owned();
        let git_out = |args: &'static [&'static str]| {
            let dir = dir.clone();
            async move { String::from_utf8(tokio::process::Command::new("git").args(args).current_dir(&dir).output().await.unwrap().stdout).unwrap().trim().to_owned() }
        };
        run_git(&["checkout", "-b", "reference-branch"], &dir).await;
        std::fs::create_dir_all(fixture._work.path().join("src")).unwrap();
        std::fs::write(fixture._work.path().join("src/gadget_reference.rs"), "pub fn gadget_reference() {} // REFERENCE-NEW-FILE\n").unwrap();
        run_git(&["add", "."], &dir).await;
        run_git(&["commit", "-m", "add the gadget"], &dir).await;
        let first = git_out(&["rev-parse", "HEAD"]).await;
        std::fs::write(fixture._work.path().join("docs/gearbox.md"), format!("{GEARBOX_TEXT}REFERENCE-EDIT-OF-OLD-FILE\n")).unwrap();
        run_git(&["add", "."], &dir).await;
        run_git(&["commit", "-m", "edit the gearbox doc"], &dir).await;
        let second = git_out(&["rev-parse", "HEAD"]).await;
        run_git(&["checkout", "main"], &dir).await;
        run_git(&["merge", "--no-ff", "reference-branch", "-m", "Merge the gadget"], &dir).await;
        let merge = git_out(&["rev-parse", "HEAD"]).await;
        run_git(&["push", fixture.state.storage.repo_dir(fixture.repo_id).to_str().unwrap(), "main", "reference-branch"], &dir).await;
        let id = Uuid::new_v4();
        sqlx::query("INSERT INTO merge_request (id, target_repo_id, target_branch, source_repo_id, source_branch, title, description, author_subject, status, merge_commit_oid, merged_at) VALUES ($1, $2, 'main', $2, 'reference-branch', $3, 'the gadget', $4, 'merged', $5, now())")
            .bind(id).bind(fixture.repo_id.as_uuid()).bind(title).bind(&fixture.subject).bind(&merge).execute(&fixture.state.db_pool).await.unwrap();
        (id, first, second, merge)
    }

    /// context-ab-eval 2.2 (REQ-CAB-002, CAB-Q1 A): the index of the repository holds the merge request that solved the task
    /// of a sample run: the merge request, its commits and the merge commit, a file it added, a file it only edited, and a
    /// decision recorded on it. The pack of the run flagged with that merge request has none of its sources except the old
    /// file it edited (that file was there before the task); an ordinary run's pack keeps all of them. The exclusion is by
    /// source: a decoy merge request and a decoy decision with the same title, and a decoy commit, all from other sources,
    /// stay in the flagged run's pack.
    ///
    /// It was red on a master that has no flag on the run: both runs got every hit.
    #[tokio::test]
    async fn the_pack_of_a_sample_run_leaves_out_the_sources_of_its_reference_merge_request_and_an_ordinary_run_keeps_them() {
        let fixture = adopted().await;
        let Adopted { state, app, repo_id, task_id, agent, .. } = &fixture;
        let (repo_id, task_id) = (*repo_id, *task_id);
        let title = "calibrate the sprocket gearbox";
        let (reference, first, second, merge) = merged_reference(&fixture, title).await;
        let decoy_mr = Uuid::new_v4();
        let decoy_commit = format!("{:040x}", Uuid::new_v4().as_u128());
        let model = state.embedder.model_id().to_owned();
        let vector = state.embedder.embed(&["calibrate the sprocket gearbox".to_owned()]).await.unwrap().remove(0);
        let index = state.vector_index.as_ref();
        let blob = format!("{:040x}", Uuid::new_v4().as_u128());
        for sha in [&first, &second, &merge, &decoy_commit] {
            index.upsert_commit_embedding(repo_id, sha, &model, &vector).await.unwrap();
        }
        for path in ["src/gadget_reference.rs", "docs/gearbox.md"] {
            index.upsert_file_embedding(repo_id, path, &merge, &blob, &model, &vector).await.unwrap();
        }
        sqlx::query("INSERT INTO merge_request (id, target_repo_id, target_branch, source_repo_id, source_branch, title, description, author_subject) VALUES ($1, $2, 'main', $2, 'decoy-branch', $3, 'the gadget', $4)")
            .bind(decoy_mr).bind(repo_id.as_uuid()).bind(title).bind(&fixture.subject).execute(&state.db_pool).await.unwrap();
        for mr in [reference, decoy_mr] {
            index.upsert_merge_request_embedding(mr, repo_id, title, "the gadget", Some(&second), &model, &vector).await.unwrap();
        }
        // A decision recorded on the reference merge request, and a decoy with the same title recorded on the decoy merge request.
        let (decision_on_mr, decoy_decision) = (Uuid::new_v4(), Uuid::new_v4());
        for (decision, mr) in [(decision_on_mr, Some(reference)), (decoy_decision, Some(decoy_mr))] {
            sqlx::query("INSERT INTO decision_record (id, repo_id, title, body, author_subject, mr_id) VALUES ($1, $2, $3, 'why the gadget', $4, $5)")
                .bind(decision).bind(repo_id.as_uuid()).bind(title).bind(&fixture.subject).bind(mr).execute(&state.db_pool).await.unwrap();
            index.upsert_decision_record_embedding(decision, repo_id, title, "why the gadget", None, mr, "human", chrono::Utc::now(), &model, &vector).await.unwrap();
        }
        // A hit is in the answer when it is an item or is named as unavailable (a commit the stand-in index has no message for).
        let keys = |answer: &serde_json::Value| {
            let manifest = &answer["manifest"];
            let items = manifest["items"].as_array().unwrap_or_else(|| panic!("no manifest: {answer}"));
            items.iter().chain(manifest["unavailable"].as_array().into_iter().flatten()).map(|item| item["key"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
        };
        let compile = |bearer: String| {
            let app = app.clone();
            async move { mcp_as(&app, &bearer, "compile_context_pack", serde_json::json!({"repo_id": repo_id.as_uuid(), "agent_task_id": task_id, "budget_tokens": 200_000, "hits_per_kind": 20})).await["result"]["structuredContent"].clone() }
        };
        let make_run = |reference: Option<Uuid>| {
            let app = app.clone();
            let agent = agent.clone();
            async move {
                let mut args = serde_json::json!({"repo_id": repo_id.as_uuid(), "harness": "ab-sample"});
                if let Some(reference) = reference { args["reference_merge_request_id"] = serde_json::json!(reference); }
                let made = mcp_as(&app, &agent, "create_agent_run", args).await;
                format!("Bearer {}", made["result"]["structuredContent"]["grant_token"].as_str().unwrap_or_else(|| panic!("run not created: {made}")))
            }
        };
        // The REST door pins the same flag on the run it creates.
        let (status, rest_run) = post_json_as(app, Some(&basic_of(agent)), &format!("/repos/{}/agent-runs", repo_id.as_uuid()), serde_json::json!({"harness": "ab-rest", "reference_merge_request_id": reference})).await;
        assert!(status.is_success(), "{rest_run}");
        let pinned: Option<Uuid> = sqlx::query_scalar("SELECT reference_merge_request_id FROM agent_run WHERE id = $1").bind(Uuid::parse_str(rest_run["id"].as_str().unwrap()).unwrap()).fetch_one(&state.db_pool).await.unwrap();
        assert_eq!(pinned, Some(reference), "the run created over REST carries the reference");
        let (ordinary, sample) = (compile(make_run(None).await).await, compile(make_run(Some(reference)).await).await);
        let (ordinary, sample) = (keys(&ordinary), keys(&sample));
        let repo = repo_id.as_uuid();
        let commit_key = |sha: &str| format!("commit:{repo}:{sha}");
        let file_key = |path: &str| format!("file:{repo}:{path}");
        let mr_key = |id: Uuid| format!("merge_request:{id}");

        let decision_key = |id: Uuid| format!("decision:{id}");
        let reference_sources = [commit_key(&first), commit_key(&second), commit_key(&merge), file_key("src/gadget_reference.rs"), mr_key(reference), decision_key(decision_on_mr)];
        for key in &reference_sources {
            // Present in the ordinary run (or unavailable only because the stand-in index has no text for it): the proof that the
            // sample run lacks it is that the ordinary one has it.
            assert!(ordinary.contains(key), "the ordinary run must keep {key}: {ordinary:?}");
            assert!(!sample.contains(key), "the sample run must not see {key}: {sample:?}");
        }
        // The edited file existed before the task, so it stays; so do sources of other origin with the same words.
        for key in [file_key("docs/gearbox.md"), mr_key(decoy_mr), commit_key(&decoy_commit), decision_key(decoy_decision)] {
            assert!(sample.contains(&key), "the sample run must keep {key}: {sample:?}");
        }
    }

    /// A run is flagged only with a merge request that is merged into the repository of the run: an unknown one, an open one
    /// and one of another repository are refused when the run is created, over MCP and over REST, so a flag that would leave
    /// nothing out cannot be set by mistake.
    #[tokio::test]
    async fn a_run_cannot_be_flagged_with_a_merge_request_that_is_unknown_open_or_in_another_repository() {
        let fixture = adopted().await;
        let Adopted { state, app, repo_id, agent, .. } = &fixture;
        let open_mr = Uuid::new_v4();
        sqlx::query("INSERT INTO merge_request (id, target_repo_id, target_branch, source_repo_id, source_branch, title, description, author_subject) VALUES ($1, $2, 'main', $2, 'open-branch', 'open', '', $3)")
            .bind(open_mr).bind(repo_id.as_uuid()).bind(&fixture.subject).execute(&state.db_pool).await.unwrap();
        let other_repo = RepoId::generate();
        state.git_backend.create_repo(other_repo).await.unwrap();
        state.metadata.create_repository(other_repo, common::RepoPath::new(format!("other-{}", Uuid::new_v4().simple())).unwrap(), Some(fixture.org_id.as_uuid()), "/tmp/unused").await.unwrap();
        let foreign_mr = Uuid::new_v4();
        sqlx::query("INSERT INTO merge_request (id, target_repo_id, target_branch, source_repo_id, source_branch, title, description, author_subject, status, merge_commit_oid, merged_at) VALUES ($1, $2, 'main', $2, 'b', 'foreign', '', $3, 'merged', $4, now())")
            .bind(foreign_mr).bind(other_repo.as_uuid()).bind(&fixture.subject).bind("a".repeat(40)).execute(&state.db_pool).await.unwrap();
        for (what, mr) in [("unknown", Uuid::new_v4()), ("open", open_mr), ("foreign", foreign_mr)] {
            let made = mcp_as(app, agent, "create_agent_run", serde_json::json!({"repo_id": repo_id.as_uuid(), "harness": "ab-sample", "reference_merge_request_id": mr})).await;
            assert!(made.to_string().contains("reference_merge_request_id") && made["result"]["structuredContent"]["id"].is_null(), "{what} merge request must be refused: {made}");
        }
        let rest = format!("/repos/{}/agent-runs", repo_id.as_uuid());
        let (status, body) = post_json_as(app, Some(&basic_of(agent)), &rest, serde_json::json!({"harness": "ab-sample", "reference_merge_request_id": open_mr})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "the REST door refuses an open merge request too: {body}");
        let runs: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_run WHERE repo_id = $1 AND harness = 'ab-sample'").bind(repo_id.as_uuid()).fetch_one(&state.db_pool).await.unwrap();
        assert_eq!(runs, 0, "a refused flag leaves no run behind");
    }
