//! Phase 0: minimal axum server — `/healthz`, layered config, structured
//! (JSON) logs (P0-1); Smart HTTP git clone/push via `git http-backend`
//! (P0-2/P0-3); repo-creation API + Postgres metadata row (P0-4);
//! `RepositoryUpdated` events published to Kafka/Redpanda on push (P0-5);
//! Keycloak JWT auth gate on the git HTTP route (P0-6).
//!
//! P1-1: `apps/server` is now purely a composition root
//! (`ARCHITECTURE.md` §4.1, §7) — `auth`/`git`/`metadata`/`storage`'s
//! concrete impls are wired together in [`build_state`], and every
//! handler depends on the trait objects in [`state::AppState`], never a
//! concrete type directly.

mod authn;
mod branch_protection;
mod config;
mod events;
mod git_http;
mod hooks;
mod internal_tls;
mod lease;
mod orgs;
mod outbox;
mod pats;
mod policy_relay;
mod refs;
mod repos;
mod role_bindings;
mod state;

use auth::{KeycloakJwtVerifier, PlatformIdentityProvider};
use axum::{
    routing::{get, post},
    Router,
};
use config::AppConfig;
use events::EventProducer;
use git::GitBinaryBackend;
use metadata::{
    BranchProtectionRepository, MetadataRepository, OrganizationRepository, PostgresBranchProtectionRepository,
    PostgresMetadataRepository, PostgresOrganizationRepository, PostgresRoleBindingRepository, RoleBindingRepository,
};
use state::AppState;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use storage::{ForkAwareRepositoryStorage, LocalFilesystemRepositoryStorage};

/// Wires the five target trait crates' concrete implementations into an
/// [`AppState`] — the one place `apps/server` actually depends on
/// concrete types, per its composition-root role.
///
/// `async` since P1-5: the casbin enforcer parses its model and loads its
/// policy from Postgres at construction, so building the authorization
/// component is genuinely I/O, not a struct literal.
async fn build_state(
    repo_root: &Path,
    db_pool: sqlx::PgPool,
    event_producer: EventProducer,
    callback_base_url: String,
    hook_client_paths: internal_tls::HookClientPaths,
    identity_provider: Arc<PlatformIdentityProvider>,
) -> AppState {
    let metadata: Arc<dyn MetadataRepository> = Arc::new(PostgresMetadataRepository::new(db_pool.clone()));
    let organizations: Arc<dyn OrganizationRepository> =
        Arc::new(PostgresOrganizationRepository::new(db_pool.clone()));
    let role_bindings: Arc<dyn RoleBindingRepository> =
        Arc::new(PostgresRoleBindingRepository::new(db_pool.clone()));
    let branch_protection: Arc<dyn BranchProtectionRepository> =
        Arc::new(PostgresBranchProtectionRepository::new(db_pool.clone()));
    // P1-5. The authorizer is handed the same trait objects the handlers
    // use, not its own pool — one view of the policy store, and the
    // ephemeral-DB test harness gets authorization over the same database
    // its fixtures write to, for free.
    let authorizer = Arc::new(
        auth::authz::CasbinAuthorizer::new(role_bindings.clone(), metadata.clone(), organizations.clone())
            .await
            .expect("failed to build the authorization engine"),
    );

    AppState {
        // P1-8: wrapped unconditionally — `ForkAwareRepositoryStorage`
        // no-ops for any repo that isn't a fork (no marker file, no
        // fallback attempted), so this composition root never needs to
        // know which repos are forks any more than any other caller does
        // (`ARCHITECTURE.md` §4.6: "no component outside `storage` needs
        // to know forks exist").
        storage: Arc::new(ForkAwareRepositoryStorage::new(LocalFilesystemRepositoryStorage::new(repo_root))),
        git_backend: Arc::new(GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(repo_root))),
        metadata,
        organizations,
        role_bindings,
        branch_protection,
        authorizer,
        // `Arc<PlatformIdentityProvider>` -> `Arc<dyn IdentityProvider>` is
        // an unsized coercion — no new allocation, the same Arc this
        // function was handed. `pats.rs` (P1-3) doesn't need the concrete
        // type: it authenticates the caller via the trait's `verify_token`
        // and mints the new PAT directly against `db_pool` below, which is
        // the same pool `PlatformIdentityProvider` was constructed with.
        identity_provider,
        event_producer,
        db_pool,
        node_id: uuid::Uuid::new_v4().to_string(),
        callback_base_url,
        hook_client_paths,
        repo_address_cache: Arc::new(common::StaleWhileErrorCache::new(REPO_ADDRESS_CACHE_TTL)),
    }
}

/// Cross-architecture review Finding 3 (2026-07-28): how long a
/// successful address → `RepoId` resolution goes unrefreshed before the
/// next request tries Postgres again. Same order of magnitude as
/// `auth::authz`'s `ORG_PATH_CACHE_TTL` and the same reasoning — a
/// repository's address essentially never changes once created (no
/// rename-repo or move-repo-between-orgs feature exists yet), so this
/// bounds freshness, not the fallback-on-outage behavior that's the
/// actual point.
const REPO_ADDRESS_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(60);

#[tokio::main]
async fn main() {
    init_tracing();

    let cfg = AppConfig::load().expect("failed to load config");
    let repo_root = PathBuf::from(&cfg.repo_root);
    std::fs::create_dir_all(&repo_root)
        .unwrap_or_else(|e| panic!("failed to create repo root {}: {e}", repo_root.display()));

    // Cross-architecture review Finding 3 (2026-07-28): sqlx's default
    // `acquire_timeout` is 30s — confirmed against `sqlx-core`'s own
    // `PgPoolOptions::default()`, not assumed — which is almost exactly
    // the hang the review observed (a real request blocked past a 25s
    // client timeout with Postgres stopped). A DB-down request should fail
    // *fast*, both so `repo_address_cache`/`org_path_cache`'s
    // fallback-on-error path actually gets exercised promptly instead of
    // making every read wait out 30 real seconds first, and because a
    // hang is worse than a fast, honest error for anything this cache
    // can't cover (a write, or a resource never seen before).
    let db_pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_secs(5))
        .connect(&cfg.database_url)
        .await
        .unwrap_or_else(|e| panic!("failed to connect to database at {}: {e}", cfg.database_url));

    let event_producer = EventProducer::new(&cfg.kafka_brokers)
        .await
        .unwrap_or_else(|e| panic!("failed to construct Kafka producer for {}: {e}", cfg.kafka_brokers));

    let keycloak = Arc::new(
        KeycloakJwtVerifier::fetch(&cfg.keycloak_jwks_url, &cfg.keycloak_expected_audience)
            .await
            .unwrap_or_else(|e| panic!("failed to fetch JWKS from {}: {e}", cfg.keycloak_jwks_url)),
    );
    // P1-2: periodic refresh, independent of the reactive per-request
    // refresh `verify_token` triggers on an unknown kid — see
    // `KeycloakJwtVerifier::spawn_periodic_refresh`'s doc. Runs for the
    // life of the process; not awaited, matching the outbox relay below.
    keycloak.spawn_periodic_refresh(std::time::Duration::from_secs(5 * 60));
    // P1-3: the composite facade — verify_token (Keycloak) + authenticate
    // (Postgres-backed PAT) behind one IdentityProvider, see
    // PlatformIdentityProvider's doc.
    let identity_provider = Arc::new(PlatformIdentityProvider::new(keycloak, db_pool.clone()));

    tracing::info!(
        bind_addr = %cfg.bind_addr,
        repo_root = %repo_root.display(),
        kafka_brokers = %cfg.kafka_brokers,
        keycloak_jwks_url = %cfg.keycloak_jwks_url,
        "{} starting",
        common::platform_name()
    );

    // Bind *before* building state: the post-receive hook callback URL
    // (state.rs) needs our real bound loopback address/port, which we
    // only know once the socket is actually bound.
    let listener = tokio::net::TcpListener::bind(&cfg.bind_addr)
        .await
        .unwrap_or_else(|e| panic!("failed to bind {}: {e}", cfg.bind_addr));
    let bound_addr = listener.local_addr().unwrap();
    tracing::info!(addr = %bound_addr, "listening");

    // Cross-architecture review Finding 1 (2026-07-28): `/internal/hooks/*`
    // used to share this same public listener with no auth at all — an
    // anonymous caller could forge domain events onto the bus. It now gets
    // its own mTLS-protected listener, loopback-bound, that only the hook
    // scripts this same process installs can reach (see `internal_tls`'s
    // module doc for why a process-lifetime CA is the right amount of PKI
    // for a trust relationship that doesn't outlive the process anyway).
    let hook_tls = internal_tls::generate()
        .unwrap_or_else(|e| panic!("failed to generate internal-hooks TLS material: {e}"));
    let internal_std_listener = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap_or_else(|e| panic!("failed to bind the internal hooks listener: {e}"));
    internal_std_listener
        .set_nonblocking(true)
        .expect("failed to set the internal hooks listener non-blocking");
    let internal_addr = internal_std_listener.local_addr().unwrap();
    tracing::info!(addr = %internal_addr, "internal hooks listener (mTLS) up");

    let state = build_state(
        &repo_root,
        db_pool,
        event_producer,
        format!("https://{internal_addr}"),
        hook_tls.client_paths.clone(),
        identity_provider,
    ).await;
    // PFIX-4: the outbox relay is what actually delivers RepositoryUpdated
    // to Kafka now — `hooks::post_receive` only writes rows. One relay per
    // process; not tied to the axum server's lifetime beyond the process
    // itself (a bare background task, matching the log_consumer binary's
    // own "runs until the process exits" shape).
    outbox::spawn_relay(state.db_pool.clone(), state.event_producer.clone(), std::time::Duration::from_millis(500));
    // P1-6: the other end of `notify_policy_changed` — every other node's
    // binding/move/rename writes land here as `Authorizer::invalidate`
    // calls on this process's own cache. One consumer per process, same
    // "runs until the process exits" shape as the outbox relay above.
    policy_relay::spawn_consumer(&cfg.kafka_brokers, &state.node_id, state.authorizer.clone());

    let internal_server = axum_server::tls_rustls::from_tcp_rustls(
        internal_std_listener,
        axum_server::tls_rustls::RustlsConfig::from_config(hook_tls.server_config.clone()),
    )
    .unwrap_or_else(|e| panic!("failed to build the internal hooks TLS server: {e}"));
    let internal_app = build_internal_app(state.clone());
    tokio::spawn(async move {
        // `_tempdir` (holding the client cert/key/CA-cert files the hook
        // scripts read) must outlive every request this listener ever
        // serves — moving `hook_tls` into this task, which runs for the
        // life of the process, is what guarantees that.
        let _keep_tls_material_alive = hook_tls;
        internal_server.serve(internal_app.into_make_service()).await.expect("internal hooks server error");
    });

    axum::serve(listener, build_app(state))
        .await
        .expect("server error");
}

/// Builds the app's route table, separate from binding/serving, so it can
/// be exercised in tests via `tower::ServiceExt::oneshot` (or a real bound
/// socket + real `git` CLI, for the Smart HTTP tests) without depending on
/// `main()`.
fn build_app(state: AppState) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/repos", post(repos::create_repo))
        .route("/repos/{id}/fork", post(repos::fork_repo))
        // P1-7: branch protection admin API (`branch_protection.rs`).
        .route(
            "/repos/{id}/branch-protection",
            get(branch_protection::list_rules).post(branch_protection::create_rule),
        )
        .route("/repos/{id}/branch-protection/{rule_id}", axum::routing::delete(branch_protection::delete_rule))
        .route("/pats", post(pats::create_pat))
        .route("/orgs", post(orgs::create_org))
        .route("/orgs/{id}", get(orgs::get_org).patch(orgs::rename_org))
        .route("/orgs/{id}/descendants", get(orgs::list_descendants))
        .route("/orgs/{id}/ancestors", get(orgs::list_ancestors))
        .route("/orgs/{id}/move", post(orgs::move_org))
        // P1-5: how authorization is administered (`role_bindings.rs`).
        .route(
            "/orgs/{id}/role-bindings",
            get(role_bindings::list_bindings).post(role_bindings::create_binding),
        )
        .route("/orgs/{id}/role-bindings/{binding_id}", axum::routing::delete(role_bindings::delete_binding))
        .route(
            "/{*path}",
            get(git_http::handler).post(git_http::handler),
        )
        .with_state(state)
        // Discovered for real (P0-6): an unhandled panic inside a handler
        // (jsonwebtoken's missing-CryptoProvider panic) silently killed
        // the connection ("Empty reply from server") instead of degrading
        // to a clean error. This converts any future handler panic into a
        // 500 response instead of a dropped connection.
        .layer(tower_http::catch_panic::CatchPanicLayer::new())
}

/// The `/internal/hooks/*` route table — served on its own mTLS-protected
/// listener (`internal_tls`, cross-architecture review Finding 1), never
/// on the public one `build_app` returns. Deliberately no
/// `CatchPanicLayer` here: this listener has exactly one legitimate,
/// cryptographically-verified caller, so a panic is a real bug worth a
/// loud failure, not a public-facing edge case to soften.
fn build_internal_app(state: AppState) -> Router {
    Router::new()
        .route("/internal/hooks/post-receive", post(hooks::post_receive))
        .route("/internal/hooks/reference-transaction", post(hooks::reference_transaction))
        .route("/internal/hooks/fence-check", post(hooks::fence_check))
        .route("/internal/hooks/branch-protection-check", post(hooks::branch_protection_check))
        .with_state(state)
}

async fn healthz() -> &'static str {
    "ok"
}

