use super::*;

    /// `mvp-ai-programming-path` task 3.3 (slice 2): a human asks an explorer
    /// a question inside a conversation. The question becomes an ordinary
    /// message, exactly one agent task carries it (linked to the session, and to
    /// the repository's operations change so the run that answers it can carry a
    /// write trace), and asking the same question again -- a retried request --
    /// neither duplicates the message nor the task.
    #[tokio::test]
    async fn asking_an_explorer_records_the_question_creates_one_linked_task_and_is_idempotent() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Conversation Org", common::OrgSlug::new(format!("conversation_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("conversation-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        let other_repo_id = create_repo_in_org(&state, org_id, &format!("other-{}", Uuid::new_v4().simple())).await;
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Developer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org_id, "carol", metadata::Role::Developer, metadata::Effect::Allow).await;
        let alice = authenticated_as(&pool, "alice").await;
        let carol = authenticated_as(&pool, "carol").await;
        let bob = authenticated_as(&pool, "bob").await;
        let app = build_app(state.clone());

        let (_, session) = post_json_as(&app, Some(&alice), &format!("/repos/{}/conversations", repo_id.as_uuid()), serde_json::json!({})).await;
        let session_id = session["id"].as_str().unwrap();
        let session_uuid = Uuid::parse_str(session_id).unwrap();
        let explore_uri = format!("/repos/{}/conversations/{session_id}/explore", repo_id.as_uuid());
        let events_uri = format!("/repos/{}/conversations/{session_id}/events", repo_id.as_uuid());

        // Simulate a process crash after the question and deterministic task
        // persisted, but before conversation_explore_request linked them.
        let question = "Where is the ConversationRepository trait defined?";
        state.conversations.append_event(metadata::NewConversationEvent {
            session_id: session_uuid,
            client_event_id: "q1".to_string(),
            kind: "message".to_string(),
            actor_subject: "alice".to_string(),
            payload: serde_json::json!({ "text": question }),
        }).await.unwrap();
        let operations = state.spec.ensure_operations_change(repo_id).await.unwrap();
        let orphan_task_id: Uuid = sqlx::query_scalar(
            "SELECT md5('enterprise-git-platform:explore-task:v1:' || $1::text || ':' || $2)::uuid",
        ).bind(session_uuid).bind("q1").fetch_one(&pool).await.unwrap();
        state.agent_tasks.create(
            orphan_task_id, repo_id, "Explore: Where is the ConversationRepository trait defined?",
            question, metadata::AgentTaskPriority::Normal, "alice", None, Some(operations.id), &["explore".to_string()],
        ).await.unwrap();

        let (status, first) = post_json_as(&app, Some(&alice), &explore_uri, serde_json::json!({ "client_event_id": "q1", "question": question })).await;
        assert_eq!(status, StatusCode::CREATED, "got {first}");
        assert_eq!(first["task_id"], orphan_task_id.to_string(), "retry must recover the task from before the simulated crash");
        let task_id: Uuid = first["task_id"].as_str().unwrap().parse().unwrap();
        assert_eq!(first["event"]["kind"], "message");
        assert_eq!(first["event"]["payload"]["text"], "Where is the ConversationRepository trait defined?");

        // The task: open, tagged, and attached to the operations change.
        let (title, status_col, tags, rc_kind): (String, String, Vec<String>, Option<String>) = sqlx::query_as(
            "SELECT t.title, t.status, t.skill_tags, rc.kind FROM agent_task t LEFT JOIN repository_change rc ON rc.id = t.repository_change_id WHERE t.id = $1",
        )
        .bind(task_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(title.starts_with("Explore: Where is the ConversationRepository"), "{title}");
        assert_eq!(status_col, "open");
        assert_eq!(tags, vec!["explore".to_string()]);
        assert_eq!(rc_kind.as_deref(), Some("operations"), "the task must carry the operations change so the run that answers it can carry a write trace");

        // The link: the task publishes into exactly this session.
        let link: (Uuid,) = sqlx::query_as("SELECT session_id FROM conversation_explore_request WHERE agent_task_id = $1").bind(task_id).fetch_one(&pool).await.unwrap();
        assert_eq!(link.0.to_string(), session_id);

        // A retried request: same task, no second message, no second task.
        let (status, again) = post_json_as(&app, Some(&alice), &explore_uri, serde_json::json!({ "client_event_id": "q1", "question": "Where is the ConversationRepository trait defined?" })).await;
        assert_eq!(status, StatusCode::OK, "a retry must not be a new 201, got {again}");
        assert_eq!(again["task_id"], first["task_id"]);
        let alice_mcp = format!("Bearer {}", auth::pat::create(&pool, "alice", "explore-mcp", None).await.unwrap().token);
        let mcp_session = mcp_initialize(&app).await;
        let via_mcp = mcp_call_tool(
            &app,
            &mcp_session,
            Some(&alice_mcp),
            "ask_explorer",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "session_id": session_uuid,
                "client_event_id": "q1", "question": question,
            }),
        )
        .await;
        assert_eq!(via_mcp["result"]["structuredContent"]["task_id"], first["task_id"], "MCP retry must reuse the REST task: {via_mcp}");
        assert_eq!(via_mcp["result"]["structuredContent"]["created"], false, "MCP retry must not create another task: {via_mcp}");
        // The controller turns this event into a Job; a retry must not start a second one.
        let announced: (i64,) = sqlx::query_as("SELECT count(*) FROM outbox WHERE topic = $1 AND event_key = $2 AND payload->>'new_status' = 'open' AND payload->'skill_tags' ? 'explore'")
            .bind(events::TASK_STATUS_CHANGED_TOPIC)
            .bind(task_id.to_string())
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(announced.0, 1, "the explore task must be announced to the controller exactly once, retries included");
        let (_, events) = get_json_as(&app, Some(&alice), &events_uri).await;
        assert_eq!(events.as_array().unwrap().len(), 1, "a retried question must not duplicate the message, got {events}");
        let tasks: (i64,) = sqlx::query_as("SELECT count(*) FROM agent_task WHERE repo_id = $1 AND title LIKE 'Explore:%'").bind(repo_id.as_uuid()).fetch_one(&pool).await.unwrap();
        assert_eq!(tasks.0, 1, "a retried question must not create a second task");

        // A private conversation is not found by another person (REQ-DLG-018); the owner shares it, and then the owner-only rule applies.
        let (status, hidden) = post_json_as(&app, Some(&carol), &explore_uri, serde_json::json!({ "client_event_id": "q2", "question": "x" })).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "another person's private conversation is not found, got {hidden}");
        let (status, shared) = patch_json_as(&app, Some(&alice), &format!("/repos/{}/conversations/{session_id}", repo_id.as_uuid()), serde_json::json!({"visibility": "public"})).await;
        assert_eq!(status, StatusCode::OK, "{shared}");

        // Only the session's own owner may put a task on the queue in its name.
        let (status, denied) = post_json_as(&app, Some(&carol), &explore_uri, serde_json::json!({ "client_event_id": "q2", "question": "x" })).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "a repository member who does not own the conversation must be refused, got {denied}");
        let (status, denied) = post_json_as(&app, Some(&bob), &explore_uri, serde_json::json!({ "client_event_id": "q3", "question": "x" })).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "no ACL, got {denied}");
        let (status, bad) = post_json_as(&app, Some(&alice), &explore_uri, serde_json::json!({ "client_event_id": "q4", "question": "   " })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "an empty question, got {bad}");
        let wrong_repo = format!("/repos/{}/conversations/{session_id}/explore", other_repo_id.as_uuid());
        let (status, _) = post_json_as(&app, Some(&alice), &wrong_repo, serde_json::json!({ "client_event_id": "q5", "question": "x" })).await;
        assert!(status == StatusCode::NOT_FOUND || status == StatusCode::FORBIDDEN, "a session must not resolve through another repository, got {status}");
        let tasks: (i64,) = sqlx::query_as("SELECT count(*) FROM agent_task WHERE repo_id = $1 AND title LIKE 'Explore:%'").bind(repo_id.as_uuid()).fetch_one(&pool).await.unwrap();
        assert_eq!(tasks.0, 1, "refused requests must leave no task behind");
    }

    /// `mvp-ai-programming-path` task 3.3 (slice 2): the run that answers an
    /// explore question publishes its tool trace, its sources and its answer
    /// into the conversation that asked -- found through the task the question
    /// created, never through anything the run merely claims. Retrying the
    /// publish is a no-op, a run that is not answering a conversation question
    /// cannot write into any conversation, and the "written by an agent run"
    /// marker cannot be forged through the plain event endpoint.
    /// A stand-in for the model that has no network and no bundle: a bag of words hashed into 384 dimensions,
    /// so two texts that share words are near. It says nothing about what the real model does; it lets the
    /// indexer, the store and the tool be proved end to end on a real repository and a real database.
    pub(super) struct BagOfWordsEmbedder {
        pub(super) calls: std::sync::atomic::AtomicUsize,
    }

    #[async_trait::async_trait]
    impl intelligence::Embedder for BagOfWordsEmbedder {
        async fn embed(&self, texts: &[String]) -> common::Result<Vec<Vec<f32>>> {
            self.calls.fetch_add(texts.len(), std::sync::atomic::Ordering::SeqCst);
            Ok(texts
                .iter()
                .map(|text| {
                    let mut vector = vec![0f32; intelligence::EMBEDDING_DIMENSIONS];
                    let lowered = text.to_lowercase();
                    let words: std::collections::BTreeSet<&str> = lowered.split(|c: char| !c.is_alphabetic()).filter(|w| w.len() > 2).collect();
                    for word in words {
                        let hash = word.bytes().fold(5381usize, |h, b| h.wrapping_mul(33).wrapping_add(b as usize));
                        vector[hash % intelligence::EMBEDDING_DIMENSIONS] += 1.0;
                    }
                    let norm = vector.iter().map(|x| x * x).sum::<f32>().sqrt().max(1.0);
                    vector.iter().map(|x| x / norm).collect()
                })
                .collect())
        }
        fn dimensions(&self) -> usize {
            intelligence::EMBEDDING_DIMENSIONS
        }
        fn model_id(&self) -> &str {
            "test-bag-of-words"
        }
    }

    /// Windows of code through the whole path: a cold start cuts a source file far over the whole-file limit
    /// into windows and skips what is already covered; a push replaces the windows of a changed file, removes
    /// those of a deleted or renamed one, and leaves vendored code, data files and prose without any; and
    /// `semantic_search_code` over the real MCP route finds the function deep inside the long file, with the
    /// lines to read, for a caller that may read the repository and for nobody else.
    #[tokio::test]
    async fn code_windows_are_indexed_by_a_cold_start_and_by_a_push_and_found_by_meaning() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let embedder = Arc::new(BagOfWordsEmbedder { calls: std::sync::atomic::AtomicUsize::new(0) });
        state.embedder = embedder.clone();
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Chunk Org", common::OrgSlug::new(format!("chunk_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("chunk-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        bind_and_invalidate(&state, org_id, "chunk-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let agent_token = auth::pat::create_agent(&pool, "chunk-agent", "chunk agent", None).await.unwrap();
        let agent = format!("Bearer {}", agent_token.token);
        let outsider_token = auth::pat::create_agent(&pool, "chunk-outsider", "chunk outsider", None).await.unwrap();
        let outsider = format!("Bearer {}", outsider_token.token);

        // A source file well over the whole-file limit (512 KB) with the wanted function deep inside it.
        let mut big = String::new();
        for n in 0..20_000 {
            big.push_str(&format!("fn f{n}() {{ let a = {n}; }}\n"));
            if n == 14_000 {
                big.push_str("/// Publishes the explorer answer into the conversation of the asking person.\nasync fn publish_explorer_answer_into_conversation() {}\n");
            }
        }
        assert!(big.len() > 512 * 1024, "{} bytes", big.len());
        let work = tempfile::tempdir().unwrap();
        let dir = work.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], dir).await;
        run_git(&["config", "user.email", "test@example.com"], dir).await;
        run_git(&["config", "user.name", "Test"], dir).await;
        let write = |path: &str, content: &str| {
            let full = work.path().join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, content).unwrap();
        };
        write("crates/gw/src/big.rs", &big);
        write("src/small.rs", "fn tiny() { let sprocket = 1; }\n");
        write("src/to_rename.rs", "fn renamed_function_body() { let gizmo = 2; }\n");
        write("NOTES.md", "# Notes\nPublishes the explorer answer into the conversation (prose).\n");
        write("config.json", "{\"publishes\": \"explorer answer conversation\"}\n");
        write("crates/gw/tests/publish.rs", "// Publishes the explorer answer into the conversation of the asking person.\nfn publishes_the_explorer_answer_into_the_conversation() {}\n");
        write("vendor/dep/lib.rs", "fn publish_explorer_answer_into_conversation_vendored() {}\n");
        run_git(&["add", "-A"], dir).await;
        run_git(&["commit", "-m", "c1"], dir).await;
        run_git(&["push", state.storage.repo_dir(repo_id).to_str().unwrap(), "main"], dir).await;
        let c1 = rev_parse(dir, "main").await;
        let index = state.vector_index.clone();
        let git_backend = state.git_backend.clone();
        let windows_of = |path: &str| {
            let (pool, path) = (pool.clone(), path.to_owned());
            async move {
                let (n,): (i64,) = sqlx::query_as("SELECT count(*) FROM code_chunk_embedding WHERE repo_id = $1 AND path = $2").bind(repo_id.as_uuid()).bind(path).fetch_one(&pool).await.unwrap();
                n
            }
        };

        // Cold start.
        semantic_file_indexer::backfill_repository(git_backend.as_ref(), embedder.as_ref(), index.as_ref(), repo_id, common::Oid::new(c1.clone()).unwrap()).await.unwrap();
        assert!(windows_of("crates/gw/src/big.rs").await > 300, "a source file over the whole-file limit is cut into windows");
        assert_eq!(windows_of("src/small.rs").await, 1);
        for not_code in ["NOTES.md", "config.json", "vendor/dep/lib.rs"] {
            assert_eq!(windows_of(not_code).await, 0, "{not_code} is not source code to cut into windows");
        }
        let after_first = embedder.calls.load(std::sync::atomic::Ordering::SeqCst);
        semantic_file_indexer::backfill_repository(git_backend.as_ref(), embedder.as_ref(), index.as_ref(), repo_id, common::Oid::new(c1.clone()).unwrap()).await.unwrap();
        assert_eq!(embedder.calls.load(std::sync::atomic::Ordering::SeqCst), after_first, "a second start over the same blobs embeds nothing");

        // The tool, over the real MCP route.
        let app = build_app(state.clone());
        let session = mcp_initialize(&app).await;
        let query = "publishes the explorer answer into the conversation";
        let found = mcp_call_tool(&app, &session, Some(&agent), "semantic_search_code", serde_json::json!({ "repo_id": repo_id.as_uuid(), "query": query })).await;
        let hits = found["result"]["structuredContent"]["hits"].as_array().unwrap_or_else(|| panic!("semantic_search_code failed: {found}")).clone();
        assert_eq!(hits[0]["path"], "crates/gw/src/big.rs", "{found}");
        assert!(hits.iter().all(|h| h["path"] != "crates/gw/tests/publish.rs"), "test code is left out by default: {found}");
        let with_tests = mcp_call_tool(&app, &session, Some(&agent), "semantic_search_code", serde_json::json!({ "repo_id": repo_id.as_uuid(), "query": query, "include_tests": true })).await;
        assert!(with_tests["result"]["structuredContent"]["hits"].as_array().unwrap().iter().any(|h| h["path"] == "crates/gw/tests/publish.rs" && h["is_test"] == true), "and found when asked: {with_tests}");
        let (start, end) = (hits[0]["start_line"].as_i64().unwrap(), hits[0]["end_line"].as_i64().unwrap());
        let function_line = big.lines().position(|l| l.starts_with("async fn publish_explorer_answer_into_conversation")).unwrap() as i64 + 1;
        assert!(start <= function_line && function_line <= end, "the window holds the function (line {function_line}), not the head of the file: {start}-{end}; hits {:?}", hits.iter().map(|h| (h["start_line"].as_i64(), h["end_line"].as_i64(), h["distance"].as_f64())).collect::<Vec<_>>());
        assert!(start > 1000, "deep inside the file, out of reach of a vector over its first 512 tokens: {start}");
        assert_eq!(hits.iter().filter(|h| h["path"] == "crates/gw/src/big.rs").count().min(2), hits.iter().filter(|h| h["path"] == "crates/gw/src/big.rs").count(), "at most two windows of one file");
        assert!(hits.iter().all(|h| !h["path"].as_str().unwrap().starts_with("vendor/")));
        let limited = mcp_call_tool(&app, &session, Some(&agent), "semantic_search_code", serde_json::json!({ "repo_id": repo_id.as_uuid(), "query": query, "limit": 1 })).await;
        assert_eq!(limited["result"]["structuredContent"]["hits"].as_array().unwrap().len(), 1);
        let empty = mcp_call_tool(&app, &session, Some(&agent), "semantic_search_code", serde_json::json!({ "repo_id": repo_id.as_uuid(), "query": "  " })).await;
        assert!(empty["result"]["structuredContent"].is_null(), "an empty query is refused: {empty}");
        let session2 = mcp_initialize(&app).await;
        let denied = mcp_call_tool(&app, &session2, Some(&outsider), "semantic_search_code", serde_json::json!({ "repo_id": repo_id.as_uuid(), "query": query })).await;
        assert!(denied["result"]["structuredContent"].is_null(), "a caller with no read access gets no code: {denied}");

        // A push: the long file loses the function, one file is deleted, one renamed, a prose file changes.
        let shorter: String = big.lines().filter(|l| !l.contains("publish_explorer_answer_into_conversation") && !l.starts_with("/// Publishes")).map(|l| format!("{l}\n")).collect();
        write("crates/gw/src/big.rs", &shorter);
        std::fs::remove_file(work.path().join("src/small.rs")).unwrap();
        run_git(&["mv", "src/to_rename.rs", "src/renamed.rs"], dir).await;
        write("NOTES.md", "# Notes\nchanged\n");
        write("vendor/dep/lib.rs", "fn publish_explorer_answer_into_conversation_vendored() { let changed = 1; }\n");
        run_git(&["add", "-A"], dir).await;
        run_git(&["commit", "-m", "c2"], dir).await;
        run_git(&["push", state.storage.repo_dir(repo_id).to_str().unwrap(), "main"], dir).await;
        let c2 = rev_parse(dir, "main").await;
        let payload = serde_json::to_vec(&events::RepositoryUpdated { repo: repo_id.to_string(), r#ref: "refs/heads/main".into(), old: c1.clone(), new: c2.clone() }).unwrap();
        let outcome = semantic_file_indexer::index(git_backend.as_ref(), embedder.as_ref(), index.as_ref(), &payload).await;
        assert!(matches!(outcome, dlq::HandlerOutcome::Handled), "{outcome:?}");
        assert_eq!(windows_of("src/small.rs").await, 0, "a deleted file keeps no windows");
        assert_eq!(windows_of("src/to_rename.rs").await, 0, "a renamed file keeps none under its old name");
        assert_eq!(windows_of("src/renamed.rs").await, 1, "and has them under the new one");
        assert_eq!(windows_of("vendor/dep/lib.rs").await, 0, "a pushed change to vendored code is not windowed either");
        assert_eq!(windows_of("NOTES.md").await, 0);
        let (blob,): (String,) = sqlx::query_as("SELECT blob_oid FROM code_chunk_embedding WHERE repo_id = $1 AND path = 'crates/gw/src/big.rs' LIMIT 1").bind(repo_id.as_uuid()).fetch_one(&pool).await.unwrap();
        let expected_blob = rev_parse(dir, "HEAD:crates/gw/src/big.rs").await;
        assert_eq!(blob, expected_blob, "the windows were cut from the new version of the file");
        let again = mcp_call_tool(&app, &session, Some(&agent), "semantic_search_code", serde_json::json!({ "repo_id": repo_id.as_uuid(), "query": query })).await;
        let hits = again["result"]["structuredContent"]["hits"].as_array().unwrap();
        assert!(hits.iter().all(|h| h["preview"].as_str().map(|p| !p.contains("publish_explorer_answer_into_conversation")).unwrap_or(true)), "a window of the old version is still found: {again}");
    }

    /// `search_code` through the real MCP route on a real repository: the file with the wanted definition ranks
    /// first although tests and other files share its words, the lines carry 1-based numbers, the prefix and the
    /// limit narrow the answer, and a caller with no read access gets nothing. The tree is the shape of the real
    /// repository (a long source file whose tests sit at its end), which is where a scoring tried on a toy tree
    /// fails.
    #[tokio::test]
    async fn search_code_ranks_the_definition_first_and_obeys_acl_prefix_and_limit() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Search Org", common::OrgSlug::new(format!("search_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("search-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        bind_and_invalidate(&state, org_id, "search-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let agent_token = auth::pat::create_agent(&pool, "search-agent", "search agent", None).await.unwrap();
        let agent = format!("Bearer {}", agent_token.token);
        let outsider_token = auth::pat::create_agent(&pool, "search-outsider", "search outsider", None).await.unwrap();
        let outsider = format!("Bearer {}", outsider_token.token);

        let handler = "use x;\n\nimpl Gateway {\n    #[tool(name = \"publish_explore_result\")]\n    async fn publish_explore_result(&self, params: P) -> R {\n        let model_id = run.model_id;\n    }\n}\n";
        let mut tests = String::from("#[cfg(test)]\nmod tests {\n");
        for n in 0..30 {
            tests.push_str(&format!("    #[tokio::test]\n    async fn publish_explore_result_case_{n}() {{ publish_explore_result(); model_id; explorer; }}\n"));
        }
        tests.push_str("}\n");
        let work = tempfile::tempdir().unwrap();
        let dir = work.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], dir).await;
        run_git(&["config", "user.email", "test@example.com"], dir).await;
        run_git(&["config", "user.name", "Test"], dir).await;
        for (path, content) in [
            ("crates/gw/src/lib.rs", format!("{handler}{tests}")),
            ("apps/controller/src/explore.rs", "async fn publish_explore(&mut self, answer: &str) {\n    self.emit(ExploreAnswer { answer });\n}\n".to_owned()),
            ("docs/explorer.md", "# Explorer\nThe explorer publishes an answer and its model_id.\n".to_owned()),
            ("target/debug/generated.rs", "fn publish_explore_result() {}\n".to_owned()),
        ] {
            let full = work.path().join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, content).unwrap();
        }
        run_git(&["add", "-A", "-f"], dir).await;
        run_git(&["commit", "-m", "tree"], dir).await;
        run_git(&["push", state.storage.repo_dir(repo_id).to_str().unwrap(), "main"], dir).await;
        let app = build_app(state);

        let session = mcp_initialize(&app).await;
        let search = |arguments: serde_json::Value| { let (app, session, agent) = (&app, &session, &agent); async move { mcp_call_tool(app, session, Some(agent), "search_code", arguments).await } };
        let found = search(serde_json::json!({ "repo_id": repo_id.as_uuid(), "query": "explorer publish result model_id" })).await;
        let out = &found["result"]["structuredContent"];
        assert!(out.is_object(), "search_code failed: {found}");
        let paths: Vec<&str> = out["hits"].as_array().unwrap().iter().map(|h| h["path"].as_str().unwrap()).collect();
        assert_eq!(paths[0], "crates/gw/src/lib.rs", "the definition's file first, not the file of tests that repeats its words: {out}");
        assert!(!paths.iter().any(|p| p.starts_with("target/")), "a build directory is not searched: {paths:?}");
        let best = &out["hits"][0]["lines"][0];
        assert_eq!((best["line"].as_u64(), best["words"].as_u64()), (Some(5), Some(3)), "the definition line, 1-based: {out}");
        assert_eq!(out["files_matched"], 3, "{out}");
        assert_eq!(out["truncated"], false);
        assert!(out["words"].as_array().unwrap().iter().any(|w| w == "model_id"));

        let narrowed = search(serde_json::json!({ "repo_id": repo_id.as_uuid(), "query": "explorer publish", "path_prefix": "docs" })).await;
        let narrowed_paths: Vec<&str> = narrowed["result"]["structuredContent"]["hits"].as_array().unwrap().iter().map(|h| h["path"].as_str().unwrap()).collect();
        assert_eq!(narrowed_paths, ["docs/explorer.md"], "only what is under the prefix: {narrowed}");
        let one = search(serde_json::json!({ "repo_id": repo_id.as_uuid(), "query": "explorer publish result model_id", "limit": 1 })).await;
        assert_eq!(one["result"]["structuredContent"]["hits"].as_array().unwrap().len(), 1);
        assert_eq!(one["result"]["structuredContent"]["files_matched"], 3, "the limit does not hide how many matched");

        let nothing = search(serde_json::json!({ "repo_id": repo_id.as_uuid(), "query": "a to" })).await;
        assert!(nothing["result"]["structuredContent"].is_null(), "a query with no usable word is refused: {nothing}");
        let escape = search(serde_json::json!({ "repo_id": repo_id.as_uuid(), "query": "explorer", "path_prefix": "../outside" })).await;
        assert!(escape["result"]["structuredContent"].is_null(), "a prefix outside the repository is refused: {escape}");

        let session = mcp_initialize(&app).await;
        let denied = mcp_call_tool(&app, &session, Some(&outsider), "search_code", serde_json::json!({ "repo_id": repo_id.as_uuid(), "query": "explorer publish" })).await;
        assert!(denied["result"]["structuredContent"].is_null(), "a caller with no read access gets no code: {denied}");
    }

    #[tokio::test]
    async fn publish_explore_result_writes_trace_sources_and_answer_into_the_asking_session_only() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Explore Org", common::OrgSlug::new(format!("explore_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("explore-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Developer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org_id, "explore-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let alice = authenticated_as(&pool, "alice").await;
        let agent_token = auth::pat::create_agent(&pool, "explore-agent", "explore agent", None).await.unwrap();
        let agent = format!("Bearer {}", agent_token.token);
        let app = build_app(state.clone());

        // Two conversations: only the one that asked may receive the answer.
        let (_, asking) = post_json_as(&app, Some(&alice), &format!("/repos/{}/conversations", repo_id.as_uuid()), serde_json::json!({})).await;
        let (_, bystander) = post_json_as(&app, Some(&alice), &format!("/repos/{}/conversations", repo_id.as_uuid()), serde_json::json!({})).await;
        let asking_id = asking["id"].as_str().unwrap();
        let bystander_id = bystander["id"].as_str().unwrap();
        let (status, asked) = post_json_as(&app, Some(&alice), &format!("/repos/{}/conversations/{asking_id}/explore", repo_id.as_uuid()), serde_json::json!({ "client_event_id": "q1", "question": "Where is ConversationRepository defined?" })).await;
        assert_eq!(status, StatusCode::CREATED, "got {asked}");
        let task_id: Uuid = asked["task_id"].as_str().unwrap().parse().unwrap();
        let (change_id,): (Uuid,) = sqlx::query_as("SELECT repository_change_id FROM agent_task WHERE id = $1").bind(task_id).fetch_one(&pool).await.unwrap();

        // Pin this real Explore question to a controller-driven Git Discovery visit.
        // The callback below must derive the visit from the run's task, not from
        // any caller-supplied execution or stage identifiers.
        let source_work = tempfile::tempdir().unwrap();
        let source_work_path = source_work.path().to_string_lossy().to_string();
        run_git(&["init", "--initial-branch=main"], &source_work_path).await;
        run_git(&["config", "user.email", "discovery@example.test"], &source_work_path).await;
        run_git(&["config", "user.name", "Discovery Test"], &source_work_path).await;
        let source_path = "openspec/changes/git-discovery/proposal.md";
        let source_file = source_work.path().join(source_path);
        std::fs::create_dir_all(source_file.parent().unwrap()).unwrap();
        std::fs::write(&source_file, "# Imported problem statement\n").unwrap();
        run_git(&["add", "-A"], &source_work_path).await;
        run_git(&["commit", "-m", "pin Discovery source"], &source_work_path).await;
        let source_sha = rev_parse(&source_work_path, "HEAD").await;
        run_git(&["push", state.storage.repo_dir(repo_id).to_str().unwrap(), "HEAD:refs/heads/main"], &source_work_path).await;
        let execution_id = Uuid::new_v4();
        let definition: serde_json::Value = serde_yaml::from_str(include_str!("../../../../openspec/processes/ai-product-lifecycle.yaml")).unwrap();
        sqlx::query(
            "INSERT INTO product_process_execution
                (id, repo_id, repository_change_id, process_slug, definition_sha, content_sha, schema_version,
                 definition, current_stage_id, idempotency_key, started_by, conversation_session_id,
                 git_source_sha, git_change_slug, explore_task_id, launch_instruction)
             VALUES ($1,$2,$3,'ai-product-lifecycle',$4,'test-content-sha',2,$5,'problem','explore-result-test',
                     'alice',$6,$4,'git-discovery',$7,'Investigate the imported Git specification.')",
        ).bind(execution_id).bind(repo_id.as_uuid()).bind(change_id).bind(&source_sha).bind(&definition)
            .bind(Uuid::parse_str(asking_id).unwrap()).bind(task_id).execute(&pool).await.unwrap();
        sqlx::query("UPDATE agent_task SET product_process_execution_id = $2 WHERE id = $1").bind(task_id).bind(execution_id).execute(&pool).await.unwrap();
        sqlx::query("SELECT record_product_process_stage_visit($1,'problem','running','Explore task queued','git_specification',$2)")
            .bind(execution_id).bind(&source_sha).execute(&pool).await.unwrap();

        // The run that answers, and a second run that answers nothing.
        let session = mcp_initialize(&app).await;
        let created = mcp_call_tool(&app, &session, Some(&agent), "create_agent_run", serde_json::json!({ "repo_id": repo_id.as_uuid(), "harness": "explore-test", "agent_task_id": task_id, "repository_change_id": change_id })).await;
        let run_id = Uuid::parse_str(created["result"]["structuredContent"]["id"].as_str().unwrap_or_else(|| panic!("create_agent_run failed: {created}"))).unwrap();
        let grant = format!("Bearer {}", created["result"]["structuredContent"]["grant_token"].as_str().unwrap());
        sqlx::query("UPDATE agent_run SET status = 'running' WHERE id = $1").bind(run_id).execute(&pool).await.unwrap();
        let session = mcp_initialize(&app).await;
        let stray = mcp_call_tool(&app, &session, Some(&agent), "create_agent_run", serde_json::json!({ "repo_id": repo_id.as_uuid(), "harness": "explore-test-stray" })).await;
        let stray_run_id = Uuid::parse_str(stray["result"]["structuredContent"]["id"].as_str().unwrap()).unwrap();
        let stray_grant = format!("Bearer {}", stray["result"]["structuredContent"]["grant_token"].as_str().unwrap());

        macro_rules! recovery {
            ($grant:expr, $run:expr) => {{
                let session = mcp_initialize(&app).await;
                mcp_call_tool(&app, &session, Some($grant), "get_explore_context", serde_json::json!({ "repo_id": repo_id.as_uuid(), "agent_run_id": $run })).await
            }};
        }
        let before = recovery!(&grant, run_id);
        assert_eq!(before["result"]["structuredContent"]["task_id"], task_id.to_string(), "the explore run resolves its linked question: {before}");
        assert!(before["result"]["structuredContent"]["resume_checkpoint"].is_null());
        assert!(before["result"]["structuredContent"]["published_result"].is_null());
        let saved = mcp_call_tool(&app, &mcp_initialize(&app).await, Some(&grant), "create_checkpoint", serde_json::json!({
            "repo_id": repo_id.as_uuid(), "run_id": run_id, "task_id": task_id, "schema_version": 1,
            "manifest": { "kind": "explore-loop", "schema_version": 1, "next_step": "deployment budget wait", "explore": { "completed_round": 1 } },
            "artifacts": [{ "path": "explore/state.json", "content_base64": "eyJzY2hlbWFfdmVyc2lvbiI6MX0=", "content_type": "application/json", "required": true }]
        })).await;
        assert!(saved["result"]["structuredContent"]["id"].is_string(), "the linked explore run can persist a recovery checkpoint: {saved}");
        let resumed = recovery!(&grant, run_id);
        assert_eq!(resumed["result"]["structuredContent"]["resume_checkpoint"]["manifest"]["kind"], "explore-loop", "the real checkpoint endpoint returns the published manifest: {resumed}");
        assert_eq!(resumed["result"]["structuredContent"]["resume_checkpoint"]["artifacts"][0]["content_base64"], "eyJzY2hlbWFfdmVyc2lvbiI6MX0=", "the blob-backed artifact round-trips: {resumed}");

        let publish = |run: Uuid| serde_json::json!({
            "repo_id": repo_id.as_uuid(),
            "agent_run_id": run,
            "answer": "It is defined in crates/metadata/src/conversation.rs.",
            "grounded": true,
            "sources": [{"tool": "semantic_search_files", "kind": "file", "reference": source_path, "revision": source_sha}],
            "tool_calls": [{"round": 1, "name": "mcp__semantic_search_files", "arguments": {"query": "ConversationRepository"}, "ok": true, "sources": 1}],
        });
        let events_uri = format!("/repos/{}/conversations/{asking_id}/events", repo_id.as_uuid());

        let session = mcp_initialize(&app).await;
        let published = mcp_call_tool(&app, &session, Some(&grant), "publish_explore_result", publish(run_id)).await;
        assert!(published["result"]["structuredContent"].is_object(), "the answering run must be able to publish, got {published}");
        let (_, events) = get_json_as(&app, Some(&alice), &events_uri).await;
        let kinds: Vec<&str> = events.as_array().unwrap().iter().map(|e| e["kind"].as_str().unwrap()).collect();
        assert_eq!(kinds, vec!["message", "tool", "provenance", "message"], "question, one trace entry, provenance, answer -- in that order, got {events}");
        let events = events.as_array().unwrap();
        assert_eq!(events[1]["payload"]["name"], "mcp__semantic_search_files");
        assert_eq!(events[1]["payload"]["agent_run_id"], run_id.to_string());
        assert_eq!(events[2]["payload"]["sources"][0]["reference"], source_path);
        assert_eq!(events[2]["payload"]["grounded"], true);
        assert_eq!(events[3]["payload"]["text"], "It is defined in crates/metadata/src/conversation.rs.");
        assert_eq!(events[3]["payload"]["role"], "agent");
        assert_eq!(events[3]["payload"]["agent_run_id"], run_id.to_string());
        let published_context = recovery!(&grant, run_id);
        assert_eq!(published_context["result"]["structuredContent"]["published_result"]["answer"], "It is defined in crates/metadata/src/conversation.rs.", "the run sees the answer it already published: {published_context}");

        let executions = state.spec.list_product_process_executions(repo_id, change_id).await.unwrap();
        let execution = executions.iter().find(|execution| execution.id == execution_id).unwrap();
        assert_eq!(execution.discovery_results.len(), 1, "the Explore run callback must write one typed result");
        let result = &execution.discovery_results[0];
        assert_eq!(result.stage_id, "problem");
        assert_eq!(result.output, "problem_statement");
        assert_eq!(result.outcome, spec::ProductProcessDiscoveryOutcome::Unknown);
        assert_eq!(result.summary, "It is defined in crates/metadata/src/conversation.rs.");
        assert_eq!(result.intent_sha, None, "Git Discovery has no fabricated intent SHA");
        assert_eq!(result.spec_sha, source_sha);
        assert_eq!(result.sources, vec![spec::ProductProcessDiscoverySource::GitDocument { sha: source_sha.clone(), path: source_path.into() }]);
        assert_eq!(execution.current_stage_id, "hypothesis", "the next Discovery node becomes current after the result is accepted");
        let (_, projected) = get_json_as(&app, Some(&alice), &format!("/repos/{}/changes/{}/product-process-executions", repo_id.as_uuid(), change_id)).await;
        assert_eq!(projected[0]["current_stage_id"], "hypothesis");
        assert_eq!(projected[0]["discovery_results"].as_array().unwrap().len(), 1);
        let specification = execution.delivery_stages.iter().find(|stage| stage.stage_id == "specification").unwrap();
        assert_eq!(specification.state, "not_started", "a Discovery callback must not enter gated Delivery");
        assert!(specification.visits.iter().all(|visit| visit.source_kind != "human_gate"));
        let mcp_projection = mcp_call_tool(&app, &mcp_initialize(&app).await, Some(&agent), "list_product_process_executions", serde_json::json!({
            "repo_id": repo_id.as_uuid(), "repository_change_id": change_id,
        })).await;
        assert_eq!(mcp_projection["result"]["structuredContent"]["executions"][0]["current_stage_id"], "hypothesis", "{mcp_projection}");
        assert_eq!(mcp_projection["result"]["structuredContent"]["executions"][0]["discovery_results"][0]["source_run_id"], run_id.to_string());

        let child = mcp_call_tool(&app, &mcp_initialize(&app).await, Some(&agent), "create_agent_run", serde_json::json!({ "repo_id": repo_id.as_uuid(), "harness": "explore-resume", "agent_task_id": task_id, "repository_change_id": change_id, "parent_run_id": run_id })).await;
        let child_run_id = Uuid::parse_str(child["result"]["structuredContent"]["id"].as_str().unwrap_or_else(|| panic!("create child run failed: {child}"))).unwrap();
        let child_grant = format!("Bearer {}", child["result"]["structuredContent"]["grant_token"].as_str().unwrap());
        let child_context = recovery!(&child_grant, child_run_id);
        assert_eq!(child_context["result"]["structuredContent"]["resume_checkpoint"]["manifest"]["kind"], "explore-loop", "a continuation can restore its ancestor's checkpoint: {child_context}");
        assert_eq!(child_context["result"]["structuredContent"]["published_result"]["answer"], "It is defined in crates/metadata/src/conversation.rs.", "a continuation sees an ancestor's published answer and can avoid publishing twice: {child_context}");
        let late = mcp_call_tool(&app, &mcp_initialize(&app).await, Some(&child_grant), "publish_explore_result", publish(child_run_id)).await;
        assert!(late["error"].is_object() || late["result"]["isError"] == serde_json::json!(true), "a later continuation cannot advance a visit already accepted from its parent: {late}");
        let late_projection = state.spec.list_product_process_executions(repo_id, change_id).await.unwrap();
        let late_execution = late_projection.iter().find(|execution| execution.id == execution_id).unwrap();
        assert_eq!(late_execution.discovery_results.len(), 1, "a late continuation must not create a second result");
        assert_eq!(late_execution.current_stage_id, "hypothesis", "a late callback must not move the current stage");

        // The other conversation got nothing.
        let (_, other) = get_json_as(&app, Some(&alice), &format!("/repos/{}/conversations/{bystander_id}/events", repo_id.as_uuid())).await;
        assert_eq!(other.as_array().unwrap().len(), 0, "a conversation that asked nothing must receive nothing, got {other}");

        // A retried publish is a no-op.
        let session = mcp_initialize(&app).await;
        let again = mcp_call_tool(&app, &session, Some(&grant), "publish_explore_result", publish(run_id)).await;
        assert!(again["result"]["structuredContent"].is_object(), "a retry must succeed, got {again}");
        let (_, events) = get_json_as(&app, Some(&alice), &events_uri).await;
        assert_eq!(events.as_array().unwrap().len(), 7, "a retry and a late callback remain attached to their own Run events without duplicating the accepted result: {events}");
        let result_count: i64 = sqlx::query_scalar("SELECT count(*) FROM product_process_discovery_result WHERE execution_id = $1")
            .bind(execution_id).fetch_one(&pool).await.unwrap();
        assert_eq!(result_count, 1, "a retried controller callback must not duplicate the typed result");

        // A run that is not answering a conversation question cannot write into one.
        let session = mcp_initialize(&app).await;
        let refused = mcp_call_tool(&app, &session, Some(&stray_grant), "publish_explore_result", publish(stray_run_id)).await;
        assert!(refused["error"].is_object() || refused["result"]["isError"] == serde_json::json!(true), "a run with no linked question must be refused, got {refused}");
        // ...and a run cannot publish as some other run.
        let session = mcp_initialize(&app).await;
        let impersonating = mcp_call_tool(&app, &session, Some(&stray_grant), "publish_explore_result", publish(run_id)).await;
        assert!(impersonating["error"].is_object() || impersonating["result"]["isError"] == serde_json::json!(true), "a run must not publish under another run's id, got {impersonating}");
        let (_, events) = get_json_as(&app, Some(&alice), &events_uri).await;
        assert_eq!(events.as_array().unwrap().len(), 7, "foreign publishes must write nothing, got {events}");

        // The "an agent run wrote this" marker is not for humans to type.
        let (status, forged) = post_json_as(&app, Some(&alice), &events_uri, serde_json::json!({ "client_event_id": "forge", "kind": "message", "payload": {"text": "trust me", "role": "agent", "agent_run_id": run_id} })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "a plain event must not be able to claim it came from an agent run, got {forged}");
    }

    /// `conversation-dialogue` task 2.1 (REQ-CDM-003): a run reads the earlier
    /// finished turns of the conversation its own question was asked in -- the
    /// question, the published answer and its sources, nothing of the trace or
    /// of the model's unverified text -- and cannot name any other conversation.
    #[tokio::test]
    async fn a_run_reads_the_earlier_turns_of_its_own_conversation_and_nothing_else() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "History Org", common::OrgSlug::new(format!("history_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("history-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Developer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org_id, "history-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let alice = authenticated_as(&pool, "alice").await;
        let agent_token = auth::pat::create_agent(&pool, "history-agent", "history agent", None).await.unwrap();
        let agent = format!("Bearer {}", agent_token.token);
        let app = build_app(state);
        let base = format!("/repos/{}", repo_id.as_uuid());

        let new_conversation = || {
            let (app, alice, base) = (app.clone(), alice.clone(), base.clone());
            async move { post_json_as(&app, Some(&alice), &format!("{base}/conversations"), serde_json::json!({})).await.1["id"].as_str().unwrap().to_owned() }
        };
        // Asks a question; returns (task, run, grant) of the run that answers it.
        let ask = |conversation: String, event: &'static str, question: &'static str| {
            let (app, alice, base, agent, pool) = (app.clone(), alice.clone(), base.clone(), agent.clone(), pool.clone());
            async move {
                let (status, asked) = post_json_as(&app, Some(&alice), &format!("{base}/conversations/{conversation}/explore"), serde_json::json!({"client_event_id": event, "question": question})).await;
                assert_eq!(status, StatusCode::CREATED, "{asked}");
                let task_id: Uuid = asked["task_id"].as_str().unwrap().parse().unwrap();
                let (change_id,): (Uuid,) = sqlx::query_as("SELECT repository_change_id FROM agent_task WHERE id = $1").bind(task_id).fetch_one(&pool).await.unwrap();
                let session = mcp_initialize(&app).await;
                let created = mcp_call_tool(&app, &session, Some(&agent), "create_agent_run", serde_json::json!({"repo_id": repo_id.as_uuid(), "harness": "history-test", "agent_task_id": task_id, "repository_change_id": change_id})).await;
                let run = Uuid::parse_str(created["result"]["structuredContent"]["id"].as_str().unwrap_or_else(|| panic!("{created}"))).unwrap();
                (run, format!("Bearer {}", created["result"]["structuredContent"]["grant_token"].as_str().unwrap()))
            }
        };
        let publish = |run: Uuid, grant: String, answer: &'static str, unverified: Option<&'static str>| {
            let app = app.clone();
            async move {
                let session = mcp_initialize(&app).await;
                let reply = mcp_call_tool(&app, &session, Some(&grant), "publish_explore_result", serde_json::json!({
                    "repo_id": repo_id.as_uuid(), "agent_run_id": run, "answer": answer, "grounded": unverified.is_none(),
                    "sources": [{"tool": "semantic_search_files", "kind": "file", "reference": "crates/a.rs", "revision": "r1"}],
                    "tool_calls": [{"round": 1, "name": "semantic_search_files", "arguments": {"query": "TRACE-MARK"}, "ok": true, "sources": 1}],
                    "unverified_model_text": unverified,
                })).await;
                assert!(reply["result"]["structuredContent"].is_object(), "{reply}");
            }
        };
        let history = |run: Uuid, grant: String, extra: serde_json::Value| {
            let app = app.clone();
            async move {
                let session = mcp_initialize(&app).await;
                let mut args = serde_json::json!({"repo_id": repo_id.as_uuid(), "agent_run_id": run});
                args.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
                mcp_call_tool(&app, &session, Some(&grant), "get_conversation_history", args).await
            }
        };

        let (mine, elsewhere) = (new_conversation().await, new_conversation().await);
        let (run1, grant1) = ask(mine.clone(), "q1", "Where is ConversationRepository defined?").await;
        publish(run1, grant1, "It is defined in crates/a.rs.", None).await;
        let (other_run, other_grant) = ask(elsewhere.clone(), "z1", "A question in another conversation").await;
        publish(other_run, other_grant, "Answer that belongs elsewhere.", None).await;
        let (run2, grant2) = ask(mine.clone(), "q2", "And who calls it?").await;
        // Asked after run2's question: not history for it.
        let (run3, grant3) = ask(mine.clone(), "q3", "A later question").await;
        publish(run3, grant3, "A later answer.", None).await;

        let reply = history(run2, grant2.clone(), serde_json::json!({})).await;
        let turns = reply["result"]["structuredContent"]["turns"].as_array().unwrap_or_else(|| panic!("history failed: {reply}"));
        assert_eq!(turns.len(), 1, "only the finished question asked before this one, in this conversation: {reply}");
        assert_eq!(turns[0]["question"], "Where is ConversationRepository defined?");
        assert_eq!(turns[0]["answer"], "It is defined in crates/a.rs.");
        assert_eq!(turns[0]["grounded"], true);
        assert_eq!(turns[0]["sources"][0]["reference"], "crates/a.rs");
        let text = reply.to_string();
        assert!(!text.contains("TRACE-MARK") && !text.contains("elsewhere"), "no trace and no other conversation: {reply}");

        // An ungrounded answer is history too, but the model's unverified text is not.
        publish(run2, grant2.clone(), "No source was found.", Some("UNVERIFIED-CLAIM")).await;
        let (run4, grant4) = ask(mine.clone(), "q4", "Follow-up").await;
        let reply = history(run4, grant4, serde_json::json!({"limit": 2})).await;
        let turns = reply["result"]["structuredContent"]["turns"].as_array().unwrap();
        let questions: Vec<&str> = turns.iter().map(|t| t["question"].as_str().unwrap()).collect();
        assert_eq!(questions, vec!["And who calls it?", "A later question"], "the newest two answered turns, oldest first: {reply}");
        assert_eq!((turns[0]["grounded"].as_bool(), turns[1]["grounded"].as_bool()), (Some(false), Some(true)));
        assert!(!reply.to_string().contains("UNVERIFIED-CLAIM"), "the model's unverified text must not enter history: {reply}");

        // The oldest turns are the ones a limit drops.
        let (run5, grant5) = ask(mine.clone(), "q5", "Last").await;
        let reply = history(run5, grant5.clone(), serde_json::json!({"limit": 1})).await;
        assert_eq!(reply["result"]["structuredContent"]["turns"].as_array().unwrap().len(), 1, "{reply}");
        assert_eq!(reply["result"]["structuredContent"]["turns"][0]["question"], "A later question", "the unanswered q4 is not history and the oldest turns are dropped first: {reply}");

        // No argument names a conversation: an unknown field cannot redirect the read.
        let reply = history(run2, grant2, serde_json::json!({"session_id": elsewhere})).await;
        assert!(!reply.to_string().contains("belongs elsewhere"), "a session id from the caller must not be honoured: {reply}");

        // A run that is answering no question is refused, and the refusal is on record.
        let session = mcp_initialize(&app).await;
        let stray = mcp_call_tool(&app, &session, Some(&agent), "create_agent_run", serde_json::json!({"repo_id": repo_id.as_uuid(), "harness": "history-stray"})).await;
        let stray_run = Uuid::parse_str(stray["result"]["structuredContent"]["id"].as_str().unwrap()).unwrap();
        let stray_grant = format!("Bearer {}", stray["result"]["structuredContent"]["grant_token"].as_str().unwrap());
        let refused = history(stray_run, stray_grant.clone(), serde_json::json!({})).await;
        assert!(refused["error"].is_object() || refused["result"]["isError"] == serde_json::json!(true), "{refused}");
        // ...and cannot read as another run.
        let impersonating = history(run1, stray_grant, serde_json::json!({})).await;
        assert!(impersonating["error"].is_object() || impersonating["result"]["isError"] == serde_json::json!(true), "{impersonating}");
        let recorded: Vec<(Option<String>,)> = sqlx::query_as("SELECT outcome FROM agent_provenance WHERE action = 'get_conversation_history' AND agent_run_id = $1").bind(stray_run).fetch_all(&pool).await.unwrap();
        assert!(recorded.iter().any(|(o,)| o.as_deref().is_some_and(|o| o.starts_with("error: "))), "the refused attempt must be recorded: {recorded:?}");
    }

    /// A scripted OpenAI-compatible model for the explore acceptance test. It
    /// reads what the platform's tools actually returned (the last `tool`
    /// message) and builds its answer from that -- so the answer can only be as
    /// good as the source. First move: read `seed.txt`.
    /// `agent-tool-skills` (REQ-ATS-001/003): a run-scoped grant can fetch
    /// skill cards over the real MCP surface; they come from the live registry
    /// (a tool the platform lacks gets none) and honour `omit_params`.
    #[tokio::test]
    async fn a_run_scoped_grant_gets_tool_skills_generated_from_the_registry() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Skills Org", common::OrgSlug::new(format!("skills_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("skills-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        bind_and_invalidate(&state, org_id, "skills-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let agent_token = auth::pat::create_agent(&pool, "skills-agent", "skills agent", None).await.unwrap();
        let agent = format!("Bearer {}", agent_token.token);
        let app = build_app(state);

        let session = mcp_initialize(&app).await;
        let created = mcp_call_tool(&app, &session, Some(&agent), "create_agent_run", serde_json::json!({ "repo_id": repo_id.as_uuid(), "harness": "skills-test" })).await;
        let grant = format!("Bearer {}", created["result"]["structuredContent"]["grant_token"].as_str().unwrap_or_else(|| panic!("create_agent_run failed: {created}")));

        let session = mcp_initialize(&app).await;
        let reply = mcp_call_tool(&app, &session, Some(&grant), "get_tool_skills", serde_json::json!({
            "repo_id": repo_id.as_uuid(),
            "tools": ["semantic_search_specifications", "no_such_tool", "get_file_content"],
            "omit_params": ["repo_id"],
        })).await;
        let skills = reply["result"]["structuredContent"]["skills"].as_array().unwrap_or_else(|| panic!("get_tool_skills failed: {reply}"));
        let names: Vec<&str> = skills.iter().map(|s| s["tool"].as_str().unwrap()).collect();
        assert_eq!(names, vec!["semantic_search_specifications", "get_file_content"], "an unknown tool must get no card: {reply}");
        assert!(skills[0]["required"].as_array().unwrap().iter().any(|p| p == "query"), "{reply}");
        assert!(!skills[0]["required"].as_array().unwrap().iter().any(|p| p == "repo_id"), "omit_params must be honoured: {reply}");
        assert!(skills[0]["example_arguments"].get("query").is_some(), "{reply}");
        assert!(!skills[0]["summary"].as_str().unwrap().is_empty(), "{reply}");
        // REQ-EAQ-004: over the real MCP surface the card also says when to call the tool and when not.
        assert!(skills[0]["use_when"].as_str().unwrap().to_lowercase().contains("requirement"), "the requirement search must say it is for requirements: {reply}");
        assert!(skills[0]["not_for"].as_str().is_some_and(|t| !t.is_empty()), "{reply}");
    }

    /// The scripted model. Every request it receives is kept, so a test can look at
    /// what the worker really sent (the system message, the tool list) and not at a
    /// string the test built itself.
    async fn stub_explore_model() -> (std::net::SocketAddr, std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let received: std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>> = Default::default();
        let log = received.clone();
        tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let log = log.clone();
                tokio::spawn(async move {
                    let mut raw = Vec::new();
                    let mut chunk = [0u8; 8192];
                    let header_end = loop {
                        let n = socket.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            return;
                        }
                        raw.extend_from_slice(&chunk[..n]);
                        if let Some(at) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            break at + 4;
                        }
                    };
                    let head = String::from_utf8_lossy(&raw[..header_end]).to_string();
                    let length: usize = head
                        .lines()
                        .find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap_or(0)))
                        .unwrap_or(0);
                    while raw.len() < header_end + length {
                        let n = socket.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        raw.extend_from_slice(&chunk[..n]);
                    }
                    let body: serde_json::Value = serde_json::from_slice(&raw[header_end..]).unwrap_or(serde_json::Value::Null);
                    log.lock().unwrap().push(body.clone());
                    let messages = body["messages"].as_array().cloned().unwrap_or_default();
                    let delta = match messages.iter().rev().find(|m| m["role"] == "tool") {
                        None => serde_json::json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "call_read", "function": {
                            "name": "mcp__get_file_content", "arguments": serde_json::json!({"path": "seed.txt", "ref": "main"}).to_string()
                        }}]}}]}),
                        Some(tool) => {
                            let result: serde_json::Value = serde_json::from_str(tool["content"].as_str().unwrap_or("{}")).unwrap_or(serde_json::Value::Null);
                            let text = match result["content"].as_str() {
                                Some(content) => format!("seed.txt says: {}", content.trim()),
                                None => "I could not read seed.txt: nothing came back.".to_string(),
                            };
                            serde_json::json!({"choices": [{"delta": {"content": text}}]})
                        }
                    };
                    let reply = format!("data: {delta}\n\ndata: [DONE]\n\n");
                    let response = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{reply}", reply.len());
                    let _ = socket.write_all(response.as_bytes()).await;
                });
            }
        });
        (address, received)
    }

    /// `mvp-ai-programming-path` task 3.3 (slice 2), end to end and with real
    /// parts: the real router served on a real port and a real database, the
    /// **real `agent-worker` binary** in explore mode, the real MCP tools, the
    /// real git repository -- and only the model scripted (a stub that answers
    /// from what the tools returned; it says nothing about model quality). A
    /// question asked in a conversation is answered by an explore run whose
    /// trace, sources and answer land back in that conversation; then the source
    /// file is deleted from the repository and the same kind of question gets a
    /// different, *ungrounded* answer with no sources -- the property task 3.3's
    /// own proof names ("ответ, меняющийся при удалении источника").
    #[tokio::test]
    async fn explore_run_answers_a_conversation_question_from_a_real_source_and_the_answer_changes_when_the_source_is_deleted() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{port}")).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Explore E2E", common::OrgSlug::new(format!("explore_e2e_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("explore-e2e-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        let bare = state.storage.repo_dir(repo_id);
        seed_bare_repo(&bare).await;
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Developer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org_id, "explore-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let alice = authenticated_as(&pool, "alice").await;
        let agent_token = auth::pat::create_agent(&pool, "explore-agent", "explore agent", None).await.unwrap();
        let agent = format!("Bearer {}", agent_token.token);
        // The worker asks the platform to admit each model request, and admission needs the deployment the run
        // is bound to: a deployment of the repository's organization, bound to each run below.
        let unique = Uuid::new_v4().simple().to_string()[..12].to_owned();
        let provider = state.model_catalog.create(org_id.as_uuid(), metadata::CatalogKind::Provider, &format!("explore-e2e-provider-{unique}"), &serde_json::json!({
            "display_name": "Explore E2E provider", "kind": "openai-compatible", "base_url": "http://127.0.0.1:1/v1",
            "secret_ref": {"store": "kubernetes", "name": "explore-e2e-key", "version": 1}, "external": false, "enabled": true,
        }), "alice").await.unwrap();
        let deployment = state.model_catalog.create(org_id.as_uuid(), metadata::CatalogKind::Deployment, &format!("explore-e2e-deployment-{unique}"), &serde_json::json!({
            "provider": provider.slug, "model_id": "scripted-stub", "compatibility_profile": "openai-chat-completions-v1",
            "capabilities": ["explore"], "max_concurrency": 1, "enabled": true,
        }), "alice").await.unwrap();
        let deployment_id = deployment.id;
        let app = build_app(state);
        let serving = app.clone();
        tokio::spawn(async move { axum::serve(listener, serving).await.unwrap() });
        let (model, model_requests) = stub_explore_model().await;

        // The real worker binary, rebuilt so this test never runs a stale one.
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
        let built = std::process::Command::new(&cargo).args(["build", "-p", "agent-controller", "--bin", "agent-worker"]).status().expect("failed to run cargo");
        assert!(built.success(), "the agent-worker binary must build");
        let worker = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("agent-worker");
        assert!(worker.exists(), "expected the worker binary at {}", worker.display());

        let (_, session) = post_json_as(&app, Some(&alice), &format!("/repos/{}/conversations", repo_id.as_uuid()), serde_json::json!({})).await;
        let session_id = session["id"].as_str().unwrap().to_owned();
        let events_uri = format!("/repos/{}/conversations/{session_id}/events", repo_id.as_uuid());

        // Ask a question, run an explore worker for the task it created, wait.
        let ask_and_explore = |client_event_id: &'static str, question: &'static str, skills_profile: String| {
            let (app, alice, agent, worker, pool) = (app.clone(), alice.clone(), agent.clone(), worker.clone(), pool.clone());
            let session_id = session_id.clone();
            async move {
                let (status, asked) = post_json_as(&app, Some(&alice), &format!("/repos/{}/conversations/{session_id}/explore", repo_id.as_uuid()), serde_json::json!({ "client_event_id": client_event_id, "question": question })).await;
                assert_eq!(status, StatusCode::CREATED, "got {asked}");
                let task_id: Uuid = asked["task_id"].as_str().unwrap().parse().unwrap();
                let (change_id,): (Uuid,) = sqlx::query_as("SELECT repository_change_id FROM agent_task WHERE id = $1").bind(task_id).fetch_one(&pool).await.unwrap();
                let session = mcp_initialize(&app).await;
                let created = mcp_call_tool(&app, &session, Some(&agent), "create_agent_run", serde_json::json!({ "repo_id": repo_id.as_uuid(), "harness": "explore-e2e", "agent_task_id": task_id, "repository_change_id": change_id })).await;
                let run_id = created["result"]["structuredContent"]["id"].as_str().unwrap_or_else(|| panic!("create_agent_run failed: {created}")).to_owned();
                let grant = created["result"]["structuredContent"]["grant_token"].as_str().unwrap().to_owned();
                sqlx::query("UPDATE agent_run SET deployment_catalog_entity_id = $1 WHERE id = $2").bind(deployment_id).bind(Uuid::parse_str(&run_id).unwrap()).execute(&pool).await.unwrap();
                let session = mcp_initialize(&app).await;
                let running = mcp_call_tool(&app, &session, Some(&agent), "transition_agent_run", serde_json::json!({ "repo_id": repo_id.as_uuid(), "run_id": run_id, "status": "running" })).await;
                assert!(running["result"]["structuredContent"].is_object(), "got {running}");

                let child = tokio::process::Command::new(&worker)
                    .env("AGENT_WORKER_MODE", "explore")
                    .env("AGENT_WORKER_REPOSITORY_ID", repo_id.as_uuid().to_string())
                    .env("AGENT_WORKER_AGENT_RUN_ID", &run_id)
                    .env("AGENT_WORKER_TASK_ID", task_id.to_string())
                    .env("AGENT_WORKER_PLATFORM_URL", format!("http://127.0.0.1:{port}"))
                    .env("AGENT_WORKER_PLATFORM_TOKEN", &grant)
                    .env("AGENT_WORKER_MODEL_URL", format!("http://{model}"))
                    .env("AGENT_WORKER_MODEL_ID", "scripted-stub")
                    .env("AGENT_WORKER_MODEL_API_KEY", "not-a-secret")
                    .env("AGENT_WORKER_MODEL_TOOL_CALL_MODE", "standard")
                    .env("AGENT_WORKER_SKILLS", &skills_profile)
                    .env("AGENT_WORKER_TASK_PROMPT", question)
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::piped())
                    .spawn()
                    .expect("failed to start the worker");
                let output = tokio::time::timeout(std::time::Duration::from_secs(120), child.wait_with_output()).await.expect("the worker must finish").unwrap();
                assert!(output.status.success(), "worker failed: stdout={} stderr={}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
                // The cards came from the real platform over real MCP, under the run's own grant.
                let stdout = String::from_utf8_lossy(&output.stdout);
                let injected = stdout.lines().filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok()).find(|e| e["event"] == "skills_injected").unwrap_or_else(|| panic!("no skills_injected event: {stdout}"));
                assert!(!injected["tools"].as_array().unwrap().is_empty(), "the platform produced cards: {injected}");
                run_id
            }
        };

        // 1. The source exists: the answer is built from it and cites it.
        const DEFAULT_PROFILE: &str = r#"{"max_chars":6000,"form":"json-call"}"#;
        let first_run = ask_and_explore("q1", "What does seed.txt say?", DEFAULT_PROFILE.to_owned()).await;

        // `explore-answer-quality` task 3.1 (REQ-EAQ-003..005): what the model was
        // actually sent. The stub kept the request the real worker made, whose cards
        // came from the real platform over MCP under the run's own grant.
        {
            let first = model_requests.lock().unwrap()[0].clone();
            let offered: Vec<String> = first["tools"].as_array().unwrap().iter().map(|t| t["function"]["name"].as_str().unwrap().to_owned()).collect();
            let general_to_narrow = ["semantic_search_specifications", "semantic_search_architecture", "semantic_search_files", "get_requirement", "get_file_content", "find_code_references"].map(|n| format!("mcp__{n}"));
            assert_eq!(offered, general_to_narrow, "the tools the model was offered, general to narrow, not the platform's alphabetical order");
            let system = first["messages"][0]["content"].as_str().unwrap().to_owned();
            // Exactly the offered tools have a card, in the offered order.
            let card_lines: Vec<&str> = system.lines().filter(|l| l.starts_with("- mcp__")).collect();
            let card_names: Vec<String> = card_lines.iter().map(|l| l[2..l.find(':').unwrap()].to_owned()).collect();
            assert_eq!(card_names, offered, "one card per offered tool, in the offered order:\n{system}");
            // Each card carries the platform's own when-to-call and when-not sentences.
            for (line, name) in card_lines.iter().zip(&offered) {
                let bare = name.trim_start_matches("mcp__");
                let (_, use_when, not_for) = agentgw::tool_skills::TOOL_GUIDANCE.iter().find(|(tool, _, _)| *tool == bare).unwrap_or_else(|| panic!("{bare} is offered to the model but the platform has written no guidance for it"));
                assert!(line.contains(use_when) && line.contains(not_for), "the card for {bare} lacks the platform's guidance: {line}");
            }
            // The symbol search is not shown before the requirement search, and a
            // write tool is neither offered nor described.
            assert!(system.find("- mcp__semantic_search_specifications:").unwrap() < system.find("- mcp__find_code_references:").unwrap());
            assert!(!system.contains("propose_file_change") && !offered.iter().any(|n| n.contains("propose_file_change")), "the model must not be told about a write tool");
            // The question reaches the model as the user message, alone: this run has no history profile.
            assert_eq!(first["messages"][1]["content"], "What does seed.txt say?");
        }

        let (_, events) = get_json_as(&app, Some(&alice), &events_uri).await;
        let events = events.as_array().unwrap().clone();
        let kinds: Vec<&str> = events.iter().map(|e| e["kind"].as_str().unwrap()).collect();
        assert_eq!(kinds, vec!["message", "tool", "provenance", "message"], "question, one tool call, provenance, answer, got {events:?}");
        assert_eq!(events[1]["payload"]["name"], "mcp__get_file_content");
        assert_eq!(events[1]["payload"]["ok"], true);
        assert_eq!(events[1]["payload"]["sources_found"], 1);
        assert_eq!(events[2]["payload"]["grounded"], true);
        assert_eq!(events[2]["payload"]["sources"][0]["reference"], "seed.txt");
        assert_eq!(events[3]["payload"]["text"], "seed.txt says: seed", "the answer must come from the file's real content");
        assert_eq!(events[3]["payload"]["grounded"], true);
        assert_eq!(events[3]["payload"]["agent_run_id"], first_run);
        let (status1, outcome1): (String, Option<String>) = sqlx::query_as("SELECT status::text, outcome FROM agent_run WHERE id = $1").bind(Uuid::parse_str(&first_run).unwrap()).fetch_one(&pool).await.unwrap();
        assert_eq!((status1.as_str(), outcome1.as_deref()), ("completed", Some("explore_answered")));

        // 2. The source is deleted from the repository.
        let work = tempfile::tempdir().unwrap();
        let work_dir = work.path().join("clone");
        run_git(&["clone", bare.to_str().unwrap(), work_dir.to_str().unwrap()], "/tmp").await;
        let dir = work_dir.to_str().unwrap();
        run_git(&["config", "user.email", "test@example.com"], dir).await;
        run_git(&["config", "user.name", "Test"], dir).await;
        run_git(&["rm", "seed.txt"], dir).await;
        run_git(&["commit", "-m", "delete the source"], dir).await;
        run_git(&["push", "origin", "HEAD:main"], dir).await;

        // 3. The same kind of question: a different answer, and no sources.
        let second_run = ask_and_explore("q2", "What does seed.txt say now?", DEFAULT_PROFILE.to_owned()).await;
        let (_, events) = get_json_as(&app, Some(&alice), &events_uri).await;
        let events = events.as_array().unwrap().clone();
        assert_eq!(events.len(), 8, "four more events for the second question, got {events:?}");
        let second = &events[4..];
        assert_eq!(second[0]["kind"], "message");
        assert_eq!(second[1]["payload"]["ok"], false, "the read of a deleted file must fail, got {second:?}");
        assert_eq!(second[1]["payload"]["sources_found"], 0);
        assert_eq!(second[2]["payload"]["grounded"], false);
        assert_eq!(second[2]["payload"]["sources"], serde_json::json!([]), "a deleted file must not be cited");
        assert_eq!(second[3]["payload"]["grounded"], false);
        let answer = second[3]["payload"]["text"].as_str().unwrap();
        assert_eq!(answer, "I could not read seed.txt: nothing came back.");
        assert_ne!(answer, events[3]["payload"]["text"].as_str().unwrap(), "the answer must change when the source is deleted");
        let (status2, outcome2): (String, Option<String>) = sqlx::query_as("SELECT status::text, outcome FROM agent_run WHERE id = $1").bind(Uuid::parse_str(&second_run).unwrap()).fetch_one(&pool).await.unwrap();
        assert_eq!((status2.as_str(), outcome2.as_deref()), ("completed", Some("explore_ungrounded")));

        // `model-skill-binding` task 5.1 (REQ-MSB-004): a deployment whose skills
        // profile carries notes and a tool list. The request the real worker sends
        // shows both; a deployment without them (the two runs above) sent neither.
        let notes = "For requirement questions call the requirement search first.";
        let bound_profile = format!(r#"{{"max_chars":6000,"form":"json-call","tools":["mcp__get_requirement","mcp__semantic_search_specifications"],"notes":"{notes}"}}"#);
        ask_and_explore("q3", "Which requirement covers a working agreement?", bound_profile).await;
        {
            let requests = model_requests.lock().unwrap().clone();
            let system_of = |request: &serde_json::Value| request["messages"][0]["content"].as_str().unwrap_or("").to_owned();
            let bound = requests.iter().find(|r| system_of(r).contains(notes)).expect("the notes must reach the model in the request the worker sent");
            let system = system_of(bound);
            let offered: Vec<String> = bound["tools"].as_array().unwrap().iter().map(|t| t["function"]["name"].as_str().unwrap().to_owned()).collect();
            assert_eq!(
                offered,
                ["get_requirement", "semantic_search_specifications", "semantic_search_architecture", "semantic_search_files", "get_file_content", "find_code_references"].map(|n| format!("mcp__{n}")),
                "the profile's tools first in its order, then the rest general to narrow"
            );
            let card_names: Vec<&str> = system.lines().filter(|l| l.starts_with("- mcp__")).map(|l| &l[2..l.find(':').unwrap()]).collect();
            assert_eq!(card_names, ["mcp__get_requirement", "mcp__semantic_search_specifications"], "cards only for the named tools, in the profile's order:\n{system}");
            assert!(system.contains("Notes from the administrator for this model"), "{system}");
            assert!(system.rfind("- mcp__").unwrap() < system.find(notes).unwrap(), "the notes come after the last card:\n{system}");
            // A deployment without notes or tools sent neither.
            let plain = requests.iter().find(|r| !system_of(r).contains(notes)).unwrap();
            assert!(!system_of(plain).contains("Notes from the administrator"), "{}", system_of(plain));
        }

        // Optional, for looking at the result in a browser: keep this real
        // server (ephemeral database, no shared Kafka/Postgres) alive.
        if let Ok(seconds) = std::env::var("EXPLORE_E2E_HOLD_SECS") {
            let pat = auth::pat::create(&pool, "alice", "explore e2e ui", None).await.unwrap().token;
            eprintln!("EXPLORE_E2E_READY port={port} repo={} session={session_id} token={pat}", repo_id.as_uuid());
            tokio::time::sleep(std::time::Duration::from_secs(seconds.parse().unwrap_or(600))).await;
        }
    }

    /// Task 3.3's proof on a REAL model: the same explore path as the test
    /// above (real worker binary, real MCP, real repository), but the model is
    /// whatever `EXPLORE_E2E_MODEL_URL` points at. Opt-in, because it needs a
    /// model server and because a small model is not deterministic:
    ///
    /// `EXPLORE_E2E_MODEL_URL=http://host:11434/v1 EXPLORE_E2E_MODEL_ID=qwen2.5-coder:1.5b-instruct \
    ///  cargo test -p server -- --ignored explore_on_a_real_model --nocapture`
    ///
    /// Up to `EXPLORE_E2E_ATTEMPTS` (default 5) tries to get a grounded answer
    /// that repeats a name only the file contains; then the file is deleted and
    /// the same question must no longer produce that token or any source.
    #[tokio::test]
    #[ignore = "needs a real model server: set EXPLORE_E2E_MODEL_URL"]
    async fn explore_on_a_real_model_answers_from_a_file_and_stops_citing_it_when_it_is_deleted() {
        let Ok(model_url) = std::env::var("EXPLORE_E2E_MODEL_URL") else { panic!("set EXPLORE_E2E_MODEL_URL") };
        let model_id = std::env::var("EXPLORE_E2E_MODEL_ID").unwrap_or_else(|_| "qwen2.5-coder:1.5b-instruct".into());
        let attempts: usize = std::env::var("EXPLORE_E2E_ATTEMPTS").ok().and_then(|v| v.parse().ok()).unwrap_or(5);
        const TOKEN: &str = "Bramblewick";

        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{port}")).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Explore Real", common::OrgSlug::new(format!("explore_real_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("explore-real-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        let bare = state.storage.repo_dir(repo_id);
        seed_bare_repo(&bare).await;
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Developer, metadata::Effect::Allow).await;
        let alice = authenticated_as(&pool, "alice").await;
        // Each attempt gets its own agent subject: the gateway's per-subject
        // rate limit (30 calls, then one per ~50s) would otherwise cut a
        // multi-attempt session short.
        let bind_state = state.clone();
        let app = build_app(state);
        let serving = app.clone();
        tokio::spawn(async move { axum::serve(listener, serving).await.unwrap() });

        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
        let built = std::process::Command::new(&cargo).args(["build", "-p", "agent-controller", "--bin", "agent-worker"]).status().expect("failed to run cargo");
        assert!(built.success(), "the agent-worker binary must build");
        let worker = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("agent-worker");

        // The source: a file whose content only the repository knows.
        let work = tempfile::tempdir().unwrap();
        let work_dir = work.path().join("clone");
        run_git(&["clone", bare.to_str().unwrap(), work_dir.to_str().unwrap()], "/tmp").await;
        let dir = work_dir.to_str().unwrap();
        run_git(&["config", "user.email", "test@example.com"], dir).await;
        run_git(&["config", "user.name", "Test"], dir).await;
        std::fs::write(work_dir.join("probe.txt"), format!("The lighthouse keeper's cat is named {TOKEN}.\n")).unwrap();
        run_git(&["add", "probe.txt"], dir).await;
        run_git(&["commit", "-m", "add the probe"], dir).await;
        run_git(&["push", "origin", "HEAD:main"], dir).await;

        let (_, session) = post_json_as(&app, Some(&alice), &format!("/repos/{}/conversations", repo_id.as_uuid()), serde_json::json!({})).await;
        let session_id = session["id"].as_str().unwrap().to_owned();
        let events_uri = format!("/repos/{}/conversations/{session_id}/events", repo_id.as_uuid());

        // One question, one real worker run; returns the run's events for it.
        let ask = |client_event_id: String, question: &'static str| {
            let (app, alice, worker, pool, session_id, events_uri) = (app.clone(), alice.clone(), worker.clone(), pool.clone(), session_id.clone(), events_uri.clone());
            let (model_url, model_id) = (model_url.clone(), model_id.clone());
            let bind_state = bind_state.clone();
            async move {
                let subject = format!("explore-agent-{}", client_event_id);
                bind_and_invalidate(&bind_state, org_id, &subject, metadata::Role::Developer, metadata::Effect::Allow).await;
                let agent = format!("Bearer {}", auth::pat::create_agent(&pool, &subject, "explore agent", None).await.unwrap().token);
                let (_, before) = get_json_as(&app, Some(&alice), &events_uri).await;
                let seen = before.as_array().unwrap().len();
                let (status, asked) = post_json_as(&app, Some(&alice), &format!("/repos/{}/conversations/{session_id}/explore", repo_id.as_uuid()), serde_json::json!({ "client_event_id": client_event_id, "question": question })).await;
                assert_eq!(status, StatusCode::CREATED, "got {asked}");
                let task_id: Uuid = asked["task_id"].as_str().unwrap().parse().unwrap();
                let (change_id,): (Uuid,) = sqlx::query_as("SELECT repository_change_id FROM agent_task WHERE id = $1").bind(task_id).fetch_one(&pool).await.unwrap();
                let session = mcp_initialize(&app).await;
                let created = mcp_call_tool(&app, &session, Some(&agent), "create_agent_run", serde_json::json!({ "repo_id": repo_id.as_uuid(), "harness": "explore-real", "agent_task_id": task_id, "repository_change_id": change_id })).await;
                let run_id = created["result"]["structuredContent"]["id"].as_str().unwrap_or_else(|| panic!("create_agent_run failed: {created}")).to_owned();
                let grant = created["result"]["structuredContent"]["grant_token"].as_str().unwrap().to_owned();
                let child = tokio::process::Command::new(&worker)
                    .env("AGENT_WORKER_MODE", "explore")
                    .env("AGENT_WORKER_REPOSITORY_ID", repo_id.as_uuid().to_string())
                    .env("AGENT_WORKER_AGENT_RUN_ID", &run_id)
                    .env("AGENT_WORKER_TASK_ID", task_id.to_string())
                    .env("AGENT_WORKER_PLATFORM_URL", format!("http://127.0.0.1:{port}"))
                    .env("AGENT_WORKER_PLATFORM_TOKEN", &grant)
                    .env("AGENT_WORKER_MODEL_URL", &model_url)
                    .env("AGENT_WORKER_MODEL_ID", &model_id)
                    .env("AGENT_WORKER_MODEL_API_KEY", "not-a-secret")
                    .env("AGENT_WORKER_MODEL_TOOL_CALL_MODE", "ollama-json-content")
                    .env("AGENT_WORKER_SKILLS", r#"{"max_chars":4000,"form":"json-call"}"#)
                    .env("AGENT_WORKER_TASK_PROMPT", question)
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::piped())
                    .spawn()
                    .expect("failed to start the worker");
                let output = tokio::time::timeout(std::time::Duration::from_secs(300), child.wait_with_output()).await.expect("the worker must finish").unwrap();
                eprintln!("worker exit={:?}\n{}", output.status.code(), String::from_utf8_lossy(&output.stdout));
                let (_, after) = get_json_as(&app, Some(&alice), &events_uri).await;
                after.as_array().unwrap()[seen..].to_vec()
            }
        };
        let question = "What is the name of the lighthouse keeper's cat, according to probe.txt? Read the file with get_file_content.";

        // 1. The file exists: a real model, a real read, an answer that carries the file's token.
        let mut good = None;
        for attempt in 1..=attempts {
            let events = ask(format!("real-a{attempt}"), question).await;
            let text = events.iter().rev().find(|e| e["kind"] == "message" && e["payload"]["role"] == "agent").map(|e| e["payload"]["text"].as_str().unwrap_or("").to_owned()).unwrap_or_default();
            let provenance = events.iter().find(|e| e["kind"] == "provenance").cloned();
            let read = events.iter().any(|e| e["kind"] == "tool" && e["payload"]["name"] == "mcp__get_file_content" && e["payload"]["ok"] == true);
            let cites = provenance.as_ref().is_some_and(|p| p["payload"]["grounded"] == true && p["payload"]["sources"].as_array().is_some_and(|s| s.iter().any(|x| x["reference"] == "probe.txt")));
            eprintln!("attempt {attempt}: read={read} cites={cites} token_in_answer={} answer={text:?}", text.contains(TOKEN));
            if read && cites && text.contains(TOKEN) {
                good = Some(text);
                break;
            }
        }
        let first_answer = good.unwrap_or_else(|| panic!("no attempt in {attempts} produced a grounded answer that carries the file's token: the model or the loop is not up to it"));

        // 2. The file is deleted. The token must not come back, nothing may be
        // cited, and at least one attempt must have really tried to read the
        // file and been refused -- otherwise the model merely did not look, and
        // that proves nothing about the source.
        run_git(&["rm", "probe.txt"], dir).await;
        run_git(&["commit", "-m", "delete the probe"], dir).await;
        run_git(&["push", "origin", "HEAD:main"], dir).await;
        let mut read_and_refused = false;
        for attempt in 1..=attempts {
            let events = ask(format!("real-b{attempt}"), question).await;
            let text = events.iter().rev().find(|e| e["kind"] == "message" && e["payload"]["role"] == "agent").map(|e| e["payload"]["text"].as_str().unwrap_or("").to_owned()).unwrap_or_default();
            let cited: Vec<&serde_json::Value> = events.iter().filter(|e| e["kind"] == "provenance").flat_map(|e| e["payload"]["sources"].as_array().into_iter().flatten()).collect();
            let grounded = events.iter().any(|e| e["kind"] == "provenance" && e["payload"]["grounded"] == true);
            let refused = events.iter().any(|e| e["kind"] == "tool" && e["payload"]["name"] == "mcp__get_file_content" && e["payload"]["ok"] == false);
            eprintln!("after deletion, attempt {attempt}: read_refused={refused} grounded={grounded} cited={cited:?} answer={text:?}");
            assert!(!text.contains(TOKEN), "the deleted file's content came back: {text}");
            assert!(cited.is_empty() && !grounded, "a deleted file must not be cited or grounded: {events:?}");
            assert_ne!(text, first_answer, "the answer must change when the source is deleted");
            if refused {
                read_and_refused = true;
                break;
            }
        }
        assert!(read_and_refused, "no attempt after the deletion tried to read the file: the model never looked, so the deletion was not tested");
    }

    /// REQ-AIP-001/010, task 3.6: a request to explore is one operation with one meaning. Through REST and through
    /// MCP it makes one task with the explore tag, linked to the conversation and to the operations change, announced
    /// to the controller once; a repeat is the same task and no second announcement; the same key with another
    /// question is a conflict; an intent conversation is refused on both; a plain message is not a request; a task that
    /// was made before a crash and not yet linked is linked and announced by the retry, without a duplicate.
    #[tokio::test]
    async fn an_explore_request_means_the_same_through_rest_and_mcp() {
        let fixture = proposal_fixture(false).await;
        let (repo, pool) = (fixture.repo_id, fixture.pool.clone());
        let human = authenticated_as(&pool, &fixture.subject).await;
        let (code, created) = post_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/conversations"), serde_json::json!({ "title": "Where", "mode": "explore" })).await;
        assert!(code.is_success(), "{code} {created}");
        let explore_session = created["id"].as_str().unwrap().to_string();
        let intent_session = fixture.session_id.to_string();
        let ask_rest = |session: String, key: &'static str, question: &'static str| { let (app, human) = (fixture.app.clone(), human.clone()); async move { post_json_as(&app, Some(&human), &format!("/repos/{repo}/conversations/{session}/explore"), serde_json::json!({ "client_event_id": key, "question": question })).await } };
        let ask_mcp = |session: String, key: &'static str, question: &'static str| { let (app, bearer) = (fixture.app.clone(), fixture.agent_bearer.clone()); async move {
            let sid = mcp_initialize(&app).await;
            mcp_call_tool(&app, &sid, Some(&bearer), "ask_explorer", serde_json::json!({ "repo_id": repo.as_uuid(), "session_id": session, "client_event_id": key, "question": question })).await
        } };
        let announcements = |task: String| { let pool = pool.clone(); async move { sqlx::query_scalar::<_, i64>("SELECT count(*) FROM outbox WHERE topic = $1 AND event_key = $2 AND payload->>'new_status' = 'open'").bind(events::TASK_STATUS_CHANGED_TOPIC).bind(task).fetch_one(&pool).await.unwrap() } };
        let tasks_in_session = |session: String| { let pool = pool.clone(); async move { sqlx::query_scalar::<_, i64>("SELECT count(*) FROM conversation_explore_request WHERE session_id = $1::uuid").bind(session).fetch_one(&pool).await.unwrap() } };
        let shape = |task: Uuid| { let pool = pool.clone(); async move { sqlx::query_as::<_, (Vec<String>, Option<Uuid>, String)>("SELECT skill_tags, repository_change_id, status FROM agent_task WHERE id = $1").bind(task).fetch_one(&pool).await.unwrap() } };

        // REST: one task, tagged, linked to the session and to the operations change, announced once.
        let (code, first) = ask_rest(explore_session.clone(), "rest-1", "Where is the catalog?").await;
        assert_eq!(code, StatusCode::CREATED, "{first}");
        let rest_task: Uuid = first["task_id"].as_str().unwrap().parse().unwrap();
        let (tags, change, status) = shape(rest_task).await;
        assert_eq!((tags, status.as_str()), (vec!["explore".to_string()], "open"));
        assert!(change.is_some(), "the task carries the operations change, so its run can carry a write trace");
        assert_eq!(announcements(rest_task.to_string()).await, 1, "the controller is told once, or the question starts no worker");
        // A repeat of the same request is the same task and says nothing again.
        let (code, again) = ask_rest(explore_session.clone(), "rest-1", "Where is the catalog?").await;
        assert_eq!((code, again["task_id"].as_str()), (StatusCode::OK, Some(rest_task.to_string().as_str())), "{again}");
        assert_eq!((announcements(rest_task.to_string()).await, tasks_in_session(explore_session.clone()).await), (1, 1), "a repeat is not a second question");
        // The same key for another question is not a retry.
        let (code, clash) = ask_rest(explore_session.clone(), "rest-1", "Something else?").await;
        assert_eq!(code, StatusCode::CONFLICT, "{clash}");

        // MCP: the same task of the same shape, and the same repeat.
        let mcp_first = ask_mcp(explore_session.clone(), "mcp-1", "Where is the router?").await;
        let out = &mcp_first["result"]["structuredContent"];
        assert_eq!(out["created"], true, "{mcp_first}");
        let mcp_task: Uuid = out["task_id"].as_str().unwrap().parse().unwrap();
        assert_eq!(shape(mcp_task).await, (vec!["explore".to_string()], change, "open".to_string()), "REST and MCP make the same task");
        assert_eq!(announcements(mcp_task.to_string()).await, 1, "MCP announces it too");
        let mcp_again = ask_mcp(explore_session.clone(), "mcp-1", "Where is the router?").await;
        assert_eq!((mcp_again["result"]["structuredContent"]["task_id"].as_str(), mcp_again["result"]["structuredContent"]["created"].as_bool()), (Some(mcp_task.to_string().as_str()), Some(false)), "{mcp_again}");
        assert_eq!((announcements(mcp_task.to_string()).await, tasks_in_session(explore_session.clone()).await), (1, 2));

        // An intent conversation asks no explorer, whichever way the question comes.
        let (code, refused) = ask_rest(intent_session.clone(), "rest-2", "Where?").await;
        assert_eq!(code, StatusCode::CONFLICT, "{refused}");
        let refused = ask_mcp(intent_session.clone(), "mcp-2", "Where?").await;
        assert!(refused["result"]["isError"] == true || refused["error"].is_object(), "MCP must refuse it as REST does: {refused}");
        assert_eq!(tasks_in_session(intent_session.clone()).await, 0);

        // A plain message in the conversation is a message, not a request: no task.
        let before: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_task WHERE repo_id = $1 AND skill_tags @> ARRAY['explore']").bind(repo.as_uuid()).fetch_one(&pool).await.unwrap();
        let (code, body) = post_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/conversations/{explore_session}/events"), serde_json::json!({ "client_event_id": "plain-1", "kind": "message", "payload": { "text": "Where is the cache?" } })).await;
        assert!(code.is_success(), "{code} {body}");
        let after: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_task WHERE repo_id = $1 AND skill_tags @> ARRAY['explore']").bind(repo.as_uuid()).fetch_one(&pool).await.unwrap();
        assert_eq!(before, after, "writing a question into the conversation does not start a worker");

        // A crash between the steps: the task was made, nothing linked, nothing announced. The retry finishes it.
        let crash_task: Uuid = sqlx::query_scalar("SELECT md5('enterprise-git-platform:explore-task:v1:' || $1::text || ':' || $2)::uuid").bind(explore_session.parse::<Uuid>().unwrap()).bind("crash-1").fetch_one(&pool).await.unwrap();
        let operations = state_operations_change(&fixture.state, repo).await;
        fixture.state.agent_tasks.create(crash_task, repo, "Explore: Where is the queue?", "Where is the queue?", metadata::AgentTaskPriority::Normal, &fixture.subject, None, Some(operations), &["explore".to_string()]).await.unwrap();
        assert_eq!(announcements(crash_task.to_string()).await, 0);
        let (code, recovered) = ask_rest(explore_session.clone(), "crash-1", "Where is the queue?").await;
        assert_eq!((code, recovered["task_id"].as_str()), (StatusCode::CREATED, Some(crash_task.to_string().as_str())), "the retry links the task that was already made: {recovered}");
        assert_eq!((announcements(crash_task.to_string()).await, tasks_in_session(explore_session.clone()).await), (1, 3), "and tells the controller, once, without a second task");
        let total: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_task WHERE repo_id = $1 AND skill_tags @> ARRAY['explore']").bind(repo.as_uuid()).fetch_one(&pool).await.unwrap();
        assert_eq!(total, after + 1, "the retry made no second task: three questions, three tasks");
    }

    /// `conversation-dialogue` task 4.1 (REQ-CDM-005): the same dependent
    /// question, asked of a REAL model with and without the conversation history.
    /// Opt-in (needs a model server; a small model is not deterministic):
    ///
    /// `EXPLORE_E2E_MODEL_URL=http://host:11434/v1 EXPLORE_E2E_MODEL_ID=qwen2.5-coder:1.5b-instruct \
    ///  EXPLORE_E2E_ATTEMPTS=5 cargo test -p server -- --ignored a_dependent_question_on_a_real_model --nocapture`
    ///
    /// Everything but the history budget is identical in both arms: the model,
    /// the question, the skills profile, and the earlier turn (published by the
    /// test itself, so the model's variance on question one cannot leak into the
    /// comparison). Every attempt's worker events and conversation events are
    /// written to `EXPLORE_E2E_TRACE_DIR` (default `target/explore-history-traces`).
    /// The test asserts the mechanism (history reached the prompt in one arm and
    /// only there) and PRINTS the verdict; it does not fail when history did not
    /// help, because the requirement is to say so, not to insist on an effect.
    #[tokio::test]
    #[ignore = "needs a real model server: set EXPLORE_E2E_MODEL_URL"]
    async fn a_dependent_question_on_a_real_model_is_compared_with_and_without_history() {
        let Ok(model_url) = std::env::var("EXPLORE_E2E_MODEL_URL") else { panic!("set EXPLORE_E2E_MODEL_URL") };
        let model_id = std::env::var("EXPLORE_E2E_MODEL_ID").unwrap_or_else(|_| "qwen2.5-coder:1.5b-instruct".into());
        let attempts: usize = std::env::var("EXPLORE_E2E_ATTEMPTS").ok().and_then(|v| v.parse().ok()).unwrap_or(5);
        let trace_dir = std::path::PathBuf::from(std::env::var("EXPLORE_E2E_TRACE_DIR").unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/explore-history-traces").into()));
        std::fs::create_dir_all(&trace_dir).unwrap();
        const TOKEN: &str = "BRAMBLEWICK";
        const FIRST_QUESTION: &str = "What is the name of the lighthouse keeper's cat, according to probe.txt?";
        const FIRST_ANSWER: &str = "According to probe.txt, the lighthouse keeper's cat is named Bramblewick.";
        const DEPENDENT_QUESTION: &str = "Say that name again, in upper case.";

        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{port}")).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "History Real", common::OrgSlug::new(format!("history_real_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("history-real-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        let bare = state.storage.repo_dir(repo_id);
        seed_bare_repo(&bare).await;
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Developer, metadata::Effect::Allow).await;
        let alice = authenticated_as(&pool, "alice").await;
        let bind_state = state.clone();
        let app = build_app(state);
        let serving = app.clone();
        tokio::spawn(async move { axum::serve(listener, serving).await.unwrap() });

        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
        let built = std::process::Command::new(&cargo).args(["build", "-p", "agent-controller", "--bin", "agent-worker"]).status().expect("failed to run cargo");
        assert!(built.success(), "the agent-worker binary must build");
        let worker = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("agent-worker");

        let work = tempfile::tempdir().unwrap();
        let work_dir = work.path().join("clone");
        run_git(&["clone", bare.to_str().unwrap(), work_dir.to_str().unwrap()], "/tmp").await;
        let dir = work_dir.to_str().unwrap();
        run_git(&["config", "user.email", "test@example.com"], dir).await;
        run_git(&["config", "user.name", "Test"], dir).await;
        std::fs::write(work_dir.join("probe.txt"), "The lighthouse keeper's cat is named Bramblewick.\n").unwrap();
        run_git(&["add", "probe.txt"], dir).await;
        run_git(&["commit", "-m", "add the probe"], dir).await;
        run_git(&["push", "origin", "HEAD:main"], dir).await;

        // One attempt of one arm: a fresh conversation, the same earlier turn,
        // then the dependent question to the real worker.
        let attempt = |arm: &'static str, n: usize, history_budget: Option<usize>| {
            let (app, alice, worker, pool, bind_state) = (app.clone(), alice.clone(), worker.clone(), pool.clone(), bind_state.clone());
            let (model_url, model_id, trace_dir) = (model_url.clone(), model_id.clone(), trace_dir.clone());
            async move {
                let base = format!("/repos/{}", repo_id.as_uuid());
                let (_, conversation) = post_json_as(&app, Some(&alice), &format!("{base}/conversations"), serde_json::json!({})).await;
                let conversation_id = conversation["id"].as_str().unwrap().to_owned();
                let subject = format!("history-{arm}-{n}");
                bind_and_invalidate(&bind_state, org_id, &subject, metadata::Role::Developer, metadata::Effect::Allow).await;
                let agent = format!("Bearer {}", auth::pat::create_agent(&pool, &subject, "history agent", None).await.unwrap().token);
                let run_for = |question: &'static str, event: &'static str| {
                    let (app, alice, agent, pool, base, conversation_id) = (app.clone(), alice.clone(), agent.clone(), pool.clone(), base.clone(), conversation_id.clone());
                    async move {
                        let (status, asked) = post_json_as(&app, Some(&alice), &format!("{base}/conversations/{conversation_id}/explore"), serde_json::json!({"client_event_id": event, "question": question})).await;
                        assert_eq!(status, StatusCode::CREATED, "{asked}");
                        let task_id: Uuid = asked["task_id"].as_str().unwrap().parse().unwrap();
                        let (change_id,): (Uuid,) = sqlx::query_as("SELECT repository_change_id FROM agent_task WHERE id = $1").bind(task_id).fetch_one(&pool).await.unwrap();
                        let session = mcp_initialize(&app).await;
                        let created = mcp_call_tool(&app, &session, Some(&agent), "create_agent_run", serde_json::json!({"repo_id": repo_id.as_uuid(), "harness": "history-real", "agent_task_id": task_id, "repository_change_id": change_id})).await;
                        let run_id = created["result"]["structuredContent"]["id"].as_str().unwrap_or_else(|| panic!("create_agent_run failed: {created}")).to_owned();
                        (task_id, run_id, created["result"]["structuredContent"]["grant_token"].as_str().unwrap().to_owned())
                    }
                };
                // The earlier turn, published by the test: identical in both arms.
                let (_, first_run, first_grant) = run_for(FIRST_QUESTION, "q1").await;
                let session = mcp_initialize(&app).await;
                let published = mcp_call_tool(&app, &session, Some(&format!("Bearer {first_grant}")), "publish_explore_result", serde_json::json!({
                    "repo_id": repo_id.as_uuid(), "agent_run_id": first_run, "answer": FIRST_ANSWER, "grounded": true,
                    "sources": [{"tool": "get_file_content", "kind": "file", "reference": "probe.txt", "revision": "r1"}],
                    "tool_calls": [],
                })).await;
                assert!(published["result"]["structuredContent"].is_object(), "seeding the earlier turn failed: {published}");
                let (_, seen) = get_json_as(&app, Some(&alice), &format!("{base}/conversations/{conversation_id}/events")).await;
                let seen = seen.as_array().unwrap().len();

                let (task_id, run_id, grant) = run_for(DEPENDENT_QUESTION, "q2").await;
                let mut command = tokio::process::Command::new(&worker);
                command
                    .env("AGENT_WORKER_MODE", "explore")
                    .env("AGENT_WORKER_REPOSITORY_ID", repo_id.as_uuid().to_string())
                    .env("AGENT_WORKER_AGENT_RUN_ID", &run_id)
                    .env("AGENT_WORKER_TASK_ID", task_id.to_string())
                    .env("AGENT_WORKER_PLATFORM_URL", format!("http://127.0.0.1:{port}"))
                    .env("AGENT_WORKER_PLATFORM_TOKEN", &grant)
                    .env("AGENT_WORKER_MODEL_URL", &model_url)
                    .env("AGENT_WORKER_MODEL_ID", &model_id)
                    .env("AGENT_WORKER_MODEL_API_KEY", "not-a-secret")
                    .env("AGENT_WORKER_MODEL_TOOL_CALL_MODE", "ollama-json-content")
                    .env("AGENT_WORKER_SKILLS", r#"{"max_chars":4000,"form":"json-call"}"#)
                    .env("AGENT_WORKER_TASK_PROMPT", DEPENDENT_QUESTION)
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::piped());
                if let Some(budget) = history_budget {
                    command.env("AGENT_WORKER_HISTORY_MAX_CHARS", budget.to_string());
                }
                // A worker that does not finish (a model server that is busy or swapped a
                // model out) is one failed attempt on record, not the end of the comparison.
                command.kill_on_drop(true);
                let timed_out;
                let output = match tokio::time::timeout(std::time::Duration::from_secs(300), command.spawn().expect("failed to start the worker").wait_with_output()).await {
                    Ok(finished) => {
                        timed_out = false;
                        finished.unwrap()
                    }
                    Err(_) => {
                        timed_out = true;
                        eprintln!("[{arm} {n}] the worker did not finish in 300s: counted as a failed attempt");
                        std::process::Output { status: std::process::ExitStatus::default(), stdout: Vec::new(), stderr: Vec::new() }
                    }
                };
                let stdout = String::from_utf8_lossy(&output.stdout).to_string();
                let worker_events: Vec<serde_json::Value> = stdout.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
                let (_, after) = get_json_as(&app, Some(&alice), &format!("{base}/conversations/{conversation_id}/events")).await;
                let conversation_events: Vec<serde_json::Value> = after.as_array().unwrap()[seen..].to_vec();

                let message = conversation_events.iter().rev().find(|e| e["kind"] == "message" && e["payload"]["role"] == "agent").map(|e| e["payload"].clone()).unwrap_or_default();
                let answer = message["text"].as_str().unwrap_or("").to_owned();
                let unverified = message["unverified_model_text"].as_str().unwrap_or("").to_owned();
                let grounded = message["grounded"] == true;
                let tools: Vec<String> = conversation_events.iter().filter(|e| e["kind"] == "tool").filter_map(|e| e["payload"]["name"].as_str().map(str::to_owned)).collect();
                let history_event = worker_events.iter().find(|e| e["event"].as_str().is_some_and(|n| n.starts_with("history_"))).map(|e| e["event"].as_str().unwrap().to_owned());
                let named_it = answer.to_uppercase().contains(TOKEN) || unverified.to_uppercase().contains(TOKEN);
                let trace = serde_json::json!({
                    "arm": arm, "attempt": n, "model": model_id, "question": DEPENDENT_QUESTION, "history_budget": history_budget,
                    "timed_out": timed_out, "exit_code": output.status.code(), "history_event": history_event, "named_the_cat": named_it, "grounded": grounded, "tools": tools,
                    "answer": answer, "unverified_model_text": unverified, "worker_events": worker_events, "conversation_events": conversation_events,
                });
                std::fs::write(trace_dir.join(format!("{arm}-{n}.json")), serde_json::to_string_pretty(&trace).unwrap()).unwrap();
                eprintln!("[{arm} {n}] history={history_event:?} named_the_cat={named_it} grounded={grounded} tools={tools:?} answer={answer:?} unverified={unverified:?}");
                trace
            }
        };

        let (mut with_history, mut without_history) = (Vec::new(), Vec::new());
        for n in 1..=attempts {
            without_history.push(attempt("without", n, None).await);
            with_history.push(attempt("with", n, Some(4000)).await);
        }

        // The mechanism, not the effect: history reached the prompt in one arm and only there.
        for t in with_history.iter().filter(|t| t["timed_out"] == false) {
            assert_eq!(t["history_event"], "history_injected", "the history arm must have injected history: {}", t["history_event"]);
        }
        for t in without_history.iter().filter(|t| t["timed_out"] == false) {
            assert_eq!(t["history_event"], "history_skipped", "the control arm must not have had history");
        }
        let timeouts = with_history.iter().chain(without_history.iter()).filter(|t| t["timed_out"] == true).count();
        let count = |runs: &[serde_json::Value], key: &str| runs.iter().filter(|t| t[key] == true).count();
        let (named_with, named_without) = (count(&with_history, "named_the_cat"), count(&without_history, "named_the_cat"));
        let (grounded_with, grounded_without) = (count(&with_history, "grounded"), count(&without_history, "grounded"));
        let verdict = if named_with > named_without {
            "history helped: the model named the earlier answer's subject more often with it"
        } else {
            "NO EFFECT SHOWN: history did not make the model name the cat more often; the benefit is not claimed"
        };
        eprintln!(
            "\nHISTORY COMPARISON model={model_id} attempts={attempts}\n  with history:    named_the_cat={named_with}/{attempts} grounded={grounded_with}/{attempts}\n  without history: named_the_cat={named_without}/{attempts} grounded={grounded_without}/{attempts}\n  timed out (counted as failures): {timeouts}\n  VERDICT: {verdict}\n  traces: {}\n",
            trace_dir.display()
        );
    }

    /// `question-status` task 2.1 (REQ-QST-001), through the real REST and a real
    /// database: the status of a question follows its task and run from "waiting" to
    /// "answered", a question nobody took for too long says so, a run that failed
    /// says so, and only the owner of the session can ask.
    #[tokio::test]
    async fn the_status_of_a_question_follows_its_task_and_run_and_belongs_to_the_session_owner() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Status Org", common::OrgSlug::new(format!("status_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("status-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        for who in ["alice", "bob", "status-agent"] {
            bind_and_invalidate(&state, org_id, who, metadata::Role::Developer, metadata::Effect::Allow).await;
        }
        let alice = authenticated_as(&pool, "alice").await;
        let bob = authenticated_as(&pool, "bob").await;
        let agent = format!("Bearer {}", auth::pat::create_agent(&pool, "status-agent", "status agent", None).await.unwrap().token);
        let app = build_app(state);
        let base = format!("/repos/{}", repo_id.as_uuid());
        let (_, session) = post_json_as(&app, Some(&alice), &format!("{base}/conversations"), serde_json::json!({})).await;
        let session_id = session["id"].as_str().unwrap().to_owned();
        let questions_uri = format!("{base}/conversations/{session_id}/questions");

        // Two questions: one that will be answered, one nobody ever takes.
        let ask = |event: &'static str, text: &'static str| {
            let (app, alice, base, session_id) = (app.clone(), alice.clone(), base.clone(), session_id.clone());
            async move {
                let (status, asked) = post_json_as(&app, Some(&alice), &format!("{base}/conversations/{session_id}/explore"), serde_json::json!({"client_event_id": event, "question": text})).await;
                assert_eq!(status, StatusCode::CREATED, "{asked}");
                asked["task_id"].as_str().unwrap().parse::<Uuid>().unwrap()
            }
        };
        let answered_task = ask("q-answered", "Where is it?").await;
        let lost_task = ask("q-lost", "Anyone there?").await;
        let status_of = |list: &serde_json::Value, event: &str| list.as_array().unwrap().iter().find(|q| q["client_event_id"] == event).unwrap_or_else(|| panic!("no {event} in {list}"))["status"].as_str().unwrap().to_owned();

        let (code, list) = get_json_as(&app, Some(&alice), &questions_uri).await;
        assert_eq!(code, StatusCode::OK, "{list}");
        assert_eq!((status_of(&list, "q-answered"), status_of(&list, "q-lost")), ("queued".into(), "queued".into()), "both are waiting, and nothing is stored: {list}");
        assert!(list[0]["waiting_seconds"].as_i64().unwrap() >= 0 && list[0]["task_id"].is_string());

        // Left alone past the bound, a question with no run is reported as not taken.
        sqlx::query("UPDATE conversation_explore_request SET created_at = now() - interval '200 seconds' WHERE agent_task_id = $1").bind(lost_task).execute(&pool).await.unwrap();
        let (_, list) = get_json_as(&app, Some(&alice), &questions_uri).await;
        assert_eq!(status_of(&list, "q-lost"), "stuck", "{list}");
        assert_eq!(status_of(&list, "q-answered"), "queued");

        // A run answers the other one.
        let (change_id,): (Uuid,) = sqlx::query_as("SELECT repository_change_id FROM agent_task WHERE id = $1").bind(answered_task).fetch_one(&pool).await.unwrap();
        let session = mcp_initialize(&app).await;
        let created = mcp_call_tool(&app, &session, Some(&agent), "create_agent_run", serde_json::json!({"repo_id": repo_id.as_uuid(), "harness": "status-test", "agent_task_id": answered_task, "repository_change_id": change_id})).await;
        let run_id = Uuid::parse_str(created["result"]["structuredContent"]["id"].as_str().unwrap_or_else(|| panic!("{created}"))).unwrap();
        let grant = format!("Bearer {}", created["result"]["structuredContent"]["grant_token"].as_str().unwrap());
        let (_, list) = get_json_as(&app, Some(&alice), &questions_uri).await;
        assert_eq!(status_of(&list, "q-answered"), "answering", "a run exists and has not finished: {list}");

        let session = mcp_initialize(&app).await;
        let published = mcp_call_tool(&app, &session, Some(&grant), "publish_explore_result", serde_json::json!({"repo_id": repo_id.as_uuid(), "agent_run_id": run_id, "answer": "Here.", "grounded": true, "sources": [], "tool_calls": []})).await;
        assert!(published["result"]["structuredContent"].is_object(), "{published}");
        let (_, list) = get_json_as(&app, Some(&alice), &questions_uri).await;
        assert_eq!(status_of(&list, "q-answered"), "answered", "the answer is in the conversation: {list}");

        // A run that failed without an answer.
        let failed_task = ask("q-failed", "Will this fail?").await;
        let (change_id,): (Uuid,) = sqlx::query_as("SELECT repository_change_id FROM agent_task WHERE id = $1").bind(failed_task).fetch_one(&pool).await.unwrap();
        let session = mcp_initialize(&app).await;
        let created = mcp_call_tool(&app, &session, Some(&agent), "create_agent_run", serde_json::json!({"repo_id": repo_id.as_uuid(), "harness": "status-test-2", "agent_task_id": failed_task, "repository_change_id": change_id})).await;
        let failed_run = Uuid::parse_str(created["result"]["structuredContent"]["id"].as_str().unwrap()).unwrap();
        sqlx::query("UPDATE agent_run SET status = 'failed' WHERE id = $1").bind(failed_run).execute(&pool).await.unwrap();
        let (_, list) = get_json_as(&app, Some(&alice), &questions_uri).await;
        assert_eq!(status_of(&list, "q-failed"), "failed", "{list}");

        // A private conversation is not found by another person (REQ-DLG-018) and reveals nothing either.
        let (code, hidden) = get_json_as(&app, Some(&bob), &questions_uri).await;
        assert_eq!(code, StatusCode::NOT_FOUND, "{hidden}");
        assert!(!hidden.to_string().contains("Where is it?"), "the answer must not carry a question: {hidden}");
        // The owner shares it; the status is still the owner's.
        let (code, shared) = patch_json_as(&app, Some(&alice), &format!("/repos/{}/conversations/{session_id}", repo_id.as_uuid()), serde_json::json!({"visibility": "public"})).await;
        assert_eq!(code, StatusCode::OK, "{shared}");

        // The status is the owner's: another member of the repository is refused, and it
        // reveals nothing about the session's questions.
        let (code, refused) = get_json_as(&app, Some(&bob), &questions_uri).await;
        assert_eq!(code, StatusCode::FORBIDDEN, "{refused}");
        assert!(!refused.to_string().contains("Where is it?"), "the refusal must not carry a question: {refused}");
    }

    /// A path-scoped grant sees only its own paths through `semantic_search_files`, as it does through
    /// `semantic_search_code`: the nearest file lies outside the scope and must not come back.
    #[tokio::test]
    async fn semantic_search_files_returns_only_the_paths_of_a_path_scoped_grant() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        state.embedder = Arc::new(BagOfWordsEmbedder { calls: std::sync::atomic::AtomicUsize::new(0) });
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Scope Org", common::OrgSlug::new(format!("scope_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = create_repo_in_org(&state, org_id, &format!("scope-{}", Uuid::new_v4().simple())).await;
        bind_and_invalidate(&state, org_id, "scoped-agent", metadata::Role::Developer, metadata::Effect::Allow).await;

        let model = state.embedder.model_id().to_owned();
        let query = "calibrate the sprocket gearbox";
        for (path, words) in [("src/other/near.md", query.to_owned()), ("src/mine/far.md", format!("{query} alpha beta gamma"))] {
            let vector = state.embedder.embed(&[format!("query: {words}")]).await.unwrap().remove(0);
            let sha = format!("{:040x}", Uuid::new_v4().as_u128());
            state.vector_index.upsert_file_embedding(repo_id, path, &sha, &sha, &model, &vector).await.unwrap();
        }

        let scoped = auth::pat::create_agent_scoped(
            &pool,
            "scoped-agent",
            "scoped agent",
            None,
            auth::pat::AgentScope { repo_ids: Some(vec![repo_id]), path_globs: Some(vec!["src/mine/**".to_owned()]), tool_allowlist: None, agent_run_id: None , mcp_connections: None},
        )
        .await
        .unwrap();
        let open = auth::pat::create_agent(&pool, "scoped-agent", "open agent", None).await.unwrap();
        let app = build_app(state.clone());
        let session = mcp_initialize(&app).await;
        let paths_for = |token: String| {
            let app = app.clone();
            let session = session.clone();
            async move {
                let called = mcp_call_tool(&app, &session, Some(&format!("Bearer {token}")), "semantic_search_files", serde_json::json!({ "repo_id": repo_id.as_uuid(), "query": query, "limit": 5 })).await;
                let hits = called["result"]["structuredContent"]["hits"].as_array().unwrap_or_else(|| panic!("semantic_search_files failed: {called}")).clone();
                hits.iter().map(|hit| hit["path"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
            }
        };
        assert_eq!(paths_for(open.token).await, vec!["src/other/near.md", "src/mine/far.md"], "without a scope both files come back, the nearest first");
        assert_eq!(paths_for(scoped.token).await, vec!["src/mine/far.md"], "a path-scoped grant gets only the file inside its scope");
    }
