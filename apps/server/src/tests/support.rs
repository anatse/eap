//! Helpers shared by the tests of this crate: building an `AppState`, minting a
//! credential, calling the router, driving `git`. Moved out of `tests/mod.rs` unchanged.

use super::*;

    /// P1-11: every `build_state` call site needs a `VaultTransitConfig` —
    /// none of these tests exercise `SecretStore` directly (that's
    /// `crates/secrets`'s own test suite, against the same real dev-mode
    /// Vault), so this just points at the real dev Vault the same way
    /// every other test call site points at the real dev Postgres/Kafka,
    /// with no test-specific override needed.
    pub(crate) fn test_vault_config() -> secrets::VaultTransitConfig {
        secrets::VaultTransitConfig {
            addr: "http://127.0.0.1:8200".to_string(),
            token: "platform-dev-root-token".to_string(),
            key_name: "platform-secrets-kek".to_string(),
        }
    }

    /// P2-7: every `build_state` call site needs a task-tracker base URL.
    /// None of these tests exercise `TaskTrackerConnector` directly (that's
    /// `metadata::task_tracker`'s own test suite, against a real in-process
    /// HTTP double -- moved there from this crate by UI-8d, so `agentgw`
    /// can reach it too) — this just points at the same default the
    /// reference double binds to, matching `test_vault_config`'s own "no
    /// test-specific override needed" precedent. Nothing in this file's
    /// tests ever actually reaches this URL.
    pub(crate) fn test_task_tracker_url() -> String {
        "http://127.0.0.1:9300".to_string()
    }

    /// Builds an `AppState` for tests that exercise a route needing neither
    /// Kafka nor a real identity (`healthz`, and the two "unauthenticated
    /// request is rejected" cases).
    ///
    /// **P1-5 changed this helper's premise, deliberately.** It used to use
    /// `connect_lazy` — a pool that validates its URL and never connects —
    /// because no `AppState` field touched Postgres at construction time.
    /// The composition root now builds an authorization engine that loads
    /// its policy from Postgres up front (and, like `PgPool::connect` and
    /// `KeycloakJwtVerifier::fetch` beside it in `main()`, refuses to boot
    /// if it can't), so "an `AppState` that touches no database" no longer
    /// exists. Rather than weaken that fail-fast to keep a test helper's
    /// old shape, the helper takes a real ephemeral database — which
    /// `test_support` makes cheap.
    pub(crate) async fn test_state_ephemeral_db(repo_root: &std::path::Path) -> AppState {
        let pool = test_support::ephemeral_db_pool().await;
        build_state(
            repo_root,
            &repo_root.join(".search-index"),
            pool.clone(),
            EventProducer::new_without_ensuring_topic("127.0.0.1:9092")
                .expect("failed to construct event producer"),
            "http://127.0.0.1:0".to_string(),
            internal_tls::HookClientPaths::unused(),
            Arc::new(PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool)),
            test_vault_config(),
            test_task_tracker_url(),
        )
        .await
    }

    pub(crate) async fn test_state_real_db(repo_root: &std::path::Path) -> AppState {
        let pool = test_support::ephemeral_db_pool().await;
        relax_agent_write_trace_for_tests(&pool).await;
        build_state(
            repo_root,
            &repo_root.join(".search-index"),
            pool.clone(),
            EventProducer::new_without_ensuring_topic("127.0.0.1:9092").unwrap(),
            "http://127.0.0.1:0".to_string(),
            internal_tls::HookClientPaths::unused(),
            Arc::new(PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool)),
            test_vault_config(),
            test_task_tracker_url(),
        )
        .await
    }

    /// `agent-writes-carry-their-trace`: the platform default is that an
    /// agent-token write must carry its Agent Run + adopted-task trace
    /// (REQ-AGENT-SDD-035). Almost every test in this binary uses an agent
    /// token for a write while testing something else entirely (blame,
    /// comments, the propose-file mechanics), so the shared test database
    /// carries a deployment-level `required = false` row. A test that
    /// actually exercises the requirement sets an organization- or
    /// repository-level `required = true` to opt back in.
    pub(crate) async fn relax_agent_write_trace_for_tests(pool: &sqlx::PgPool) {
        use metadata::AgentWriteTracePolicyRepository as _;
        metadata::PostgresAgentWriteTracePolicyRepository::new(pool.clone())
            .set_deployment(false, Some("test-harness"))
            .await
            .expect("failed to seed the test-harness agent-write trace policy");
    }

    /// Mints a real PAT for `subject` straight into the test's ephemeral
    /// database and returns the `Authorization` header value for it.
    ///
    /// Deliberately a **real credential through the real code path**
    /// (`auth::pat::create` -> Basic auth -> `PlatformIdentityProvider::
    /// authenticate`), not a test-only bypass: an authorization suite whose
    /// authentication is faked is testing a configuration that never runs
    /// in production. It also keeps these tests independent of a live
    /// Keycloak, since P1-5 requires *every* REST route to authenticate.
    pub(crate) async fn authenticated_as(pool: &sqlx::PgPool, subject: &str) -> String {
        let issued = auth::pat::create(pool, subject, "test", None).await.expect("failed to mint a test PAT");
        let basic = base64::engine::general_purpose::STANDARD.encode(format!("git:{}", issued.token));
        format!("Basic {basic}")
    }

    /// A grant bound to one Agent Run, the only credential model admission accepts for that run.
    pub(crate) async fn run_grant_as(pool: &sqlx::PgPool, subject: &str, run_id: uuid::Uuid) -> String {
        let issued = auth::pat::create_agent_scoped_for_run(pool, subject, "test run grant", None, auth::pat::AgentScope::default(), run_id)
            .await
            .expect("failed to mint a test run grant");
        let basic = base64::engine::general_purpose::STANDARD.encode(format!("git:{}", issued.token));
        format!("Basic {basic}")
    }

    pub(crate) async fn post_json_as(
        app: &Router,
        auth: Option<&str>,
        uri: &str,
        body: serde_json::Value,
    ) -> (StatusCode, serde_json::Value) {
        let mut builder = Request::builder().method("POST").uri(uri).header("content-type", "application/json");
        if let Some(auth) = auth {
            builder = builder.header("authorization", auth);
        }
        let response = app
            .clone()
            .oneshot(builder.body(Body::from(serde_json::to_vec(&body).unwrap())).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        // Error responses (`orgs::error_response`) are plain text, not
        // JSON — fall back to wrapping the raw body rather than unwrap()ing
        // a parse that was never going to succeed for those.
        let json = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| serde_json::Value::String(String::from_utf8_lossy(&bytes).into_owned()));
        (status, json)
    }

    pub(crate) async fn put_json_as(app: &Router, auth: Option<&str>, uri: &str, body: serde_json::Value) -> (StatusCode, serde_json::Value) {
        let mut builder = Request::builder().method("PUT").uri(uri).header("content-type", "application/json");
        if let Some(auth) = auth {
            builder = builder.header("authorization", auth);
        }
        let response = app.clone().oneshot(builder.body(Body::from(serde_json::to_vec(&body).unwrap())).unwrap()).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let json = serde_json::from_slice(&bytes).unwrap_or_else(|_| serde_json::Value::String(String::from_utf8_lossy(&bytes).into_owned()));
        (status, json)
    }

    pub(crate) async fn get_json_as(app: &Router, auth: Option<&str>, uri: &str) -> (StatusCode, serde_json::Value) {
        let mut builder = Request::builder().uri(uri);
        if let Some(auth) = auth {
            builder = builder.header("authorization", auth);
        }
        let response = app.clone().oneshot(builder.body(Body::empty()).unwrap()).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        // Error responses (`orgs::error_response`) are plain text, not
        // JSON — fall back to wrapping the raw body rather than unwrap()ing
        // a parse that was never going to succeed for those.
        let json = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| serde_json::Value::String(String::from_utf8_lossy(&bytes).into_owned()));
        (status, json)
    }

    /// `get_json_as`'s `DELETE` counterpart -- NF-37's own `DELETE
    /// /repos/{id}` is the first route this file's own test suite needs
    /// a dedicated DELETE helper for (every earlier delete-shaped test
    /// built its `Request` by hand at the one call site that needed it).
    pub(crate) async fn delete_as(app: &Router, auth: Option<&str>, uri: &str) -> (StatusCode, serde_json::Value) {
        let mut builder = Request::builder().method("DELETE").uri(uri);
        if let Some(auth) = auth {
            builder = builder.header("authorization", auth);
        }
        let response = app.clone().oneshot(builder.body(Body::empty()).unwrap()).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let json = serde_json::from_slice(&bytes).unwrap_or_else(|_| serde_json::Value::String(String::from_utf8_lossy(&bytes).into_owned()));
        (status, json)
    }

    /// UI-20: `get_json_as`'s raw-bytes counterpart, for `get_blob_raw` —
    /// the whole point of that route is a real `Content-Type` header and
    /// byte-exact (non-JSON-wrapped) content, which `get_json_as`'s
    /// `serde_json::from_slice` parsing can't observe.
    pub(crate) async fn get_raw_as(app: &Router, auth: Option<&str>, uri: &str) -> (StatusCode, Option<String>, Vec<u8>) {
        let mut builder = Request::builder().uri(uri);
        if let Some(auth) = auth {
            builder = builder.header("authorization", auth);
        }
        let response = app.clone().oneshot(builder.body(Body::empty()).unwrap()).await.unwrap();
        let status = response.status();
        let content_type = response.headers().get(axum::http::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).map(str::to_string);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, content_type, bytes.to_vec())
    }

    /// P2-4: `PATCH`, same shape as `post_json_as`.
    pub(crate) async fn patch_json_as(app: &Router, auth: Option<&str>, uri: &str, body: serde_json::Value) -> (StatusCode, serde_json::Value) {
        let mut builder = Request::builder().method("PATCH").uri(uri).header("content-type", "application/json");
        if let Some(auth) = auth {
            builder = builder.header("authorization", auth);
        }
        let response = app.clone().oneshot(builder.body(Body::from(serde_json::to_vec(&body).unwrap())).unwrap()).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let json = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| serde_json::Value::String(String::from_utf8_lossy(&bytes).into_owned()));
        (status, json)
    }

    /// Sends one real MCP `initialize` POST to `/mcp` and returns the
    /// `Mcp-Session-Id` the server assigns — every subsequent call in a
    /// session must carry it back, the same handshake a real MCP client
    /// (not just this test) has to do first.
    pub(crate) async fn mcp_initialize(app: &Router) -> String {
        let body = serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "0" } }
        });
        let request = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("host", "127.0.0.1")
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        if status != StatusCode::OK {
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
            panic!("MCP initialize should succeed, got {status}: {}", String::from_utf8_lossy(&bytes));
        }
        response.headers().get("mcp-session-id").expect("initialize should assign a session id").to_str().unwrap().to_string()
    }

    /// Calls one MCP tool over real HTTP and returns its parsed
    /// `structuredContent` (or the whole JSON-RPC response, if the call
    /// itself failed at the JSON-RPC level rather than inside the tool).
    /// The Streamable HTTP transport's response body is real
    /// `text/event-stream` framing (confirmed by hand against a live
    /// server before writing this test, not assumed) — this pulls the
    /// last `data: {...}` line out and parses *that* as the actual
    /// JSON-RPC message, the same thing a real SSE-aware MCP client does.
    pub(crate) async fn mcp_call_tool(app: &Router, session_id: &str, auth: Option<&str>, tool: &str, arguments: serde_json::Value) -> serde_json::Value {
        let body = serde_json::json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": tool, "arguments": arguments } });
        let mut builder = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("host", "127.0.0.1")
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("mcp-session-id", session_id);
        if let Some(auth) = auth {
            builder = builder.header("authorization", auth);
        }
        let response = app.clone().oneshot(builder.body(Body::from(body.to_string())).unwrap()).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "a tool call itself is transport-level 200 even when the tool errors -- MCP errors are JSON-RPC-level");
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let text = String::from_utf8_lossy(&bytes);
        let json_line = text
            .lines()
            .filter_map(|line| line.strip_prefix("data: "))
            .rfind(|data| !data.is_empty())
            .expect("SSE response should carry at least one non-empty data: line");
        serde_json::from_str(json_line).expect("the data: line should be valid JSON-RPC")
    }

    pub(crate) async fn rev_parse(cwd: &str, rev: &str) -> String {
        let output = tokio::process::Command::new("git")
            .args(["rev-parse", rev])
            .current_dir(cwd)
            .output()
            .await
            .unwrap();
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    pub(crate) async fn run_git(args: &[&str], cwd: &str) {
        let output = tokio::process::Command::new("git")
            .args(args)
            .current_dir(cwd)
            .output()
            .await
            .unwrap_or_else(|e| panic!("failed to spawn git {args:?}: {e}"));
        assert!(
            output.status.success(),
            "git {args:?} in {cwd} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// Creates a repo the way `POST /repos` does (a real `GitBackend::create_repo`
    /// call plus a real `MetadataRepository::create_repository` row) without
    /// going through the HTTP API — for tests whose actual subject is something
    /// downstream of repo creation. **PFIX-2:** the git-HTTP route now
    /// resolves every request through `MetadataRepository::resolve_path`
    /// (Finding 4 — `RepositoryStorage` is back on the hot path), so *every*
    /// test that clones/pushes over HTTP needs the repo registered here,
    /// not just ones that exercise `/repos` directly — a real, deliberate
    /// tightening, not test-isolation debt.
    pub(crate) async fn create_test_repo(state: &AppState, path: &str) -> (RepoId, std::path::PathBuf) {
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.expect("failed to create repo fixture on disk");
        let disk_path = state.storage.repo_dir(repo_id);
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(path).unwrap(), None, &disk_path.to_string_lossy())
            .await
            .expect("failed to register repo fixture in metadata");
        (repo_id, disk_path)
    }

    /// An `AppState` whose identity provider has a real (PAT) half and an
    /// empty Keycloak half — everything here authenticates with a PAT, so
    /// these tests need Postgres and Redpanda but not a live Keycloak.
    pub(crate) async fn authz_test_state(repo_root: &std::path::Path, callback_base_url: String) -> AppState {
        let pool = test_support::ephemeral_db_pool().await;
        relax_agent_write_trace_for_tests(&pool).await;
        build_state(
            repo_root,
            &repo_root.join(".search-index"),
            pool.clone(),
            EventProducer::new("127.0.0.1:9092").await.expect("failed to construct event producer"),
            callback_base_url,
            // Neither call site asserts on hook side effects (REF mirror,
            // RepositoryUpdated) — one is clone-only, the other only
            // checks push success/failure — so a real internal listener
            // isn't needed; see `HookClientPaths::unused`'s doc.
            internal_tls::HookClientPaths::unused(),
            Arc::new(PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool)),
        
        test_vault_config(),
        test_task_tracker_url(),
    )
        .await
    }

    /// A root org plus a repository inside it, returning the org id, the
    /// bare repo's on-disk path, and the **org-qualified address** a git
    /// remote URL uses for it (`<org.ltree.path with slashes>/<repo path>`).
    pub(crate) async fn create_test_repo_in_new_org(state: &AppState) -> (common::OrgId, std::path::PathBuf, String) {
        let suffix = Uuid::new_v4().simple().to_string();
        let org_id = common::OrgId::generate();
        let org = state
            .organizations
            .create_organization(org_id, None, "Acme", common::OrgSlug::new(format!("acme_{suffix}")).unwrap())
            .await
            .expect("failed to create org fixture");

        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.expect("failed to create repo fixture on disk");
        let disk_path = state.storage.repo_dir(repo_id);
        let repo_path = format!("svc-{suffix}");
        state
            .metadata
            .create_repository(
                repo_id,
                common::RepoPath::new(&repo_path).unwrap(),
                Some(org_id.as_uuid()),
                &disk_path.to_string_lossy(),
            )
            .await
            .expect("failed to register repo fixture in metadata");

        (org_id, disk_path, format!("{}/{repo_path}", org.path.replace('.', "/")))
    }

    /// Creates a role binding directly against the repository (bypassing
    /// `role_bindings.rs`'s HTTP handler, which these fixtures don't go
    /// through) and invalidates the authorizer's cache — the P1-6 mirror
    /// of what that handler now does after the same write. Since `enforce`
    /// no longer reloads on every call, skipping this would make the
    /// binding invisible for the rest of the test.
    pub(crate) async fn bind_and_invalidate(
        state: &AppState,
        org_id: common::OrgId,
        subject: &str,
        role: metadata::Role,
        effect: metadata::Effect,
    ) {
        state.role_bindings.create_binding(Uuid::new_v4(), org_id, subject, role, effect).await.unwrap();
        let org_path = state.organizations.get_organization(org_id).await.unwrap().path;
        state.authorizer.invalidate(&org_path).await.unwrap();
    }

    /// A second (or third...) repository inside an *existing* org --
    /// `create_test_repo_in_new_org`'s own sibling for a fixture that
    /// needs several repos sharing one project node, task 8a-7's own
    /// tests being the first caller.
    pub(crate) async fn create_repo_in_org(state: &AppState, org_id: common::OrgId, path: &str) -> RepoId {
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.expect("failed to create repo fixture on disk");
        let disk_path = state.storage.repo_dir(repo_id);
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(path).unwrap(), Some(org_id.as_uuid()), &disk_path.to_string_lossy())
            .await
            .expect("failed to register repo fixture in metadata");
        repo_id
    }

    /// [`bind_and_invalidate`]'s repo-scoped sibling -- a binding against
    /// `repo_id`'s own synthetic node (`repo_role_bindings.rs`'s own
    /// convention), used here to *override* an inherited org-level allow
    /// with an explicit `Effect::Deny` on one specific repo
    /// (`crates/auth/tests/authz_matrix.rs` already proves this mechanism
    /// in general; 8a-7's own tests exercise it through the real read
    /// route instead of the authorizer directly).
    pub(crate) async fn bind_repo_and_invalidate(
        state: &AppState,
        org_id: common::OrgId,
        repo_id: RepoId,
        subject: &str,
        role: metadata::Role,
        effect: metadata::Effect,
    ) {
        let node = state.organizations.get_or_create_repo_node(repo_id, org_id).await.unwrap();
        state.role_bindings.create_binding(Uuid::new_v4(), node.id, subject, role, effect).await.unwrap();
        let org_path = state.organizations.get_organization(org_id).await.unwrap().path;
        state.authorizer.invalidate(&org_path).await.unwrap();
    }

    /// Builds an `AppState` backed by a real (ephemeral) Postgres pool and
    /// an identity provider whose Keycloak half is empty but whose **PAT
    /// half is real** (it shares that pool). Since P1-5 every REST route
    /// authenticates, and these tests authenticate with a real PAT minted
    /// straight into the ephemeral database (`authenticated_as` below) —
    /// which keeps the org/authorization tests independent of a live
    /// Keycloak while still exercising the real credential path end to end,
    /// rather than a bypass that only tests suites use.
    /// The tests of the server share one database per process, and a sweep of the managed-job intents (`GET /managed-job-intents/due`,
    /// `list_due_intents`) takes every due intent in it, whoever made it. A test that sweeps the whole database, and a test that
    /// needs its fresh intent not to be taken between its reservation and its lease, hold this lock for their whole run.
    pub(crate) static GLOBAL_INTENT_SWEEP: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    /// Seeds a bare repo with one commit over git's *local* transport —
    /// deliberately not through our HTTP route, so the fixture never
    /// depends on the thing under test.
    pub(crate) async fn seed_bare_repo(bare_repo_path: &std::path::Path) {
        let work_dir = tempfile::tempdir().unwrap();
        let dir = work_dir.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], dir).await;
        run_git(&["config", "user.email", "test@example.com"], dir).await;
        run_git(&["config", "user.name", "Test"], dir).await;
        std::fs::write(work_dir.path().join("seed.txt"), b"seed\n").unwrap();
        run_git(&["add", "seed.txt"], dir).await;
        run_git(&["commit", "-m", "seed"], dir).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "main"], dir).await;
    }

    /// `agent-authored-proposal` (REQ-AAP-001/002/004/006/007): a conversation whose
    /// exact intent/spec version a person approved, in a repository that is a System's
    /// spec repository with three requirement ids allocated through the platform, and
    /// an agent run that may submit a proposal for it.
    /// Since D17 a profile names an image of the catalog. A registry and an image written straight to the repository (the check against a
    /// real registry belongs to the image routes' own tests) let tests of other things make profiles; the slug is returned.
    pub(crate) async fn seed_image(model_catalog: &std::sync::Arc<dyn metadata::ModelCatalogRepository>, org: Uuid) -> String {
        let slug = format!("img-{}", &Uuid::new_v4().simple().to_string()[..12]);
        let registry = format!("reg-{}", &slug[4..]);
        model_catalog.create(org, metadata::CatalogKind::Registry, &registry, &serde_json::json!({"display_name": "R", "url": "http://127.0.0.1:9", "discovery": {}, "enabled": true}), "test").await.unwrap();
        model_catalog.create(org, metadata::CatalogKind::Image, &slug, &serde_json::json!({
            "display_name": "I", "registry": registry, "reference": format!("127.0.0.1:9/agents/{slug}@sha256:{}", "ab".repeat(32)),
            "roles": ["explore", "propose", "coding"], "stack_tags": [], "tags": []
        }), "test").await.unwrap();
        slug
    }

    pub(crate) struct ProposalFixture {
        pub(crate) app: Router,
        pub(crate) grant: String,
        pub(crate) agent_bearer: String,
        pub(crate) run_id: Uuid,
        pub(crate) repo_id: RepoId,
        pub(crate) session_id: Uuid,
        pub(crate) ids: Vec<String>,
        pub(crate) pool: sqlx::PgPool,
        pub(crate) git_backend: std::sync::Arc<dyn git::GitBackend>,
        pub(crate) state: AppState,
        pub(crate) subject: String,
        pub(crate) _guard: tempfile::TempDir,
    }

    pub(crate) async fn proposal_fixture(approve: bool) -> ProposalFixture {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        let suffix = Uuid::new_v4().simple().to_string();
        state.organizations.create_organization(org_id, None, "Proposal Org", common::OrgSlug::new(format!("proposal_{suffix}")).unwrap()).await.unwrap();
        let subject = format!("proposal-agent-{suffix}");
        bind_and_invalidate(&state, org_id, &subject, metadata::Role::Owner, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("proposal-{suffix}")).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;
        let agent_token = auth::pat::create_agent(&pool, &subject, "proposal agent", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let git_backend = state.git_backend.clone();
        let conversations = state.conversations.clone();
        let kept_state = state.clone();
        let app = build_app(state);

        let session_id = mcp_initialize(&app).await;
        let system = mcp_call_tool(&app, &session_id, Some(&bearer), "ensure_system_for_repository", serde_json::json!({ "repo_id": repo_id.as_uuid() })).await;
        let system_id = system["result"]["structuredContent"]["system_id"].as_str().unwrap_or_else(|| panic!("the repository must become a System: {system}")).to_owned();
        let session_id = mcp_initialize(&app).await;
        let allocated = mcp_call_tool(&app, &session_id, Some(&bearer), "allocate_requirement_ids", serde_json::json!({ "system_id": system_id, "prefix": "TST", "count": 3 })).await;
        let ids: Vec<String> = allocated["result"]["structuredContent"]["ids"].as_array().unwrap_or_else(|| panic!("ids must be allocated: {allocated}")).iter().map(|v| v.as_str().unwrap().to_owned()).collect();

        let session = conversations
            .create_session(metadata::NewConversationSession {
                repo_id, subject: subject.clone(), title: Some("Show the model".to_string()), mode: metadata::ConversationMode::Intent, intent_sha: Some("intent-v1".to_string()), spec_sha: Some("spec-v1".to_string()),
            })
            .await
            .unwrap();
        conversations
            .append_event(metadata::NewConversationEvent { session_id: session.id, client_event_id: "message-1".to_string(), kind: "message".to_string(), actor_subject: subject.clone(), payload: serde_json::json!({ "text": "Show the model under an answer" }) })
            .await
            .unwrap();
        if approve {
            conversations.approve_version(session.id, "intent-v1", "spec-v1", "intent-v1", "spec-v1", "human-reviewer", "human", "approval-1", None, &serde_json::json!({}), &[]).await.unwrap();
        }
        let sid = mcp_initialize(&app).await;
        let created = mcp_call_tool(&app, &sid, Some(&bearer), "create_agent_run", serde_json::json!({ "repo_id": repo_id.as_uuid(), "harness": "propose-test" })).await;
        let run = created["result"]["structuredContent"].clone();
        let grant = format!("Bearer {}", run["grant_token"].as_str().unwrap_or_else(|| panic!("run must be created: {created}")));
        ProposalFixture { state: kept_state, subject: subject.clone(), app, grant, agent_bearer: bearer.clone(), run_id: Uuid::parse_str(run["id"].as_str().unwrap()).unwrap(), repo_id, session_id: session.id, ids, pool, git_backend, _guard: repo_root }
    }

    pub(crate) fn app_of(fixture: &ProposalFixture) -> Router {
        fixture.app.clone()
    }

    pub(crate) async fn submit(fixture: &ProposalFixture, client_event_id: &str, mut proposal: serde_json::Value) -> serde_json::Value {
        proposal["repo_id"] = serde_json::json!(fixture.repo_id.as_uuid());
        proposal["session_id"] = serde_json::json!(fixture.session_id);
        proposal["agent_run_id"] = serde_json::json!(fixture.run_id);
        proposal["client_event_id"] = serde_json::json!(client_event_id);
        let session_id = mcp_initialize(&fixture.app).await;
        mcp_call_tool(&fixture.app, &session_id, Some(&fixture.grant), "submit_proposal", proposal).await
    }

    pub(crate) fn output(answer: &serde_json::Value) -> serde_json::Value {
        assert!(answer["result"]["structuredContent"].is_object(), "the tool answered no structured result: {answer}");
        answer["result"]["structuredContent"].clone()
    }

    pub(crate) async fn state_operations_change(state: &AppState, repo: RepoId) -> Uuid {
        state.spec.ensure_operations_change(repo).await.unwrap().id
    }

    /// Puts `repo_id` into a new organization whose agent catalog holds what a product-process document
    /// names (every `agent.profile_id` of its stages with the versions it pins, every skill set it binds),
    /// and returns that document with those names made unique to this call. The importer refuses a
    /// document with agent bindings for a repository without such a catalog, so a test that imports the
    /// checked-in process needs this. The names come from the document itself, so the helper follows it.
    ///
    /// Why the names are renamed: a profile, image or skill set slug is unique platform-wide
    /// (migration 0161), and the checked-in process names its profile by a fixed slug that other tests
    /// create themselves. Each test gets its own copy of the document that names its own entities.
    pub(crate) async fn seed_agent_catalog_for_process(
        model_catalog: &std::sync::Arc<dyn metadata::ModelCatalogRepository>,
        pool: &sqlx::PgPool,
        repo_id: RepoId,
        process_yaml: &str,
    ) -> String {
        use metadata::{CatalogKind, OrganizationRepository as _};
        let definition: spec::ProductProcessDefinition = serde_yaml::from_str(process_yaml).expect("the process document must parse");
        // Short: a catalog slug is at most 63 characters and the profile names are long.
        let suffix = Uuid::new_v4().simple().to_string()[..12].to_string();
        let org_id = common::OrgId::generate();
        metadata::PostgresOrganizationRepository::new(pool.clone())
            .create_organization(org_id, None, "Process catalog", common::OrgSlug::new(format!("process_catalog_{suffix}")).unwrap())
            .await
            .unwrap();
        sqlx::query("UPDATE repository SET org_id = $2 WHERE id = $1").bind(repo_id.as_uuid()).bind(org_id.as_uuid()).execute(pool).await.unwrap();
        let org = org_id.as_uuid();

        // name -> highest version some stage pins
        let mut profiles: std::collections::BTreeMap<String, u32> = std::collections::BTreeMap::new();
        let mut skillsets: std::collections::BTreeMap<String, u32> = std::collections::BTreeMap::new();
        for stage in &definition.stages {
            if let Some(agent) = &stage.agent {
                let pinned = profiles.entry(agent.profile_id.clone()).or_insert(1);
                *pinned = (*pinned).max(agent.profile_version.unwrap_or(1));
                for binding in &agent.skillsets {
                    let pinned = skillsets.entry(binding.skillset.clone()).or_insert(1);
                    *pinned = (*pinned).max(binding.version);
                }
            }
            for binding in stage.before_skills.iter().chain(&stage.after_skills) {
                let pinned = skillsets.entry(binding.skillset.clone()).or_insert(1);
                *pinned = (*pinned).max(binding.version);
            }
        }

        model_catalog
            .create(org, CatalogKind::Registry, &format!("process-reg-{suffix}"), &serde_json::json!({"display_name": "R", "url": "http://127.0.0.1:9", "discovery": {}, "enabled": true}), "test")
            .await
            .unwrap();
        model_catalog
            .create(
                org,
                CatalogKind::Image,
                &format!("process-image-{suffix}"),
                &serde_json::json!({"display_name": "I", "registry": format!("process-reg-{suffix}"), "reference": format!("127.0.0.1:9/agents/agent@sha256:{}", "ab".repeat(32)), "roles": ["explore"], "stack_tags": [], "tags": []}),
                "test",
            )
            .await
            .unwrap();
        let profile_body = serde_json::json!({
            "ready": true, "capabilities": [], "allowed_tools": [], "isolation": "standard",
            "image": format!("process-image-{suffix}"), "service_account": "agent", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 3600, "max_model_rounds": 32, "max_tool_calls": 256
        });
        let skillset_body = serde_json::json!({"display_name": "Skill set", "notes": "Notes."});

        let mut document = process_yaml.to_string();
        for (kind, wanted, body, key) in [(CatalogKind::Profile, profiles, &profile_body, "profile_id: "), (CatalogKind::Skillset, skillsets, &skillset_body, "skillset: ")] {
            for (name, versions) in wanted {
                let unique = format!("{name}-{suffix}");
                let entity = model_catalog.create(org, kind, &unique, body, "test").await.unwrap();
                for current in 1..versions {
                    model_catalog.new_version(entity.id, current as i32, body, "test").await.unwrap();
                }
                document = document.replace(&format!("{key}{name}\n"), &format!("{key}{unique}\n"));
            }
        }
        // The names in the returned document are the ones that now exist: parse it so a name the
        // rename did not reach (another spelling in the document) fails here, not as an unknown profile.
        let renamed: spec::ProductProcessDefinition = serde_yaml::from_str(&document).expect("the renamed document must parse");
        for stage in &renamed.stages {
            if let Some(agent) = &stage.agent {
                assert!(agent.profile_id.ends_with(&suffix), "the profile {:?} of stage {:?} was not renamed", agent.profile_id, stage.id);
            }
        }
        document
    }

    /// The checked-in product process as the first schema knew it: observation mode, no agent
    /// binding. A test of what an execution projects (acceptance, delivery stages, a task link)
    /// needs an execution that can simply be started; the controller-driven schema-2 document starts
    /// only with a prepared working session and a Git source, which other tests cover. The variant is
    /// the document itself with those lines taken out (the text and its indentation stay, so a test
    /// can still add its own bindings by text), and it is parsed here, so a change of the document
    /// that the filter does not understand fails loudly instead of silently producing another one.
    pub(crate) fn observation_variant_of(process_yaml: &str) -> String {
        assert!(process_yaml.contains("schema_version: 2\nexecution_mode: controller_driven\n"), "the checked-in process is no longer a controller-driven schema 2 document: update this helper");
        let mut kept: Vec<&str> = Vec::new();
        let mut in_agent = false;
        for line in process_yaml.lines() {
            if line == "    agent:" {
                in_agent = true;
                continue;
            }
            if in_agent && line.starts_with("      ") {
                continue;
            }
            in_agent = false;
            if line == "execution_mode: controller_driven" {
                continue;
            }
            kept.push(if line == "schema_version: 2" { "schema_version: 1" } else { line });
        }
        let text = kept.join("\n") + "\n";
        let parsed = spec::parse_product_process("ai-product-lifecycle", &text).expect("the observation variant must validate");
        assert!(parsed.definition.stages.iter().all(|stage| stage.agent.is_none()), "the variant keeps no agent binding");
        text
    }