fn init_tracing() {
    use tracing_subscriber::{fmt, EnvFilter};
    fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .json()
        .init();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::RepositoryUpdated;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use base64::Engine as _;
    use common::RepoId;
    use rdkafka::Message;
    use std::time::Duration;
    use tower::ServiceExt;
    use uuid::Uuid;

    /// Every test that drains the outbox against the *real* Kafka broker
    /// shares one process-wide `outbox` table (the ephemeral database is
    /// memoized per test *binary*, not per test — `test_support`'s own
    /// module doc). `drain_once` is intentionally global (the real relay
    /// drains every repo's rows), so two such tests running concurrently
    /// (the normal `cargo test` default) can race: one test's drain can
    /// scoop up and send another test's row before that second test gets
    /// to exercise its own "not yet sent" assertion. Held for the
    /// duration of any test that calls `outbox::drain_once` with a real
    /// producer, so those tests run one at a time relative to each other
    /// without needing a new crate (`serial_test` et al.) for one gotcha.
    static OUTBOX_DRAIN_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    /// One entry per (method, path) `build_app` registers behind
    /// `authn::authenticate`, excluding `/healthz` (deliberately open) and
    /// the git Smart HTTP wildcard route (its own dedicated auth test below
    /// needs a git-shaped request this generic sweep can't produce).
    ///
    /// **Cross-architecture review Finding 6 (2026-07-28), resolved
    /// 2026-07-29.** `every_gated_route_rejects_an_unauthenticated_request`
    /// and the OpenAPI completeness test below each used to hand-type their
    /// *own* independent route list, and neither was actually swept from
    /// the real router — axum's `Router` exposes no route introspection to
    /// generate one from — so `/pats` was simply missing from both, and
    /// nothing failed. One list, consumed by both tests, removes the "two
    /// lists silently disagree with each other" failure mode. It does
    /// **not** remove "a route added to `build_app` but never added here
    /// goes unnoticed" — that gap is structural, not fixable without axum
    /// exposing route introspection — so this constant stays a real,
    /// permanent, hand-maintained obligation. Say so honestly rather than
    /// naming this a "sweep" the way the old doc comment did.
    struct RouteSpec {
        method: &'static str,
        /// Spelled exactly as `build_app` writes it to `.route()` — axum
        /// 0.8's `{id}`-style path params are spelled identically in
        /// `openapi.yaml`, so this one string serves both tests.
        path: &'static str,
        /// A schema-valid JSON body for POST/PATCH, so a 400 from request
        /// parsing never masks the 401 this sweep is actually checking for.
        body: Option<&'static str>,
    }

    const GATED_ROUTES: &[RouteSpec] = &[
        RouteSpec { method: "POST", path: "/repos", body: Some(r#"{"path":"x"}"#) },
        RouteSpec { method: "POST", path: "/repos/{id}/fork", body: Some(r#"{"path":"x"}"#) },
        RouteSpec { method: "POST", path: "/pats", body: Some(r#"{"name":"x"}"#) },
        RouteSpec { method: "POST", path: "/orgs", body: Some(r#"{"name":"x","slug":"x"}"#) },
        RouteSpec { method: "GET", path: "/orgs/{id}", body: None },
        RouteSpec { method: "PATCH", path: "/orgs/{id}", body: Some(r#"{"slug":"x"}"#) },
        RouteSpec { method: "GET", path: "/orgs/{id}/descendants", body: None },
        RouteSpec { method: "GET", path: "/orgs/{id}/ancestors", body: None },
        RouteSpec { method: "POST", path: "/orgs/{id}/move", body: Some(r#"{"parent_id":null}"#) },
        RouteSpec { method: "GET", path: "/orgs/{id}/role-bindings", body: None },
        RouteSpec {
            method: "POST",
            path: "/orgs/{id}/role-bindings",
            body: Some(r#"{"subject":"x","role":"reader"}"#),
        },
        RouteSpec { method: "DELETE", path: "/orgs/{id}/role-bindings/{binding_id}", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/branch-protection", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/branch-protection", body: Some(r#"{"pattern":"main"}"#) },
        RouteSpec { method: "DELETE", path: "/repos/{id}/branch-protection/{rule_id}", body: None },
    ];

    /// Substitutes a real uuid for every `{id}`/`{binding_id}` placeholder
    /// in a `RouteSpec::path`, so the sweep hits a syntactically real URI.
    fn instantiate_route(path: &str, id: Uuid) -> String {
        path.replace("{id}", &id.to_string())
            .replace("{binding_id}", &id.to_string())
            .replace("{rule_id}", &id.to_string())
    }

    #[tokio::test]
    async fn healthz_returns_200_ok() {
        let repo_root = tempfile::tempdir().unwrap();
        let app = build_app(test_state_ephemeral_db(repo_root.path()).await);

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/healthz")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::OK);
    }

    /// Creates a repo the way `POST /repos` does (real `GitBackend::create_repo`
    /// + a real `MetadataRepository::create_repository` row) without going
    /// through the HTTP API — for tests whose actual subject is something
    /// downstream of repo creation. **PFIX-2:** the git-HTTP route now
    /// resolves every request through `MetadataRepository::resolve_path`
    /// (Finding 4 — `RepositoryStorage` is back on the hot path), so *every*
    /// test that clones/pushes over HTTP needs the repo registered here,
    /// not just ones that exercise `/repos` directly — a real, deliberate
    /// tightening, not test-isolation debt.
    async fn create_test_repo(state: &AppState, path: &str) -> (RepoId, std::path::PathBuf) {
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

    // ------------------------------------------------------------------
    // P1-5 — authorization, end to end.
    //
    // These are the tests behind the DoD line "unauthorized clone/push now
    // **rejected** (closes Phase-0's 'any valid token can push' posture)".
    // The permission-*matrix* proof lives in `crates/auth/tests/authz_matrix.rs`
    // against the authorizer directly; what these add is that the decision
    // is actually reached and honoured by the real routes, driven by the
    // real `git` CLI over a real socket with real credentials.
    // ------------------------------------------------------------------

    /// An `AppState` whose identity provider has a real (PAT) half and an
    /// empty Keycloak half — everything here authenticates with a PAT, so
    /// these tests need Postgres and Redpanda but not a live Keycloak.
    async fn authz_test_state(repo_root: &std::path::Path, callback_base_url: String) -> AppState {
        let pool = test_support::ephemeral_db_pool().await;
        build_state(
            repo_root,
            pool.clone(),
            EventProducer::new("127.0.0.1:9092").await.expect("failed to construct event producer"),
            callback_base_url,
            // Neither call site asserts on hook side effects (REF mirror,
            // RepositoryUpdated) — one is clone-only, the other only
            // checks push success/failure — so a real internal listener
            // isn't needed; see `HookClientPaths::unused`'s doc.
            internal_tls::HookClientPaths::unused(),
            Arc::new(PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool)),
        )
        .await
    }

    /// Prepares (but does not yet serve) the internal mTLS hooks listener a
    /// test needs when it drives a real push whose hook side effects (REF
    /// mirroring, `RepositoryUpdated` publication) the test asserts on —
    /// the exact thing `main()` does, factored out here so tests don't
    /// hand-roll it. Split from [`spawn_hook_listener`] because building
    /// `AppState` needs this call's `callback_base_url` and
    /// `client_paths` *before* the listener can actually be served
    /// (`build_internal_app` takes a `State`).
    fn prepare_hook_listener() -> (std::net::TcpListener, internal_tls::HookTlsMaterial, String) {
        let hook_tls = internal_tls::generate().expect("failed to generate test hook TLS material");
        let std_listener = std::net::TcpListener::bind("127.0.0.1:0").expect("failed to bind hook listener");
        std_listener.set_nonblocking(true).expect("failed to set hook listener non-blocking");
        let addr = std_listener.local_addr().unwrap();
        let callback_base_url = format!("https://{addr}");
        (std_listener, hook_tls, callback_base_url)
    }

    /// The other half of [`prepare_hook_listener`] — serves it, for the
    /// life of the test binary (never explicitly stopped, same as every
    /// other real-server test's main listener).
    fn spawn_hook_listener(std_listener: std::net::TcpListener, hook_tls: internal_tls::HookTlsMaterial, state: AppState) {
        let server_config =
            axum_server::tls_rustls::RustlsConfig::from_config(hook_tls.server_config.clone());
        let server = axum_server::tls_rustls::from_tcp_rustls(std_listener, server_config)
            .expect("failed to build test hook TLS server");
        let app = build_internal_app(state);
        tokio::spawn(async move {
            let _keep_tls_material_alive = hook_tls;
            server.serve(app.into_make_service()).await.expect("internal hooks test server error");
        });
    }

    /// A root org plus a repository inside it, returning the org id, the
    /// bare repo's on-disk path, and the **org-qualified address** a git
    /// remote URL uses for it (`<org.ltree.path with slashes>/<repo path>`).
    async fn create_test_repo_in_new_org(state: &AppState) -> (common::OrgId, std::path::PathBuf, String) {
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
    async fn bind_and_invalidate(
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

    /// Seeds a bare repo with one commit over git's *local* transport —
    /// deliberately not through our HTTP route, so the fixture never
    /// depends on the thing under test.
    async fn seed_bare_repo(bare_repo_path: &std::path::Path) {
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

    /// Mints a PAT for `subject` and returns a remote URL carrying it as
    /// Basic-auth credentials, the way a real git client is configured.
    async fn pat_remote_url(pool: &sqlx::PgPool, subject: &str, addr: std::net::SocketAddr, address: &str) -> String {
        let issued = auth::pat::create(pool, subject, "test", None).await.expect("failed to mint a test PAT");
        format!("http://git:{}@{addr}/{address}.git", issued.token)
    }

    async fn try_git_clone(remote_url: &str, target: &std::path::Path) -> bool {
        tokio::process::Command::new("git")
            .arg("clone")
            .arg(remote_url)
            .arg(target)
            .status()
            .await
            .expect("failed to spawn git clone")
            .success()
    }

    /// **The headline P1-5 test.** A repository that lives inside an org is
    /// clonable by a subject the org grants, and *not* clonable by a
    /// subject holding an equally valid credential and no grant.
    ///
    /// The order matters: the allowed clone runs first and must succeed, so
    /// that the subsequent refusal is demonstrably about authorization and
    /// not about a broken fixture, a bad URL, or an unreachable server.
    /// Before P1-5 both of these succeeded.
    #[tokio::test]
    async fn an_org_scoped_repository_rejects_a_clone_from_a_subject_with_no_binding() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let (org_id, bare_repo_path, address) = create_test_repo_in_new_org(&state).await;
        seed_bare_repo(&bare_repo_path).await;

        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Developer, metadata::Effect::Allow).await;

        let pool = state.db_pool.clone();
        let alice_url = pat_remote_url(&pool, "alice", addr, &address).await;
        let mallory_url = pat_remote_url(&pool, "mallory", addr, &address).await;

        tokio::spawn(async move {
            axum::serve(listener, build_app(state)).await.unwrap();
        });

        let dest = tempfile::tempdir().unwrap();
        assert!(
            try_git_clone(&alice_url, &dest.path().join("alice")).await,
            "alice holds a Developer binding on the owning org, so her clone must succeed \
             (if this fails, the refusal below proves nothing)"
        );
        assert!(
            !try_git_clone(&mallory_url, &dest.path().join("mallory")).await,
            "mallory has a valid PAT but no binding anywhere in this org tree — her clone must be REJECTED. \
             This is exactly the Phase-0 posture P1-5 closes: a valid token used to be enough."
        );
    }

    /// The read/write split on the git route, which is what makes `Reader`
    /// a meaningful role rather than a label: the same subject, the same
    /// credential, the same repository — clone succeeds, push is refused —
    /// and then the push succeeds the moment the binding is upgraded to
    /// `Developer`, with nothing else changed.
    ///
    /// The upgrade half is deliberate: without it, a push that fails for
    /// some unrelated reason (hooks, lease, transport) would look exactly
    /// like a successful authorization denial.
    #[tokio::test]
    async fn a_reader_may_clone_an_org_scoped_repository_but_may_not_push_to_it() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let (org_id, bare_repo_path, address) = create_test_repo_in_new_org(&state).await;
        seed_bare_repo(&bare_repo_path).await;

        bind_and_invalidate(&state, org_id, "bob", metadata::Role::Reader, metadata::Effect::Allow).await;

        let pool = state.db_pool.clone();
        let bob_url = pat_remote_url(&pool, "bob", addr, &address).await;
        // Captured before `state` moves into the server task below — the
        // upgrade further down needs these to mint another binding and
        // invalidate for it, same as `bind_and_invalidate` does.
        let role_bindings = state.role_bindings.clone();
        let organizations = state.organizations.clone();
        let authorizer = state.authorizer.clone();

        tokio::spawn(async move {
            axum::serve(listener, build_app(state)).await.unwrap();
        });

        let dest = tempfile::tempdir().unwrap();
        let checkout = dest.path().join("bob");
        assert!(try_git_clone(&bob_url, &checkout).await, "a Reader must be able to clone");

        let checkout_dir = checkout.to_str().unwrap();
        run_git(&["config", "user.email", "bob@example.com"], checkout_dir).await;
        run_git(&["config", "user.name", "Bob"], checkout_dir).await;
        std::fs::write(checkout.join("bob.txt"), b"bob was here\n").unwrap();
        run_git(&["add", "bob.txt"], checkout_dir).await;
        run_git(&["commit", "-m", "bob"], checkout_dir).await;

        let push = |dir: String| async move {
            tokio::process::Command::new("git")
                .args(["push", "origin", "main"])
                .current_dir(dir)
                .status()
                .await
                .expect("failed to spawn git push")
                .success()
        };

        assert!(
            !push(checkout_dir.to_string()).await,
            "a Reader must NOT be able to push — `read` and `write` are separate actions on this route"
        );

        // Same subject, same credential, same clone: only the binding
        // changes. If the push still fails now, the refusal above was not
        // about authorization. Invalidate (P1-6) the same way
        // `role_bindings.rs`'s real handler now does after this write —
        // "no cache, no restart" is the property under test, and without
        // this the enforcer would never see the upgrade at all.
        role_bindings
            .create_binding(Uuid::new_v4(), org_id, "bob", metadata::Role::Developer, metadata::Effect::Allow)
            .await
            .unwrap();
        let org_path = organizations.get_organization(org_id).await.unwrap().path;
        authorizer.invalidate(&org_path).await.unwrap();
        assert!(
            push(checkout_dir.to_string()).await,
            "with a Developer binding the very same push must succeed — no cache, no restart"
        );
    }

    /// The REST half of the same gate: `POST /repos` into an org the caller
    /// has no authority over is refused, while the org's own admin may.
    #[tokio::test]
    async fn creating_a_repository_inside_someone_elses_org_is_forbidden() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let alice = authenticated_as(&pool, "alice").await;
        let mallory = authenticated_as(&pool, "mallory").await;
        let app = build_app(state);

        let suffix = Uuid::new_v4().simple().to_string();
        let (status, org) = post_json_as(
            &app,
            Some(&alice),
            "/orgs",
            serde_json::json!({ "name": "Acme", "slug": format!("acme_{suffix}") }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let org_id = org["id"].as_str().unwrap();

        let (status, _) = post_json_as(
            &app,
            Some(&mallory),
            "/repos",
            serde_json::json!({ "path": format!("intruder-{suffix}"), "org_id": org_id }),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "mallory holds no grant in alice's org");

        let (status, _) = post_json_as(
            &app,
            Some(&alice),
            "/repos",
            serde_json::json!({ "path": format!("legit-{suffix}"), "org_id": org_id }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "alice owns the org she created, so she may create in it");
    }

    /// **P1-8's authorization proof**: forking requires `read` on the
    /// source, evaluated independently of anything about the destination
    /// (`ARCHITECTURE.md` §4.6 — "forking is a grant evaluated on the
    /// network root"). Uses an org-scoped source specifically because an
    /// org-less one would be `AllowedUnscoped` for `read` too, which would
    /// make a "no read access" rejection untestable.
    #[tokio::test]
    async fn forking_a_repository_requires_read_on_the_source() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let alice = authenticated_as(&pool, "alice").await;
        let mallory = authenticated_as(&pool, "mallory").await;
        let app = build_app(state);

        let suffix = Uuid::new_v4().simple().to_string();
        let (_, org) = post_json_as(
            &app,
            Some(&alice),
            "/orgs",
            serde_json::json!({ "name": "Acme", "slug": format!("acme_{suffix}") }),
        )
        .await;
        let org_id = org["id"].as_str().unwrap();
        let (status, repo) = post_json_as(
            &app,
            Some(&alice),
            "/repos",
            serde_json::json!({ "path": format!("source-{suffix}"), "org_id": org_id }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let source_id = repo["id"].as_str().unwrap();

        let (status, _) = post_json_as(
            &app,
            Some(&mallory),
            &format!("/repos/{source_id}/fork"),
            serde_json::json!({ "path": format!("mallorys-fork-{suffix}") }),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "mallory holds no binding anywhere in the source's org tree");

        let (status, fork) = post_json_as(
            &app,
            Some(&alice),
            &format!("/repos/{source_id}/fork"),
            serde_json::json!({ "path": format!("alices-fork-{suffix}") }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "alice is the source's org's Owner, so she holds read and may fork it");
        assert_eq!(fork["fork_parent_id"], source_id);
    }

    /// `grant` is the narrowest action for a reason: a `Maintainer` runs
    /// the org (creates repos, sub-orgs, renames) but cannot change **who**
    /// may do so, because the power to grant power is the one that lets a
    /// principal escape its own role.
    #[tokio::test]
    async fn a_maintainer_may_administer_an_org_but_may_not_grant_roles_in_it() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let alice = authenticated_as(&pool, "alice").await;
        let mo = authenticated_as(&pool, "mo").await;
        let app = build_app(state);

        let suffix = Uuid::new_v4().simple().to_string();
        let (_, org) = post_json_as(
            &app,
            Some(&alice),
            "/orgs",
            serde_json::json!({ "name": "Acme", "slug": format!("acme_{suffix}") }),
        )
        .await;
        let org_id = org["id"].as_str().unwrap().to_string();

        // Alice (Owner, auto-granted on creation) makes Mo a Maintainer.
        let (status, binding) = post_json_as(
            &app,
            Some(&alice),
            &format!("/orgs/{org_id}/role-bindings"),
            serde_json::json!({ "subject": "mo", "role": "maintainer" }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "the Owner may grant: {binding}");

        // Mo can administer: create a sub-org.
        let (status, _) = post_json_as(
            &app,
            Some(&mo),
            "/orgs",
            serde_json::json!({ "name": "Sub", "slug": format!("sub_{suffix}"), "parent_id": org_id }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "a Maintainer holds `admin`, so sub-orgs are fair game");

        // ...but Mo cannot hand himself, or anyone else, more power.
        let (status, _) = post_json_as(
            &app,
            Some(&mo),
            &format!("/orgs/{org_id}/role-bindings"),
            serde_json::json!({ "subject": "mo", "role": "owner" }),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "a Maintainer must not be able to escalate itself to Owner");

        // And cannot revoke the Owner's own binding either.
        let (status, listed) = get_json_as(&app, Some(&alice), &format!("/orgs/{org_id}/role-bindings")).await;
        assert_eq!(status, StatusCode::OK);
        let alice_binding = listed
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["subject"] == "alice")
            .expect("alice's auto-granted Owner binding should be listed");
        let alice_binding_id = alice_binding["id"].as_str().unwrap();
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(format!("/orgs/{org_id}/role-bindings/{alice_binding_id}"))
                    .header("authorization", &mo)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "revoking a binding needs `grant`, not `admin`");
    }

    /// Every route P1-5 gates must reject an unauthenticated caller. Swept
    /// from `GATED_ROUTES` (see its doc for what this test can and cannot
    /// actually guarantee) rather than one test per route.
    #[tokio::test]
    async fn every_gated_route_rejects_an_unauthenticated_request() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let app = build_app(state);
        let some_id = Uuid::new_v4();

        for route in GATED_ROUTES {
            let uri = instantiate_route(route.path, some_id);
            let body = route.body.map(Body::from).unwrap_or_else(Body::empty);
            let mut request = Request::builder().method(route.method).uri(&uri);
            if route.body.is_some() {
                request = request.header("content-type", "application/json");
            }
            let response = app.clone().oneshot(request.body(body).unwrap()).await.unwrap();
            assert_eq!(
                response.status(),
                StatusCode::UNAUTHORIZED,
                "{} {uri} must require authentication",
                route.method
            );
        }
    }

    /// **The DoD's own words, made real: "a role change propagates across
    /// nodes within one bus hop."** Two fully independent `CasbinAuthorizer`
    /// instances ("node A" and "node B") over the *same* Postgres database
    /// and the *same* real Redpanda broker, with node B running its own
    /// `policy_relay::spawn_consumer` — the same background task `main()`
    /// starts for real. Node A writes a binding and calls
    /// `notify_policy_changed` (exactly what `role_bindings.rs`'s handler
    /// does); node B is never told directly. If node B's decision changes,
    /// it can only be because its own consumer received and acted on the
    /// Kafka event — there is no other channel between them in this test.
    #[tokio::test]
    async fn a_role_change_propagates_to_another_node_via_policy_changed_within_one_bus_hop() {
        let pool = test_support::ephemeral_db_pool().await;
        let metadata: Arc<dyn metadata::MetadataRepository> =
            Arc::new(metadata::PostgresMetadataRepository::new(pool.clone()));
        let organizations: Arc<dyn metadata::OrganizationRepository> =
            Arc::new(metadata::PostgresOrganizationRepository::new(pool.clone()));
        let bindings: Arc<dyn metadata::RoleBindingRepository> =
            Arc::new(metadata::PostgresRoleBindingRepository::new(pool.clone()));

        let node_a_authorizer =
            auth::authz::CasbinAuthorizer::new(bindings.clone(), metadata.clone(), organizations.clone())
                .await
                .unwrap();
        let node_a_producer =
            EventProducer::new("127.0.0.1:9092").await.expect("failed to construct node A's producer");

        let node_b_authorizer: Arc<dyn auth::authz::Authorizer> = Arc::new(
            auth::authz::CasbinAuthorizer::new(bindings.clone(), metadata.clone(), organizations.clone())
                .await
                .unwrap(),
        );
        // The real background consumer, not a stand-in — same function
        // `main()` calls, given a unique node id the way `AppState::node_id`
        // (fresh per process, PFIX-7) always is.
        let node_b_consumer_id = format!("test-node-b-{}", Uuid::new_v4().simple());
        policy_relay::spawn_consumer("127.0.0.1:9092", &node_b_consumer_id, node_b_authorizer.clone());
        // Give the consumer group time to actually join before node A
        // publishes — otherwise the very message under test could be
        // produced before node B's subscription is live and (with
        // `auto.offset.reset = latest`) be gone before it ever joins.
        tokio::time::sleep(Duration::from_secs(2)).await;

        let org_id = common::OrgId::generate();
        let org = organizations
            .create_organization(org_id, None, "Acme", common::OrgSlug::new(format!("acme_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        let repo_id = RepoId::generate();
        metadata
            .create_repository(repo_id, common::RepoPath::new("svc").unwrap(), Some(org_id.as_uuid()), "/data/repos/svc.git")
            .await
            .unwrap();

        // Before any binding exists, node B (like node A) denies. Warms
        // node B's own memo with a *denial*, so the later flip is proven
        // to come from a real invalidation, not from an entry that was
        // never cached at all.
        let claims = auth::Claims::from_subject("dana".to_string());
        assert!(matches!(
            node_b_authorizer.enforce(&claims, auth::authz::Resource::Repository(repo_id), auth::authz::Action::Read).await,
            Err(common::Error::Forbidden(_))
        ));

        // Node A performs the write and notifies — exactly what
        // `role_bindings.rs`'s real handler does.
        bindings.create_binding(Uuid::new_v4(), org_id, "dana", metadata::Role::Reader, metadata::Effect::Allow).await.unwrap();
        policy_relay::notify_policy_changed(&node_a_authorizer, &node_a_producer, &org.path).await;

        // Node B was never invalidated directly — only its background
        // consumer, reacting to Kafka, can make this pass. Polled rather
        // than a single fixed sleep: proves the property without coupling
        // the test to a specific consumer-lag budget.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            let decision =
                node_b_authorizer.enforce(&claims, auth::authz::Resource::Repository(repo_id), auth::authz::Action::Read).await;
            if matches!(decision, Ok(auth::authz::Decision::Allowed)) {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!(
                    "node B never observed the grant via PolicyChanged — last decision: {decision:?}. \
                     Node B's cache was never invalidated directly in this test, only through its own \
                     Kafka consumer, so this means cross-node propagation is broken."
                );
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    /// Drives the *real* `git` CLI against a *real* bound server socket —
    /// per IMPLEMENTATION_PRINCIPLES.md §4, mocking the git protocol here
    /// would prove nothing. This is the load-bearing test of Phase 0: it
    /// is the thing that proves `git clone` actually works end-to-end
    /// over our Smart HTTP bridge (ARCHITECTURE.md §6 decision gate).
    #[tokio::test]
    async fn git_clone_over_smart_http_succeeds() {
        let token = fetch_test_keycloak_token().await;
        let repo_root = tempfile::tempdir().unwrap();
        let state = build_state(
            repo_root.path(),
            test_support::ephemeral_db_pool().await,
            EventProducer::new("127.0.0.1:9092")
                .await
                .expect("failed to construct event producer"),
            "http://127.0.0.1:0".to_string(), // unused: no push in this test
            internal_tls::HookClientPaths::unused(),
            real_test_jwt_verifier().await,
        ).await;
        let repo_path = format!("clonetest-{}", Uuid::new_v4().simple());
        let (_repo_id, bare_repo_path) = create_test_repo(&state, &repo_path).await;

        // Seed a bare repo with one commit, entirely via git's local
        // transport — independent of the HTTP code under test, so this
        // is a clean fixture, not a chicken-and-egg dependency on the
        // thing we're testing.
        let work_dir = tempfile::tempdir().unwrap();
        run_git(&["init", "--initial-branch=main"], work_dir.path().to_str().unwrap()).await;
        run_git(
            &["config", "user.email", "test@example.com"],
            work_dir.path().to_str().unwrap(),
        )
        .await;
        run_git(&["config", "user.name", "Test"], work_dir.path().to_str().unwrap()).await;
        std::fs::write(work_dir.path().join("hello.txt"), b"hello phase 0\n").unwrap();
        run_git(&["add", "hello.txt"], work_dir.path().to_str().unwrap()).await;
        run_git(&["commit", "-m", "seed commit"], work_dir.path().to_str().unwrap()).await;
        run_git(
            &["push", bare_repo_path.to_str().unwrap(), "main"],
            work_dir.path().to_str().unwrap(),
        )
        .await;

        // Start our real server on an OS-assigned ephemeral port. Needs a
        // *real* identity provider now — this route is auth-gated (P0-6).
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = build_app(state);
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        // Drive the real `git` CLI. -c http.extraHeader carries the
        // Bearer token the P0-6 auth gate now requires on this route.
        // Address by the human path (PFIX-2: the route resolves this
        // through `MetadataRepository`/`RepositoryStorage`, not a raw
        // on-disk name).
        let clone_dest = tempfile::tempdir().unwrap();
        let target = clone_dest.path().join("cloned");
        let status = tokio::process::Command::new("git")
            .arg("-c")
            .arg(format!("http.extraHeader=Authorization: Bearer {token}"))
            .arg("clone")
            .arg(format!("http://{addr}/{repo_path}.git"))
            .arg(&target)
            .status()
            .await
            .expect("failed to spawn git clone");
        assert!(status.success(), "git clone over Smart HTTP should succeed");

        // Confirm we actually got the real content, not an empty clone.
        let content = std::fs::read_to_string(target.join("hello.txt"))
            .expect("cloned repo should contain hello.txt");
        assert_eq!(content, "hello phase 0\n");
    }

    /// `POST /pats` is itself auth-gated (see its module doc): no Bearer
    /// token, no token minted. Uses `test_state_lazy_db` — this doesn't
    /// even need a real database, since the request must be rejected
    /// before anything touches Postgres.
    #[tokio::test]
    async fn post_pats_requires_a_bearer_token() {
        let repo_root = tempfile::tempdir().unwrap();
        let app = build_app(test_state_ephemeral_db(repo_root.path()).await);
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/pats")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_vec(&serde_json::json!({ "name": "x" })).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    /// P1-3's proof point: a PAT minted via `POST /pats` — presented as
    /// `Authorization: Basic`, password half — clones and pushes over
    /// Smart HTTP exactly like a Bearer JWT does. Git-over-HTTPS clients
    /// that can't do a browser OIDC redirect are the entire reason this
    /// exists (`ARCHITECTURE.md` §3.3's "one claims format, three ways to
    /// get there").
    #[tokio::test]
    async fn git_clone_and_push_via_pat_over_smart_http_succeeds() {
        let token = fetch_test_keycloak_token().await;
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = build_state(
            repo_root.path(),
            test_support::ephemeral_db_pool().await,
            EventProducer::new("127.0.0.1:9092").await.expect("failed to construct event producer"),
            format!("http://127.0.0.1:{}", addr.port()),
            // Asserted via `git_for_each_ref` directly against the bare
            // repo, not via the REF read-model or a bus event — no real
            // hook listener needed.
            internal_tls::HookClientPaths::unused(),
            real_test_jwt_verifier().await,
        ).await;
        let repo_path = format!("pattest-{}", Uuid::new_v4().simple());
        let (_repo_id, bare_repo_path) = create_test_repo(&state, &repo_path).await;

        let app = build_app(state);
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        // Mint a PAT the way a real client would: `POST /pats` with the
        // Bearer JWT it already has from the OIDC leg.
        let pat_resp = reqwest::Client::new()
            .post(format!("http://{addr}/pats"))
            .bearer_auth(&token)
            .json(&serde_json::json!({ "name": "test pat" }))
            .send()
            .await
            .unwrap();
        assert_eq!(pat_resp.status(), reqwest::StatusCode::CREATED);
        let pat: serde_json::Value = pat_resp.json().await.unwrap();
        let pat_token = pat["token"].as_str().unwrap();

        // Username is free text — `PlatformIdentityProvider::authenticate`
        // never checks it, only the password (the PAT itself).
        let remote_url = format!("http://git:{pat_token}@{addr}/{repo_path}.git");

        let clone_dest = tempfile::tempdir().unwrap();
        let target = clone_dest.path().join("cloned");
        let status = tokio::process::Command::new("git")
            .arg("clone")
            .arg(&remote_url)
            .arg(&target)
            .status()
            .await
            .expect("failed to spawn git clone");
        assert!(status.success(), "git clone via PAT (Basic auth) should succeed");

        let target_dir = target.to_str().unwrap();
        run_git(&["symbolic-ref", "HEAD", "refs/heads/main"], target_dir).await;
        run_git(&["config", "user.email", "test@example.com"], target_dir).await;
        run_git(&["config", "user.name", "Test"], target_dir).await;
        std::fs::write(target.join("f.txt"), b"pat push\n").unwrap();
        run_git(&["add", "f.txt"], target_dir).await;
        run_git(&["commit", "-m", "c1"], target_dir).await;
        let push_status = tokio::process::Command::new("git")
            .args(["push", "origin", "main"])
            .current_dir(target_dir)
            .status()
            .await
            .expect("failed to spawn git push");
        assert!(push_status.success(), "git push via PAT (Basic auth) should succeed");

        // Confirm it actually landed, via git's own view of the bare repo —
        // not just that the client-side commands exited 0.
        assert!(
            git_for_each_ref(&bare_repo_path).await.iter().any(|(name, _)| name == "refs/heads/main"),
            "push via PAT should have actually written the ref"
        );
    }

    /// **P1-8's real end-to-end proof**: `POST /repos/{id}/fork` over the
    /// real REST API, then a real `git clone` of the *fork itself* over
    /// real Smart HTTP — proving `objects/info/alternates` resolution
    /// (`crates/git`'s unit tests already prove this against the bare repo
    /// directly; this proves it survives the whole CGI bridge, not just
    /// `gix`/`git` opening the directory locally) — then a real push to the
    /// fork, confirming the source repository is completely unaffected.
    #[tokio::test]
    async fn forking_shares_history_over_real_http_and_isolates_pushes_from_the_source() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let source_path = format!("upstream-{}", Uuid::new_v4().simple());
        let (source_id, source_bare_path) = create_test_repo(&state, &source_path).await;
        seed_bare_repo(&source_bare_path).await;

        let alice_header = authenticated_as(&pool, "alice").await;
        let app = build_app(state);
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let fork_path = format!("fork-{}", Uuid::new_v4().simple());
        let fork_resp = reqwest::Client::new()
            .post(format!("http://{addr}/repos/{source_id}/fork"))
            .header("authorization", &alice_header)
            .json(&serde_json::json!({ "path": fork_path }))
            .send()
            .await
            .unwrap();
        assert_eq!(fork_resp.status(), reqwest::StatusCode::CREATED, "alice may fork any repo she can read (org-less, unscoped)");
        let fork_json: serde_json::Value = fork_resp.json().await.unwrap();
        assert!(fork_json["id"].as_str().is_some());
        assert_eq!(fork_json["fork_parent_id"].as_str().unwrap(), source_id.to_string());
        assert_eq!(fork_json["fork_network_id"].as_str().unwrap(), source_id.to_string());

        // Real clone of the fork over real Smart HTTP -- must see the
        // source's seeded commit, purely via alternates.
        let fork_url = pat_remote_url(&pool, "alice", addr, &fork_path).await;
        let clone_dest = tempfile::tempdir().unwrap();
        let target = clone_dest.path().join("cloned-fork");
        assert!(
            try_git_clone(&fork_url, &target).await,
            "cloning the fork over real HTTP must succeed and see the source's history via alternates"
        );
        assert_eq!(
            std::fs::read_to_string(target.join("seed.txt")).unwrap(),
            "seed\n",
            "the fork's clone must contain the source's seeded content"
        );

        // Push a new, fork-unique commit to the fork over real HTTP.
        let target_dir = target.to_str().unwrap();
        run_git(&["config", "user.email", "test@example.com"], target_dir).await;
        run_git(&["config", "user.name", "Test"], target_dir).await;
        std::fs::write(target.join("fork-only.txt"), b"only on the fork\n").unwrap();
        run_git(&["add", "fork-only.txt"], target_dir).await;
        run_git(&["commit", "-m", "fork-unique commit"], target_dir).await;
        assert!(
            try_git_push(target_dir, &fork_url, "main", false).await,
            "pushing a new commit to the fork over real HTTP must succeed"
        );

        // The source repository must be completely unaffected -- forking
        // and then pushing to the fork must never write back to it.
        let source_refs = git_for_each_ref(&source_bare_path).await;
        let source_main = source_refs.iter().find(|(name, _)| name == "refs/heads/main").unwrap();
        let source_head_before_fork_push = tokio::process::Command::new("git")
            .args(["log", "--oneline", "main"])
            .current_dir(&source_bare_path)
            .output()
            .await
            .unwrap();
        let source_commit_count = String::from_utf8_lossy(&source_head_before_fork_push.stdout).lines().count();
        assert_eq!(source_commit_count, 1, "the source must still have exactly its one seeded commit, untouched by the fork's own push");
        assert!(!source_main.1.is_empty());
    }

    /// The other half of the DoD, verbatim: "revoked PAT rejected
    /// immediately." Clones once to prove the PAT was genuinely valid (not
    /// just malformed in a way that always fails), revokes it, then proves
    /// the very next request is rejected — no cache, no TTL delay.
    #[tokio::test]
    async fn a_revoked_pat_is_rejected_immediately_on_git_http() {
        let token = fetch_test_keycloak_token().await;
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = build_state(
            repo_root.path(),
            test_support::ephemeral_db_pool().await,
            EventProducer::new("127.0.0.1:9092").await.expect("failed to construct event producer"),
            format!("http://127.0.0.1:{}", addr.port()),
            internal_tls::HookClientPaths::unused(), // clone-only test, no push
            real_test_jwt_verifier().await,
        ).await;
        let repo_path = format!("patrevoke-{}", Uuid::new_v4().simple());
        let (_repo_id, _bare_repo_path) = create_test_repo(&state, &repo_path).await;
        let db_pool = state.db_pool.clone();

        let app = build_app(state);
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let pat_resp = reqwest::Client::new()
            .post(format!("http://{addr}/pats"))
            .bearer_auth(&token)
            .json(&serde_json::json!({ "name": "revoke-me" }))
            .send()
            .await
            .unwrap();
        let pat: serde_json::Value = pat_resp.json().await.unwrap();
        let pat_id: Uuid = pat["id"].as_str().unwrap().parse().unwrap();
        let pat_token = pat["token"].as_str().unwrap();
        let remote_url = format!("http://git:{pat_token}@{addr}/{repo_path}.git");

        let before = tempfile::tempdir().unwrap();
        let status = tokio::process::Command::new("git")
            .arg("clone")
            .arg(&remote_url)
            .arg(before.path().join("before"))
            .status()
            .await
            .expect("failed to spawn git clone");
        assert!(status.success(), "clone should succeed before revocation");

        auth::pat::revoke(&db_pool, pat_id).await.unwrap();

        let after = tempfile::tempdir().unwrap();
        let status = tokio::process::Command::new("git")
            .arg("clone")
            .arg(&remote_url)
            .arg(after.path().join("after"))
            .status()
            .await
            .expect("failed to spawn git clone");
        assert!(!status.success(), "clone should be rejected immediately after revocation");
    }

    /// Cross-architecture review Finding 1's actual proof point: the
    /// internal hooks listener genuinely rejects an unauthenticated caller
    /// **at the TLS layer**, not merely at the application layer — a
    /// caller presenting no client certificate never even reaches
    /// `hooks::post_receive`, and one presenting a cert from an unrelated
    /// CA is rejected the same way. Only the exact client cert this
    /// listener's own `internal_tls::generate()` call minted succeeds.
    ///
    /// Verified with the real `curl` binary against a real bound TLS
    /// socket, not a mocked TLS layer — the same discipline every other
    /// real-server test in this file already uses, applied to the
    /// listener this whole finding is about.
    #[tokio::test]
    async fn internal_hooks_listener_requires_the_right_client_certificate() {
        let repo_root = tempfile::tempdir().unwrap();
        let (hook_listener, hook_tls, callback_base_url) = prepare_hook_listener();
        let client_paths = hook_tls.client_paths.clone();
        let pool = test_support::ephemeral_db_pool().await;
        let state = build_state(
            repo_root.path(),
            pool.clone(),
            EventProducer::new_without_ensuring_topic("127.0.0.1:9092").unwrap(),
            callback_base_url.clone(),
            client_paths.clone(),
            Arc::new(PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool)),
        )
        .await;
        spawn_hook_listener(hook_listener, hook_tls, state);
        // The listener is spawned but not necessarily accepting yet — give
        // it a moment, same as every other test that spawns a server and
        // immediately drives traffic at it relies on TCP's own connect
        // retry behavior; here TLS setup adds a touch more startup work.
        tokio::time::sleep(Duration::from_millis(100)).await;

        let url = format!("{callback_base_url}/internal/hooks/post-receive");
        async fn curl(url: &str, ca: &std::path::Path, extra_args: Vec<String>) -> std::process::Output {
            let mut args = vec![
                "-sS".to_string(),
                "-X".to_string(),
                "POST".to_string(),
                url.to_string(),
                "--cacert".to_string(),
                ca.to_str().unwrap().to_string(),
                "--data".to_string(),
                "x".to_string(),
            ];
            args.extend(extra_args);
            tokio::process::Command::new("curl").args(&args).output().await.unwrap()
        }

        // No client cert at all: must fail — and fail at the TLS
        // handshake, not with an application-level 401/403 (this listener
        // has no application-level auth check at all; the whole point is
        // that TLS itself is the gate).
        let no_cert = curl(&url, &client_paths.ca, vec![]).await;
        assert!(!no_cert.status.success(), "a request with no client cert must be rejected");

        // A cert from a *different*, unrelated CA: must also fail — proves
        // this listener checks the cert is signed by *its own* CA, not
        // just "some cert was presented."
        let other = internal_tls::generate().expect("failed to generate an unrelated CA for this test");
        let wrong_cert = curl(
            &url,
            &client_paths.ca,
            vec![
                "--cert".to_string(),
                other.client_paths.cert.to_str().unwrap().to_string(),
                "--key".to_string(),
                other.client_paths.key.to_str().unwrap().to_string(),
            ],
        )
        .await;
        assert!(!wrong_cert.status.success(), "a client cert from an unrelated CA must be rejected");

        // The real client cert this listener's own CA issued: succeeds.
        let with_cert = curl(
            &url,
            &client_paths.ca,
            vec![
                "--cert".to_string(),
                client_paths.cert.to_str().unwrap().to_string(),
                "--key".to_string(),
                client_paths.key.to_str().unwrap().to_string(),
                "-H".to_string(),
                "X-Repo-Id: 00000000-0000-0000-0000-000000000000".to_string(),
            ],
        )
        .await;
        assert!(
            with_cert.status.success(),
            "the real client cert should be accepted: {}",
            String::from_utf8_lossy(&with_cert.stderr)
        );
    }

    /// Finding 4's actual proof point: the fence check genuinely reflects
    /// lease state, over the real internal listener a `pre-receive` hook
    /// would call — 200 while this node holds the lease it acquired for
    /// this push, and a rejection the moment another node takes it over
    /// (simulating exactly the "TTL expired mid-push, another node won
    /// the takeover" scenario the whole mechanism exists to catch).
    #[tokio::test]
    async fn fence_check_reflects_real_lease_state_and_rejects_once_the_lease_is_taken_over() {
        let repo_root = tempfile::tempdir().unwrap();
        let (hook_listener, hook_tls, callback_base_url) = prepare_hook_listener();
        let client_paths = hook_tls.client_paths.clone();
        let pool = test_support::ephemeral_db_pool().await;
        let state = build_state(
            repo_root.path(),
            pool.clone(),
            EventProducer::new_without_ensuring_topic("127.0.0.1:9092").unwrap(),
            callback_base_url.clone(),
            client_paths.clone(),
            Arc::new(PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool.clone())),
        )
        .await;
        let node_id = state.node_id.clone();
        spawn_hook_listener(hook_listener, hook_tls, state);
        tokio::time::sleep(Duration::from_millis(100)).await;

        let repo_id = Uuid::new_v4();
        let url = format!("{callback_base_url}/internal/hooks/fence-check");
        async fn fence_check_status(url: &str, client_paths: &internal_tls::HookClientPaths, repo_id: Uuid) -> i32 {
            let output = tokio::process::Command::new("curl")
                .args([
                    "-sS",
                    "-o",
                    "/dev/null",
                    "-w",
                    "%{http_code}",
                    "-X",
                    "POST",
                    url,
                    "--cert",
                    client_paths.cert.to_str().unwrap(),
                    "--key",
                    client_paths.key.to_str().unwrap(),
                    "--cacert",
                    client_paths.ca.to_str().unwrap(),
                    "-H",
                    &format!("X-Repo-Id: {repo_id}"),
                ])
                .output()
                .await
                .unwrap();
            String::from_utf8_lossy(&output.stdout).parse().unwrap()
        }

        // No lease at all yet: nothing to hold, must reject.
        assert_eq!(fence_check_status(&url, &client_paths, repo_id).await, 409);

        // This node (the same one serving the listener) claims the lease,
        // exactly as `git_http::handler` does at the start of a real push.
        let handle = lease::try_acquire(&pool, repo_id, lease::PUSH, &node_id).await.unwrap().unwrap();
        assert_eq!(fence_check_status(&url, &client_paths, repo_id).await, 200);

        // Simulate the exact failure this mechanism exists for: the lease
        // expires (a missed renewal) and a different node wins the
        // takeover mid-push.
        sqlx::query("UPDATE job_lease SET expires_at = now() - interval '1 second' WHERE repo_id = $1")
            .bind(repo_id)
            .execute(&pool)
            .await
            .unwrap();
        lease::try_acquire(&pool, repo_id, lease::PUSH, "impostor-node").await.unwrap().expect("takeover should succeed");

        assert_eq!(
            fence_check_status(&url, &client_paths, repo_id).await,
            409,
            "once another node holds the lease, this node's fence check must reject, not still say 200"
        );
        // The original handle is now meaningless; nothing to release.
        drop(handle);
    }

    async fn try_git_push(cwd: &str, remote_url: &str, refspec: &str, force: bool) -> bool {
        let mut args = vec!["push"];
        if force {
            args.push("--force");
        }
        args.push(remote_url);
        args.push(refspec);
        tokio::process::Command::new("git")
            .args(&args)
            .current_dir(cwd)
            .status()
            .await
            .expect("failed to spawn git push")
            .success()
    }

    /// **P1-7's actual DoD: the protected-branch rejection matrix**, proven
    /// against a real repo, real `branch_protection` rules, real PATs for a
    /// `Developer` (write, no admin) and a `Maintainer` (admin), and real
    /// `git push` invocations that route through the real `pre-receive`
    /// hook and the real internal mTLS listener
    /// (`branch_protection_check` is only reachable there — unlike the
    /// plain authz tests above, this needs `prepare_hook_listener`/
    /// `spawn_hook_listener`, not `HookClientPaths::unused()`).
    ///
    /// One repo, two rules, walked in sequence so each assertion's fixture
    /// state is exactly what the previous assertion left behind — same
    /// discipline as `a_reader_may_clone_an_org_scoped_repository_but_may_not_push_to_it`'s
    /// "upgrade and retry" shape, so a push that fails for an unrelated
    /// reason (transport, lease, a bad fixture) can't be mistaken for a
    /// correct rejection.
    #[tokio::test]
    async fn branch_protection_rejects_direct_and_force_pushes_unless_the_pusher_is_admin() {
        let repo_root = tempfile::tempdir().unwrap();
        let (hook_listener, hook_tls, callback_base_url) = prepare_hook_listener();
        let pool = test_support::ephemeral_db_pool().await;
        let state = build_state(
            repo_root.path(),
            pool.clone(),
            EventProducer::new_without_ensuring_topic("127.0.0.1:9092").unwrap(),
            callback_base_url,
            hook_tls.client_paths.clone(),
            Arc::new(PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool.clone())),
        )
        .await;
        let (org_id, bare_repo_path, address) = create_test_repo_in_new_org(&state).await;
        seed_bare_repo(&bare_repo_path).await;
        let repo_id = state.metadata.resolve_org_qualified_path(&address).await.unwrap();

        bind_and_invalidate(&state, org_id, "dev", metadata::Role::Developer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org_id, "admin-alice", metadata::Role::Maintainer, metadata::Effect::Allow).await;

        // `main`: fully locked -- even an ordinary fast-forward push needs admin.
        state.branch_protection.create_rule(Uuid::new_v4(), repo_id, "main", true, true).await.unwrap();
        // `feature/*`: only force-pushes/deletes are blocked.
        state.branch_protection.create_rule(Uuid::new_v4(), repo_id, "feature/*", false, true).await.unwrap();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        spawn_hook_listener(hook_listener, hook_tls, state.clone());
        tokio::time::sleep(Duration::from_millis(100)).await;
        let db_pool = state.db_pool.clone();
        let app = build_app(state);
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let dev_url = pat_remote_url(&db_pool, "dev", addr, &address).await;
        let admin_url = pat_remote_url(&db_pool, "admin-alice", addr, &address).await;

        let work_root = tempfile::tempdir().unwrap();
        let work = work_root.path().join("work");
        run_git(
            &["clone", bare_repo_path.to_str().unwrap(), work.to_str().unwrap()],
            work_root.path().to_str().unwrap(),
        )
        .await;
        let work_dir = work.to_str().unwrap();
        run_git(&["config", "user.email", "test@example.com"], work_dir).await;
        run_git(&["config", "user.name", "Test"], work_dir).await;
        // The bare repo's own HEAD symref still points at whatever
        // `init.defaultBranch` this sandbox defaults to (not necessarily
        // `main`) -- `seed_bare_repo` only ever created `refs/heads/main`
        // by pushing to it, never repointed HEAD. The clone still fetched
        // `refs/remotes/origin/main` regardless, so check it out explicitly
        // rather than relying on whatever branch a bare clone's HEAD landed
        // on (this is the same gotcha this project's other fixtures work
        // around by forcing `refs/heads/main` after `git init`).
        run_git(&["checkout", "main"], work_dir).await;

        // --- main: fully locked ---
        std::fs::write(work.join("seed.txt"), b"c2\n").unwrap();
        run_git(&["commit", "-am", "c2"], work_dir).await;
        assert!(
            !try_git_push(work_dir, &dev_url, "main", false).await,
            "dev holds write but not admin, and main blocks direct pushes entirely -- must be rejected \
             (if this incorrectly succeeds, every other assertion below proves nothing)"
        );
        assert!(
            try_git_push(work_dir, &admin_url, "main", false).await,
            "an admin-holder's push must be allowed even though main blocks direct pushes -- the documented override"
        );

        // --- feature/*: only force-pushes/deletes are blocked ---
        run_git(&["checkout", "-b", "feature/x"], work_dir).await;
        std::fs::write(work.join("seed.txt"), b"c3\n").unwrap();
        run_git(&["commit", "-am", "c3"], work_dir).await;
        assert!(
            try_git_push(work_dir, &dev_url, "feature/x", false).await,
            "creating a new branch is not a force-push -- feature/* only blocks force-pushes, so dev's push must succeed"
        );

        run_git(&["commit", "--amend", "-m", "c3-amended"], work_dir).await;
        assert!(
            !try_git_push(work_dir, &dev_url, "feature/x", true).await,
            "an amended commit is not a fast-forward of what's already on the remote -- dev holds no admin, must be rejected"
        );
        assert!(
            try_git_push(work_dir, &admin_url, "feature/x", true).await,
            "the same force-push must succeed for an admin-holder -- the documented override"
        );

        // --- scratch: no matching rule at all ---
        run_git(&["checkout", "-b", "scratch"], work_dir).await;
        std::fs::write(work.join("seed.txt"), b"c4\n").unwrap();
        run_git(&["commit", "-am", "c4"], work_dir).await;
        assert!(
            try_git_push(work_dir, &dev_url, "scratch", false).await,
            "no protection rule matches scratch -- an ordinary push must succeed"
        );
        run_git(&["commit", "--amend", "-m", "c4-amended"], work_dir).await;
        assert!(
            try_git_push(work_dir, &dev_url, "scratch", true).await,
            "no protection rule matches scratch -- even a force-push must succeed"
        );
    }

    /// The `branch_protection.rs` admin API round-trips over the real REST
    /// routes, and — same shape as `a_maintainer_may_administer_an_org_but_may_not_grant_roles_in_it` —
    /// a subject with no standing on the repository at all is refused every
    /// one of the three operations, not just some of them.
    #[tokio::test]
    async fn branch_protection_admin_api_round_trips_and_requires_admin_on_the_repo() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let alice = authenticated_as(&pool, "alice").await;
        let mallory = authenticated_as(&pool, "mallory").await;
        let app = build_app(state);

        let suffix = Uuid::new_v4().simple().to_string();
        let (_, org) = post_json_as(
            &app,
            Some(&alice),
            "/orgs",
            serde_json::json!({ "name": "Acme", "slug": format!("acme_{suffix}") }),
        )
        .await;
        let org_id = org["id"].as_str().unwrap().to_string();
        let (status, repo) = post_json_as(
            &app,
            Some(&alice),
            "/repos",
            serde_json::json!({ "path": format!("svc-{suffix}"), "org_id": org_id }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let repo_id = repo["id"].as_str().unwrap().to_string();

        // mallory holds no binding anywhere in this org tree — every one of
        // the three operations must refuse her, not just some of them.
        let (status, _) = post_json_as(
            &app,
            Some(&mallory),
            &format!("/repos/{repo_id}/branch-protection"),
            serde_json::json!({ "pattern": "main" }),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "mallory has no admin standing on this repo");
        let (status, _) = get_json_as(&app, Some(&mallory), &format!("/repos/{repo_id}/branch-protection")).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // alice is the repo's org's Owner (auto-granted on root-org
        // creation), so she holds `admin` and every operation succeeds.
        let (status, created) = post_json_as(
            &app,
            Some(&alice),
            &format!("/repos/{repo_id}/branch-protection"),
            serde_json::json!({ "pattern": "main", "block_direct_push": true }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "alice holds admin via the org's auto-granted Owner binding");
        assert_eq!(created["pattern"], "main");
        assert_eq!(created["block_direct_push"], true);
        assert_eq!(created["block_force_push"], true, "block_force_push defaults to true when omitted");
        let rule_id = created["id"].as_str().unwrap().to_string();

        let (status, listed) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/branch-protection")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(listed.as_array().unwrap().len(), 1);

        let status = delete_rule_as(&app, &mallory, &repo_id, &rule_id).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "mallory still holds no admin standing on this repo");

        let status = delete_rule_as(&app, &alice, &repo_id, &rule_id).await;
        assert_eq!(status, StatusCode::NO_CONTENT);

        let (_, listed_after) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/branch-protection")).await;
        assert!(listed_after.as_array().unwrap().is_empty(), "the deleted rule must be gone");
    }

    async fn delete_rule_as(app: &Router, auth: &str, repo_id: &str, rule_id: &str) -> StatusCode {
        app.clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(format!("/repos/{repo_id}/branch-protection/{rule_id}"))
                    .header("authorization", auth)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
            .status()
    }

    /// PFIX-3's proof point: a real push over Smart HTTP makes the Postgres
    /// `REF` read-model agree with what git actually wrote on disk.
    ///
    /// Deliberately compares against **`git for-each-ref` on the real bare
    /// repository**, not against what the test pushed — the read-model's
    /// whole contract is "mirrors what git committed", so git's own view is
    /// the only meaningful oracle. Covers a multi-ref push (branch + tag,
    /// one transaction) and a ref deletion, because those are the two shapes
    /// where a naive mirror silently drifts.
    #[tokio::test]
    async fn push_mirrors_refs_into_the_read_model_matching_git() {
        let token = fetch_test_keycloak_token().await;
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        // Real hook listener: the reference-transaction hook has to be
        // able to reach us, which is the whole point of this test.
        let (hook_listener, hook_tls, callback_base_url) = prepare_hook_listener();
        let state = build_state(
            repo_root.path(),
            test_support::ephemeral_db_pool().await,
            EventProducer::new("127.0.0.1:9092").await.expect("failed to construct event producer"),
            callback_base_url,
            hook_tls.client_paths.clone(),
            real_test_jwt_verifier().await,
        ).await;
        let repo_path = format!("reftest-{}", Uuid::new_v4().simple());
        let (repo_id, bare_repo_path) = create_test_repo(&state, &repo_path).await;
        let db_pool = state.db_pool.clone();

        spawn_hook_listener(hook_listener, hook_tls, state.clone());
        let app = build_app(state);
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let remote_url = format!("http://{addr}/{repo_path}.git");

        let work_root = tempfile::tempdir().unwrap();
        let work = work_root.path().join("work");
        run_git_authed(&["clone", &remote_url, work.to_str().unwrap()], ".", &token).await;
        let work_dir = work.to_str().unwrap();
        run_git(&["symbolic-ref", "HEAD", "refs/heads/main"], work_dir).await;
        run_git(&["config", "user.email", "test@example.com"], work_dir).await;
        run_git(&["config", "user.name", "Test"], work_dir).await;
        std::fs::write(work.join("f.txt"), b"ref mirror test\n").unwrap();
        run_git(&["add", "f.txt"], work_dir).await;
        run_git(&["commit", "-m", "c1"], work_dir).await;
        run_git(&["branch", "feature"], work_dir).await;
        run_git(&["tag", "v1"], work_dir).await;

        // Multi-ref push: two branches and a tag. git delivers these as ref
        // transactions the hook must mirror completely.
        run_git_authed(&["push", "origin", "main", "feature", "v1"], work_dir, &token).await;
        assert_eq!(
            mirrored_refs(&db_pool, repo_id).await,
            git_for_each_ref(&bare_repo_path).await,
            "REF read-model should match git's own view after a multi-ref push"
        );

        // A deletion is the other shape that silently drifts if the mirror
        // only ever upserts.
        run_git_authed(&["push", "origin", "--delete", "feature"], work_dir, &token).await;
        let after_delete = git_for_each_ref(&bare_repo_path).await;
        assert!(
            !after_delete.iter().any(|(name, _)| name == "refs/heads/feature"),
            "sanity: git should have actually deleted the branch, got {after_delete:?}"
        );
        assert_eq!(
            mirrored_refs(&db_pool, repo_id).await,
            after_delete,
            "REF read-model should drop a ref git deleted"
        );
    }

    /// PFIX-7's proof point: the git write path genuinely respects a lease
    /// held by another node — it blocks while the lease is held, and proceeds
    /// once it is released.
    ///
    /// **Why it is shaped this way.** The obvious test — two concurrent
    /// pushes, assert nothing is lost — would pass *even with the lease
    /// removed entirely*, because on a single node over local NVMe git's own
    /// `O_EXCL` ref locking is already correct. That test would prove nothing
    /// about the mechanism this task adds. So instead: hold the lease as if a
    /// *different* node were mid-push, and observe that the push waits rather
    /// than proceeding — which is exactly the behaviour that makes the shared
    /// filesystem safe, and which fails loudly if the lease is not wired in.
    ///
    /// Also avoids waiting out the full 30s lease timeout: releasing the lease
    /// mid-test proves both halves (blocks, then proceeds) in well under a
    /// second.
    #[tokio::test]
    async fn push_waits_for_a_write_lease_held_by_another_node() {
        let token = fetch_test_keycloak_token().await;
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = build_state(
            repo_root.path(),
            test_support::ephemeral_db_pool().await,
            EventProducer::new("127.0.0.1:9092").await.expect("failed to construct event producer"),
            format!("http://127.0.0.1:{}", addr.port()),
            internal_tls::HookClientPaths::unused(), // about lease timing, not hook outcomes
            real_test_jwt_verifier().await,
        ).await;
        let repo_path = format!("leasetest-{}", Uuid::new_v4().simple());
        let (repo_id, bare_repo_path) = create_test_repo(&state, &repo_path).await;
        let db_pool = state.db_pool.clone();

        let app = build_app(state);
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let remote_url = format!("http://{addr}/{repo_path}.git");

        // Prepare a real commit to push.
        let work_root = tempfile::tempdir().unwrap();
        let work = work_root.path().join("work");
        run_git_authed(&["clone", &remote_url, work.to_str().unwrap()], ".", &token).await;
        let work_dir = work.to_str().unwrap().to_string();
        run_git(&["symbolic-ref", "HEAD", "refs/heads/main"], &work_dir).await;
        run_git(&["config", "user.email", "test@example.com"], &work_dir).await;
        run_git(&["config", "user.name", "Test"], &work_dir).await;
        std::fs::write(work.join("f.txt"), b"lease test\n").unwrap();
        run_git(&["add", "f.txt"], &work_dir).await;
        run_git(&["commit", "-m", "c1"], &work_dir).await;

        // Another node is mid-push on this repository.
        let foreign = lease::try_acquire(&db_pool, repo_id.as_uuid(), lease::PUSH, "some-other-node")
            .await
            .unwrap()
            .expect("the lease should be free before the test starts");

        // Start the push; it must not complete while the foreign lease is held.
        let push_token = token.clone();
        let push_dir = work_dir.clone();
        let push = tokio::spawn(async move {
            let header_cfg = format!("http.extraHeader=Authorization: Bearer {push_token}");
            tokio::process::Command::new("git")
                .args(["-c", &header_cfg, "push", "origin", "main"])
                .current_dir(&push_dir)
                .output()
                .await
                .expect("failed to spawn git push")
        });

        tokio::time::sleep(Duration::from_millis(400)).await;
        assert!(
            !push.is_finished(),
            "push completed while another node held the write lease — the lease is not being honoured"
        );
        // Nothing reached the repository either.
        assert!(
            git_for_each_ref(&bare_repo_path).await.is_empty(),
            "a blocked push must not have written any refs"
        );

        // The other node finishes; ours should now go through.
        lease::release(&db_pool, &foreign).await.unwrap();
        let output = tokio::time::timeout(Duration::from_secs(20), push)
            .await
            .expect("push should complete once the lease is released")
            .expect("push task panicked");
        assert!(
            output.status.success(),
            "push should succeed after the lease is released: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            git_for_each_ref(&bare_repo_path).await.iter().any(|(name, _)| name == "refs/heads/main"),
            "the ref should be present once the push went through"
        );

        // And the lease is handed back, not leaked — otherwise this repository
        // would reject pushes until the TTL expired.
        let after: Option<(String,)> =
            sqlx::query_as("SELECT holder_node FROM job_lease WHERE repo_id = $1 AND job_kind = $2")
                .bind(repo_id.as_uuid())
                .bind(lease::PUSH)
                .fetch_optional(&db_pool)
                .await
                .unwrap();
        assert!(after.is_none(), "the write lease must be released when the push finishes, got {after:?}");
    }

    /// The other half of the scope decision: **reads never take the lease.**
    /// A clone must succeed while another node is mid-push, or the whole
    /// "reads stay stateless across every node" property (§4.3) is false.
    #[tokio::test]
    async fn clone_is_not_blocked_by_a_held_write_lease() {
        let token = fetch_test_keycloak_token().await;
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = build_state(
            repo_root.path(),
            test_support::ephemeral_db_pool().await,
            EventProducer::new("127.0.0.1:9092").await.expect("failed to construct event producer"),
            format!("http://127.0.0.1:{}", addr.port()),
            internal_tls::HookClientPaths::unused(), // clone-only test, no push
            real_test_jwt_verifier().await,
        ).await;
        let repo_path = format!("leaseread-{}", Uuid::new_v4().simple());
        let (repo_id, bare_repo_path) = create_test_repo(&state, &repo_path).await;
        let db_pool = state.db_pool.clone();

        // Seed a commit directly, so there is something to clone.
        let seed_root = tempfile::tempdir().unwrap();
        let seed = seed_root.path().join("seed");
        run_git(&["init", "--initial-branch=main", seed.to_str().unwrap()], ".").await;
        let seed_dir = seed.to_str().unwrap();
        run_git(&["config", "user.email", "test@example.com"], seed_dir).await;
        run_git(&["config", "user.name", "Test"], seed_dir).await;
        std::fs::write(seed.join("f.txt"), b"readable\n").unwrap();
        run_git(&["add", "f.txt"], seed_dir).await;
        run_git(&["commit", "-m", "seed"], seed_dir).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "main"], seed_dir).await;

        let app = build_app(state);
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        // Another node is mid-push for the entire duration of the clone.
        let _held = lease::try_acquire(&db_pool, repo_id.as_uuid(), lease::PUSH, "busy-node")
            .await
            .unwrap()
            .expect("lease should be free");

        let dest_root = tempfile::tempdir().unwrap();
        let dest = dest_root.path().join("cloned");
        let status = tokio::process::Command::new("git")
            .arg("-c")
            .arg(format!("http.extraHeader=Authorization: Bearer {token}"))
            .arg("clone")
            .arg(format!("http://{addr}/{repo_path}.git"))
            .arg(&dest)
            .status()
            .await
            .expect("failed to spawn git clone");
        assert!(status.success(), "a clone must not be blocked by a write lease held elsewhere");
        assert_eq!(std::fs::read_to_string(dest.join("f.txt")).unwrap(), "readable\n");
    }

    /// The `REF` read-model's contents for a repo, in `git for-each-ref` order.
    async fn mirrored_refs(pool: &sqlx::PgPool, repo_id: RepoId) -> Vec<(String, String)> {
        crate::refs::list_refs(pool, repo_id.as_uuid()).await.expect("failed to read REF read-model")
    }

    /// Ground truth: what git itself says the refs are, read straight from
    /// the bare repository on disk.
    async fn git_for_each_ref(bare_repo: &std::path::Path) -> Vec<(String, String)> {
        let output = tokio::process::Command::new("git")
            .arg("-C")
            .arg(bare_repo)
            .args(["for-each-ref", "--format=%(refname) %(objectname)"])
            .output()
            .await
            .expect("failed to spawn git for-each-ref");
        assert!(output.status.success(), "git for-each-ref failed");
        let mut refs: Vec<(String, String)> = String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| line.split_once(' '))
            .map(|(name, oid)| (name.to_string(), oid.to_string()))
            .collect();
        refs.sort();
        refs
    }

    /// P0-3's proof point: clone -> commit -> push over Smart HTTP ->
    /// a completely independent *second* clone sees it. Checking the
    /// second clone (not the pusher's own working copy) is what actually
    /// proves the ref update landed in the bare repo on disk, not just in
    /// the pushing client's local view.
    #[tokio::test]
    async fn git_push_over_smart_http_is_visible_to_a_fresh_clone() {
        let token = fetch_test_keycloak_token().await;
        let repo_root = tempfile::tempdir().unwrap();
        let state = build_state(
            repo_root.path(),
            test_support::ephemeral_db_pool().await,
            EventProducer::new("127.0.0.1:9092")
                .await
                .expect("failed to construct event producer"),
            "http://127.0.0.1:0".to_string(), // unused: hook not installed here
            internal_tls::HookClientPaths::unused(),
            real_test_jwt_verifier().await,
        ).await;
        let repo_path = format!("pushtest-{}", Uuid::new_v4().simple());
        create_test_repo(&state, &repo_path).await;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = build_app(state);
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let remote_url = format!("http://{addr}/{repo_path}.git");

        // 1. Clone the (empty) repo. Its HEAD is "unborn" (no commits yet),
        //    and which branch name that unborn HEAD points at depends on
        //    the ambient `init.defaultBranch` config, which we don't
        //    control here — force it explicitly rather than assume "main".
        let first_clone_root = tempfile::tempdir().unwrap();
        let first_clone = first_clone_root.path().join("first");
        run_git_authed(&["clone", &remote_url, first_clone.to_str().unwrap()], ".", &token).await;
        run_git(
            &["symbolic-ref", "HEAD", "refs/heads/main"],
            first_clone.to_str().unwrap(),
        )
        .await;

        // 2. Commit locally.
        run_git(&["config", "user.email", "test@example.com"], first_clone.to_str().unwrap()).await;
        run_git(&["config", "user.name", "Test"], first_clone.to_str().unwrap()).await;
        std::fs::write(first_clone.join("pushed.txt"), b"pushed over smart http\n").unwrap();
        run_git(&["add", "pushed.txt"], first_clone.to_str().unwrap()).await;
        run_git(&["commit", "-m", "push test commit"], first_clone.to_str().unwrap()).await;

        // 3. Push over Smart HTTP — this is the actual P0-3 code path
        //    under test (git-receive-pack via our CGI bridge).
        run_git_authed(&["push", "origin", "main"], first_clone.to_str().unwrap(), &token).await;

        // 4. A completely independent fresh clone must see the pushed commit.
        let second_clone_root = tempfile::tempdir().unwrap();
        let second_clone = second_clone_root.path().join("second");
        run_git_authed(&["clone", &remote_url, second_clone.to_str().unwrap()], ".", &token).await;
        let content = std::fs::read_to_string(second_clone.join("pushed.txt"))
            .expect("fresh clone should contain the pushed file");
        assert_eq!(content, "pushed over smart http\n");

        // 5. The DoD explicitly calls for an fsck-clean result.
        let fsck = tokio::process::Command::new("git")
            .args(["fsck", "--full"])
            .current_dir(&second_clone)
            .output()
            .await
            .expect("failed to spawn git fsck");
        assert!(
            fsck.status.success() && fsck.stdout.is_empty() && fsck.stderr.is_empty(),
            "git fsck --full should report no issues, got stdout={:?} stderr={:?}",
            String::from_utf8_lossy(&fsck.stdout),
            String::from_utf8_lossy(&fsck.stderr)
        );
    }

    async fn run_git(args: &[&str], cwd: &str) {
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

    /// Same as `run_git`, but carries the Bearer token the P0-6 auth gate
    /// requires on the git HTTP route, via `-c http.extraHeader`. Only
    /// needed for commands that actually talk to our server (clone/push
    /// against an `http://` remote) — purely local git commands don't
    /// need it and use plain `run_git`.
    async fn run_git_authed(args: &[&str], cwd: &str, token: &str) {
        let header_cfg = format!("http.extraHeader=Authorization: Bearer {token}");
        let mut full_args: Vec<&str> = Vec::with_capacity(args.len() + 2);
        full_args.push("-c");
        full_args.push(&header_cfg);
        full_args.extend_from_slice(args);
        run_git(&full_args, cwd).await;
    }

    /// Fetches a real, Keycloak-signed JWT via the `platform-server`
    /// service account (client_credentials grant, `keycloak/realm-export.json`)
    /// — needs the real dev stack, with the realm actually imported.
    async fn fetch_test_keycloak_token() -> String {
        let url = "http://127.0.0.1:8081/realms/platform/protocol/openid-connect/token";
        let resp = reqwest::Client::new()
            .post(url)
            .form(&[
                ("grant_type", "client_credentials"),
                ("client_id", "platform-server"),
                ("client_secret", "platform-server-secret"),
            ])
            .send()
            .await
            .unwrap_or_else(|e| {
                panic!(
                    "failed to reach Keycloak token endpoint at {url}: {e}\n\
                     This test needs the real dev stack running, with the 'platform' realm \
                     imported (IMPLEMENTATION_PRINCIPLES.md §1).\n\
                     Run: podman compose up -d --force-recreate keycloak"
                )
            });
        let body: serde_json::Value = resp.json().await.expect("token response should be JSON");
        body["access_token"]
            .as_str()
            .expect("token response should contain access_token")
            .to_string()
    }

    /// P0-4's proof point: `POST /repos` creates both the bare repo on
    /// disk *and* the Postgres row. This is the one Phase 0 test that
    /// needs the real dev stack (`podman compose up -d` / `docker compose
    /// up -d`) actually running.
    ///
    /// Retrofitted for P1-0: uses `test_support::ephemeral_db_pool()`
    /// instead of the persistent dev `platform` database, so this no
    /// longer needs a manual `DELETE` at the end to avoid accumulating
    /// rows across runs — the whole database this test wrote to is
    /// specific to this test binary's run and never touched by `cargo
    /// run` or any other test binary.
    ///
    /// **PFIX-1/PFIX-2:** the API response's human-facing `path` and the
    /// on-disk directory name are no longer the same string (`repo_dir()`
    /// derives the dir name from the generated `RepoId`, a UUID, not the
    /// path the client asked for) — but PFIX-2 puts `RepositoryStorage`
    /// back on the git-HTTP hot path specifically so clients can still
    /// clone by the human path they created the repo with. This test is
    /// that resolution's actual proof: clone by `path`, not by the
    /// on-disk name.
    #[tokio::test]
    async fn create_repo_via_api_then_clone_by_its_path() {
        let repo_root = tempfile::tempdir().unwrap();
        // Still unique, even though the database itself is now ephemeral:
        // other DB-touching tests in *this* binary share the same
        // ephemeral database (one per process, not one per test), so a
        // fixed slug would still collide with a sibling test.
        let slug = format!("p04-{}", Uuid::new_v4().simple());
        let token = fetch_test_keycloak_token().await;
        let app = build_app(build_state(
            repo_root.path(),
            test_support::ephemeral_db_pool().await,
            EventProducer::new("127.0.0.1:9092")
                .await
                .expect("failed to construct event producer"),
            "http://127.0.0.1:0".to_string(), // unused: no push happens here
            internal_tls::HookClientPaths::unused(),
            real_test_jwt_verifier().await,
        ).await);

        // 1. POST /repos — exercised via `oneshot`, no real socket needed
        //    for a plain JSON API call.
        let create_body = serde_json::to_vec(&serde_json::json!({ "path": slug })).unwrap();
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/repos")
                    .header("content-type", "application/json")
                    // P1-5: `POST /repos` authenticates now. This one is
                    // org-less, so no authorization check applies (the
                    // documented unscoped default) — but the caller still
                    // has to be somebody.
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::from(create_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let response_bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let created: serde_json::Value = serde_json::from_slice(&response_bytes).unwrap();
        assert_eq!(created["path"], slug);

        // 2. Now bind a real listener and drive the real `git` CLI against
        //    the path the API was asked to create — the same Router,
        //    reused. The route resolves this back through
        //    `MetadataRepository`/`RepositoryStorage` (PFIX-2), not a raw
        //    on-disk name guess.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let clone_dest = tempfile::tempdir().unwrap();
        let target = clone_dest.path().join("cloned");
        let status = tokio::process::Command::new("git")
            .arg("-c")
            .arg(format!("http.extraHeader=Authorization: Bearer {token}"))
            .arg("clone")
            .arg(format!("http://{addr}/{slug}.git"))
            .arg(&target)
            .status()
            .await
            .expect("failed to spawn git clone");
        assert!(status.success(), "clone of an API-created repo should succeed");
    }

    /// P1-0's other proof point (the "pure DB-unit test" isolation
    /// mechanism, as opposed to the ephemeral-database-per-run mechanism
    /// the test above exercises): a transaction that is dropped without
    /// `.commit()` never becomes visible outside itself. This holds
    /// independent of exactly *when* sqlx's queued rollback (see
    /// `sqlx::Transaction`'s `Drop` impl) actually reaches Postgres,
    /// because Postgres never lets an uncommitted transaction's writes be
    /// seen by another session in the first place — so the second query
    /// below (via the plain pool, a different logical connection use)
    /// would read zero rows even if the rollback hadn't run yet.
    #[tokio::test]
    async fn db_transaction_rolls_back_when_dropped_without_commit() {
        let pool = test_support::ephemeral_db_pool().await;
        let slug = format!("p10-rollback-{}", Uuid::new_v4().simple());

        {
            let mut tx = pool.begin().await.expect("failed to begin transaction");
            sqlx::query("INSERT INTO repository (path, disk_path) VALUES ($1, $2)")
                .bind(&slug)
                .bind("/dev/null")
                .execute(&mut *tx)
                .await
                .expect("insert inside transaction should succeed");

            let visible_inside_tx: i64 =
                sqlx::query_scalar("SELECT count(*) FROM repository WHERE path = $1")
                    .bind(&slug)
                    .fetch_one(&mut *tx)
                    .await
                    .expect("count query inside the transaction should succeed");
            assert_eq!(visible_inside_tx, 1, "insert should be visible within its own transaction");

            // `tx` drops here without `.commit()` — never persisted.
        }

        let visible_after_drop: i64 =
            sqlx::query_scalar("SELECT count(*) FROM repository WHERE path = $1")
                .bind(&slug)
                .fetch_one(&pool)
                .await
                .expect("count query via the pool should succeed");
        assert_eq!(
            visible_after_drop, 0,
            "an uncommitted transaction's insert must not survive past its drop"
        );
    }

    /// P0-5's proof point, updated for PFIX-4's outbox: a push into a repo
    /// with the `post-receive` hook installed durably records the ref
    /// update, and draining the outbox once publishes exactly one
    /// `RepositoryUpdated` event to Kafka/Redpanda. Needs the real dev
    /// stack running (Redpanda **and**, as of PFIX-2, Postgres — the
    /// git-HTTP route now resolves every request through
    /// `MetadataRepository`) — see `test_kafka_consumer()` below for the
    /// panic message if Redpanda isn't reachable.
    ///
    /// **PFIX-4:** no relay runs in this test (only `main()` spawns one) —
    /// draining is called directly (`outbox::drain_once`) so the assertion
    /// isn't racing a background poll's timing.
    #[tokio::test]
    async fn git_push_publishes_repository_updated_event() {
        let _outbox_guard = OUTBOX_DRAIN_LOCK.lock().await;
        let repo_root = tempfile::tempdir().unwrap();
        let token = fetch_test_keycloak_token().await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let bound_addr = listener.local_addr().unwrap();
        // Real hook listener: this test's whole point is that a push
        // makes it to Kafka via post-receive -> outbox -> relay.
        let (hook_listener, hook_tls, callback_base_url) = prepare_hook_listener();
        let state = build_state(
            repo_root.path(),
            test_support::ephemeral_db_pool().await,
            EventProducer::new("127.0.0.1:9092")
                .await
                .expect("failed to construct event producer"),
            callback_base_url,
            hook_tls.client_paths.clone(),
            real_test_jwt_verifier().await,
        ).await;
        let repo_path = format!("eventtest-{}", Uuid::new_v4().simple());
        let (repo_id, _bare_repo_path) = create_test_repo(&state, &repo_path).await;
        let db_pool = state.db_pool.clone();
        let event_producer = state.event_producer.clone();

        spawn_hook_listener(hook_listener, hook_tls, state.clone());
        let app = build_app(state);
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let remote_url = format!("http://127.0.0.1:{}/{repo_path}.git", bound_addr.port());

        // Subscribe *before* pushing, then do one throwaway poll so the
        // consumer group actually completes its join/rebalance before we
        // publish — otherwise the real message can race that setup.
        let consumer = test_kafka_consumer(&format!("test-{}", Uuid::new_v4()));
        let _ = tokio::time::timeout(Duration::from_secs(2), consumer.recv()).await;

        // clone -> commit -> push (same shape as the P0-3 push test).
        let clone_root = tempfile::tempdir().unwrap();
        let work = clone_root.path().join("work");
        run_git_authed(&["clone", &remote_url, work.to_str().unwrap()], ".", &token).await;
        run_git(&["symbolic-ref", "HEAD", "refs/heads/main"], work.to_str().unwrap()).await;
        run_git(&["config", "user.email", "test@example.com"], work.to_str().unwrap()).await;
        run_git(&["config", "user.name", "Test"], work.to_str().unwrap()).await;
        std::fs::write(work.join("f.txt"), b"event test\n").unwrap();
        run_git(&["add", "f.txt"], work.to_str().unwrap()).await;
        run_git(&["commit", "-m", "trigger event"], work.to_str().unwrap()).await;
        run_git_authed(&["push", "origin", "main"], work.to_str().unwrap(), &token).await;

        // The push only durably recorded an outbox row so far — nothing
        // publishes until a drain runs. `drain_once` is intentionally
        // global (the real relay drains every repo's rows, not just
        // one) — since `cargo test` runs test fns concurrently and every
        // test in this binary shares one ephemeral database, its raw
        // return count isn't safe to assert on here (a concurrent test's
        // own drain can race ours). Poll until *our* row specifically is
        // marked sent, not until any N rows are.
        drain_until_repo_sent(&db_pool, &event_producer, repo_id.as_uuid()).await;

        // Our event should arrive — possibly alongside other concurrent
        // tests' events on the same shared topic, so find ours rather
        // than assuming it's the very next message.
        let event = recv_event_for_repo(&consumer, repo_id.as_uuid()).await;
        assert_eq!(event.r#ref, "refs/heads/main");
    }

    /// Polls `drain_once` (global, exactly as the real relay would) until
    /// the given repo's outbox row is marked sent — tolerant of other
    /// concurrently-running tests sharing the same ephemeral database's
    /// `outbox` table, unlike asserting on `drain_once`'s raw return count.
    async fn drain_until_repo_sent(pool: &sqlx::PgPool, producer: &EventProducer, repo_id: Uuid) {
        for _ in 0..40 {
            let _ = outbox::drain_once(pool, producer, 200).await.unwrap();
            let sent: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox WHERE repo_id = $1 AND sent_at IS NOT NULL")
                .bind(repo_id)
                .fetch_one(pool)
                .await
                .unwrap();
            if sent > 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("outbox row for repo {repo_id} was never drained");
    }

    /// Receives messages off `consumer` until one matches `repo_id`,
    /// skipping (not failing on) unrelated events other concurrent tests
    /// may publish to the same shared topic in the meantime.
    async fn recv_event_for_repo(consumer: &rdkafka::consumer::StreamConsumer, repo_id: Uuid) -> RepositoryUpdated {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            let msg = tokio::time::timeout(remaining, consumer.recv())
                .await
                .expect("timed out waiting for this test's RepositoryUpdated event")
                .expect("consumer error receiving message");
            let event: RepositoryUpdated = serde_json::from_slice(msg.payload().expect("event message should have a payload"))
                .expect("event payload should be valid JSON");
            if event.repo == repo_id.to_string() {
                return event;
            }
        }
    }

    /// PFIX-4's actual DoD, as automated as it can be without a real
    /// Podman handle in this process: a push recorded while Kafka is
    /// unreachable must still be delivered once it becomes reachable
    /// again, because writing the outbox row and publishing it are
    /// decoupled. Simulated by draining once against a producer pointed
    /// at a closed port (stand-in for "Redpanda is down" — the row must
    /// stay unsent, not be lost), then draining again against the real
    /// broker (stand-in for "Redpanda is back" — the same row now
    /// delivers). This exercises the exact mechanism the real
    /// stop/start-Redpanda scenario depends on; the fully real version
    /// (actually stopping/starting the Redpanda container) needs Podman,
    /// which this session doesn't have — ask the user to run it directly
    /// if the stronger proof is wanted: `podman compose stop redpanda`,
    /// push, confirm the outbox row stays unsent, `podman compose start
    /// redpanda`, confirm the relay delivers it.
    #[tokio::test]
    async fn outbox_survives_the_broker_being_unreachable_at_write_time() {
        let _outbox_guard = OUTBOX_DRAIN_LOCK.lock().await;
        let db_pool = test_support::ephemeral_db_pool().await;
        let repo_id = Uuid::new_v4();
        let updates = vec![("0".repeat(40), "1".repeat(40), "refs/heads/main".to_string())];
        outbox::record_push(&db_pool, repo_id, &updates).await.unwrap();

        // "Redpanda is down": a producer pointed at a closed local port.
        // `message.timeout.ms` inside `EventProducer::new` is 5s, so the
        // publish attempt fails rather than hanging. A concurrent test's
        // own drain call may also touch this shared `outbox` table in the
        // meantime, so assert on *our* row's state, not `drain_once`'s
        // global return count.
        let unreachable_producer = EventProducer::new_without_ensuring_topic("127.0.0.1:1")
            .expect("constructing a producer doesn't require reachability");
        outbox::drain_once(&db_pool, &unreachable_producer, 200).await.unwrap();

        let still_unsent: i64 =
            sqlx::query_scalar("SELECT count(*) FROM outbox WHERE repo_id = $1 AND sent_at IS NULL")
                .bind(repo_id)
                .fetch_one(&db_pool)
                .await
                .unwrap();
        assert_eq!(still_unsent, 1, "a publish failure must leave the row unsent, not lose it");

        // "Redpanda is back": drain again with a real producer against the
        // real dev broker — the same row now delivers.
        let consumer = test_kafka_consumer(&format!("test-{}", Uuid::new_v4()));
        let _ = tokio::time::timeout(Duration::from_secs(2), consumer.recv()).await;
        let real_producer =
            EventProducer::new("127.0.0.1:9092").await.expect("failed to construct event producer");
        drain_until_repo_sent(&db_pool, &real_producer, repo_id).await;

        let event = recv_event_for_repo(&consumer, repo_id).await;
        assert_eq!(event.r#ref, "refs/heads/main");
    }

    /// P0-6's proof point, matching its DoD verbatim: no token -> 401,
    /// invalid token -> 401, valid Keycloak-issued token -> clone works.
    #[tokio::test]
    async fn git_http_route_requires_a_valid_keycloak_jwt() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = build_state(
            repo_root.path(),
            test_support::ephemeral_db_pool().await,
            EventProducer::new("127.0.0.1:9092")
                .await
                .expect("failed to construct event producer"),
            "http://127.0.0.1:0".to_string(), // unused: no push in this test
            internal_tls::HookClientPaths::unused(),
            real_test_jwt_verifier().await,
        ).await;
        let repo_path = format!("authtest-{}", Uuid::new_v4().simple());
        create_test_repo(&state, &repo_path).await;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = build_app(state);
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let remote_url = format!("http://{addr}/{repo_path}.git");

        // 1. No token at all -> 401. Bypass `git` here and hit the route
        //    directly with reqwest, so the assertion is against the exact
        //    HTTP status rather than git's own opaque CLI exit code.
        let no_token_resp = reqwest::get(format!("{remote_url}/info/refs?service=git-upload-pack"))
            .await
            .expect("request should complete (even if rejected)");
        assert_eq!(no_token_resp.status(), reqwest::StatusCode::UNAUTHORIZED);

        // 2. Garbage token -> 401.
        let bad_token_resp = reqwest::Client::new()
            .get(format!("{remote_url}/info/refs?service=git-upload-pack"))
            .header("Authorization", "Bearer not-a-real-jwt")
            .send()
            .await
            .expect("request should complete (even if rejected)");
        assert_eq!(bad_token_resp.status(), reqwest::StatusCode::UNAUTHORIZED);

        // 3. A real, valid, Keycloak-issued token -> the git HTTP route
        //    actually works — same real-CLI-clone proof as P0-2/P0-3.
        let token = fetch_test_keycloak_token().await;
        let clone_dest = tempfile::tempdir().unwrap();
        let target = clone_dest.path().join("cloned");
        let status = tokio::process::Command::new("git")
            .arg("-c")
            .arg(format!("http.extraHeader=Authorization: Bearer {token}"))
            .arg("clone")
            .arg(&remote_url)
            .arg(&target)
            .status()
            .await
            .expect("failed to spawn git clone");
        assert!(status.success(), "clone with a valid token should succeed");
    }

    /// Builds a Kafka consumer subscribed to the `RepositoryUpdated`
    /// topic, panicking with an explicit pointer to
    /// `IMPLEMENTATION_PRINCIPLES.md` §1 if Redpanda isn't reachable.
    fn test_kafka_consumer(group_id: &str) -> rdkafka::consumer::StreamConsumer {
        use rdkafka::consumer::Consumer;
        let consumer: rdkafka::consumer::StreamConsumer = rdkafka::ClientConfig::new()
            .set("bootstrap.servers", "127.0.0.1:9092")
            .set("group.id", group_id)
            // "latest", not "earliest": this test asserts "this push
            // produced exactly one NEW event." With "earliest", a fresh
            // consumer group replays the topic's entire history — which,
            // on a shared dev Redpanda that's already seen many prior
            // test/manual runs, means leftover old messages get mistaken
            // for a second event of *this* push (a real failure this
            // caused, not a hypothetical). The pre-push throwaway poll
            // below matters more with "latest": a message produced before
            // this consumer group finishes joining is gone for good.
            .set("auto.offset.reset", "latest")
            .set("enable.auto.commit", "false")
            .create()
            .unwrap_or_else(|e| {
                panic!(
                    "failed to create Kafka consumer: {e}\n\
                     This test needs the real dev stack running (IMPLEMENTATION_PRINCIPLES.md §1).\n\
                     Run: podman compose up -d   (or: docker compose up -d)"
                )
            });
        consumer
            .subscribe(&[crate::events::REPOSITORY_UPDATED_TOPIC])
            .expect("failed to subscribe to repository-updated topic");
        consumer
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
    async fn test_state_ephemeral_db(repo_root: &std::path::Path) -> AppState {
        let pool = test_support::ephemeral_db_pool().await;
        build_state(
            repo_root,
            pool.clone(),
            EventProducer::new_without_ensuring_topic("127.0.0.1:9092")
                .expect("failed to construct event producer"),
            "http://127.0.0.1:0".to_string(),
            internal_tls::HookClientPaths::unused(),
            Arc::new(PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool)),
        ).await
    }

    /// Fetches a real `KeycloakJwtVerifier` from the live Keycloak JWKS
    /// endpoint and pairs it with a real (ephemeral) Postgres pool behind
    /// `PlatformIdentityProvider` — for tests that exercise the auth-gated
    /// git HTTP route (P0-6, P1-3) and therefore genuinely need real
    /// signature verification (and, for PAT-based tests, real PAT lookups)
    /// to work, not a stand-in. Panics with an explicit pointer to
    /// `IMPLEMENTATION_PRINCIPLES.md` §1 (and the realm-import command)
    /// if Keycloak or the realm isn't there.
    async fn real_test_jwt_verifier() -> Arc<PlatformIdentityProvider> {
        let url = "http://127.0.0.1:8081/realms/platform/protocol/openid-connect/certs";
        let keycloak = Arc::new(KeycloakJwtVerifier::fetch(url, "platform-api").await.unwrap_or_else(|e| {
            panic!(
                "failed to fetch JWKS from {url}: {e}\n\
                 This test needs the real dev stack running, with the 'platform' realm \
                 imported (IMPLEMENTATION_PRINCIPLES.md §1) — including the P1-2 audience-mapper \
                 update to keycloak/realm-export.json.\n\
                 Run: podman compose up -d --force-recreate keycloak"
            )
        }));
        Arc::new(PlatformIdentityProvider::new(keycloak, test_support::ephemeral_db_pool().await))
    }

    /// Builds an `AppState` backed by a real (ephemeral) Postgres pool and
    /// an identity provider whose Keycloak half is empty but whose **PAT
    /// half is real** (it shares that pool). Since P1-5 every REST route
    /// authenticates, and these tests authenticate with a real PAT minted
    /// straight into the ephemeral database (`authenticated_as` below) —
    /// which keeps the org/authorization tests independent of a live
    /// Keycloak while still exercising the real credential path end to end,
    /// rather than a bypass that only tests suites use.
    async fn test_state_real_db(repo_root: &std::path::Path) -> AppState {
        let pool = test_support::ephemeral_db_pool().await;
        build_state(
            repo_root,
            pool.clone(),
            EventProducer::new_without_ensuring_topic("127.0.0.1:9092").unwrap(),
            "http://127.0.0.1:0".to_string(),
            internal_tls::HookClientPaths::unused(),
            Arc::new(PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool)),
        ).await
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
    async fn authenticated_as(pool: &sqlx::PgPool, subject: &str) -> String {
        let issued = auth::pat::create(pool, subject, "test", None).await.expect("failed to mint a test PAT");
        let basic = base64::engine::general_purpose::STANDARD.encode(format!("git:{}", issued.token));
        format!("Basic {basic}")
    }

    async fn post_json_as(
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

    async fn get_json_as(app: &Router, auth: Option<&str>, uri: &str) -> (StatusCode, serde_json::Value) {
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

    /// P1-4's own proof point, at the HTTP layer this time (the trigger
    /// mechanics are already covered directly against `metadata` — see
    /// `crates/metadata/src/organization.rs`'s tests): create a parent and
    /// child org through the real API, confirm the child's `path` is the
    /// parent's path dot-joined with its own slug, then move the child
    /// under a new parent and confirm `GET` reflects the rewritten path —
    /// end to end through `POST /orgs`, `GET /orgs/{id}`, and
    /// `POST /orgs/{id}/move`, not just the repository layer directly.
    #[tokio::test]
    async fn org_create_and_move_via_http_api_rewrites_path() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        // P1-5: every org route authenticates now, and the creator of a
        // root org is auto-granted Owner on it — which is what makes the
        // rest of this scenario (a sub-org, a move) authorized at all.
        let alice = authenticated_as(&state.db_pool, "alice").await;
        let app = build_app(state);
        let suffix = Uuid::new_v4().simple().to_string();

        let (status, parent) = post_json_as(
            &app,
            Some(&alice),
            "/orgs",
            serde_json::json!({ "name": "Acme", "slug": format!("acme_{suffix}") }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let parent_id = parent["id"].as_str().unwrap();

        let (status, child) = post_json_as(
            &app,
            Some(&alice),
            "/orgs",
            serde_json::json!({ "name": "Platform", "slug": format!("platform_{suffix}"), "parent_id": parent_id }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(child["path"], format!("{}.{}", parent["path"].as_str().unwrap(), child["slug"].as_str().unwrap()));
        let child_id = child["id"].as_str().unwrap().to_string();

        let (status, new_root) = post_json_as(
            &app,
            Some(&alice),
            "/orgs",
            serde_json::json!({ "name": "Widgets", "slug": format!("widgets_{suffix}") }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);

        let (status, moved) = post_json_as(
            &app,
            Some(&alice),
            &format!("/orgs/{child_id}/move"),
            serde_json::json!({ "parent_id": new_root["id"] }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            moved["path"],
            format!("{}.{}", new_root["path"].as_str().unwrap(), child["slug"].as_str().unwrap())
        );

        let (status, refetched) = get_json_as(&app, Some(&alice), &format!("/orgs/{child_id}")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(refetched["path"], moved["path"]);
    }

    /// Cross-architecture review Finding 8: moving a node to the root
    /// (`parent_id: null`) is rejected outright, even for the org's own
    /// Owner — not just gated behind some extra permission. The org must
    /// stay exactly where it was.
    #[tokio::test]
    async fn moving_an_org_to_the_root_is_rejected() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let alice = authenticated_as(&state.db_pool, "alice").await;
        let app = build_app(state);
        let suffix = Uuid::new_v4().simple().to_string();

        let (_, root) = post_json_as(
            &app,
            Some(&alice),
            "/orgs",
            serde_json::json!({ "name": "Acme", "slug": format!("acme_{suffix}") }),
        )
        .await;
        let root_id = root["id"].as_str().unwrap().to_string();
        let (_, child) = post_json_as(
            &app,
            Some(&alice),
            "/orgs",
            serde_json::json!({ "name": "Platform", "slug": format!("platform_{suffix}"), "parent_id": root_id }),
        )
        .await;
        let child_id = child["id"].as_str().unwrap().to_string();

        let (status, _) =
            post_json_as(&app, Some(&alice), &format!("/orgs/{child_id}/move"), serde_json::json!({ "parent_id": null }))
                .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "alice is the Owner of both org and root, but this must still be rejected");

        // The org must not have moved at all.
        let (_, refetched) = get_json_as(&app, Some(&alice), &format!("/orgs/{child_id}")).await;
        assert_eq!(refetched["path"], child["path"], "a rejected move must leave the org exactly where it was");
    }

    /// An unknown org is a 404, not a 403 — a resource that doesn't exist
    /// can't be authorized against, and reporting it as a denial would be
    /// a lie the caller can't act on. (The reverse — leaking existence via
    /// a 403 — isn't at stake here: an org id is a UUID nobody can guess.)
    #[tokio::test]
    async fn get_org_on_unknown_id_returns_404() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let alice = authenticated_as(&state.db_pool, "alice").await;
        let app = build_app(state);

        let (status, _) = get_json_as(&app, Some(&alice), &format!("/orgs/{}", Uuid::new_v4())).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn create_org_rejects_a_slug_with_invalid_ltree_label_characters() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let alice = authenticated_as(&state.db_pool, "alice").await;
        let app = build_app(state);

        let (status, _) = post_json_as(
            &app,
            Some(&alice),
            "/orgs",
            serde_json::json!({ "name": "Bad", "slug": "not-a-valid-slug" }),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    /// PFIX-6 (P0-T8): OpenAPI contract test. `openapi.yaml` is the one
    /// spec for the platform's real, public HTTP surface — these tests
    /// assert the spec is valid OpenAPI *and* that the live
    /// implementation's actual responses match what it declares, so the
    /// two can't silently drift apart.
    ///
    /// **Cross-architecture review Finding 7 (2026-07-28), resolved
    /// 2026-07-29:** the spec had regressed to covering 3 of 13 route
    /// registrations — every route P1-3/P1-4/P1-5 added landed without a
    /// spec entry, because the completeness check below asserted against
    /// its own separately hand-typed 3-path list, not the real router.
    /// `openapi.yaml` now documents all 11 public route registrations
    /// (`/internal/hooks/*` is deliberately excluded — see the spec's own
    /// top-level description); the completeness check now shares
    /// `GATED_ROUTES` with the auth-sweep test above instead of keeping a
    /// second independent list that could silently disagree with it.
    mod openapi_contract {
        use super::*;

        fn spec() -> openapiv3::OpenAPI {
            serde_yaml::from_str(include_str!("../openapi.yaml")).expect("openapi.yaml should be valid OpenAPI 3.0")
        }

        /// A status code is "declared" for an operation if the spec lists
        /// it as one of the operation's response keys.
        fn declares_status(op: &openapiv3::Operation, status: u16) -> bool {
            op.responses.responses.keys().any(|code| match code {
                openapiv3::StatusCode::Code(c) => *c == status,
                openapiv3::StatusCode::Range(r) => (*r as u16) * 100 <= status && status < (*r as u16 + 1) * 100,
            })
        }

        #[test]
        fn spec_parses_as_valid_openapi_and_declares_every_real_route() {
            let spec = spec();
            // `/healthz` and the wildcard git route aren't in `GATED_ROUTES`
            // (see its doc — they're excluded from the auth sweep for
            // different reasons) but are still part of the public contract,
            // so they're checked here explicitly rather than via that list.
            let mut paths: Vec<&str> = vec!["/healthz", "/{path}"];
            paths.extend(GATED_ROUTES.iter().map(|r| r.path));
            paths.sort_unstable();
            paths.dedup();
            for path in paths {
                assert!(spec.paths.paths.contains_key(path), "openapi.yaml is missing path {path}");
            }
        }

        #[tokio::test]
        async fn healthz_response_matches_the_spec() {
            let spec = spec();
            let op = spec.paths.paths["/healthz"].as_item().unwrap().get.as_ref().unwrap();

            let repo_root = tempfile::tempdir().unwrap();
            let app = build_app(test_state_ephemeral_db(repo_root.path()).await);
            let response = app
                .oneshot(Request::builder().uri("/healthz").body(Body::empty()).unwrap())
                .await
                .unwrap();

            assert_eq!(response.status(), StatusCode::OK);
            assert!(declares_status(op, response.status().as_u16()), "spec doesn't declare the real 200");
        }

        /// `POST /repos`: both the success (201) and validation-failure
        /// (400) paths, checked against both the spec's declared status
        /// codes and (for 201) the response schema's required properties.
        #[tokio::test]
        async fn create_repo_responses_match_the_spec() {
            let spec = spec();
            let op = spec.paths.paths["/repos"].as_item().unwrap().post.as_ref().unwrap();

            let repo_root = tempfile::tempdir().unwrap();
            let db_pool = test_support::ephemeral_db_pool().await;
            let app = build_app(build_state(
                repo_root.path(),
                db_pool.clone(),
                EventProducer::new_without_ensuring_topic("127.0.0.1:9092").unwrap(),
                "http://127.0.0.1:0".to_string(),
                internal_tls::HookClientPaths::unused(),
                Arc::new(PlatformIdentityProvider::new(
                    Arc::new(KeycloakJwtVerifier::empty_for_test()),
                    db_pool.clone(),
                )),
            ).await);
            let auth = authenticated_as(&db_pool, "openapi-caller").await;

            // Success: 201, and the JSON body has every property the spec's
            // `RepoResponse` schema requires.
            let path = format!("openapi-{}", Uuid::new_v4().simple());
            let created = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/repos")
                        .header("content-type", "application/json")
                        .header("authorization", &auth)
                        .body(Body::from(serde_json::to_vec(&serde_json::json!({ "path": path })).unwrap()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(created.status(), StatusCode::CREATED);
            assert!(declares_status(op, 201), "spec doesn't declare 201 for POST /repos");

            let schema_ref = &spec.components.as_ref().unwrap().schemas["RepoResponse"];
            let openapiv3::ReferenceOr::Item(openapiv3::Schema {
                schema_kind: openapiv3::SchemaKind::Type(openapiv3::Type::Object(obj)),
                ..
            }) = schema_ref
            else {
                panic!("RepoResponse should be an inline object schema");
            };
            let body: serde_json::Value =
                serde_json::from_slice(&axum::body::to_bytes(created.into_body(), usize::MAX).await.unwrap()).unwrap();
            for required_field in &obj.required {
                assert!(
                    body.get(required_field).is_some(),
                    "RepoResponse's required field {required_field:?} is missing from the real response: {body}"
                );
            }

            // Validation failure: an invalid path (`RepoPath::new` rejects
            // `/`-adjacent empties) -> 400, matching the spec.
            let rejected = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/repos")
                        .header("content-type", "application/json")
                        .header("authorization", &auth)
                        .body(Body::from(serde_json::to_vec(&serde_json::json!({ "path": "a//b" })).unwrap()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(rejected.status(), StatusCode::BAD_REQUEST);
            assert!(declares_status(op, 400), "spec doesn't declare 400 for POST /repos");

            // P1-5: unauthenticated -> 401, which the spec must now declare
            // too. Checked here rather than in a separate test so the
            // contract for this operation stays in one place.
            let anonymous = app
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/repos")
                        .header("content-type", "application/json")
                        .body(Body::from(serde_json::to_vec(&serde_json::json!({ "path": "whatever" })).unwrap()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
            assert!(declares_status(op, 401), "spec doesn't declare 401 for POST /repos");
        }

        /// The git Smart HTTP route's auth gate: an unauthenticated
        /// request must 401, matching the spec's declared response for
        /// both its documented methods.
        #[tokio::test]
        async fn git_route_401_matches_the_spec() {
            let spec = spec();
            let item = spec.paths.paths["/{path}"].as_item().unwrap();

            let repo_root = tempfile::tempdir().unwrap();
            let app = build_app(test_state_ephemeral_db(repo_root.path()).await);
            let response = app
                .oneshot(
                    Request::builder()
                        .uri("/someorg-repo.git/info/refs?service=git-upload-pack")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();

            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
            assert!(
                declares_status(item.get.as_ref().unwrap(), 401),
                "spec doesn't declare 401 for GET /{{path}}"
            );
            assert!(
                declares_status(item.post.as_ref().unwrap(), 401),
                "spec doesn't declare 401 for POST /{{path}}"
            );
        }
    }
}
