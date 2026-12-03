use super::explore_search_tests::BagOfWordsEmbedder;
use super::*;
use agentgw::knowledge_store::{IndexKnowledgeStore, KnowledgeAnswer, KnowledgeError, KnowledgeHit, KnowledgeKind, KnowledgeQuery, KnowledgeStore};
use intelligence::{Embedder as _, VectorIndex as _};

    /// context-fabric 1.2 (REQ-CFB-004, REQ-CFB-005). The stand-in for the model is the bag of words of
    /// `explore_search_tests`: it has no bundle and no network, and it says nothing about the real model. What these
    /// tests prove is the store, the SQL and the access rule over a real database, not the quality of the neighbours.
    const QUERY: &str = "calibrate the sprocket gearbox";

    const ALL_KINDS: [KnowledgeKind; 7] = [
        KnowledgeKind::Commits,
        KnowledgeKind::Files,
        KnowledgeKind::Code,
        KnowledgeKind::MergeRequests,
        KnowledgeKind::Specifications,
        KnowledgeKind::Architecture,
        KnowledgeKind::Decisions,
    ];

    struct Fixture {
        state: AppState,
        embedder: Arc<BagOfWordsEmbedder>,
        store: IndexKnowledgeStore,
        readable_org: common::OrgId,
        foreign_org: common::OrgId,
        _repo_root: tempfile::TempDir,
    }

    async fn fixture() -> Fixture {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let embedder = Arc::new(BagOfWordsEmbedder { calls: std::sync::atomic::AtomicUsize::new(0) });
        state.embedder = embedder.clone();
        let mut orgs = Vec::new();
        for label in ["readable", "foreign"] {
            let org_id = common::OrgId::generate();
            state.organizations.create_organization(org_id, None, label, common::OrgSlug::new(format!("{label}_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
            orgs.push(org_id);
        }
        // "reader" may read the first organization only; "stranger" nothing.
        bind_and_invalidate(&state, orgs[0], "reader", metadata::Role::Developer, metadata::Effect::Allow).await;
        let store = IndexKnowledgeStore::new(state.embedder.clone(), state.vector_index.clone(), state.authorizer.clone());
        Fixture { state, embedder, store, readable_org: orgs[0], foreign_org: orgs[1], _repo_root: repo_root }
    }

    fn claims(subject: &str, path_globs: Option<Vec<String>>) -> auth::Claims {
        auth::Claims::from_subject_scoped(subject.to_owned(), auth::pat::AgentScope { repo_ids: None, path_globs, tool_allowlist: None, agent_run_id: None , mcp_connections: None})
    }

    async fn embed(fixture: &Fixture, text: &str) -> Vec<f32> {
        embed_with(&fixture.embedder, text).await
    }

    async fn embed_with(embedder: &BagOfWordsEmbedder, text: &str) -> Vec<f32> {
        embedder.embed(&[text.to_owned()]).await.unwrap().remove(0)
    }

    /// Documents of every kind in `repo_id`, one per `(tag, extra)`: the embedded text is the query plus `extra` (the more
    /// `extra`, the farther the document), and `tag` makes every key unique and tells the repositories apart in a path or a
    /// title. The spec and architecture projections are replaced whole by their stores, so they get all their documents
    /// in one call.
    async fn seed(fixture: &Fixture, org_id: common::OrgId, repo_id: RepoId, docs: &[(&str, &str)], folder: &str) {
        seed_into(&fixture.state, &fixture.embedder, org_id, repo_id, docs, folder).await;
    }

    /// `seed` over a state and the stand-in embedder it was built with, for the tests that have no `Fixture` of their own.
    pub(super) async fn seed_into(state: &AppState, embedder: &BagOfWordsEmbedder, org_id: common::OrgId, repo_id: RepoId, docs: &[(&str, &str)], folder: &str) {
        let pool = &state.db_pool;
        let index = state.vector_index.as_ref();
        let model = state.embedder.model_id().to_owned();
        let sha = format!("{:040x}", Uuid::new_v4().as_u128());
        let mut capabilities = Vec::new();
        let mut elements = String::from("elements:\n");
        for (n, (tag, extra)) in docs.iter().enumerate() {
            let words = format!("{QUERY} {extra}");
            let vector = embed_with(embedder, &words).await;
            let doc_sha = format!("{:040x}", Uuid::new_v4().as_u128());
            index.upsert_commit_embedding(repo_id, &doc_sha, &model, &vector).await.unwrap();
            index.upsert_file_embedding(repo_id, &format!("{folder}/{tag}.md"), &doc_sha, &doc_sha, &model, &vector).await.unwrap();
            let chunk = intelligence::CodeChunkRow { start_line: 1, end_line: 5, preview: words.clone(), is_test: false, embedding: vector.clone() };
            index.replace_code_chunks(repo_id, &format!("{folder}/{tag}.rs"), &doc_sha, &doc_sha, &model, &[chunk]).await.unwrap();

            let mr_id = Uuid::new_v4();
            sqlx::query("INSERT INTO merge_request (id, target_repo_id, target_branch, source_repo_id, source_branch, title, description, author_subject) VALUES ($1, $2, 'main', $2, $3, $4, '', 'test')")
                .bind(mr_id)
                .bind(repo_id.as_uuid())
                .bind(format!("branch-{tag}"))
                .bind(format!("mr {tag}"))
                .execute(pool)
                .await
                .unwrap();
            index.upsert_merge_request_embedding(mr_id, repo_id, &format!("mr {tag}"), "", Some(&doc_sha), &model, &vector).await.unwrap();

            capabilities.push(
                spec::parse(
                    &format!("cap-{tag}"),
                    &format!("# Cap\n\n## Purpose\nSeed.\n\n## Requirements\n\n### Requirement: Seed {tag}\n<!-- id: REQ-KST-{:03} -->\nThe platform MUST {words}.\n\n#### Scenario: s\n- **WHEN** a\n- **THEN** b\n", n + 1),
                )
                .unwrap(),
            );
            elements.push_str(&format!("  - name: Element{tag}\n    kind: component\n"));

            let commit = common::Oid::new(doc_sha.clone()).unwrap();
            let decision = state.rationale_graph.create_decision_record(Uuid::new_v4(), repo_id, &format!("decision {tag}"), &words, "seed", Some(&commit), None, "human", None).await.unwrap();
            index
                .upsert_decision_record_embedding(decision.id, repo_id, &decision.title, &decision.body, Some(&doc_sha), None, "human", decision.created_at, &model, &vector)
                .await
                .unwrap();
        }

        state.spec.replace_specs(repo_id, None, spec::SpecScope::Repository, &sha, &capabilities).await.unwrap();
        let requirements: Vec<(Uuid, String, String, String, String)> =
            sqlx::query_as("SELECT r.id, c.capability_key, r.requirement_key, r.name, r.text FROM spec_requirement r JOIN spec_capability c ON c.id = r.capability_id WHERE r.repo_id = $1")
                .bind(repo_id.as_uuid())
                .fetch_all(pool)
                .await
                .unwrap();
        assert_eq!(requirements.len(), docs.len(), "every document has its requirement");
        for (id, capability_key, requirement_key, name, text) in requirements {
            let vector = embed_with(embedder, &text).await;
            index.upsert_spec_requirement_embedding(id, repo_id, &capability_key, &requirement_key, &name, &text, &sha, &model, &vector).await.unwrap();
        }

        let architecture = architecture::parse(&elements).unwrap();
        state.architecture.replace_model(repo_id, Some(org_id.as_uuid()), &sha, &architecture).await.unwrap();
        let rows: Vec<(Uuid, Option<String>, String, String)> = sqlx::query_as("SELECT id, stable_id, name, kind FROM arch_element WHERE repo_id = $1").bind(repo_id.as_uuid()).fetch_all(pool).await.unwrap();
        assert_eq!(rows.len(), docs.len(), "every document has its element");
        for (id, stable_id, name, kind) in rows {
            let extra = docs.iter().find(|(tag, _)| name == format!("Element{tag}")).map(|(_, extra)| *extra).unwrap();
            let vector = embed_with(embedder, &format!("{QUERY} {extra}")).await;
            index.upsert_architecture_element_embedding(id, repo_id, stable_id.as_deref(), &name, &kind, &sha, &model, &vector).await.unwrap();
        }
    }

    async fn repo_in(fixture: &Fixture, org_id: common::OrgId, label: &str) -> RepoId {
        create_repo_in_org(&fixture.state, org_id, &format!("{label}-{}", Uuid::new_v4().simple())).await
    }

    fn query(repo_ids: Vec<RepoId>, limit: i64) -> KnowledgeQuery {
        KnowledgeQuery { text: QUERY.to_owned(), repo_ids, kinds: ALL_KINDS.to_vec(), limit, include_tests: false }
    }

    fn key_of(hit: &KnowledgeHit) -> String {
        match hit {
            KnowledgeHit::Commit(hit) => hit.sha.clone(),
            KnowledgeHit::File(hit) => hit.path.clone(),
            KnowledgeHit::Code(hit) => hit.path.clone(),
            KnowledgeHit::MergeRequest(hit) => hit.mr_id.to_string(),
            KnowledgeHit::Specification(hit) => hit.requirement_id.to_string(),
            KnowledgeHit::Architecture(hit) => hit.element_id.to_string(),
            KnowledgeHit::Decision(hit) => hit.decision_id.to_string(),
        }
    }

    fn of_kind(answer: &KnowledgeAnswer, kind: KnowledgeKind) -> Vec<&KnowledgeHit> {
        answer.hits.iter().filter(|hit| hit.kind() == kind).collect()
    }

    /// REQ-CFB-005: one query asks the indexes the seven tools ask, and gets their hits, in their order, with their
    /// distances, on one corpus. The tools are called over the real MCP route, not re-implemented here.
    #[tokio::test]
    async fn one_query_returns_the_hits_of_the_seven_tools_on_one_corpus() {
        let fixture = fixture().await;
        let repo_id = repo_in(&fixture, fixture.readable_org, "corpus").await;
        seed(&fixture, fixture.readable_org, repo_id, &[("doc0", ""), ("doc1", "alpha"), ("doc2", "alpha beta"), ("doc3", "alpha beta gamma")], "docs").await;
        let answer = fixture.store.query(&claims("reader", None), &query(vec![repo_id], 3)).await.unwrap();

        let app = build_app(fixture.state.clone());
        let session = mcp_initialize(&app).await;
        let token = auth::pat::create_agent(&fixture.state.db_pool, "reader", "reader agent", None).await.unwrap();
        let agent = format!("Bearer {}", token.token);
        let tools = [
            (KnowledgeKind::Commits, "semantic_search_commits", "sha"),
            (KnowledgeKind::Files, "semantic_search_files", "path"),
            (KnowledgeKind::Code, "semantic_search_code", "path"),
            (KnowledgeKind::MergeRequests, "semantic_search_merge_requests", "mr_id"),
            (KnowledgeKind::Specifications, "semantic_search_specifications", "requirement_id"),
            (KnowledgeKind::Architecture, "semantic_search_architecture", "element_id"),
            (KnowledgeKind::Decisions, "semantic_search_decisions", "decision_id"),
        ];
        for (kind, tool, key) in tools {
            let called = mcp_call_tool(&app, &session, Some(&agent), tool, serde_json::json!({ "repo_id": repo_id.as_uuid(), "query": QUERY, "limit": 3 })).await;
            let hits = called["result"]["structuredContent"]["hits"].as_array().unwrap_or_else(|| panic!("{tool} failed: {called}")).clone();
            let by_tool: Vec<(String, f64)> = hits.iter().map(|hit| (hit[key].as_str().unwrap().to_owned(), hit["distance"].as_f64().unwrap())).collect();
            let by_store: Vec<(String, f64)> = of_kind(&answer, kind).into_iter().map(|hit| (key_of(hit), hit.distance())).collect();
            assert_eq!(by_tool.len(), 3, "{tool} found the three nearest of four documents");
            assert_eq!(by_store.iter().map(|(key, _)| key).collect::<Vec<_>>(), by_tool.iter().map(|(key, _)| key).collect::<Vec<_>>(), "{tool}: same hits in the same order");
            for ((_, from_store), (_, from_tool)) in by_store.iter().zip(&by_tool) {
                assert!((from_store - from_tool).abs() < 1e-9, "{tool}: same distance, {from_store} against {from_tool}");
            }
        }
        // The kinds come in the order the query names them.
        let order: Vec<KnowledgeKind> = answer.hits.iter().map(KnowledgeHit::kind).fold(Vec::new(), |mut kinds, kind| {
            if kinds.last() != Some(&kind) {
                kinds.push(kind);
            }
            kinds
        });
        assert_eq!(order, ALL_KINDS);
    }

    /// REQ-CFB-004: the access of the caller is in the SQL. The documents of the repository the caller cannot read
    /// are the NEAREST ones; with one place per kind, a filter applied after the fetch would take the foreign document
    /// and leave nothing, while a filter in the query gives the readable repository its place.
    #[tokio::test]
    async fn a_repository_the_caller_cannot_read_neither_comes_back_nor_takes_a_place() {
        let fixture = fixture().await;
        let readable = repo_in(&fixture, fixture.readable_org, "mine").await;
        let foreign = repo_in(&fixture, fixture.foreign_org, "secret").await;
        seed(&fixture, fixture.readable_org, readable, &[("mine", "alpha beta gamma")], "docs").await;
        seed(&fixture, fixture.foreign_org, foreign, &[("secret", "")], "secret-docs").await;

        let answer = fixture.store.query(&claims("reader", None), &query(vec![foreign, readable], 1)).await.unwrap();
        for kind in ALL_KINDS {
            let hits = of_kind(&answer, kind);
            assert_eq!(hits.len(), 1, "{kind:?}: the readable repository keeps its one place");
            assert_eq!(hits[0].repo_id(), readable, "{kind:?}: and the hit is its own");
        }
        let shown = format!("{answer:?}");
        assert!(!shown.contains(&foreign.as_uuid().to_string()) && !shown.contains("secret"), "nothing of the foreign repository is named: {shown}");

        // Asked about the foreign repository alone, the caller gets nothing, not an error that names it.
        let alone = fixture.store.query(&claims("reader", None), &query(vec![foreign], 5)).await.unwrap();
        assert!(alone.hits.is_empty(), "{alone:?}");
    }

    /// A caller who can read nothing gets an empty answer and costs no embedding.
    #[tokio::test]
    async fn a_caller_who_can_read_nothing_gets_an_empty_answer_and_no_embedding_is_made() {
        let fixture = fixture().await;
        let repo_id = repo_in(&fixture, fixture.readable_org, "closed").await;
        seed(&fixture, fixture.readable_org, repo_id, &[("closed", "")], "docs").await;
        let before = fixture.embedder.calls.load(std::sync::atomic::Ordering::SeqCst);
        let answer = fixture.store.query(&claims("stranger", None), &query(vec![repo_id], 5)).await.unwrap();
        assert!(answer.hits.is_empty(), "{answer:?}");
        assert_eq!(fixture.embedder.calls.load(std::sync::atomic::Ordering::SeqCst), before, "nothing to ask, nothing embedded");
    }

    /// The path scope of a grant narrows files and code. It is applied to the fetched window (a known boundary: a
    /// scope that excludes the nearest hits can leave fewer than `limit`, here none at `limit` 1), and never lets a
    /// path outside the scope through.
    #[tokio::test]
    async fn the_path_scope_of_a_grant_narrows_files_and_code() {
        let fixture = fixture().await;
        let repo_id = repo_in(&fixture, fixture.readable_org, "scoped").await;
        seed(&fixture, fixture.readable_org, repo_id, &[("outside", "")], "src/other").await;
        seed(&fixture, fixture.readable_org, repo_id, &[("inside", "alpha beta gamma")], "src/mine").await;
        let scoped = claims("reader", Some(vec!["src/mine/**".to_owned()]));

        let kinds = vec![KnowledgeKind::Files, KnowledgeKind::Code];
        let narrow = KnowledgeQuery { kinds: kinds.clone(), ..query(vec![repo_id], 5) };
        let answer = fixture.store.query(&scoped, &narrow).await.unwrap();
        for kind in [KnowledgeKind::Files, KnowledgeKind::Code] {
            let paths: Vec<String> = of_kind(&answer, kind).into_iter().map(key_of).collect();
            assert!(!paths.is_empty() && paths.iter().all(|path| path.starts_with("src/mine/")), "{kind:?}: only the scope, got {paths:?}");
        }
        let open = fixture.store.query(&claims("reader", None), &KnowledgeQuery { kinds, ..query(vec![repo_id], 5) }).await.unwrap();
        assert!(of_kind(&open, KnowledgeKind::Files).iter().any(|hit| key_of(hit).starts_with("src/other/")), "without a scope the other path is there");

        let one = fixture.store.query(&scoped, &KnowledgeQuery { kinds: vec![KnowledgeKind::Files], ..query(vec![repo_id], 1) }).await.unwrap();
        assert!(one.hits.is_empty(), "the boundary: the one nearest file is outside the scope, so nothing is left");
    }

    /// REQ-CFB-005: no second embedder. Seven kinds are asked with three distinct texts, embedded in one call.
    #[tokio::test]
    async fn seven_kinds_are_asked_with_one_embedding_call_for_three_distinct_texts() {
        let fixture = fixture().await;
        let repo_id = repo_in(&fixture, fixture.readable_org, "once").await;
        seed(&fixture, fixture.readable_org, repo_id, &[("once", "")], "docs").await;
        let before = fixture.embedder.calls.load(std::sync::atomic::Ordering::SeqCst);
        fixture.store.query(&claims("reader", None), &query(vec![repo_id], 5)).await.unwrap();
        assert_eq!(fixture.embedder.calls.load(std::sync::atomic::Ordering::SeqCst) - before, 3, "commits as is, decisions with their rationale prefix, the other five with `query: `");
    }

    #[tokio::test]
    async fn an_empty_query_is_refused() {
        let fixture = fixture().await;
        let repo_id = repo_in(&fixture, fixture.readable_org, "empty").await;
        let refused = fixture.store.query(&claims("reader", None), &KnowledgeQuery { text: "  ".to_owned(), ..query(vec![repo_id], 5) }).await;
        assert_eq!(refused, Err(KnowledgeError::EmptyQuery));
    }

    /// The per-file cap of the code search counts windows per repository and path: the same path in two readable
    /// repositories keeps its windows in both.
    #[tokio::test]
    async fn the_same_path_in_two_readable_repositories_does_not_share_the_per_file_cap() {
        let fixture = fixture().await;
        let model = fixture.state.embedder.model_id().to_owned();
        let vector = embed(&fixture, QUERY).await;
        let first = repo_in(&fixture, fixture.readable_org, "twin-a").await;
        let second = repo_in(&fixture, fixture.readable_org, "twin-b").await;
        for repo_id in [first, second] {
            let windows: Vec<intelligence::CodeChunkRow> =
                (0..2).map(|n| intelligence::CodeChunkRow { start_line: n * 10 + 1, end_line: n * 10 + 5, preview: QUERY.to_owned(), is_test: false, embedding: vector.clone() }).collect();
            fixture.state.vector_index.replace_code_chunks(repo_id, "src/same.rs", &"a".repeat(40), &"a".repeat(40), &model, &windows).await.unwrap();
        }
        let answer = fixture.store.query(&claims("reader", None), &KnowledgeQuery { kinds: vec![KnowledgeKind::Code], ..query(vec![first, second], 10) }).await.unwrap();
        let mut per_repo: Vec<(RepoId, usize)> = [first, second].iter().map(|repo| (*repo, answer.hits.iter().filter(|hit| hit.repo_id() == *repo).count())).collect();
        per_repo.sort_by_key(|(repo, _)| repo.as_uuid());
        assert!(per_repo.iter().all(|(_, windows)| *windows == 2), "two windows of the path in each repository: {per_repo:?}");
    }

    /// A kind named twice is asked once: the answer has no hit twice.
    #[tokio::test]
    async fn a_kind_named_twice_is_asked_once() {
        let fixture = fixture().await;
        let repo_id = repo_in(&fixture, fixture.readable_org, "twice").await;
        seed(&fixture, fixture.readable_org, repo_id, &[("twice", "")], "docs").await;
        let doubled = KnowledgeQuery { kinds: vec![KnowledgeKind::Files, KnowledgeKind::Files], ..query(vec![repo_id], 5) };
        let answer = fixture.store.query(&claims("reader", None), &doubled).await.unwrap();
        assert_eq!(answer.hits.len(), 1, "{answer:?}");
    }

    /// REQ-CFB-004 through the whole search lane: the nearest documents belong to a repository the caller cannot read.
    /// Whatever the budget does with the hits, no name, path or id of that repository reaches the manifest, neither
    /// among the items nor among the left out nor among the unavailable.
    #[tokio::test]
    async fn nothing_of_a_repository_the_caller_cannot_read_reaches_the_manifest_of_a_compiled_pack() {
        use agentgw::context_manifest::apply;
        use agentgw::context_search_lane::{compile, search_lane};
        let fixture = fixture().await;
        let readable = repo_in(&fixture, fixture.readable_org, "mine").await;
        let foreign = repo_in(&fixture, fixture.foreign_org, "secret").await;
        seed(&fixture, fixture.readable_org, readable, &[("mine", "alpha beta gamma")], "docs").await;
        seed(&fixture, fixture.foreign_org, foreign, &[("secret", "")], "secret-docs").await;

        let answer = fixture.store.query(&claims("reader", None), &query(vec![foreign, readable], 5)).await.unwrap();
        assert!(!answer.hits.is_empty());
        let lane = search_lane(&answer, QUERY, &std::collections::HashMap::new(), &agentgw::context_select::Selection::default());
        let offered = lane.candidates.len();
        assert!(offered > 0 && !lane.unavailable.is_empty(), "text hits become candidates; the file and the commit hit have no text and are named");
        // A budget of one token takes at most the smallest hit: the rest is left out, and left out is where a leak would show.
        let (fitted, unavailable) = compile(&agentgw::context_select::Selection::default(), lane, 1);
        assert!(!fitted.left_out.is_empty(), "the budget is short");
        let manifest = apply(serde_json::json!({}), &fitted, &unavailable, fixture.state.embedder.model_id()).unwrap().to_string();
        assert!(!manifest.contains(&foreign.as_uuid().to_string()) && !manifest.contains("secret"), "the manifest names the foreign repository: {manifest}");
        assert!(manifest.contains(&readable.as_uuid().to_string()), "the readable repository is there: {manifest}");
    }

