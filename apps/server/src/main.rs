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

mod agent_tools;
mod architecture_api;
mod architecture_conformance;
mod architecture_conformance_scheduler;
mod architecture_conformance_trigger;
mod architecture_dialect_adapter;
mod architecture_edit;
mod architecture_import;
mod audit;
mod authn;
mod backup;
mod branch_protection;
mod branches;
mod browse;
mod commit_comments;
mod config;
mod dlq;
mod events;
mod check_runs;
mod cluster_membership;
mod code_index;
mod codeowners;
mod failure_summary;
mod gc;
mod git_http;
mod gitlab_import;
mod agent_activity;
mod history;
mod hooks;
mod indexer;
mod internal_tls;
mod lease;
mod lfs;
mod mcp_audit;
mod merge_gate;
mod merge_requests;
mod mirror_scheduler;
mod push_mirror_indexer;
mod mirrors;
mod orgs;
mod outbox;
mod pats;
mod policy_relay;
mod rationale;
mod refs;
mod region_forwarding;
mod releases;
mod repos;
mod repo_stats;
mod repo_role_bindings;
mod role_bindings;
mod code_search_indexer;
mod search_api;
mod search_indexer;
mod semantic_indexer;
mod verify_trigger;
mod secrets_audit;
mod server_tls;
mod ssh_keys;
mod ssh_server;
mod state;
mod task_references;
mod users;
mod webhooks;

use auth::{KeycloakJwtVerifier, PlatformIdentityProvider};
use axum::{
    routing::{get, post},
    Router,
};
use config::AppConfig;
use events::EventProducer;
use git::GitBinaryBackend;
use metadata::{
    BranchProtectionRepository, CheckRunRepository, CommitCommentRepository, CommitIndexRepository, HttpTaskTrackerConnector,
    MergeRequestRepository, MetadataRepository, MirrorRepository, MrReviewRepository, OrganizationRepository,
    PostgresBranchProtectionRepository, PostgresCheckRunRepository, PostgresCommitCommentRepository,
    PostgresCommitIndexRepository, PostgresMergeRequestRepository, PostgresMetadataRepository, PostgresMirrorRepository,
    PostgresMrReviewRepository, PostgresOrganizationRepository, PostgresReleaseRepository, PostgresRepoStarRepository,
    PostgresRoleBindingRepository, PostgresTaskReferenceRepository, ReleaseRepository, RepoStarRepository, RoleBindingRepository,
    TaskReferenceRepository, TaskTrackerConnector,
};
use state::AppState;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use storage::{ForkAwareRepositoryStorage, LocalFilesystemRepositoryStorage};

/// A real, client-reported OOM blocker (`tasks/impr_and_errors.md`),
/// root-caused via a real `malloc_trim(0)` measurement, not assumed:
/// `code_search_indexer`'s cold-start backfill (many medium-sized
/// String allocations, churned through fast) left glibc's default
/// allocator holding onto ~400+ MB of freed-but-never-returned-to-the-OS
/// heap after indexing an ordinary large repository — a real RSS
/// high-water-mark that stays there for the rest of the process's life,
/// even though the actual live working set was ~50 MB the moment it was
/// trimmed. jemalloc is built for exactly this allocation shape and
/// returns memory to the OS far more proactively by default, closing
/// this whole class of problem process-wide (every current and future
/// batch-shaped workload) rather than one hand-placed `malloc_trim` call
/// at a time. Deliberately the *only* change this investigation shipped
/// — further tuning (a smaller/configurable batch size, a smaller
/// tantivy writer memory budget) was tried first and measured to have
/// no real effect once the allocator itself was the actual cause, and
/// chasing it further here would be solving a problem that no longer
/// exists.
#[global_allocator]
static GLOBAL: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

/// Phase 7, 7C: the real ONNX embedding model, loaded exactly once per
/// process regardless of how many times [`build_state`] runs — see that
/// function's own comment for why a naive "construct fresh every call"
/// first cut caused real, intermittent test failures under `cargo
/// test`'s real parallelism.
///
/// **`cache_dir` is a fixed path, deliberately not derived from any
/// caller's own `repo_root`.** A first cut derived it from `repo_root`'s
/// parent — harmless for the common case (every plain-tempdir test
/// resolves to the same `/tmp`), but a real, second bug: the multi-node
/// chaos tests use `shared_fs_repo_root()` (the real sshfs-mounted
/// filesystem, P1-10), and since `OnceLock::get_or_init` only ever runs
/// its closure once, whichever test happened to call this function
/// *first* decided the cache location for the entire process — if that
/// was a shared-fs test, every other test's model load silently paid a
/// real network/sshfs round trip for a "cache" that gained nothing from
/// being on that filesystem at all. Anchored to this crate's own source
/// location instead (`CARGO_MANIFEST_DIR`, resolved at compile time),
/// the same real workspace-relative pattern
/// `intelligence`'s own test module already uses for the identical
/// reason.
fn shared_embedder() -> Arc<dyn intelligence::Embedder> {
    static EMBEDDER: OnceLock<Arc<dyn intelligence::Embedder>> = OnceLock::new();
    EMBEDDER
        .get_or_init(|| {
            let cache_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/fastembed-cache");
            Arc::new(intelligence::FastEmbedEmbedder::new(cache_dir).expect("failed to load the embedding model"))
        })
        .clone()
}

/// NF-27: `AppState.embedder` is *this*, not `shared_embedder()`'s own
/// `Arc<dyn Embedder>` directly — `shared_embedder()` was already lazy in
/// the narrow sense that its `OnceLock` only runs its closure once, but
/// [`build_state`] used to call it *unconditionally* at construction,
/// which forced the real ~200MB ONNX load (`NF-7`'s own measured number)
/// the instant *any* `AppState` was built — including every one of this
/// binary's ~250 test call sites, the overwhelming majority of which
/// never call `.embed()` at all. `LazyEmbedder` defers that real load to
/// the first *actual* `embed()` call, whoever makes it (a real
/// `semantic_indexer` consumer event, or a test exercising
/// `semantic_search_commits` directly) — `dimensions()`/`model_id()` are
/// real, fixed constants that need no model access, so only `embed()`
/// itself ever reaches `shared_embedder()`'s own real, still-process-
/// singleton load. Combined with `main()`'s own `cfg.intelligence_enabled`
/// gate on `semantic_indexer::spawn_consumer` (the only thing that would
/// otherwise call `embed()` automatically, off the back of ordinary push
/// traffic), a real deployment with the intelligence layer switched off
/// never loads the model at all — the "disable-able" half of this task;
/// this struct is the "lazy" half, and benefits every caller, disabled or
/// not.
struct LazyEmbedder;

#[async_trait::async_trait]
impl intelligence::Embedder for LazyEmbedder {
    async fn embed(&self, texts: &[String]) -> common::Result<Vec<Vec<f32>>> {
        shared_embedder().embed(texts).await
    }

    fn dimensions(&self) -> usize {
        intelligence::EMBEDDING_DIMENSIONS
    }

    fn model_id(&self) -> &str {
        intelligence::EMBEDDING_MODEL_ID
    }
}

/// Wires the five target trait crates' concrete implementations into an
/// [`AppState`] — the one place `apps/server` actually depends on
/// concrete types, per its composition-root role.
///
/// `async` since P1-5: the casbin enforcer parses its model and loads its
/// policy from Postgres at construction, so building the authorization
/// component is genuinely I/O, not a struct literal.
///
/// Each parameter is an independent construction input with dozens of
/// call sites (mostly test fixtures) already threading it through
/// positionally; wrapping them in a params struct here would just move
/// the same field count into a second type without reducing it.
#[allow(clippy::too_many_arguments)]
async fn build_state(
    repo_root: &Path,
    // NF-29: a real, required, independent construction input, matching
    // `vault_config`/`task_tracker_url`'s own precedent for "this affects
    // what gets built, not just a field stored after the fact" — see the
    // real `search_index` construction below for why this can't be a
    // `git_clone_base_url`-style post-construction override instead
    // (the index is already opened, and its own cold-start backfill
    // already ran, well before `main()` would get a chance to swap it).
    search_index_dir: &Path,
    db_pool: sqlx::PgPool,
    event_producer: EventProducer,
    callback_base_url: String,
    hook_client_paths: internal_tls::HookClientPaths,
    identity_provider: Arc<PlatformIdentityProvider>,
    vault_config: secrets::VaultTransitConfig,
    task_tracker_url: String,
) -> AppState {
    let metadata: Arc<dyn MetadataRepository> = Arc::new(PostgresMetadataRepository::new(db_pool.clone()));
    let organizations: Arc<dyn OrganizationRepository> =
        Arc::new(PostgresOrganizationRepository::new(db_pool.clone()));
    let role_bindings: Arc<dyn RoleBindingRepository> =
        Arc::new(PostgresRoleBindingRepository::new(db_pool.clone()));
    let branch_protection: Arc<dyn BranchProtectionRepository> =
        Arc::new(PostgresBranchProtectionRepository::new(db_pool.clone()));
    let repo_stars: Arc<dyn RepoStarRepository> = Arc::new(PostgresRepoStarRepository::new(db_pool.clone()));
    let mirrors: Arc<dyn MirrorRepository> = Arc::new(PostgresMirrorRepository::new(db_pool.clone()));
    let merge_requests: Arc<dyn MergeRequestRepository> = Arc::new(PostgresMergeRequestRepository::new(db_pool.clone()));
    let mr_reviews: Arc<dyn MrReviewRepository> = Arc::new(PostgresMrReviewRepository::new(db_pool.clone()));
    let releases: Arc<dyn ReleaseRepository> = Arc::new(PostgresReleaseRepository::new(db_pool.clone()));
    let commit_index: Arc<dyn CommitIndexRepository> = Arc::new(PostgresCommitIndexRepository::new(db_pool.clone()));
    let check_runs: Arc<dyn CheckRunRepository> = Arc::new(PostgresCheckRunRepository::new(db_pool.clone()));
    let commit_comments: Arc<dyn CommitCommentRepository> = Arc::new(PostgresCommitCommentRepository::new(db_pool.clone()));
    let task_references: Arc<dyn TaskReferenceRepository> = Arc::new(PostgresTaskReferenceRepository::new(db_pool.clone()));
    let task_tracker: Arc<dyn TaskTrackerConnector> = Arc::new(HttpTaskTrackerConnector::new(task_tracker_url));
    // P1-5. The authorizer is handed the same trait objects the handlers
    // use, not its own pool — one view of the policy store, and the
    // ephemeral-DB test harness gets authorization over the same database
    // its fixtures write to, for free.
    let authorizer = Arc::new(
        auth::authz::CasbinAuthorizer::new(role_bindings.clone(), metadata.clone(), organizations.clone())
            .await
            .expect("failed to build the authorization engine"),
    );
    // NF-26: real dev defaults, needing no `cfg`/I/O to construct (matches
    // `test_vault_config`/`test_task_tracker_url`'s own "no test-specific
    // override needed" reasoning) -- `main()` overrides this with the real
    // config-derived client afterward, the same "narrow, explicit override
    // after construction" shape `git_clone_base_url`/`strict_org_scoping`
    // already use, since `build_state` itself deliberately takes no
    // `AppConfig` (see this function's own doc).
    let keycloak = Arc::new(auth::keycloak_admin::KeycloakAdminClient::new(
        "http://127.0.0.1:8081".to_string(),
        "platform".to_string(),
        "platform-server".to_string(),
        "platform-server-secret".to_string(),
    ));
    // P1-11: the audit sink is the real Kafka-backed implementation
    // (`secrets_audit::KafkaAuditSink`), wrapping the same `EventProducer`
    // every other domain event goes through — cloned, not moved, since
    // `event_producer` is also stored on `AppState` below for the outbox
    // relay.
    let secret_store: Arc<dyn secrets::SecretStore> = Arc::new(secrets::KmsEnvelopeSecretStore::new(
        db_pool.clone(),
        vault_config,
        Arc::new(secrets_audit::KafkaAuditSink::new(event_producer.clone())),
    ));
    // NF-34: real dev MinIO default, same "no cfg/I/O to construct, only
    // `main()`'s real boot path overrides it" shape `keycloak` above
    // already uses -- `OpenDalBlobStore::new` only builds an
    // `opendal::Operator` handle, no I/O of its own (this state.rs's own
    // field doc has the fuller reasoning).
    let blob_store: Arc<dyn storage::BlobStore> = Arc::new(
        storage::OpenDalBlobStore::new(&storage::BlobStoreConfig::S3(storage::S3Config {
            bucket: "blobtest".to_string(),
            endpoint: "http://127.0.0.1:9000".to_string(),
            region: "us-east-1".to_string(),
            access_key_id: "platform".to_string(),
            secret_access_key: "platform123".to_string(),
        }))
        .expect("failed to construct the default dev blob store"),
    );
    let lfs: Arc<dyn metadata::LfsObjectMetaRepository> = Arc::new(metadata::PostgresLfsObjectMetaRepository::new(db_pool.clone()));
    let external_issues: Arc<dyn metadata::ExternalIssueRepository> = Arc::new(metadata::PostgresExternalIssueRepository::new(db_pool.clone()));
    // P3-5 / NF-29: real, on-disk, at `search_index_dir` -- **not** a path
    // under `repo_root`. `repo_root` is routinely *shared* across multiple
    // simulated (or, in a real deployment, real) nodes (`shared_fs_repo_root`'s
    // own multi-node chaos tests, and the cluster's own shared-filesystem
    // model, `ARCHITECTURE.md` §4.3) -- a `repo_root`-relative on-disk
    // tantivy index would mean a second node's `IndexWriter` fails outright
    // with `Error::FileAlreadyExists` the moment it opens the same
    // directory a first node already holds tantivy's own write lock on
    // (confirmed against `tantivy::indexer::index_writer`'s own doc before
    // writing this). The correct shape for a per-node structure under a
    // "no sticky routing" cluster model isn't shared storage at all: each
    // node needs its *own*, independently-replicated full copy so any
    // node can answer any query — exactly `policy_relay`'s own in-memory,
    // per-node authorization cache (see that module's own doc: "a shared
    // group id would mean only *one* node ever [updates], leaving every
    // other node['s copy] silently stale"). `search_indexer.rs` mirrors
    // that: a per-node Kafka `group.id`, `auto.offset.reset = "latest"` --
    // see that module's own doc for why "earliest" was tried first and
    // reverted (a fresh per-node group id has no prior committed offset,
    // so it would replay this broker's *entire* real historical backlog
    // on every boot, confirmed to hang a test outright). This index is
    // therefore only current from each node's own boot time forward, not
    // a full historical rebuild -- a real, named scope limit, not a
    // silently accepted one -- **closed for real below**:
    // `search_indexer::backfill_from_commit_index` walks `commit_index`
    // (P2-6's own persistent read-model) in full immediately after
    // construction, before `spawn_consumer` (in `main()`) ever starts
    // consuming new events, so this node's index is complete from its
    // very first query rather than only current from boot time forward.
    // Found live, the hard way, against the running demo server: a
    // restart for an unrelated fix left a search for a common
    // commit-message word turning up only the handful of commits pushed
    // since that restart.
    //
    // NF-29: `open_or_create(search_index_dir)`, not `create_in_ram()` --
    // `new_features.md` §2's own real measured RSS finding named the
    // in-RAM index as "metadata-sized today ... but a real, separate
    // [growth] problem" once repo count scales, and code search (a
    // deliberately deferred future scope, `crates/search`'s own module
    // doc) can't be built on an index that vanishes every restart either.
    // `open_or_create` already existed, already tested, just never wired
    // into the real startup path -- `search_index_dir` above is what
    // makes wiring it in here safe against the shared-`repo_root`
    // collision the in-RAM choice was originally made to dodge.
    let search_index = Arc::new(
        search::CommitSearchIndex::open_or_create(search_index_dir)
            .expect("failed to open/create the on-disk commit search index"),
    );
    let backfilled = search_indexer::backfill_from_commit_index(commit_index.as_ref(), &search_index)
        .await
        .expect("failed to backfill the search index from commit_index");
    tracing::info!(commits = backfilled, "search index backfilled from commit_index");
    // NF-35: `search_index`'s sibling, a separate on-disk tantivy `Index`
    // in its own subdirectory -- two independent `Index`es can't share
    // one directory (each opens its own writer lock). Construction here
    // is just `open_or_create` (cheap, matches `search_index` above); the
    // real, potentially large backfill walk is `main()`'s job to
    // `tokio::spawn` (not `.await`) -- see `code_search_indexer`'s own
    // module doc for why this one deliberately must not block startup
    // the way the commit backfill just above does.
    let file_content_index = Arc::new(
        search::FileContentIndex::open_or_create(&search_index_dir.join("file-content"))
            .expect("failed to open/create the on-disk file-content search index"),
    );
    // P4-2: one `WasmHost` (Engine + empty Linker) per process, matching
    // `search_index`'s own "construction cost isn't per-request" reasoning.
    let wasm_host = Arc::new(plugin::WasmHost::new().expect("failed to construct the WASM plugin host"));
    // Phase 7, 7B: cheap to construct (just holds a `PgPool` clone, same
    // as `search_index`/`wasm_host`'s own "not per-request state" shape).
    let code_intel = Arc::new(intelligence::CodeIntelIndex::new(db_pool.clone()));
    // Phase 7, 7D: same "cheap to construct, not per-request state"
    // reasoning as `code_intel` above -- clones of the same four trait
    // objects `AppState` holds directly, plus a `PgPool` clone for its
    // own `decision_record` reads/writes.
    let rationale_graph =
        Arc::new(intelligence::RationaleGraph::new(db_pool.clone(), commit_index.clone(), merge_requests.clone(), mr_reviews.clone(), task_references.clone()));
    // Phase 7, 7C: one real ONNX session per *process*, not per
    // `build_state` call -- found the hard way. `apps/server`'s own test
    // suite calls `build_state` once per test (~190 of them), and an
    // early cut that constructed a fresh `FastEmbedEmbedder` every time
    // meant ~190 concurrent processes all hitting the same on-disk
    // `hf-hub` cache (lock files included) at once under `cargo test`'s
    // real parallelism -- confirmed by hand: intermittent "Failed to
    // retrieve onnx/model.onnx" failures that a single retry didn't
    // reproduce identically, the signature of real contention, not a
    // logic bug. `shared_embedder` loads once, on first call, and every
    // later call (test or real boot) gets a clone of the same `Arc` --
    // also just the correct shape for a real server regardless: the
    // model itself never changes per request.
    //
    // NF-27: `LazyEmbedder`, not `shared_embedder()` directly -- this
    // used to force the real ~200MB ONNX load unconditionally, on every
    // `build_state` call (test or real), since `shared_embedder()`'s own
    // `OnceLock` laziness only stops it from loading *twice*, not from
    // loading at all. `LazyEmbedder` defers that to the first real
    // `.embed()` call, so the ~250 test call sites that never call it pay
    // nothing, and a real deployment with `intelligence_enabled = false`
    // (see `main()`'s own gate on `semantic_indexer::spawn_consumer`
    // below) never triggers it in the background either.
    let embedder: Arc<dyn intelligence::Embedder> = Arc::new(LazyEmbedder);
    let vector_index = Arc::new(intelligence::PgVectorIndex::new(db_pool.clone()));
    let architecture = Arc::new(architecture::ArchitectureStore::new(db_pool.clone()));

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
        repo_stars,
        mirrors,
        merge_requests,
        mr_reviews,
        releases,
        commit_index,
        check_runs,
        commit_comments,
        task_references,
        task_tracker,
        mcp_gateway_enabled: Arc::new(std::sync::atomic::AtomicBool::new(true)),
        authorizer,
        keycloak,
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
        secret_store,
        search_index,
        file_content_index,
        // Same default `config::AppConfig::default()` uses -- the real
        // entry point overrides this from `cfg` below, alongside every
        // other narrow config-driven `AppState` field; test call sites
        // (this function's ~40) never need a different value.
        code_search_batch_bytes: 8 * 1024 * 1024,
        wasm_host,
        http_client: reqwest::Client::new(),
        code_intel,
        rationale_graph,
        embedder,
        vector_index,
        architecture,
        // Real defaults, matching `config::AppConfig::default()` -- see
        // this function's own doc for why it's these two, not threaded
        // through as parameters.
        git_clone_base_url: "http://127.0.0.1:8080".to_string(),
        kata_runtime_class: None,
        validation_image_allowlist: Vec::new(),
        region_role: state::RegionRole::Primary,
        primary_base_url: None,
        blob_store,
        lfs,
        external_issues,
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

/// NF-34: real backend selection from `AppConfig::blob_store_*`, matching
/// `RegionRole::parse`'s own "free text, parsed once, an unrecognized
/// value is a real loud startup failure" convention.
fn blob_store_config_from(cfg: &AppConfig) -> storage::BlobStoreConfig {
    match cfg.blob_store_backend.as_str() {
        "s3" => storage::BlobStoreConfig::S3(storage::S3Config {
            bucket: cfg.blob_store_s3_bucket.clone(),
            endpoint: cfg.blob_store_s3_endpoint.clone(),
            region: cfg.blob_store_s3_region.clone(),
            access_key_id: cfg.blob_store_s3_access_key_id.clone(),
            secret_access_key: cfg.blob_store_s3_secret_access_key.clone(),
        }),
        "fs" => storage::BlobStoreConfig::Fs { root: cfg.blob_store_fs_root.clone() },
        other => panic!("invalid APP_BLOB_STORE_BACKEND {other:?} (expected \"s3\" or \"fs\")"),
    }
}

#[tokio::main]
async fn main() {
    // Phase 7, 7F: `kube`'s own `rustls-tls` transport (used by
    // `validate_proposed_change`) panics ("Could not automatically
    // determine the process-level CryptoProvider") unless a process-wide
    // default is installed first -- found live, the hard way, against
    // this project's own real demo server: every other `rustls` use in
    // this binary (`internal_tls.rs`/`server_tls.rs`) only ever
    // constructs its own *local* provider instance for one specific TLS
    // config, never the global default `kube`'s own transport needs.
    // `ring`, matching that same existing choice, installed once, here,
    // before anything in this binary could possibly need it.
    let _ = rustls::crypto::ring::default_provider().install_default();
    let cfg = AppConfig::load().expect("failed to load config");
    // Kept alive for the process's whole lifetime by staying bound in
    // `main()`'s own top-level scope — main() itself never returns until
    // the process exits, so this is exactly the right lifetime. Dropping
    // it early would tear down the tracer/logger providers and silently
    // stop OTLP export.
    let _tracing_guards = init_tracing(&cfg);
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
    //
    // A std listener, not tokio's directly (unlike before `tls_enabled`
    // existed): `axum_server::tls_rustls::from_tcp_rustls` (the TLS path
    // below) wants a `std::net::TcpListener`, the same shape the SSH
    // listener already binds with; the plain-HTTP path converts it with
    // `tokio::net::TcpListener::from_std` instead of binding twice.
    let std_listener = std::net::TcpListener::bind(&cfg.bind_addr).unwrap_or_else(|e| panic!("failed to bind {}: {e}", cfg.bind_addr));
    std_listener.set_nonblocking(true).expect("failed to set the main listener non-blocking");
    let bound_addr = std_listener.local_addr().unwrap();
    tracing::info!(addr = %bound_addr, tls = cfg.tls_enabled, "listening");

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

    let search_index_dir = PathBuf::from(&cfg.search_index_dir);
    let mut state = build_state(
        &repo_root,
        &search_index_dir,
        db_pool,
        event_producer,
        format!("https://{internal_addr}"),
        hook_tls.client_paths.clone(),
        identity_provider,
        secrets::VaultTransitConfig {
            addr: cfg.vault_addr.clone(),
            token: cfg.vault_token.clone(),
            key_name: cfg.vault_transit_key_name.clone(),
        },
        cfg.task_tracker_url.clone(),
    ).await;
    // Phase 7, 7F: `build_state` itself takes no `AppConfig` (every one
    // of its ~26 test call sites would need updating for two fields only
    // the real production boot path actually needs to override) --
    // `build_state` sets sensible defaults, and only the real entry
    // point overrides them from the real config, the same "narrow,
    // explicit override after construction" shape as any other
    // config-driven field this deliberately unparameterized function
    // doesn't take.
    state.git_clone_base_url = cfg.git_clone_base_url.clone();
    state.kata_runtime_class = cfg.kata_runtime_class.clone();
    // NF-1 (`tasks/new_features_plan.md`): comma-separated, matching
    // `region_role`'s own free-text-parsed-once convention; empty
    // segments dropped so a trailing comma or stray whitespace doesn't
    // become a real (and confusing) empty-string "allowed image".
    state.validation_image_allowlist =
        cfg.validation_image_allowlist.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect();
    state.code_search_batch_bytes = cfg.code_search_batch_bytes;
    // Phase 5, P5-4: a real, loud startup failure for a genuinely
    // misconfigured node -- an unrecognized `region_role` string, or
    // `read_replica` with no `primary_base_url` to forward writes to
    // (the one thing that field exists for) -- rather than silently
    // booting as an accidental primary or a read-replica that can never
    // forward anything.
    state.region_role = state::RegionRole::parse(&cfg.region_role).expect("invalid APP_REGION_ROLE");
    if state.region_role == state::RegionRole::ReadReplica && cfg.primary_base_url.is_none() {
        panic!("APP_REGION_ROLE=read_replica requires APP_PRIMARY_BASE_URL to be set");
    }
    state.primary_base_url = cfg.primary_base_url.clone();
    // NF-34: same "narrow, explicit override after construction" shape --
    // `build_state` hardcodes the real dev MinIO default (`state.rs`'s
    // own field doc), only the real entry point rebuilds it from the
    // real, possibly-production `AppConfig::blob_store_*` fields.
    state.blob_store = Arc::new(
        storage::OpenDalBlobStore::new(&blob_store_config_from(&cfg)).expect("failed to construct the configured blob store"),
    );
    // NF-12: same "narrow, explicit override after construction" shape --
    // `authorizer` is an `Arc<dyn Authorizer>`, not a plain field, so the
    // override goes through the trait method `set_strict_org_scoping`
    // rather than field assignment, but it's still applied here, once,
    // right alongside every other config-driven `AppState` override.
    state.authorizer.set_strict_org_scoping(cfg.strict_org_scoping);
    // NF-26: same "narrow, explicit override after construction" shape --
    // `build_state`'s ~40 test call sites never need a real
    // `KeycloakAdminClient` (none of them exercise a team-scoped binding),
    // so only the real entry point wires one in, real-config-derived. The
    // *same* `Arc` goes to both `AppState.keycloak` (what `GET /users`
    // reads) and the authorizer (what team-binding expansion reads) --
    // one token cache, not two.
    state.keycloak = Arc::new(auth::keycloak_admin::KeycloakAdminClient::new(
        cfg.keycloak_base_url.clone(),
        cfg.keycloak_realm.clone(),
        cfg.keycloak_admin_client_id.clone(),
        cfg.keycloak_admin_client_secret.clone(),
    ));
    state.authorizer.set_keycloak_admin_client(state.keycloak.clone()).await;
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
    // P1-13: mirrors every domain event onto `audit_event`. One
    // process-lifetime task, same shape as the two consumers above.
    audit::spawn_consumer(&cfg.kafka_brokers, state.db_pool.clone(), "audit-service");
    // P1-14: delivers signed webhooks on RepositoryUpdated. NF-13:
    // `state.http_client`, not a fresh `reqwest::Client::new()` here --
    // shared with the on-demand redeliver handler (`webhooks::redeliver_delivery`)
    // so a manual redelivery reuses the same connection pool the
    // background consumer already warmed up.
    webhooks::spawn_consumer(
        &cfg.kafka_brokers,
        state.db_pool.clone(),
        state.secret_store.clone(),
        state.wasm_host.clone(),
        state.http_client.clone(),
        "webhook-notifier",
    );
    // P2-6: walks new commits via GitBackend on every RepositoryUpdated,
    // writing the commit_index/branch_metadata read-model. Fourth real
    // dlq::run_with_dlq adopter, same "process-lifetime task" shape as
    // the three consumers above.
    indexer::spawn_consumer(
        &cfg.kafka_brokers,
        indexer::IndexerDeps {
            git_backend: state.git_backend.clone(),
            commit_index: state.commit_index.clone(),
            metadata: state.metadata.clone(),
            task_references: state.task_references.clone(),
            task_tracker: state.task_tracker.clone(),
        },
    );
    // Phase 8, 8a-5: `architecture.yaml` import on push -- its own
    // consumer (own `group.id`, own DLQ topic), not a step riding
    // `indexer`'s own pass; see `architecture_import`'s own module doc
    // for why.
    architecture_import::spawn_consumer(
        &cfg.kafka_brokers,
        architecture_import::ArchitectureImportDeps {
            git_backend: state.git_backend.clone(),
            metadata: state.metadata.clone(),
            store: (*state.architecture).clone(),
        },
    );
    // Phase 8, 8d-4d: `architecture/conformance`'s own push trigger, own
    // consumer (own `group.id`, own DLQ topic) -- see
    // `architecture_conformance_trigger`'s own module doc for why it
    // reacts to any branch, not just the default one, and for the
    // "bound repo + a real audience" filter that keeps it from
    // publishing a check run on every push to every repository on the
    // platform.
    architecture_conformance_trigger::spawn_consumer(
        &cfg.kafka_brokers,
        state.db_pool.clone(),
        architecture_conformance::ConformanceDeps {
            git_backend: state.git_backend.clone(),
            metadata: state.metadata.clone(),
            architecture: state.architecture.clone(),
            code_intel: state.code_intel.clone(),
            check_runs: state.check_runs.clone(),
        },
        state.merge_requests.clone(),
    );
    // Phase 8, 8d-4e: `architecture/conformance`'s own two remaining
    // triggers -- a periodic sweep (catches drift a push never
    // announces: an inventory edit, a SCIP reindex) and the debounce
    // flush that actually runs whatever `architecture_conformance_trigger`
    // marked dirty above. Both share `lease::ARCH_CONFORMANCE`, so a
    // sweep tick and a debounce flush racing the same repository can
    // never both do the real work (`3-C9`). Ten minutes for the sweep --
    // a real, conservative "catch drift" cadence, the same reasoning
    // `gc::spawn_scheduler`'s own hourly default gives for its own
    // interval; three seconds for the debounce flush, comfortably more
    // frequent than a human would ever notice as "slow," while still
    // giving `architecture_conformance_scheduler::COALESCE_WINDOW` (two
    // seconds) room to actually coalesce a real push burst.
    let conformance_scheduler_deps = architecture_conformance::ConformanceDeps {
        git_backend: state.git_backend.clone(),
        metadata: state.metadata.clone(),
        architecture: state.architecture.clone(),
        code_intel: state.code_intel.clone(),
        check_runs: state.check_runs.clone(),
    };
    architecture_conformance_scheduler::spawn_scheduler(state.db_pool.clone(), conformance_scheduler_deps.clone(), state.node_id.clone(), std::time::Duration::from_secs(600));
    architecture_conformance_scheduler::spawn_debounce_flusher(state.db_pool.clone(), conformance_scheduler_deps, state.node_id.clone(), std::time::Duration::from_secs(3));
    // P3-3: periodic repository maintenance (real `git gc`, deduped
    // across nodes via the `lease::GC` job kind). Hourly is a real,
    // conservative default for routine maintenance -- see `gc.rs`'s own
    // module doc for why this stays a flat sweep for this phase.
    gc::spawn_scheduler(
        state.db_pool.clone(),
        state.git_backend.clone(),
        state.metadata.clone(),
        state.node_id.clone(),
        std::time::Duration::from_secs(3600),
    );
    // P3-7: periodic pull-mirror sync (real `git fetch`, deduped across
    // nodes via `lease::mirror_job_kind`). Five minutes is a real,
    // conservative default -- see `mirror_scheduler.rs`'s own module doc
    // for why this stays a flat sweep, not per-mirror cron scheduling,
    // for this phase.
    mirror_scheduler::spawn_scheduler(
        state.db_pool.clone(),
        state.git_backend.clone(),
        state.mirrors.clone(),
        state.secret_store.clone(),
        state.node_id.clone(),
        std::time::Duration::from_secs(300),
    );
    // Phase 5, P5-3: push-mirror sync, real `RepositoryUpdated`-driven
    // (not a periodic sweep) `git push` to every configured push-mirror
    // remote -- `mirror_scheduler.rs`'s own module doc named this as
    // real future scope since P3-T7; closed here.
    push_mirror_indexer::spawn_consumer(
        &cfg.kafka_brokers,
        push_mirror_indexer::PRODUCTION_GROUP_ID,
        state.git_backend.clone(),
        state.mirrors.clone(),
        state.secret_store.clone(),
    );
    // P3-4: cluster membership -- this node self-registers into
    // `cluster_node` and renews its heartbeat for as long as this process
    // runs. See `cluster_membership`'s own module doc for what "membership"
    // means here and why a killed node is detected purely via staleness.
    cluster_membership::spawn_heartbeat(
        state.db_pool.clone(),
        state.node_id.clone(),
        cluster_membership::HEARTBEAT_INTERVAL,
    );
    // P3-5: independently replays the full RepositoryUpdated history into
    // this node's own in-memory search index -- see `search_indexer.rs`'s
    // own module doc and `search_index`'s own construction comment above
    // for why this is per-node, not shared/deduped like `indexer`'s own
    // consumer.
    search_indexer::spawn_consumer(&cfg.kafka_brokers, &state.node_id, state.git_backend.clone(), state.search_index.clone());
    // NF-35: `search_indexer`'s file-content sibling -- same per-node
    // `group.id`/`"latest"`-offset reasoning, diffing each push instead
    // of walking its commit list (`code_search_indexer`'s own module
    // doc). The cold-start backfill is spawned separately, right below,
    // deliberately not awaited -- it must not delay the server from
    // serving `/healthz`/every other route.
    code_search_indexer::spawn_consumer(&cfg.kafka_brokers, &state.node_id, state.git_backend.clone(), state.file_content_index.clone(), state.code_search_batch_bytes);
    tokio::spawn(code_search_indexer::backfill_all_repositories(
        state.metadata.clone(),
        state.git_backend.clone(),
        state.file_content_index.clone(),
        state.code_search_batch_bytes,
    ));
    // Phase 7, 7C: shared group.id (not per-node) -- see this module's
    // own doc for why, unlike `search_indexer`'s in-memory index,
    // `commit_embedding` is real, shared Postgres.
    //
    // NF-27: gated on `intelligence_enabled` -- this consumer is the one
    // thing that would otherwise call `.embed()` automatically off the
    // back of ordinary push traffic, forcing `LazyEmbedder`'s real
    // ~200MB ONNX load the moment any repo was pushed to, even on a
    // deployment that opted out. Disabled, this real background task
    // simply never runs -- semantic search over already-indexed history
    // still works if any exists, but nothing new gets embedded.
    if cfg.intelligence_enabled {
        semantic_indexer::spawn_consumer(&cfg.kafka_brokers, state.git_backend.clone(), state.embedder.clone(), state.vector_index.clone());
    } else {
        tracing::info!("intelligence layer disabled (APP_INTELLIGENCE_ENABLED=false): semantic_indexer consumer not started, embedding model will not load");
    }
    // NF-24: automatic `validate_proposed_change` triggering on a real
    // `merge-request-opened`/`-updated` event, driven by a repo-supplied
    // `.platform/verify.yaml` -- shares the exact same `AgentGateway`
    // construction the `/mcp` route below uses, so this consumer's own
    // job-running call goes through the identical image-allowlist
    // enforcement, not a second one. See `verify_trigger.rs`'s own
    // module doc for the trigger-identity and target-vs-source trust
    // boundary decisions.
    verify_trigger::spawn_consumer(
        &cfg.kafka_brokers,
        "verify-trigger",
        state.git_backend.clone(),
        state.merge_requests.clone(),
        state.check_runs.clone(),
        agentgw::AgentGateway::new(
            state.db_pool.clone(),
            state.authorizer.clone(),
            state.metadata.clone(),
            state.git_backend.clone(),
            state.search_index.clone(),
            state.merge_requests.clone(),
            state.mr_reviews.clone(),
            state.commit_comments.clone(),
            state.code_intel.clone(),
            state.rationale_graph.clone(),
            state.embedder.clone(),
            state.vector_index.clone(),
            state.organizations.clone(),
            state.git_clone_base_url.clone(),
            state.kata_runtime_class.clone(),
            state.task_references.clone(),
            state.task_tracker.clone(),
            state.validation_image_allowlist.clone(),
            state.check_runs.clone(),
            Arc::new(mcp_audit::KafkaMcpAuditPublisher::new(state.db_pool.clone())),
            state.mcp_gateway_enabled.clone(),
        ),
    );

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

    // P3-6: the second real git transport, alongside the Smart HTTP
    // listener above — its own port, its own `russh` server, sharing
    // nothing with the HTTP listener but `state` itself (identity
    // provider, authorizer, lease, storage, hook callback URLs).
    let ssh_host_key = ssh_server::load_or_generate_host_key(Path::new(&cfg.ssh_host_key_path));
    let ssh_config = ssh_server::build_config(ssh_host_key);
    let ssh_std_listener = std::net::TcpListener::bind(&cfg.ssh_bind_addr)
        .unwrap_or_else(|e| panic!("failed to bind the SSH listener at {}: {e}", cfg.ssh_bind_addr));
    ssh_std_listener.set_nonblocking(true).expect("failed to set the SSH listener non-blocking");
    let ssh_addr = ssh_std_listener.local_addr().unwrap();
    tracing::info!(addr = %ssh_addr, "SSH git transport listening");
    let ssh_tokio_listener =
        tokio::net::TcpListener::from_std(ssh_std_listener).expect("failed to adopt the SSH listener into tokio");
    let mut ssh_server_instance = ssh_server::SshServer::new(state.clone());
    tokio::spawn(async move {
        use russh::server::Server as _;
        if let Err(e) = ssh_server_instance.run_on_socket(ssh_config, &ssh_tokio_listener).await {
            tracing::error!(error = %e, "SSH server error");
        }
    });

    if cfg.tls_enabled {
        let tls_config = server_tls::load_or_generate(Path::new(&cfg.tls_cert_path), Path::new(&cfg.tls_key_path));
        let server = axum_server::tls_rustls::from_tcp_rustls(std_listener, axum_server::tls_rustls::RustlsConfig::from_config(tls_config))
            .unwrap_or_else(|e| panic!("failed to build the main listener's TLS server: {e}"));
        server.serve(build_app(state).into_make_service()).await.expect("server error");
    } else {
        let tokio_listener = tokio::net::TcpListener::from_std(std_listener).expect("failed to adopt the main listener into tokio");
        axum::serve(tokio_listener, build_app(state)).await.expect("server error");
    }
}

/// Builds the app's route table, separate from binding/serving, so it can
/// be exercised in tests via `tower::ServiceExt::oneshot` (or a real bound
/// socket + real `git` CLI, for the Smart HTTP tests) without depending on
/// `main()`.
fn build_app(state: AppState) -> Router {
    // Phase 5, P5-4: captured before `state` is moved into `.with_state`
    // below -- the region-forwarding layer needs these two plain,
    // `Clone`-cheap values, not full `State<AppState>` extraction, so it
    // can be added as a plain `middleware::from_fn` closure regardless
    // of where `.with_state` lands in the layer chain.
    let region_role = state.region_role;
    let primary_base_url = state.primary_base_url.clone();
    let region_forwarding_client = reqwest::Client::new();
    Router::new()
        .route("/healthz", get(healthz))
        // UI-1a: repo listing + content browse (`repos::list_repos`, `browse.rs`).
        .route("/repos", get(repos::list_repos).post(repos::create_repo))
        // NF-33: import via mirror-then-detach (`repos::import_repo`) --
        // a real static route, not `/repos/{id}`-shaped, so it needs its
        // own registration rather than fitting under an existing one.
        .route("/repos/import", post(repos::import_repo))
        // NF-9/NF-9b: visibility + archive state (`repos::patch_repo`).
        // NF-37: real deletion, refuse-rather-than-corrupt (`repos::delete_repo`).
        .route("/repos/{id}", axum::routing::patch(repos::patch_repo).delete(repos::delete_repo))
        .route("/repos/{id}/fork", post(repos::fork_repo))
        .route("/repos/{id}/tree", get(browse::get_tree))
        .route("/repos/{id}/blob", get(browse::get_blob))
        .route("/repos/{id}/blob/raw", get(browse::get_blob_raw))
        // UI-2a: commit history, ref listing, blame (`history.rs`).
        .route("/repos/{id}/commits", get(history::get_commits))
        .route("/repos/{id}/refs", get(history::get_refs))
        .route("/repos/{id}/blame", get(history::get_blame))
        // UI-2d: a single commit's own real diff (`history::get_commit_diff`).
        .route("/repos/{id}/commits/{sha}/diff", get(history::get_commit_diff))
        // P1-7: branch protection admin API (`branch_protection.rs`).
        .route(
            "/repos/{id}/branch-protection",
            get(branch_protection::list_rules).post(branch_protection::create_rule),
        )
        .route("/repos/{id}/branch-protection/{rule_id}", axum::routing::delete(branch_protection::delete_rule))
        // Backlog item 6: org-level branch-protection defaults, inherited
        // down the org tree unless a repository declares its own rule for
        // the identical pattern (`branch_protection.rs`'s own module doc).
        .route(
            "/orgs/{id}/branch-protection-defaults",
            get(branch_protection::list_org_defaults).post(branch_protection::create_org_default),
        )
        .route(
            "/orgs/{id}/branch-protection-defaults/{rule_id}",
            axum::routing::delete(branch_protection::delete_org_default),
        )
        // NF-16: branch management (`branches.rs`) -- create/delete route
        // through the exact same `branch_protection::evaluate_ref_updates`
        // (NF-14) a real `git push` does.
        .route("/repos/{id}/branches", get(branches::list_branches).post(branches::create_branch))
        .route("/repos/{id}/branches/{name}", axum::routing::delete(branches::delete_branch))
        // Backlog item 8: tag creation (`releases.rs`), reusing
        // `create_branch`'s own ref-update pattern against `refs/tags/*`.
        .route("/repos/{id}/tags", post(releases::create_tag))
        // Backlog item 8: releases + artifact attachment (`releases.rs`).
        .route("/repos/{id}/releases", get(releases::list_releases).post(releases::create_release))
        .route(
            "/repos/{id}/releases/{release_id}",
            get(releases::get_release).patch(releases::patch_release).delete(releases::delete_release),
        )
        .route("/repos/{id}/releases/{release_id}/assets", post(releases::create_asset))
        .route(
            "/repos/{id}/releases/{release_id}/assets/{asset_id}/verify",
            post(releases::verify_asset),
        )
        .route(
            "/repos/{id}/releases/{release_id}/assets/{asset_id}/download",
            get(releases::download_asset),
        )
        .route(
            "/repos/{id}/releases/{release_id}/assets/{asset_id}",
            axum::routing::delete(releases::delete_asset),
        )
        // P3-7: pull-mirror config admin API (`mirrors.rs`).
        // Backlog item 2: the "about this repository" sidebar API.
        .route("/repos/{id}/stats", get(repo_stats::get_repo_stats))
        .route("/repos/{id}/star", post(repo_stats::star_repo).delete(repo_stats::unstar_repo))
        .route("/repos/{id}/mirrors", get(mirrors::list_mirrors).post(mirrors::create_mirror))
        // NF-33: "detach" -- see `mirrors::delete_mirror`'s own doc.
        .route("/repos/{id}/mirrors/{mirror_id}", axum::routing::delete(mirrors::delete_mirror))
        // NF-39: GitLab issue/MR/comment metadata import (`gitlab_import.rs`)
        // -- deliberately its own route, not folded into `/repos/import`
        // (NF-33): an unrelated data source (GitLab's REST API, not a git
        // remote), see that module's own doc.
        .route("/repos/{id}/import/gitlab-metadata", post(gitlab_import::import_gitlab_metadata))
        // Phase 7, 7E: the Agent Gateway's own provenance ledger, over
        // REST (`agent_activity.rs`) — the same `agent_provenance` rows
        // `list_agent_activity` (MCP) reads, now visible from the web UI.
        .route("/repos/{id}/agent-activity", get(agent_activity::list_agent_activity))
        // NF-10: list + revoke, alongside the pre-existing create.
        .route("/pats", get(pats::list_pats).post(pats::create_pat))
        .route("/pats/{id}", axum::routing::delete(pats::revoke_pat))
        // P3-6: SSH public-key self-service (`ssh_keys.rs`).
        .route("/ssh-keys", get(ssh_keys::list_ssh_keys).post(ssh_keys::register_ssh_key))
        .route("/ssh-keys/{id}", axum::routing::delete(ssh_keys::revoke_ssh_key))
        // UI-3a: org-tree discovery entry point (`orgs::list_orgs`).
        .route("/orgs", get(orgs::list_orgs).post(orgs::create_org))
        .route("/orgs/{id}", get(orgs::get_org).patch(orgs::patch_org))
        .route("/orgs/{id}/descendants", get(orgs::list_descendants))
        .route("/orgs/{id}/ancestors", get(orgs::list_ancestors))
        .route("/orgs/{id}/move", post(orgs::move_org))
        // P1-5: how authorization is administered (`role_bindings.rs`).
        .route(
            "/orgs/{id}/role-bindings",
            get(role_bindings::list_bindings).post(role_bindings::create_binding),
        )
        .route("/orgs/{id}/role-bindings/{binding_id}", axum::routing::delete(role_bindings::delete_binding))
        // NF-25: the repo-scoped sibling (`repo_role_bindings.rs`).
        .route(
            "/repos/{id}/role-bindings",
            get(repo_role_bindings::list_bindings).post(repo_role_bindings::create_binding),
        )
        .route("/repos/{id}/role-bindings/{binding_id}", axum::routing::delete(repo_role_bindings::delete_binding))
        // UI-18: the resolved "who can reach this repo and why" view.
        .route("/repos/{id}/permissions", get(repo_role_bindings::list_permissions))
        // Phase 8, 8a-7: the stored architecture.yaml projection, three-tier read.
        .route("/repos/{id}/architecture", get(architecture_api::get_architecture))
        // Phase 8, 8b: web-editor write path, proposing a new architecture.yaml through a real MR.
        .route("/repos/{id}/architecture/edits", post(architecture_edit::propose_architecture_edit))
        // Real user feedback: environments[].sources[] editable from within the architecture page too.
        .route("/repos/{id}/architecture/sources/edit", post(architecture_edit::propose_source_edit))
        // P1-13: paginated audit-event query API (`audit.rs`).
        .route("/audit-events", get(audit::list_audit_events))
        // NF-20: real MCP tool enumeration over plain REST (`agent_tools.rs`).
        .route("/agent-tools", get(agent_tools::list_agent_tools))
        // NF-26: real Keycloak user lookup, for UI-17's user picker.
        .route("/users", get(users::list_users))
        // P1-14: webhook admin CRUD + delivery log (`webhooks.rs`).
        .route(
            "/repos/{id}/webhooks",
            get(webhooks::list_webhooks).post(webhooks::create_webhook),
        )
        .route(
            "/repos/{id}/webhooks/{webhook_id}",
            axum::routing::delete(webhooks::delete_webhook).patch(webhooks::patch_webhook),
        )
        // NF-13: secret rotation and redelivery (`webhooks.rs`).
        .route("/repos/{id}/webhooks/{webhook_id}/rotate-secret", post(webhooks::rotate_webhook_secret))
        .route("/repos/{id}/webhooks/{webhook_id}/deliveries", get(webhooks::list_deliveries))
        .route(
            "/repos/{id}/webhooks/{webhook_id}/deliveries/{delivery_id}/redeliver",
            post(webhooks::redeliver_delivery),
        )
        // P2-4: Merge Request lifecycle (`merge_requests.rs`).
        .route(
            "/repos/{id}/merge-requests",
            get(merge_requests::list_merge_requests).post(merge_requests::create_merge_request),
        )
        .route(
            "/repos/{id}/merge-requests/{mr_id}",
            get(merge_requests::get_merge_request).patch(merge_requests::update_merge_request),
        )
        .route("/repos/{id}/merge-requests/{mr_id}/close", post(merge_requests::close_merge_request))
        .route("/repos/{id}/merge-requests/{mr_id}/mark-ready", post(merge_requests::mark_ready))
        .route("/repos/{id}/merge-requests/{mr_id}/merge", post(merge_requests::merge_merge_request))
        // P2-5: reviews + CODEOWNERS routing (`merge_requests.rs`).
        .route(
            "/repos/{id}/merge-requests/{mr_id}/reviews",
            get(merge_requests::list_reviews).post(merge_requests::submit_review),
        )
        .route("/repos/{id}/merge-requests/{mr_id}/codeowners", get(merge_requests::get_codeowners_for_mr))
        // UI-4a: real diff content for an MR (`merge_requests::get_mr_diff`).
        .route("/repos/{id}/merge-requests/{mr_id}/diff", get(merge_requests::get_mr_diff))
        // UI-4d: the actual commit range an MR would add (`merge_requests::get_mr_commits`).
        .route("/repos/{id}/merge-requests/{mr_id}/commits", get(merge_requests::get_mr_commits))
        // UI-4f: every comment across the MR's own commit range, not just the current tip (`merge_requests::get_mr_comments`).
        .route("/repos/{id}/merge-requests/{mr_id}/comments", get(merge_requests::get_mr_comments))
        // P2-8: inbound Check Run API (`check_runs.rs`).
        .route(
            "/repos/{id}/commits/{sha}/check-runs",
            get(check_runs::list_check_runs).post(check_runs::report_check_run).patch(check_runs::report_check_run),
        )
        // Phase 8, 8d-3: inbound SCIP-index upload (`code_index.rs`) --
        // own `DefaultBodyLimit` override, same "not the git route's
        // inherited 512 MiB, its own much smaller one" reasoning that
        // route's own comment already documents, scoped to just this
        // method router via `MethodRouter::route_layer`, not the whole
        // outer `Router`.
        .route(
            "/repos/{id}/commits/{sha}/code-index",
            post(code_index::upload_code_index).route_layer(axum::extract::DefaultBodyLimit::max(code_index::MAX_COMPRESSED_BODY_BYTES)),
        )
        // P2-7: commit comments (`commit_comments.rs`) + task-reference
        // patterns and their per-commit matches (`task_references.rs`).
        .route(
            "/repos/{id}/commits/{sha}/comments",
            get(commit_comments::list_comments).post(commit_comments::create_comment),
        )
        .route("/repos/{id}/commits/{sha}/task-references", get(task_references::list_references))
        .route("/repos/{id}/task-references", get(task_references::search_by_reference_text))
        .route("/repos/{id}/commits/{sha}/rationale", get(rationale::get_rationale))
        .route(
            "/orgs/{id}/task-reference-patterns",
            get(task_references::list_patterns).post(task_references::create_pattern),
        )
        .route("/orgs/{id}/task-reference-patterns/{pattern_id}", axum::routing::delete(task_references::delete_pattern))
        // P3-4: real cluster membership, on demand (`cluster_membership.rs`).
        .route("/cluster/nodes", get(cluster_membership::list_nodes))
        // P3-5: commit search (`search_api.rs`).
        .route("/search/commits", get(search_api::search_commits))
        // NF-35: file-content search, `search_commits`'s sibling (`search_api.rs`).
        .route("/search/code", get(search_api::search_code))
        // 7A: the Agent Gateway MCP server (`crates/agentgw`) — a real
        // `tower::Service`, not an axum `Handler`, so it's mounted with
        // `route_service` rather than `get`/`post`. Its own auth (a PAT
        // Bearer token, read from the raw HTTP request inside the tool
        // handler) is independent of this router's `State<AppState>`
        // extractor, which is why the gateway is built directly from
        // `state`'s own fields here rather than needing state injected
        // per-request the way every other route above does.
        .route_service(
            "/mcp",
            agentgw::service(agentgw::AgentGateway::new(
                state.db_pool.clone(),
                state.authorizer.clone(),
                state.metadata.clone(),
                state.git_backend.clone(),
                state.search_index.clone(),
                state.merge_requests.clone(),
                state.mr_reviews.clone(),
                state.commit_comments.clone(),
                state.code_intel.clone(),
                state.rationale_graph.clone(),
                state.embedder.clone(),
                state.vector_index.clone(),
                state.organizations.clone(),
                state.git_clone_base_url.clone(),
                state.kata_runtime_class.clone(),
                state.task_references.clone(),
                state.task_tracker.clone(),
                state.validation_image_allowlist.clone(),
                state.check_runs.clone(),
                Arc::new(mcp_audit::KafkaMcpAuditPublisher::new(state.db_pool.clone())),
                state.mcp_gateway_enabled.clone(),
            )),
        )
        .route(
            "/{*path}",
            get(git_http::handler)
                .post(git_http::handler)
                // P4-3: found by hand while pushing a real, multi-megabyte
                // fixture -- `git_http::handler`'s own `body: Bytes`
                // extractor is subject to axum's *implicit* default body
                // limit (2 MiB, applied automatically, no opt-in needed)
                // unless overridden. Every push this whole codebase's own
                // test suite had exercised before was tiny enough that a
                // real-world-sized push had literally never been tried
                // against this route — a genuine git host rejecting any
                // push whose pack exceeds 2 MiB (a single modest binary
                // asset, easily) is a serious, previously-undiscovered
                // gap, not a hardening feature. 512 MiB, not unbounded:
                // `Bytes` buffers the *entire* body in memory before the
                // handler ever runs, so some real ceiling is still
                // deliberate DoS protection, not an oversight — 512 MiB
                // comfortably covers a real single push (matches PFIX-5's
                // own ~1 GiB+ bench-corpus scale for *history* depth, not
                // one push) while keeping a single request's worst-case
                // memory cost bounded and known.
                .route_layer(axum::extract::DefaultBodyLimit::max(512 * 1024 * 1024)),
        )
        .with_state(state)
        // Discovered for real (P0-6): an unhandled panic inside a handler
        // (jsonwebtoken's missing-CryptoProvider panic) silently killed
        // the connection ("Empty reply from server") instead of degrading
        // to a clean error. This converts any future handler panic into a
        // 500 response instead of a dropped connection.
        .layer(tower_http::catch_panic::CatchPanicLayer::new())
        // P3-4: one real span per HTTP request (method/path/status/latency),
        // outermost so it covers `CatchPanicLayer` too -- this is the only
        // thing `tracing_opentelemetry::layer()` (see `init_tracing`) ever
        // has to export as a span; without it, nothing in this codebase
        // creates a span around request handling at all (confirmed for
        // real: OTLP logs reached OpenObserve but zero `platform_server`
        // traces-type stream was ever created until this was added).
        //
        // `.level(Level::INFO)`: `TraceLayer::new_for_http()`'s own default
        // (`DefaultMakeSpan::new()`) creates the span at DEBUG -- below
        // `init_tracing`'s default `EnvFilter::new("info")`, so every layer
        // (including `tracing_opentelemetry::layer()`) silently drops it
        // before export. Confirmed for real: logs reached OpenObserve but
        // the traces stream stayed empty until this level was raised.
        .layer(
            tower_http::trace::TraceLayer::new_for_http()
                .make_span_with(tower_http::trace::DefaultMakeSpan::new().level(tracing::Level::INFO)),
        )
        // UI-1a: the Web UI is a browser SPA on its own dev-server origin
        // (e.g. Vite on :5173) calling this API on a different origin
        // (:8080) -- without CORS headers the browser blocks every
        // request before a handler ever sees it. `permissive()` (every
        // origin/method/header, no credentials) is a real, deliberately
        // dev-only scope limit, not an oversight: this API authenticates
        // via a Bearer header, never cookies, so `allow_credentials`
        // (the actually security-sensitive CORS knob) is never turned on
        // — but a real deployment still wants this locked to the UI's
        // own configured origin(s) rather than left permissive, tracked
        // as real follow-up scope in `tasks/ui-workstream-context.md`.
        .layer(tower_http::cors::CorsLayer::permissive())
        // Phase 5, P5-4: outermost, so a write reaches the primary
        // before any local handler (or the CORS/trace layers below,
        // which have nothing region-specific to do) ever sees it. A
        // no-op on any `Primary` node (`region_role != ReadReplica`
        // returns immediately) -- see `region_forwarding`'s own module
        // doc for the full reasoning.
        .layer(axum::middleware::from_fn(move |req: axum::extract::Request, next: axum::middleware::Next| {
            let region_role = region_role;
            let primary_base_url = primary_base_url.clone();
            let client = region_forwarding_client.clone();
            async move { region_forwarding::maybe_forward(region_role, primary_base_url, client, req, next).await }
        }))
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

/// Holds the OTLP providers alive for the process's whole lifetime — see
/// the call site's own comment for why a plain local binding in `main()`
/// is exactly the right lifetime. `None` fields (the `cfg.otlp_endpoint`
/// unset case) mean nothing to hold onto, and `Drop` is a no-op.
struct TracingGuards {
    _tracer_provider: Option<opentelemetry_sdk::trace::SdkTracerProvider>,
    _logger_provider: Option<opentelemetry_sdk::logs::SdkLoggerProvider>,
}

/// Stdout JSON logging (unchanged — every environment before P3-4 already
/// depends on it) plus, when `cfg.otlp_endpoint` is configured, real
/// OTLP/gRPC export of both logs and traces to OpenObserve
/// (`docker-compose.yml`'s `openobserve` service) — metrics deliberately
/// deferred, user's call 2026-08-13. `None` (the default) leaves this
/// function behaving exactly as it did before this task: opt-in
/// instrumentation, never a new hard runtime dependency.
///
/// **No incoming trace-context propagation (W3C `traceparent`) is wired
/// up** — nothing in this codebase currently extracts one from an
/// incoming request either, so there is no cross-service trace to
/// continue yet; every trace here starts fresh at this process's own
/// boundary. A real, scoped-but-deferred future addition, not an
/// oversight.
fn init_tracing(cfg: &AppConfig) -> TracingGuards {
    use opentelemetry::trace::TracerProvider as _;
    use opentelemetry_otlp::{LogExporter, SpanExporter, WithExportConfig, WithTonicConfig};
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::util::SubscriberInitExt;
    use tracing_subscriber::{fmt, EnvFilter, Layer};

    // `EnvFilter` isn't `Clone`, and each layer below needs its own —
    // built fresh per layer from the same env var, same effective
    // filtering as one shared instance would give.
    let make_filter = || EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));

    let fmt_layer = fmt::layer().json().with_filter(make_filter()).boxed();

    let Some(endpoint) = cfg.otlp_endpoint.clone() else {
        tracing_subscriber::registry().with(fmt_layer).init();
        return TracingGuards { _tracer_provider: None, _logger_provider: None };
    };

    let mut metadata = tonic::metadata::MetadataMap::new();
    let auth = base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        format!("{}:{}", cfg.otlp_auth_email, cfg.otlp_auth_password),
    );
    metadata.insert("authorization", format!("Basic {auth}").parse().expect("otlp auth header should be valid gRPC metadata"));
    metadata.insert(
        "organization",
        cfg.otlp_organization.parse().expect("otlp_organization should be valid gRPC metadata"),
    );
    metadata.insert(
        "stream-name",
        cfg.otlp_stream_name.parse().expect("otlp_stream_name should be valid gRPC metadata"),
    );

    let resource = opentelemetry_sdk::Resource::builder().with_service_name("platform-server").build();

    let span_exporter = SpanExporter::builder()
        .with_tonic()
        .with_endpoint(&endpoint)
        .with_timeout(std::time::Duration::from_secs(5))
        .with_metadata(metadata.clone())
        .build()
        .unwrap_or_else(|e| panic!("failed to build the OTLP span exporter for {endpoint}: {e}"));
    let tracer_provider =
        opentelemetry_sdk::trace::SdkTracerProvider::builder().with_batch_exporter(span_exporter).with_resource(resource.clone()).build();
    let tracer = tracer_provider.tracer("platform-server");

    let log_exporter = LogExporter::builder()
        .with_tonic()
        .with_endpoint(&endpoint)
        .with_timeout(std::time::Duration::from_secs(5))
        .with_metadata(metadata)
        .build()
        .unwrap_or_else(|e| panic!("failed to build the OTLP log exporter for {endpoint}: {e}"));
    let logger_provider = opentelemetry_sdk::logs::SdkLoggerProvider::builder().with_batch_exporter(log_exporter).with_resource(resource).build();

    let otel_trace_layer = tracing_opentelemetry::layer().with_tracer(tracer).with_filter(make_filter()).boxed();
    let otel_log_layer = opentelemetry_appender_tracing::layer::OpenTelemetryTracingBridge::new(&logger_provider)
        .with_filter(make_filter())
        .boxed();

    tracing_subscriber::registry().with(fmt_layer).with(otel_trace_layer).with(otel_log_layer).init();

    tracing::info!(endpoint = %endpoint, "OTLP export to OpenObserve enabled (traces + logs)");

    TracingGuards { _tracer_provider: Some(tracer_provider), _logger_provider: Some(logger_provider) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::RepositoryUpdated;
    use intelligence::VectorIndex as _;
    use storage::RepositoryStorage;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use base64::Engine as _;
    use common::RepoId;
    use rdkafka::Message;
    use std::time::{Duration, Instant};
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

    /// P1-11: every `build_state` call site needs a `VaultTransitConfig` —
    /// none of these tests exercise `SecretStore` directly (that's
    /// `crates/secrets`'s own test suite, against the same real dev-mode
    /// Vault), so this just points at the real dev Vault the same way
    /// every other test call site points at the real dev Postgres/Kafka,
    /// with no test-specific override needed.
    fn test_vault_config() -> secrets::VaultTransitConfig {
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
    fn test_task_tracker_url() -> String {
        "http://127.0.0.1:9300".to_string()
    }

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
    ///
    /// **NF-36 note, no companion "publicly readable" list needed.** Three
    /// of these routes (`get_tree`/`get_blob`/`get_blob_raw` in
    /// `browse.rs`) plus the git Smart HTTP wildcard route now tolerate a
    /// fully anonymous caller for a `public` repository — a real,
    /// deliberate exception to "every gated route rejects an
    /// unauthenticated request." The sweep below still passes unmodified
    /// for all of them: every entry is instantiated against a random,
    /// always-nonexistent repo id, and an anonymous request against a
    /// nonexistent-or-non-public repository still 401s (`authn::authenticate_or_anonymous`/
    /// `Authorizer::enforce_anonymous`'s own docs) — a credential-less
    /// request only ever succeeds against a real, existing, `public`
    /// repository, which this sweep's synthetic id can never be. The
    /// anonymous-success path itself is proven separately, by real,
    /// dedicated tests (`anonymous_git_clone_is_rejected_for_a_private_repo_and_succeeds_once_it_is_made_public`,
    /// `anonymous_browse_of_tree_and_blob_is_rejected_for_a_private_repo_and_succeeds_once_it_is_made_public`),
    /// not by this constant.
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
        RouteSpec { method: "GET", path: "/repos", body: None },
        RouteSpec { method: "POST", path: "/repos", body: Some(r#"{"path":"x"}"#) },
        RouteSpec {
            method: "POST",
            path: "/repos/import",
            body: Some(r#"{"path":"x","org_id":"00000000-0000-0000-0000-000000000000","remote_url":"https://example.invalid/x.git"}"#),
        },
        RouteSpec { method: "PATCH", path: "/repos/{id}", body: Some(r#"{"visibility":"internal"}"#) },
        RouteSpec { method: "DELETE", path: "/repos/{id}", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/tree", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/blob", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/blob/raw", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/commits", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/commits/{sha}/diff", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/refs", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/blame", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/fork", body: Some(r#"{"path":"x"}"#) },
        RouteSpec { method: "POST", path: "/pats", body: Some(r#"{"name":"x"}"#) },
        RouteSpec { method: "GET", path: "/pats", body: None },
        RouteSpec { method: "DELETE", path: "/pats/{id}", body: None },
        RouteSpec { method: "GET", path: "/ssh-keys", body: None },
        RouteSpec { method: "POST", path: "/ssh-keys", body: Some(r#"{"name":"x","public_key_openssh":"ssh-ed25519 AAAA x"}"#) },
        RouteSpec { method: "DELETE", path: "/ssh-keys/{id}", body: None },
        RouteSpec { method: "GET", path: "/orgs", body: None },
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
        RouteSpec { method: "GET", path: "/repos/{id}/role-bindings", body: None },
        RouteSpec {
            method: "POST",
            path: "/repos/{id}/role-bindings",
            body: Some(r#"{"subject":"x","role":"reader"}"#),
        },
        RouteSpec { method: "DELETE", path: "/repos/{id}/role-bindings/{binding_id}", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/permissions", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/architecture", body: None },
        RouteSpec {
            method: "POST",
            path: "/repos/{id}/architecture/edits",
            body: Some(r#"{"source_sha":"x","content":"x","branch":"x","title":"x"}"#),
        },
        RouteSpec {
            method: "POST",
            path: "/repos/{id}/architecture/sources/edit",
            body: Some(r#"{"source_sha":"x","path":"x","content":"x","branch":"x","title":"x"}"#),
        },
        RouteSpec { method: "GET", path: "/repos/{id}/branch-protection", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/branch-protection", body: Some(r#"{"pattern":"main"}"#) },
        RouteSpec { method: "DELETE", path: "/repos/{id}/branch-protection/{rule_id}", body: None },
        RouteSpec { method: "GET", path: "/orgs/{id}/branch-protection-defaults", body: None },
        RouteSpec { method: "POST", path: "/orgs/{id}/branch-protection-defaults", body: Some(r#"{"pattern":"main"}"#) },
        RouteSpec { method: "DELETE", path: "/orgs/{id}/branch-protection-defaults/{rule_id}", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/branches", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/branches", body: Some(r#"{"name":"x","from":"main"}"#) },
        RouteSpec { method: "DELETE", path: "/repos/{id}/branches/{name}", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/stats", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/star", body: None },
        RouteSpec { method: "DELETE", path: "/repos/{id}/star", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/tags", body: Some(r#"{"name":"x","from":"main"}"#) },
        RouteSpec { method: "GET", path: "/repos/{id}/releases", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/releases", body: Some(r#"{"tag_name":"x","title":"x"}"#) },
        RouteSpec { method: "GET", path: "/repos/{id}/releases/{release_id}", body: None },
        RouteSpec { method: "PATCH", path: "/repos/{id}/releases/{release_id}", body: Some(r#"{"title":"x"}"#) },
        RouteSpec { method: "DELETE", path: "/repos/{id}/releases/{release_id}", body: None },
        RouteSpec {
            method: "POST",
            path: "/repos/{id}/releases/{release_id}/assets",
            body: Some(r#"{"name":"x","size_bytes":1}"#),
        },
        RouteSpec { method: "POST", path: "/repos/{id}/releases/{release_id}/assets/{asset_id}/verify", body: Some("{}") },
        RouteSpec { method: "GET", path: "/repos/{id}/releases/{release_id}/assets/{asset_id}/download", body: None },
        RouteSpec { method: "DELETE", path: "/repos/{id}/releases/{release_id}/assets/{asset_id}", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/mirrors", body: Some(r#"{"remote_url":"https://example.invalid/x.git"}"#) },
        RouteSpec { method: "GET", path: "/repos/{id}/mirrors", body: None },
        RouteSpec { method: "DELETE", path: "/repos/{id}/mirrors/{mirror_id}", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/import/gitlab-metadata", body: Some(r#"{"gitlab_base_url":"https://gitlab.example","project_path":"group/project"}"#) },
        RouteSpec { method: "GET", path: "/repos/{id}/agent-activity", body: None },
        RouteSpec { method: "GET", path: "/audit-events", body: None },
        RouteSpec { method: "GET", path: "/agent-tools", body: None },
        RouteSpec { method: "GET", path: "/users", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/webhooks", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/webhooks", body: Some(r#"{"url":"http://x","secret":"x"}"#) },
        RouteSpec { method: "DELETE", path: "/repos/{id}/webhooks/{webhook_id}", body: None },
        RouteSpec { method: "PATCH", path: "/repos/{id}/webhooks/{webhook_id}", body: Some(r#"{"url":"http://x"}"#) },
        RouteSpec { method: "POST", path: "/repos/{id}/webhooks/{webhook_id}/rotate-secret", body: Some(r#"{"secret":"x"}"#) },
        RouteSpec { method: "GET", path: "/repos/{id}/webhooks/{webhook_id}/deliveries", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/webhooks/{webhook_id}/deliveries/{delivery_id}/redeliver", body: Some("{}") },
        RouteSpec { method: "GET", path: "/repos/{id}/merge-requests", body: None },
        RouteSpec {
            method: "POST",
            path: "/repos/{id}/merge-requests",
            body: Some(r#"{"source_repo_id":"00000000-0000-0000-0000-000000000000","source_branch":"x","target_branch":"y","title":"x"}"#),
        },
        RouteSpec { method: "GET", path: "/repos/{id}/merge-requests/{mr_id}", body: None },
        RouteSpec { method: "PATCH", path: "/repos/{id}/merge-requests/{mr_id}", body: Some(r#"{"title":"x"}"#) },
        RouteSpec { method: "POST", path: "/repos/{id}/merge-requests/{mr_id}/close", body: Some("{}") },
        RouteSpec { method: "POST", path: "/repos/{id}/merge-requests/{mr_id}/mark-ready", body: Some("{}") },
        RouteSpec { method: "POST", path: "/repos/{id}/merge-requests/{mr_id}/merge", body: Some("{}") },
        RouteSpec { method: "GET", path: "/repos/{id}/merge-requests/{mr_id}/reviews", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/merge-requests/{mr_id}/reviews", body: Some(r#"{"state":"approved"}"#) },
        RouteSpec { method: "GET", path: "/repos/{id}/merge-requests/{mr_id}/codeowners", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/merge-requests/{mr_id}/diff", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/merge-requests/{mr_id}/commits", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/merge-requests/{mr_id}/comments", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/commits/{sha}/check-runs", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/commits/{sha}/code-index", body: Some("x") },
        RouteSpec {
            method: "POST",
            path: "/repos/{id}/commits/{sha}/check-runs",
            body: Some(r#"{"context":"ci/build","status":"completed","conclusion":"success"}"#),
        },
        RouteSpec {
            method: "PATCH",
            path: "/repos/{id}/commits/{sha}/check-runs",
            body: Some(r#"{"context":"ci/build","status":"completed","conclusion":"success"}"#),
        },
        RouteSpec { method: "GET", path: "/repos/{id}/commits/{sha}/comments", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/commits/{sha}/comments", body: Some(r#"{"body":"x"}"#) },
        RouteSpec { method: "GET", path: "/repos/{id}/commits/{sha}/task-references", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/task-references", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/commits/{sha}/rationale", body: None },
        RouteSpec { method: "GET", path: "/orgs/{id}/task-reference-patterns", body: None },
        RouteSpec {
            method: "POST",
            path: "/orgs/{id}/task-reference-patterns",
            body: Some(r#"{"tracker_name":"jira","pattern":"[A-Z]+-[0-9]+"}"#),
        },
        RouteSpec { method: "DELETE", path: "/orgs/{id}/task-reference-patterns/{pattern_id}", body: None },
        // P3-4/P3-5: added here (and to openapi.yaml) only now, UI-1a --
        // both routes shipped with their own dedicated inline 401 test
        // but were never added to this shared sweep/completeness list,
        // a real gap this task found and closed rather than repeating.
        RouteSpec { method: "GET", path: "/cluster/nodes", body: None },
        RouteSpec { method: "GET", path: "/search/commits", body: None },
        RouteSpec { method: "GET", path: "/search/code", body: None },
    ];

    /// Substitutes a real uuid for every `{id}`/`{binding_id}` placeholder
    /// in a `RouteSpec::path`, so the sweep hits a syntactically real URI.
    fn instantiate_route(path: &str, id: Uuid) -> String {
        path.replace("{id}", &id.to_string())
            .replace("{binding_id}", &id.to_string())
            .replace("{rule_id}", &id.to_string())
            .replace("{webhook_id}", &id.to_string())
            .replace("{mr_id}", &id.to_string())
            .replace("{pattern_id}", &id.to_string())
            .replace("{delivery_id}", &id.to_string())
            .replace("{mirror_id}", &id.to_string())
            .replace("{release_id}", &id.to_string())
            .replace("{asset_id}", &id.to_string())
            // Not a real Oid shape (a Uuid has dashes, a sha doesn't) --
            // fine for this sweep, which only ever checks the 401 an
            // unauthenticated request gets, well before any handler
            // would parse this as a real commit sha.
            .replace("{sha}", &id.simple().to_string())
            // NF-16: a branch name, not a Uuid shape at all -- same
            // reasoning as `{sha}` above, a placeholder value is fine
            // since this sweep never reaches the handler body.
            .replace("{name}", "main")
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

    /// Creates a repo the way `POST /repos` does (a real `GitBackend::create_repo`
    /// call plus a real `MetadataRepository::create_repository` row) without
    /// going through the HTTP API — for tests whose actual subject is something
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

    /// A second (or third...) repository inside an *existing* org --
    /// `create_test_repo_in_new_org`'s own sibling for a fixture that
    /// needs several repos sharing one project node, task 8a-7's own
    /// tests being the first caller.
    async fn create_repo_in_org(state: &AppState, org_id: common::OrgId, path: &str) -> RepoId {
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
    async fn bind_repo_and_invalidate(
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
            elements: vec![architecture::Element { name: "Billing".to_string(), kind: architecture::ElementKind::Container, parent: None, bindings: vec![] }],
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
            // NF-36: every prior caller of this helper embeds real (if
            // sometimes deliberately wrong) credentials in `remote_url`,
            // so a 401 was always a definitive rejection, never a reason
            // for git's own credential subsystem to fall back to an
            // interactive terminal prompt. A genuinely credential-less
            // URL against a private repo is real, new territory this
            // helper's callers didn't exercise before NF-36's anonymous
            // tests -- without this, that case hangs forever waiting on
            // stdin instead of failing (found the hard way: a real test
            // run here hung past its own timeout). Disabling the prompt
            // is strictly safer for every existing caller too -- no
            // automated test should ever want a real interactive prompt
            // to silently succeed.
            .env("GIT_TERMINAL_PROMPT", "0")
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

        // Finding 5 (2026-07-30 review): forking an org-scoped source now
        // requires naming a destination org_id (`forking_an_org_scoped_repository_requires_naming_a_destination_org`
        // covers that gate directly) -- supplied here so this test's own
        // assertion stays isolated to the read-permission question it's
        // actually about.
        let (status, fork) = post_json_as(
            &app,
            Some(&alice),
            &format!("/repos/{source_id}/fork"),
            serde_json::json!({ "path": format!("alices-fork-{suffix}"), "org_id": org_id }),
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

    /// NF-25's own end-to-end HTTP proof: a repo-scoped binding grants
    /// exactly that one repository, to exactly the subject bound, and
    /// revoking it takes effect immediately -- the same "real clone
    /// succeeds, revoke through the UI, identical clone fails immediately"
    /// discipline this codebase already applies everywhere else, adapted
    /// to a role binding instead of a credential. `GET .../tree` on an
    /// otherwise-empty repo 404s ("no commits yet") once auth passes,
    /// rather than 403 -- the distinguishing signal this test actually
    /// checks, since asserting *content* would need a real push too.
    #[tokio::test]
    async fn repo_scoped_role_bindings_grant_and_revoke_access_to_exactly_that_repository() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let alice = authenticated_as(&pool, "alice").await;
        let bob = authenticated_as(&pool, "bob").await;
        let app = build_app(state);

        let suffix = Uuid::new_v4().simple().to_string();
        let (_, org) =
            post_json_as(&app, Some(&alice), "/orgs", serde_json::json!({ "name": "Acme", "slug": format!("acme_{suffix}") })).await;
        let org_id = org["id"].as_str().unwrap();

        let (_, repo_x) =
            post_json_as(&app, Some(&alice), "/repos", serde_json::json!({ "path": format!("repo-x-{suffix}"), "org_id": org_id })).await;
        let repo_x_id = repo_x["id"].as_str().unwrap();
        let (_, repo_y) =
            post_json_as(&app, Some(&alice), "/repos", serde_json::json!({ "path": format!("repo-y-{suffix}"), "org_id": org_id })).await;
        let repo_y_id = repo_y["id"].as_str().unwrap();

        // Before any repo-scoped grant, bob has no standing on either repo
        // (no org-level binding either).
        let (status, _) = get_json_as(&app, Some(&bob), &format!("/repos/{repo_x_id}/tree")).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // Alice, Owner-by-creation on the org, holds `grant` on every repo
        // in it by inheritance -- no separate repo-level grant needed to
        // administer this.
        let (status, binding) = post_json_as(
            &app,
            Some(&alice),
            &format!("/repos/{repo_x_id}/role-bindings"),
            serde_json::json!({ "subject": "bob", "role": "reader" }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "body: {binding}");
        let binding_id = binding["id"].as_str().unwrap();

        // Auth now passes -- the empty repo's own real 404 is the proof,
        // not a 403.
        let (status, body) = get_json_as(&app, Some(&bob), &format!("/repos/{repo_x_id}/tree")).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "expected auth to pass and a clean 404 for an empty repo, got {body}");

        // Never leaked to the sibling repo in the same org.
        let (status, _) = get_json_as(&app, Some(&bob), &format!("/repos/{repo_y_id}/tree")).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "a repo-scoped grant on repo-x must not reach repo-y");

        // Listing (needs only `admin`, which alice also holds by
        // inheritance) shows the real binding.
        let (status, listed) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_x_id}/role-bindings")).await;
        assert_eq!(status, StatusCode::OK);
        assert!(listed.as_array().unwrap().iter().any(|b| b["id"] == binding_id && b["subject"] == "bob"));

        // Revoke, then confirm the very next request is denied -- no
        // cache/TTL delay (the route invalidates synchronously).
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(format!("/repos/{repo_x_id}/role-bindings/{binding_id}"))
                    .header("authorization", &alice)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);

        let (status, _) = get_json_as(&app, Some(&bob), &format!("/repos/{repo_x_id}/tree")).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "the revoked grant must stop applying immediately");
    }

    /// An org-less repository has no org tree for a repo-scoped binding's
    /// synthetic node to attach under -- a real, named scope limit
    /// (`repo_role_bindings::create_binding`'s own doc), not an oversight.
    #[tokio::test]
    async fn creating_a_repo_scoped_binding_on_an_org_less_repository_is_refused() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let alice = authenticated_as(&pool, "alice").await;
        let (repo_id, _) = create_test_repo(&state, &format!("orgless-{}", Uuid::new_v4().simple())).await;
        let app = build_app(state);

        let (status, body) = post_json_as(
            &app,
            Some(&alice),
            &format!("/repos/{repo_id}/role-bindings"),
            serde_json::json!({ "subject": "bob", "role": "reader" }),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "body: {body}");
    }

    /// UI-18's own real end-to-end proof: `GET /repos/{id}/permissions`
    /// resolves and correctly labels all three real scopes a binding can
    /// apply from -- a repo-scoped one (NF-25), a direct grant on the
    /// repo's own containing org, and one inherited from further up the
    /// tree -- most-specific-first, exactly the order `org_scope_match`
    /// itself would resolve a real decision in.
    #[tokio::test]
    async fn get_repo_permissions_resolves_repo_org_and_inherited_scopes_most_specific_first() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let alice = authenticated_as(&pool, "alice").await;
        let app = build_app(state);

        let suffix = Uuid::new_v4().simple().to_string();
        let (_, acme) =
            post_json_as(&app, Some(&alice), "/orgs", serde_json::json!({ "name": "Acme", "slug": format!("acme_{suffix}") })).await;
        let acme_id = acme["id"].as_str().unwrap();
        let (_, widgets) = post_json_as(
            &app,
            Some(&alice),
            "/orgs",
            serde_json::json!({ "name": "Widgets", "slug": format!("widgets_{suffix}"), "parent_id": acme_id }),
        )
        .await;
        let widgets_id = widgets["id"].as_str().unwrap();

        let (_, repo) =
            post_json_as(&app, Some(&alice), "/repos", serde_json::json!({ "path": format!("repo-{suffix}"), "org_id": widgets_id })).await;
        let repo_id = repo["id"].as_str().unwrap();

        // Inherited: a binding at the root ancestor.
        post_json_as(&app, Some(&alice), &format!("/orgs/{acme_id}/role-bindings"), serde_json::json!({ "subject": "carol", "role": "reader" }))
            .await;
        // Direct org: a binding at the repo's own containing org.
        post_json_as(&app, Some(&alice), &format!("/orgs/{widgets_id}/role-bindings"), serde_json::json!({ "subject": "dave", "role": "developer" }))
            .await;
        // Repo-scoped: a binding on the repo's own synthetic node.
        post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/role-bindings"), serde_json::json!({ "subject": "eve", "role": "owner" }))
            .await;

        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/permissions")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let perms = body.as_array().unwrap();

        let find = |subject: &str| perms.iter().find(|p| p["subject"] == subject).unwrap_or_else(|| panic!("expected {subject} among {perms:?}"));
        assert_eq!(find("eve")["scope"], "repo");
        assert_eq!(find("dave")["scope"], "org");
        assert_eq!(find("carol")["scope"], "inherited");
        // alice's own auto-granted Owner binding (from creating acme) is
        // itself an inherited grant from widgets'/the repo's own point of
        // view.
        assert_eq!(find("alice")["scope"], "inherited");

        let scopes: Vec<&str> = perms.iter().map(|p| p["scope"].as_str().unwrap()).collect();
        let repo_idx = scopes.iter().position(|s| *s == "repo").unwrap();
        let org_idx = scopes.iter().position(|s| *s == "org").unwrap();
        let inherited_idx = scopes.iter().position(|s| *s == "inherited").unwrap();
        assert!(repo_idx < org_idx && org_idx < inherited_idx, "expected most-specific-first ordering, got {scopes:?}");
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
            &repo_root.path().join(".search-index"),
            test_support::ephemeral_db_pool().await,
            EventProducer::new("127.0.0.1:9092")
                .await
                .expect("failed to construct event producer"),
            "http://127.0.0.1:0".to_string(), // unused: no push in this test
            internal_tls::HookClientPaths::unused(),
            real_test_jwt_verifier().await,
        
        test_vault_config(),
        test_task_tracker_url(),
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

    /// NF-10 DoD, verbatim: "a revoked PAT stops authenticating on the
    /// very next request." `a_revoked_pat_is_rejected_immediately_on_git_http`
    /// already proves this over git-http; this pins the same property at
    /// the plain REST layer (Basic auth against `GET /repos`), driven
    /// entirely through the real `POST`/`DELETE /pats` routes NF-10 adds.
    #[tokio::test]
    async fn a_revoked_pat_stops_authenticating_on_the_very_next_request() {
        let token = fetch_test_keycloak_token().await;
        let repo_root = tempfile::tempdir().unwrap();
        let state = build_state(
            repo_root.path(),
            &repo_root.path().join(".search-index"),
            test_support::ephemeral_db_pool().await,
            EventProducer::new_without_ensuring_topic("127.0.0.1:9092").unwrap(),
            "http://127.0.0.1:0".to_string(),
            internal_tls::HookClientPaths::unused(),
            real_test_jwt_verifier().await,

        test_vault_config(),
        test_task_tracker_url(),
    ).await;
        let app = build_app(state);
        let bearer = format!("Bearer {token}");

        let (status, pat) = post_json_as(&app, Some(&bearer), "/pats", serde_json::json!({ "name": "revoke-me-rest" })).await;
        assert_eq!(status, StatusCode::CREATED);
        let pat_id = pat["id"].as_str().unwrap().to_string();
        let pat_basic = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", pat["token"].as_str().unwrap())));

        let (status, _) = get_json_as(&app, Some(&pat_basic), "/repos").await;
        assert_eq!(status, StatusCode::OK, "the freshly minted PAT should authenticate before revocation");

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(format!("/pats/{pat_id}"))
                    .header("authorization", &bearer)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);

        let (status, _) = get_json_as(&app, Some(&pat_basic), "/repos").await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "a revoked PAT must be rejected on the very next request, no cache/TTL delay");
    }

    /// NF-10 DoD, verbatim: "listing PATs never returns a token or its
    /// hash." Also proves `kind` routing (`kind: "agent"` on create shows
    /// up in the listing) and `revoked_at` visibility (UI-7's own fix,
    /// applied here identically) in the same pass.
    #[tokio::test]
    async fn listing_pats_never_returns_a_token_or_its_hash() {
        let token = fetch_test_keycloak_token().await;
        let repo_root = tempfile::tempdir().unwrap();
        let state = build_state(
            repo_root.path(),
            &repo_root.path().join(".search-index"),
            test_support::ephemeral_db_pool().await,
            EventProducer::new_without_ensuring_topic("127.0.0.1:9092").unwrap(),
            "http://127.0.0.1:0".to_string(),
            internal_tls::HookClientPaths::unused(),
            real_test_jwt_verifier().await,

        test_vault_config(),
        test_task_tracker_url(),
    ).await;
        let app = build_app(state);
        let bearer = format!("Bearer {token}");
        let suffix = Uuid::new_v4().simple().to_string();
        let human_name = format!("human-{suffix}");
        let agent_name = format!("agent-{suffix}");

        let (status, _) = post_json_as(&app, Some(&bearer), "/pats", serde_json::json!({ "name": human_name })).await;
        assert_eq!(status, StatusCode::CREATED);
        let (status, agent) =
            post_json_as(&app, Some(&bearer), "/pats", serde_json::json!({ "name": agent_name, "kind": "agent" })).await;
        assert_eq!(status, StatusCode::CREATED);
        let agent_id = agent["id"].as_str().unwrap().to_string();

        // Revoke the agent one, so the listing also proves revoked_at
        // visibility in the same request.
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(format!("/pats/{agent_id}"))
                    .header("authorization", &bearer)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);

        let (status, listed) = get_json_as(&app, Some(&bearer), "/pats").await;
        assert_eq!(status, StatusCode::OK);
        let listed = listed.as_array().unwrap();
        assert!(
            listed.iter().any(|p| p["name"] == human_name && p["kind"] == "human" && p["revoked_at"].is_null()),
            "listing should show the human PAT, active: {listed:?}"
        );
        assert!(
            listed.iter().any(|p| p["name"] == agent_name && p["kind"] == "agent" && p["revoked_at"].is_string()),
            "listing should show the agent PAT, revoked: {listed:?}"
        );
        for pat in listed {
            assert!(pat.get("token").is_none(), "a listed PAT must never carry the token: {pat}");
            assert!(pat.get("token_hash").is_none(), "a listed PAT must never carry the hash: {pat}");
        }
    }

    /// NF-10: `TokenKind::parse`'s real 400, not a silent fallback to
    /// `human` — see its own doc for why that distinction matters.
    #[tokio::test]
    async fn creating_a_pat_with_an_unknown_kind_is_rejected() {
        let token = fetch_test_keycloak_token().await;
        let repo_root = tempfile::tempdir().unwrap();
        let state = build_state(
            repo_root.path(),
            &repo_root.path().join(".search-index"),
            test_support::ephemeral_db_pool().await,
            EventProducer::new_without_ensuring_topic("127.0.0.1:9092").unwrap(),
            "http://127.0.0.1:0".to_string(),
            internal_tls::HookClientPaths::unused(),
            real_test_jwt_verifier().await,

        test_vault_config(),
        test_task_tracker_url(),
    ).await;
        let app = build_app(state);
        let bearer = format!("Bearer {token}");

        let (status, _) = post_json_as(&app, Some(&bearer), "/pats", serde_json::json!({ "name": "x", "kind": "robot" })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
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
            &repo_root.path().join(".search-index"),
            test_support::ephemeral_db_pool().await,
            EventProducer::new("127.0.0.1:9092").await.expect("failed to construct event producer"),
            format!("http://127.0.0.1:{}", addr.port()),
            // Asserted via `git_for_each_ref` directly against the bare
            // repo, not via the REF read-model or a bus event — no real
            // hook listener needed.
            internal_tls::HookClientPaths::unused(),
            real_test_jwt_verifier().await,
        
        test_vault_config(),
        test_task_tracker_url(),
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

    /// NF-36's headline proof: a real `git clone` with **no credentials
    /// presented at all** — this test's whole point is that
    /// `authenticate_or_anonymous` really is reached over the real Smart
    /// HTTP transport, not just proven at the `Authorizer`/REST-route
    /// layers above. Rejected while `private` (the default); succeeds,
    /// byte-for-byte, once flipped `public` through the real `PATCH
    /// /repos/{id}` route. `git push` (anonymous or not) stays refused
    /// regardless of visibility — `public` never grants `Write`.
    #[tokio::test]
    async fn anonymous_git_clone_is_rejected_for_a_private_repo_and_succeeds_once_it_is_made_public() {
        let repo_root = tempfile::tempdir().unwrap();
        let pool = test_support::ephemeral_db_pool().await;
        let node = spawn_test_node(repo_root.path(), pool.clone()).await;

        let (org_id, bare_repo_path, repo_address) = create_test_repo_in_new_org(&node.state).await;
        bind_and_invalidate(&node.state, org_id, "alice", metadata::Role::Owner, metadata::Effect::Allow).await;
        seed_bare_repo(&bare_repo_path).await;
        let repo_id = node.state.metadata.resolve_org_qualified_path(&repo_address).await.unwrap();

        let anon_url = format!("http://{}/{repo_address}.git", node.addr);
        let clone_root = tempfile::tempdir().unwrap();

        // Still `private` -- a real, fully credential-less `git clone`
        // must fail.
        assert!(
            !try_git_clone(&anon_url, &clone_root.path().join("private-attempt")).await,
            "an anonymous clone of a private repo must fail"
        );

        // Flip to public through the real REST route, as the real owner.
        let app_for_patch = build_app(node.state.clone());
        let alice = authenticated_as(&pool, "alice").await;
        let (status, _) = patch_json_as(&app_for_patch, Some(&alice), &format!("/repos/{repo_id}"), serde_json::json!({ "visibility": "public" })).await;
        assert_eq!(status, StatusCode::OK);

        // The very next anonymous clone succeeds, with the real content.
        let target = clone_root.path().join("public-clone");
        assert!(try_git_clone(&anon_url, &target).await, "an anonymous clone of a public repo must succeed");
        assert_eq!(std::fs::read_to_string(target.join("seed.txt")).unwrap(), "seed\n");

        // `git push`, anonymous, against the now-public repo -- still
        // refused. `public` is `Read` only.
        let target_dir = target.to_str().unwrap();
        run_git(&["config", "user.email", "test@example.com"], target_dir).await;
        run_git(&["config", "user.name", "Test"], target_dir).await;
        std::fs::write(target.join("anon.txt"), b"should never land\n").unwrap();
        run_git(&["add", "anon.txt"], target_dir).await;
        run_git(&["commit", "-m", "anonymous push attempt"], target_dir).await;
        assert!(
            !try_git_push(target_dir, &anon_url, "main", false).await,
            "an anonymous push must be refused even against a public repo"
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

    /// Finding 7 (2026-07-30 review): `create_repo_as_fork` seeds a fresh
    /// fork's refs by shelling `git update-ref` out from this server
    /// process, not from the CGI subprocess the `reference-transaction`
    /// hook's callback env var is only ever set on -- so before the fix, a
    /// fresh fork had a full ref set on disk and zero rows in `REF` until
    /// the first real push. Uses a source with more than one ref (a branch
    /// and a tag, not just `main`) so a reconciliation that only copied the
    /// first ref would still fail this.
    #[tokio::test]
    async fn a_fresh_forks_seeded_refs_are_mirrored_into_the_read_model_matching_git() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let source_path = format!("reffork-src-{}", Uuid::new_v4().simple());
        let (source_id, source_bare_path) = create_test_repo(&state, &source_path).await;
        seed_bare_repo(&source_bare_path).await;

        // Give the source more than just `main` before forking -- clone,
        // add a branch and a tag, push both straight to the bare repo
        // (no HTTP needed for the source side of this test).
        let work_root = tempfile::tempdir().unwrap();
        let work = work_root.path().join("work");
        run_git(&["clone", source_bare_path.to_str().unwrap(), work.to_str().unwrap()], work_root.path().to_str().unwrap()).await;
        let work_dir = work.to_str().unwrap();
        run_git(&["checkout", "main"], work_dir).await;
        run_git(&["checkout", "-b", "feature"], work_dir).await;
        std::fs::write(work.join("seed.txt"), b"feature\n").unwrap();
        run_git(&["commit", "-am", "feature commit"], work_dir).await;
        run_git(&["tag", "v1"], work_dir).await;
        run_git(&["push", source_bare_path.to_str().unwrap(), "feature", "v1"], work_dir).await;

        let alice_header = authenticated_as(&pool, "alice").await;
        let app = build_app(state);
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let fork_path = format!("reffork-fork-{}", Uuid::new_v4().simple());
        let fork_resp = reqwest::Client::new()
            .post(format!("http://{addr}/repos/{source_id}/fork"))
            .header("authorization", &alice_header)
            .json(&serde_json::json!({ "path": fork_path }))
            .send()
            .await
            .unwrap();
        assert_eq!(fork_resp.status(), reqwest::StatusCode::CREATED);
        let fork_json: serde_json::Value = fork_resp.json().await.unwrap();
        let fork_id = RepoId::new(Uuid::parse_str(fork_json["id"].as_str().unwrap()).unwrap());
        let fork_bare_path = std::path::PathBuf::from(fork_json["disk_path"].as_str().unwrap());

        let on_disk = git_for_each_ref(&fork_bare_path).await;
        assert!(
            on_disk.len() >= 3,
            "sanity: the fork's own directory must really have all three seeded refs (main, feature, v1), got {on_disk:?}"
        );
        assert_eq!(
            mirrored_refs(&pool, fork_id).await,
            on_disk,
            "a fresh fork's REF read-model rows must match git for-each-ref on the fork's own directory, \
             not be empty until the first push"
        );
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
            &repo_root.path().join(".search-index"),
            test_support::ephemeral_db_pool().await,
            EventProducer::new("127.0.0.1:9092").await.expect("failed to construct event producer"),
            format!("http://127.0.0.1:{}", addr.port()),
            internal_tls::HookClientPaths::unused(), // clone-only test, no push
            real_test_jwt_verifier().await,
        
        test_vault_config(),
        test_task_tracker_url(),
    ).await;
        let repo_path = format!("patrevoke-{}", Uuid::new_v4().simple());
        let (_repo_id, _bare_repo_path) = create_test_repo(&state, &repo_path).await;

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

        // NF-10: revocation now has a real route -- drive it through the
        // real HTTP API (the same bearer JWT that minted the PAT) rather
        // than calling `auth::pat::revoke` directly, so this test also
        // proves `DELETE /pats/{id}` is wired up end to end.
        let revoke_resp = reqwest::Client::new()
            .delete(format!("http://{addr}/pats/{pat_id}"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(revoke_resp.status(), reqwest::StatusCode::NO_CONTENT);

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
            &repo_root.path().join(".search-index"),
            pool.clone(),
            EventProducer::new_without_ensuring_topic("127.0.0.1:9092").unwrap(),
            callback_base_url.clone(),
            client_paths.clone(),
            Arc::new(PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool)),
        
        test_vault_config(),
        test_task_tracker_url(),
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
            &repo_root.path().join(".search-index"),
            pool.clone(),
            EventProducer::new_without_ensuring_topic("127.0.0.1:9092").unwrap(),
            callback_base_url.clone(),
            client_paths.clone(),
            Arc::new(PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool.clone())),
        
        test_vault_config(),
        test_task_tracker_url(),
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
            // NF-36: same reasoning as `try_git_clone`'s identical env
            // var -- a credential-less push against a repo requiring
            // auth must fail outright, not hang on an interactive prompt.
            .env("GIT_TERMINAL_PROMPT", "0")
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
            &repo_root.path().join(".search-index"),
            pool.clone(),
            EventProducer::new_without_ensuring_topic("127.0.0.1:9092").unwrap(),
            callback_base_url,
            hook_tls.client_paths.clone(),
            Arc::new(PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool.clone())),
        
        test_vault_config(),
        test_task_tracker_url(),
    )
        .await;
        let (org_id, bare_repo_path, address) = create_test_repo_in_new_org(&state).await;
        seed_bare_repo(&bare_repo_path).await;
        let repo_id = state.metadata.resolve_org_qualified_path(&address).await.unwrap();

        bind_and_invalidate(&state, org_id, "dev", metadata::Role::Developer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org_id, "admin-alice", metadata::Role::Maintainer, metadata::Effect::Allow).await;

        // `main`: fully locked -- even an ordinary fast-forward push needs admin.
        state.branch_protection.create_rule(Uuid::new_v4(), repo_id, "main", true, true, 0, 0, &[]).await.unwrap();
        // `feature/*`: only force-pushes/deletes are blocked.
        state.branch_protection.create_rule(Uuid::new_v4(), repo_id, "feature/*", false, true, 0, 0, &[]).await.unwrap();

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

        // Finding 1 (2026-07-30 review): the exact matrix cell that was
        // broken -- an ordinary FAST-FORWARD (not a creation, not a force)
        // push by a non-admin to a branch protected only by
        // `block_force_push`. Before the fix, the server's merge_base
        // couldn't see receive-pack's quarantined incoming objects, so
        // this was misclassified as "not fast-forward" and rejected --
        // meaning a default-configured rule locked out every non-admin
        // fast-forward push, not just force-pushes.
        std::fs::write(work.join("seed.txt"), b"c3-ff\n").unwrap();
        run_git(&["commit", "-am", "c3-ff"], work_dir).await;
        assert!(
            try_git_push(work_dir, &dev_url, "feature/x", false).await,
            "an ordinary fast-forward push to a force-push-only-protected branch must succeed for a non-admin -- \
             this is the exact matrix cell Finding 1 (2026-07-30 review) found broken"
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

    /// GitHub/Bitbucket-style "restrict who can push": a branch fully
    /// locked to admin (`block_direct_push: true`) still lets a *named,
    /// non-admin* subject on `allowed_pushers` push -- the whole point of
    /// the list, per its own doc, is to be a bypass short of full `admin`.
    /// A different non-admin developer, holding the identical `write`
    /// standing but not on the list, is still rejected -- proving this is
    /// a genuine allow-*list*, not "any Developer may push once one rule
    /// on the repo happens to have an allowlist."
    #[tokio::test]
    async fn branch_protection_allowed_pushers_lets_a_named_non_admin_bypass_a_locked_branch() {
        let repo_root = tempfile::tempdir().unwrap();
        let (hook_listener, hook_tls, callback_base_url) = prepare_hook_listener();
        let pool = test_support::ephemeral_db_pool().await;
        let state = build_state(
            repo_root.path(),
            &repo_root.path().join(".search-index"),
            pool.clone(),
            EventProducer::new_without_ensuring_topic("127.0.0.1:9092").unwrap(),
            callback_base_url,
            hook_tls.client_paths.clone(),
            Arc::new(PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool.clone())),

        test_vault_config(),
        test_task_tracker_url(),
    )
        .await;
        let (org_id, bare_repo_path, address) = create_test_repo_in_new_org(&state).await;
        seed_bare_repo(&bare_repo_path).await;
        let repo_id = state.metadata.resolve_org_qualified_path(&address).await.unwrap();

        bind_and_invalidate(&state, org_id, "release-bot", metadata::Role::Developer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org_id, "other-dev", metadata::Role::Developer, metadata::Effect::Allow).await;

        state
            .branch_protection
            .create_rule(Uuid::new_v4(), repo_id, "main", true, true, 0, 0, &["release-bot".to_string()])
            .await
            .unwrap();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        spawn_hook_listener(hook_listener, hook_tls, state.clone());
        tokio::time::sleep(Duration::from_millis(100)).await;
        let db_pool = state.db_pool.clone();
        let app = build_app(state);
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let release_bot_url = pat_remote_url(&db_pool, "release-bot", addr, &address).await;
        let other_dev_url = pat_remote_url(&db_pool, "other-dev", addr, &address).await;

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
        run_git(&["checkout", "main"], work_dir).await;

        std::fs::write(work.join("seed.txt"), b"c2\n").unwrap();
        run_git(&["commit", "-am", "c2"], work_dir).await;
        assert!(
            !try_git_push(work_dir, &other_dev_url, "main", false).await,
            "other-dev holds write but is neither admin nor on allowed_pushers -- must be rejected \
             (if this incorrectly succeeds, the assertion below proves nothing about the list actually restricting anyone)"
        );
        assert!(
            try_git_push(work_dir, &release_bot_url, "main", false).await,
            "release-bot holds no admin either, but is named in allowed_pushers -- main is fully locked \
             (block_direct_push) yet this push must still succeed, the documented allowlist bypass"
        );
    }

    /// NF-14: the same rejection matrix as the test just above, re-pointed
    /// directly at the extracted `branch_protection::evaluate_ref_updates`
    /// — the DoD's own real evidence that the extraction preserved the
    /// exact decision logic, not just "still compiles." Every ref update
    /// lands a real commit via a real local `git push` straight to a real
    /// bare repo, so `merge_base` has real objects to reason about — but
    /// the repo is built by hand (`git init --bare`, no hook install),
    /// deliberately **not** through `create_repo`/`create_repo_as_fork`,
    /// so a local push here never invokes the real `pre-receive` hook (no
    /// mTLS listener needed at all): only the *decision*
    /// `evaluate_ref_updates` itself makes is under test, not the hook
    /// plumbing the test right above this one already covers end to end.
    #[tokio::test]
    async fn evaluate_ref_updates_matches_the_real_push_rejection_matrix() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;

        let suffix = Uuid::new_v4().simple().to_string();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Acme", common::OrgSlug::new(format!("acme_{suffix}")).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        let dir = state.storage.repo_dir(repo_id);
        run_git(&["init", "--bare", "--initial-branch=main", dir.to_str().unwrap()], ".").await;
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("nf14-{suffix}")).unwrap(), Some(org_id.as_uuid()), &dir.to_string_lossy())
            .await
            .unwrap();

        bind_and_invalidate(&state, org_id, "dev", metadata::Role::Developer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org_id, "admin-alice", metadata::Role::Maintainer, metadata::Effect::Allow).await;

        state.branch_protection.create_rule(Uuid::new_v4(), repo_id, "main", true, true, 0, 0, &[]).await.unwrap();
        state.branch_protection.create_rule(Uuid::new_v4(), repo_id, "feature/*", false, true, 0, 0, &[]).await.unwrap();

        let work_root = tempfile::tempdir().unwrap();
        let work = work_root.path().join("work");
        run_git(&["clone", dir.to_str().unwrap(), work.to_str().unwrap()], work_root.path().to_str().unwrap()).await;
        let work_dir = work.to_str().unwrap();
        run_git(&["config", "user.email", "test@example.com"], work_dir).await;
        run_git(&["config", "user.name", "Test"], work_dir).await;
        std::fs::write(work.join("seed.txt"), b"c1\n").unwrap();
        run_git(&["add", "-A"], work_dir).await;
        run_git(&["commit", "-m", "c1"], work_dir).await;
        run_git(&["push", "-q", dir.to_str().unwrap(), "main"], work_dir).await;

        async fn head_oid(work_dir: &str) -> String {
            let out = tokio::process::Command::new("git").args(["rev-parse", "HEAD"]).current_dir(work_dir).output().await.unwrap();
            assert!(out.status.success());
            String::from_utf8(out.stdout).unwrap().trim().to_string()
        }
        const ZERO_OID: &str = "0000000000000000000000000000000000000000";

        use branch_protection::{evaluate_ref_updates, RefUpdate, RefUpdateDecision};
        async fn decide(state: &AppState, repo_id: RepoId, subject: &str, old: &str, new: &str, refname: &str) -> RefUpdateDecision {
            evaluate_ref_updates(
                state,
                repo_id,
                subject,
                &[RefUpdate { old: old.to_string(), new: new.to_string(), refname: refname.to_string() }],
                None,
            )
            .await
            .unwrap()
        }

        // --- main: fully locked -- even an ordinary fast-forward needs admin ---
        let c1 = head_oid(work_dir).await;
        std::fs::write(work.join("seed.txt"), b"c2\n").unwrap();
        run_git(&["commit", "-am", "c2"], work_dir).await;
        let c2 = head_oid(work_dir).await;
        run_git(&["push", "-q", dir.to_str().unwrap(), "main"], work_dir).await;

        assert!(
            matches!(decide(&state, repo_id, "dev", &c1, &c2, "refs/heads/main").await, RefUpdateDecision::Denied(_)),
            "dev holds write but not admin, and main blocks direct pushes entirely -- must be denied \
             (if this incorrectly allows, every other assertion below proves nothing)"
        );
        assert!(
            matches!(decide(&state, repo_id, "admin-alice", &c1, &c2, "refs/heads/main").await, RefUpdateDecision::Allowed),
            "an admin-holder's push must be allowed even though main blocks direct pushes -- the documented override"
        );

        // --- feature/*: only force-pushes/deletes are blocked ---
        run_git(&["checkout", "-b", "feature/x"], work_dir).await;
        std::fs::write(work.join("seed.txt"), b"c3\n").unwrap();
        run_git(&["commit", "-am", "c3"], work_dir).await;
        let c3 = head_oid(work_dir).await;
        run_git(&["push", "-q", dir.to_str().unwrap(), "feature/x"], work_dir).await;
        assert!(
            matches!(decide(&state, repo_id, "dev", ZERO_OID, &c3, "refs/heads/feature/x").await, RefUpdateDecision::Allowed),
            "creating a new branch is not a force-push -- feature/* only blocks force-pushes, so dev's creation must be allowed"
        );

        // Finding 1 (2026-07-30 review)'s own regression, re-verified at the
        // extracted-function level: an ordinary fast-forward (not a
        // creation, not a force) to a branch protected only by
        // `block_force_push` must not need admin.
        std::fs::write(work.join("seed.txt"), b"c3-ff\n").unwrap();
        run_git(&["commit", "-am", "c3-ff"], work_dir).await;
        let c3_ff = head_oid(work_dir).await;
        run_git(&["push", "-q", dir.to_str().unwrap(), "feature/x"], work_dir).await;
        assert!(
            matches!(decide(&state, repo_id, "dev", &c3, &c3_ff, "refs/heads/feature/x").await, RefUpdateDecision::Allowed),
            "an ordinary fast-forward push to a force-push-only-protected branch must be allowed for a non-admin -- \
             the exact matrix cell Finding 1 (2026-07-30 review) found broken"
        );

        run_git(&["commit", "--amend", "-m", "c3-amended"], work_dir).await;
        let c3_amended = head_oid(work_dir).await;
        run_git(&["push", "-q", "-f", dir.to_str().unwrap(), "feature/x"], work_dir).await;
        assert!(
            matches!(decide(&state, repo_id, "dev", &c3_ff, &c3_amended, "refs/heads/feature/x").await, RefUpdateDecision::Denied(_)),
            "an amended commit is not a fast-forward of what's already on the remote -- dev holds no admin, must be denied"
        );
        assert!(
            matches!(decide(&state, repo_id, "admin-alice", &c3_ff, &c3_amended, "refs/heads/feature/x").await, RefUpdateDecision::Allowed),
            "the same force-push must be allowed for an admin-holder -- the documented override"
        );

        // --- scratch: no matching rule at all ---
        run_git(&["checkout", "-b", "scratch"], work_dir).await;
        std::fs::write(work.join("seed.txt"), b"c4\n").unwrap();
        run_git(&["commit", "-am", "c4"], work_dir).await;
        let c4 = head_oid(work_dir).await;
        run_git(&["push", "-q", dir.to_str().unwrap(), "scratch"], work_dir).await;
        assert!(
            matches!(decide(&state, repo_id, "dev", ZERO_OID, &c4, "refs/heads/scratch").await, RefUpdateDecision::Allowed),
            "no protection rule matches scratch -- an ordinary push must be allowed"
        );
        run_git(&["commit", "--amend", "-m", "c4-amended"], work_dir).await;
        let c4_amended = head_oid(work_dir).await;
        run_git(&["push", "-q", "-f", dir.to_str().unwrap(), "scratch"], work_dir).await;
        assert!(
            matches!(decide(&state, repo_id, "dev", &c4, &c4_amended, "refs/heads/scratch").await, RefUpdateDecision::Allowed),
            "no protection rule matches scratch -- even a force-push must be allowed"
        );
    }

    /// `allowed_pushers` at the extracted-function level: a direct-subject
    /// entry bypasses `block_direct_push` for a non-admin, a subject not on
    /// the list gets the more specific `NotAnAllowedPusher` reason (not the
    /// generic `PolicyRequiresAdmin` every other rejection in this file
    /// carries), and a `team:` entry whose group Keycloak can't resolve
    /// fails *closed* -- proving `is_pusher_allowed` never silently treats
    /// an unresolvable team as "everyone" or panics.
    #[tokio::test]
    async fn evaluate_ref_updates_allowed_pushers_bypasses_admin_and_reports_the_specific_reason() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;

        let suffix = Uuid::new_v4().simple().to_string();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Acme", common::OrgSlug::new(format!("acme_{suffix}")).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        let dir = state.storage.repo_dir(repo_id);
        run_git(&["init", "--bare", "--initial-branch=main", dir.to_str().unwrap()], ".").await;
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("allowlist-{suffix}")).unwrap(), Some(org_id.as_uuid()), &dir.to_string_lossy())
            .await
            .unwrap();

        bind_and_invalidate(&state, org_id, "release-bot", metadata::Role::Developer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org_id, "other-dev", metadata::Role::Developer, metadata::Effect::Allow).await;

        state
            .branch_protection
            .create_rule(
                Uuid::new_v4(),
                repo_id,
                "main",
                true,
                true,
                0,
                0,
                &["release-bot".to_string(), "team:nonexistent-group".to_string()],
            )
            .await
            .unwrap();

        let work_root = tempfile::tempdir().unwrap();
        let work = work_root.path().join("work");
        run_git(&["clone", dir.to_str().unwrap(), work.to_str().unwrap()], work_root.path().to_str().unwrap()).await;
        let work_dir = work.to_str().unwrap();
        run_git(&["config", "user.email", "test@example.com"], work_dir).await;
        run_git(&["config", "user.name", "Test"], work_dir).await;
        std::fs::write(work.join("seed.txt"), b"c1\n").unwrap();
        run_git(&["add", "-A"], work_dir).await;
        run_git(&["commit", "-m", "c1"], work_dir).await;
        run_git(&["push", "-q", dir.to_str().unwrap(), "main"], work_dir).await;

        async fn head_oid(work_dir: &str) -> String {
            let out = tokio::process::Command::new("git").args(["rev-parse", "HEAD"]).current_dir(work_dir).output().await.unwrap();
            assert!(out.status.success());
            String::from_utf8(out.stdout).unwrap().trim().to_string()
        }

        use branch_protection::{evaluate_ref_updates, RefUpdate, RefUpdateDecision, RefUpdateRejectionReason};
        async fn decide(state: &AppState, repo_id: RepoId, subject: &str, old: &str, new: &str, refname: &str) -> RefUpdateDecision {
            evaluate_ref_updates(
                state,
                repo_id,
                subject,
                &[RefUpdate { old: old.to_string(), new: new.to_string(), refname: refname.to_string() }],
                None,
            )
            .await
            .unwrap()
        }

        let c1 = head_oid(work_dir).await;
        std::fs::write(work.join("seed.txt"), b"c2\n").unwrap();
        run_git(&["commit", "-am", "c2"], work_dir).await;
        let c2 = head_oid(work_dir).await;

        assert!(
            matches!(decide(&state, repo_id, "release-bot", &c1, &c2, "refs/heads/main").await, RefUpdateDecision::Allowed),
            "release-bot is a plain (non-team) entry in allowed_pushers, and holds no admin -- \
             the list must let it bypass block_direct_push on its own"
        );

        // other-dev matches neither allowed_pushers entry: not "release-bot"
        // (the direct one), and the rule's other entry, `team:
        // nonexistent-group`, is a group Keycloak cannot resolve in this
        // fixture -- exercising both "not on the list" and "the team
        // branch fails closed on an unresolvable group" in one push, since
        // both must independently deny for this assertion to mean anything.
        match decide(&state, repo_id, "other-dev", &c1, &c2, "refs/heads/main").await {
            RefUpdateDecision::Denied(rejection) => assert_eq!(
                rejection.reason,
                RefUpdateRejectionReason::NotAnAllowedPusher,
                "other-dev is on no allowed_pushers entry (direct or team) and holds no admin -- once the rule \
                 carries a non-empty allowlist, the specific reason must be NotAnAllowedPusher, not the generic \
                 PolicyRequiresAdmin every other rejection in this file already covers"
            ),
            RefUpdateDecision::Allowed => panic!(
                "other-dev must be denied -- it is on no allowed_pushers entry, and the team: entry's group \
                 cannot resolve, so a permissive bug here would mean is_pusher_allowed silently admits anyone \
                 whenever a listed team is unresolvable"
            ),
        }
    }

    /// NF-16's own branch-management fixture: a real org-scoped repo, one
    /// real commit on `main` (pushed straight to the bare repo's own disk
    /// path). Uses `prepare_hook_listener`'s own real, valid mTLS client
    /// certs (never bound to an actual listener here) rather than
    /// `test_state_real_db`'s `HookClientPaths::unused()` dummy paths —
    /// found by hand: a local push against a repo whose hook is
    /// configured with genuinely nonexistent cert files errors loudly
    /// instead of failing open the way an unreachable-but-real listener
    /// does, breaking every fixture push in this whole file's own
    /// established "seed via local push before ever starting the
    /// listener" shape (`branch_protection_rejects_direct_and_force_pushes_unless_the_pusher_is_admin`
    /// relies on the identical property).
    async fn branches_fixture() -> (AppState, RepoId, String, String, String) {
        let repo_root = tempfile::tempdir().unwrap();
        // This is a helper *function*, not the test body itself -- unlike
        // every inline fixture elsewhere in this file, `repo_root` would
        // otherwise be dropped (deleting the repo on disk) the moment this
        // function returns, before the caller ever gets to use it. Same
        // "outlives this fn" reasoning `indexer.rs`'s own `setup()` helper
        // already documents for the identical shape.
        let repo_root_path = repo_root.path().to_path_buf();
        std::mem::forget(repo_root);
        let (_hook_listener, hook_tls, callback_base_url) = prepare_hook_listener();
        let pool = test_support::ephemeral_db_pool().await;
        let state = build_state(
            &repo_root_path,
            &repo_root_path.join(".search-index"),
            pool.clone(),
            EventProducer::new_without_ensuring_topic("127.0.0.1:9092").unwrap(),
            callback_base_url,
            hook_tls.client_paths.clone(),
            Arc::new(PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool)),

        test_vault_config(),
        test_task_tracker_url(),
    )
        .await;
        let (org_id, bare_repo_path, address) = create_test_repo_in_new_org(&state).await;
        seed_bare_repo(&bare_repo_path).await;
        let repo_id = state.metadata.resolve_org_qualified_path(&address).await.unwrap();
        bind_and_invalidate(&state, org_id, "dev", metadata::Role::Developer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org_id, "admin-alice", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let dev = authenticated_as(&state.db_pool, "dev").await;
        let admin = authenticated_as(&state.db_pool, "admin-alice").await;
        (state, repo_id, bare_repo_path.to_string_lossy().to_string(), dev, admin)
    }

    #[tokio::test]
    async fn create_branch_creates_a_real_ref_from_the_named_base() {
        let (state, repo_id, _bare_path, dev, _admin) = branches_fixture().await;
        let app = build_app(state.clone());

        let (status, refs) = get_json_as(&app, Some(&dev), &format!("/repos/{repo_id}/refs")).await;
        assert_eq!(status, StatusCode::OK);
        let main_target = refs.as_array().unwrap().iter().find(|r| r["name"] == "refs/heads/main").unwrap()["target"].as_str().unwrap().to_string();

        let (status, created) =
            post_json_as(&app, Some(&dev), &format!("/repos/{repo_id}/branches"), serde_json::json!({ "name": "feature", "from": "main" })).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        assert_eq!(created["name"], "refs/heads/feature");
        assert_eq!(created["target"], main_target);

        let (_, refs) = get_json_as(&app, Some(&dev), &format!("/repos/{repo_id}/refs")).await;
        let feature = refs.as_array().unwrap().iter().find(|r| r["name"] == "refs/heads/feature").expect("the new branch should be a real ref now");
        assert_eq!(feature["target"], main_target);
        assert_eq!(feature["is_default"], serde_json::json!(false));
    }

    #[tokio::test]
    async fn create_branch_rejects_a_name_that_already_exists() {
        let (state, repo_id, _bare_path, dev, _admin) = branches_fixture().await;
        let app = build_app(state.clone());

        let (status, _) =
            post_json_as(&app, Some(&dev), &format!("/repos/{repo_id}/branches"), serde_json::json!({ "name": "main", "from": "main" })).await;
        assert_eq!(status, StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn create_branch_matching_a_fully_locked_pattern_is_refused_by_the_same_rule_the_hook_enforces() {
        let (state, repo_id, _bare_path, dev, admin) = branches_fixture().await;
        state.branch_protection.create_rule(Uuid::new_v4(), repo_id, "locked/*", true, true, 0, 0, &[]).await.unwrap();
        let app = build_app(state.clone());

        let (status, body) =
            post_json_as(&app, Some(&dev), &format!("/repos/{repo_id}/branches"), serde_json::json!({ "name": "locked/x", "from": "main" })).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "dev holds write but not admin, and locked/* blocks direct pushes entirely: {body}");

        let (status, _) =
            post_json_as(&app, Some(&admin), &format!("/repos/{repo_id}/branches"), serde_json::json!({ "name": "locked/x", "from": "main" })).await;
        assert_eq!(status, StatusCode::CREATED, "an admin-holder's creation must be allowed even though locked/* blocks direct pushes");
    }

    #[tokio::test]
    async fn delete_branch_deletes_a_real_ref() {
        let (state, repo_id, _bare_path, dev, _admin) = branches_fixture().await;
        let app = build_app(state.clone());
        let (_, _) =
            post_json_as(&app, Some(&dev), &format!("/repos/{repo_id}/branches"), serde_json::json!({ "name": "scratch", "from": "main" })).await;

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(format!("/repos/{repo_id}/branches/scratch"))
                    .header("authorization", &dev)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);

        let (_, refs) = get_json_as(&app, Some(&dev), &format!("/repos/{repo_id}/refs")).await;
        assert!(refs.as_array().unwrap().iter().all(|r| r["name"] != "refs/heads/scratch"), "the deleted branch must be gone: {refs}");
    }

    /// **NF-16's own named test, verbatim**: the divergence this whole
    /// `NF-14`/`NF-15`/`NF-16` ordering exists to prevent. `feature/*` is
    /// protected against force-pushes/deletes only (`block_force_push`,
    /// not `block_direct_push`) -- deleting a branch is never a
    /// fast-forward, so it's governed by that same flag, identical to
    /// what a real `git push --delete` would hit going through the
    /// `pre-receive` hook. Proven by asserting the *identical* rejection
    /// this file's own `branch_protection_rejects_direct_and_force_pushes_unless_the_pusher_is_admin`
    /// test already gets for a real push against the same rule shape --
    /// this route must refuse for the same reason, not a second,
    /// potentially-diverging copy of the rule.
    #[tokio::test]
    async fn deleting_a_protected_branch_through_the_rest_route_is_refused_by_the_same_rule_the_hook_enforces() {
        let (state, repo_id, _bare_path, dev, admin) = branches_fixture().await;
        state.branch_protection.create_rule(Uuid::new_v4(), repo_id, "feature/*", false, true, 0, 0, &[]).await.unwrap();
        let app = build_app(state.clone());
        let (status, _) =
            post_json_as(&app, Some(&admin), &format!("/repos/{repo_id}/branches"), serde_json::json!({ "name": "feature/x", "from": "main" })).await;
        assert_eq!(status, StatusCode::CREATED, "admin should be able to create the fixture branch (creation alone isn't force-push-governed)");

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(format!("/repos/{repo_id}/branches/feature%2Fx"))
                    .header("authorization", &dev)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::FORBIDDEN,
            "dev holds write but not admin, and feature/* blocks force-pushes/deletes -- must be refused, \
             the same rule a real `git push --delete` would hit"
        );

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(format!("/repos/{repo_id}/branches/feature%2Fx"))
                    .header("authorization", &admin)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT, "the same delete must succeed for an admin-holder -- the documented override");
    }

    #[tokio::test]
    async fn list_branches_reports_real_ahead_behind_relative_to_the_default_branch() {
        let (state, repo_id, bare_path, dev, _admin) = branches_fixture().await;
        let app = build_app(state.clone());

        // `feature` branches off main's current tip (1 commit so far),
        // then main and feature diverge for real: 2 more commits land on
        // main, 1 more lands on feature -- feature ends up 1 ahead, 2
        // behind.
        let (status, _) =
            post_json_as(&app, Some(&dev), &format!("/repos/{repo_id}/branches"), serde_json::json!({ "name": "feature", "from": "main" })).await;
        assert_eq!(status, StatusCode::CREATED);

        let work_root = tempfile::tempdir().unwrap();
        let work = work_root.path().join("work");
        run_git(&["clone", &bare_path, work.to_str().unwrap()], work_root.path().to_str().unwrap()).await;
        let work_dir = work.to_str().unwrap();
        run_git(&["config", "user.email", "test@example.com"], work_dir).await;
        run_git(&["config", "user.name", "Test"], work_dir).await;
        run_git(&["checkout", "main"], work_dir).await;
        for i in 0..2 {
            std::fs::write(work.join(format!("main-{i}.txt")), b"x\n").unwrap();
            run_git(&["add", "-A"], work_dir).await;
            run_git(&["commit", "-m", &format!("main commit {i}")], work_dir).await;
        }
        run_git(&["push", "-q", &bare_path, "main"], work_dir).await;

        run_git(&["checkout", "feature"], work_dir).await;
        std::fs::write(work.join("feature-0.txt"), b"x\n").unwrap();
        run_git(&["add", "-A"], work_dir).await;
        run_git(&["commit", "-m", "feature commit"], work_dir).await;
        run_git(&["push", "-q", &bare_path, "feature"], work_dir).await;

        let (status, branches) = get_json_as(&app, Some(&dev), &format!("/repos/{repo_id}/branches")).await;
        assert_eq!(status, StatusCode::OK);
        let branches = branches.as_array().unwrap();
        let main = branches.iter().find(|b| b["name"] == "refs/heads/main").unwrap();
        assert_eq!(main["is_default"], serde_json::json!(true));
        assert_eq!(main["ahead"], serde_json::json!(0), "the default branch is never ahead/behind itself: {main}");
        assert_eq!(main["behind"], serde_json::json!(0));

        let feature = branches.iter().find(|b| b["name"] == "refs/heads/feature").unwrap();
        assert_eq!(feature["is_default"], serde_json::json!(false));
        assert_eq!(feature["ahead"], serde_json::json!(1), "feature has its own one commit main doesn't: {feature}");
        assert_eq!(feature["behind"], serde_json::json!(2), "feature is missing main's own two new commits: {feature}");
    }

    #[tokio::test]
    async fn patching_default_branch_moves_it_and_rejects_a_nonexistent_target() {
        let (state, repo_id, _bare_path, dev, admin) = branches_fixture().await;
        let app = build_app(state.clone());
        let (status, _) =
            post_json_as(&app, Some(&dev), &format!("/repos/{repo_id}/branches"), serde_json::json!({ "name": "feature", "from": "main" })).await;
        assert_eq!(status, StatusCode::CREATED);

        let (status, _) = patch_json_as(&app, Some(&admin), &format!("/repos/{repo_id}"), serde_json::json!({ "default_branch": "does-not-exist" })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "a nonexistent target branch must be refused, not silently accepted as an unborn HEAD");

        let (status, _) = patch_json_as(&app, Some(&admin), &format!("/repos/{repo_id}"), serde_json::json!({ "default_branch": "feature" })).await;
        assert_eq!(status, StatusCode::OK);

        let (_, refs) = get_json_as(&app, Some(&dev), &format!("/repos/{repo_id}/refs")).await;
        let refs = refs.as_array().unwrap();
        assert_eq!(refs.iter().find(|r| r["name"] == "refs/heads/feature").unwrap()["is_default"], serde_json::json!(true));
        assert_eq!(refs.iter().find(|r| r["name"] == "refs/heads/main").unwrap()["is_default"], serde_json::json!(false));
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
            serde_json::json!({
                "pattern": "main", "block_direct_push": true, "required_human_approvals": 1,
                "allowed_pushers": ["alice", "team:release-managers"],
            }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "alice holds admin via the org's auto-granted Owner binding");
        assert_eq!(created["pattern"], "main");
        assert_eq!(created["block_direct_push"], true);
        assert_eq!(created["block_force_push"], true, "block_force_push defaults to true when omitted");
        // NF-41: recorded and returned, independent of required_approvals
        // (defaults to 0, unset here).
        assert_eq!(created["required_human_approvals"], 1, "{created}");
        assert_eq!(created["allowed_pushers"], serde_json::json!(["alice", "team:release-managers"]), "{created}");
        assert_eq!(created["required_approvals"], 0, "{created}");
        let rule_id = created["id"].as_str().unwrap().to_string();

        let (status, listed) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/branch-protection")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(listed["rules"].as_array().unwrap().len(), 1);
        assert_eq!(listed["inherited"], serde_json::json!([]), "no org-level defaults exist yet for this repo's org");

        let status = delete_rule_as(&app, &mallory, &repo_id, &rule_id).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "mallory still holds no admin standing on this repo");

        let status = delete_rule_as(&app, &alice, &repo_id, &rule_id).await;
        assert_eq!(status, StatusCode::NO_CONTENT);

        let (_, listed_after) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/branch-protection")).await;
        assert!(listed_after["rules"].as_array().unwrap().is_empty(), "the deleted rule must be gone");
    }

    /// Backlog item 6: org-level branch-protection defaults, over the real
    /// REST admin API -- authorization (org `admin`, same bar as a
    /// repo-level rule), the round trip itself, and `GET
    /// /repos/{id}/branch-protection`'s own `inherited` list actually
    /// naming the declaring org's path and whether a repo-level rule
    /// shadows it. The nearest-ancestor-wins/exact-pattern-override
    /// resolution itself is already exhaustively proven at the
    /// `metadata::branch_protection` unit-test level; this is the
    /// real-HTTP proof that the REST surface exposes it correctly, not a
    /// second copy of that proof.
    #[tokio::test]
    async fn org_branch_protection_defaults_admin_api_round_trips_and_the_repo_view_shows_inheritance() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let alice = authenticated_as(&pool, "alice").await;
        let mallory = authenticated_as(&pool, "mallory").await;
        let app = build_app(state);

        let suffix = Uuid::new_v4().simple().to_string();
        let (_, org) = post_json_as(&app, Some(&alice), "/orgs", serde_json::json!({ "name": "Acme", "slug": format!("acme_{suffix}") })).await;
        let org_id = org["id"].as_str().unwrap().to_string();
        let (_, repo) = post_json_as(&app, Some(&alice), "/repos", serde_json::json!({ "path": format!("svc-{suffix}"), "org_id": org_id })).await;
        let repo_id = repo["id"].as_str().unwrap().to_string();

        // mallory holds no standing on this org at all -- every one of the
        // three operations must refuse her.
        let (status, _) = post_json_as(
            &app,
            Some(&mallory),
            &format!("/orgs/{org_id}/branch-protection-defaults"),
            serde_json::json!({ "pattern": "main" }),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = get_json_as(&app, Some(&mallory), &format!("/orgs/{org_id}/branch-protection-defaults")).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // alice is this org's own auto-granted Owner, so she holds `admin`.
        let (status, created) = post_json_as(
            &app,
            Some(&alice),
            &format!("/orgs/{org_id}/branch-protection-defaults"),
            serde_json::json!({ "pattern": "main", "block_direct_push": true, "required_approvals": 2 }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        assert_eq!(created["pattern"], "main");
        assert_eq!(created["required_approvals"], 2);
        let default_id = created["id"].as_str().unwrap().to_string();

        let (status, listed) = get_json_as(&app, Some(&alice), &format!("/orgs/{org_id}/branch-protection-defaults")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(listed.as_array().unwrap().len(), 1);

        // The repo declared no rule of its own -- `GET .../branch-protection`
        // must surface the org default under `inherited`, unshadowed.
        let (status, repo_view) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/branch-protection")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(repo_view["rules"], serde_json::json!([]));
        let inherited = repo_view["inherited"].as_array().unwrap();
        assert_eq!(inherited.len(), 1, "{repo_view}");
        assert_eq!(inherited[0]["pattern"], "main");
        assert_eq!(inherited[0]["required_approvals"], 2);
        assert_eq!(inherited[0]["shadowed_by_repo_rule"], false);

        // Now the repo declares its own rule for the identical pattern --
        // the org default must still be *listed* as inherited, but flagged
        // as shadowed (never silently disappear from view).
        post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/branch-protection"), serde_json::json!({ "pattern": "main" })).await;
        let (_, repo_view_2) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/branch-protection")).await;
        assert_eq!(repo_view_2["rules"].as_array().unwrap().len(), 1);
        assert_eq!(repo_view_2["inherited"][0]["shadowed_by_repo_rule"], true, "{repo_view_2}");

        let status = mallory_delete_org_default(&app, &mallory, &org_id, &default_id).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = delete_as(&app, Some(&alice), &format!("/orgs/{org_id}/branch-protection-defaults/{default_id}")).await;
        assert_eq!(status, StatusCode::NO_CONTENT);

        async fn mallory_delete_org_default(app: &Router, auth: &str, org_id: &str, id: &str) -> StatusCode {
            delete_as(app, Some(auth), &format!("/orgs/{org_id}/branch-protection-defaults/{id}")).await.0
        }
    }

    /// Backlog item 2's own real fixture helper: a fresh repo with an
    /// arbitrary file set, one real commit, pushed to `main` -- mirrors
    /// `merge_request_lifecycle::init_branch_with_commit`'s own shape,
    /// generalized to multiple files in one commit (what a real language-
    /// breakdown/community-standards test needs, unlike that module's own
    /// single-file fixtures).
    async fn setup_repo_with_files(disk_path: &std::path::Path, files: &[(&str, &[u8])]) {
        let work_dir = tempfile::tempdir().unwrap();
        let dir = work_dir.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], dir).await;
        run_git(&["config", "user.email", "test@example.com"], dir).await;
        run_git(&["config", "user.name", "Test"], dir).await;
        for (path, content) in files {
            let file_path = work_dir.path().join(path);
            if let Some(parent) = file_path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(&file_path, content).unwrap();
        }
        run_git(&["add", "-A"], dir).await;
        run_git(&["commit", "-m", "init"], dir).await;
        run_git(&["push", disk_path.to_str().unwrap(), "main"], dir).await;
    }

    /// Backlog item 2, over real HTTP: real byte counts, a real language
    /// breakdown (percentages of the *classified* bytes, not of every
    /// byte in the repo -- `Cargo.lock` here is deliberately unclassified
    /// to prove it's excluded), and a real community-standards checklist
    /// -- `LICENSE`/`README.md` present, `SECURITY.md`/`CODE_OF_CONDUCT.md`/
    /// `CONTRIBUTING.md` absent.
    #[tokio::test]
    async fn repo_stats_computes_real_size_languages_readme_and_community_standards() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let alice = authenticated_as(&state.db_pool, "alice").await;
        let (repo_id, disk_path) = create_test_repo(&state, &format!("stats-repo-{}", Uuid::new_v4().simple())).await;
        setup_repo_with_files(
            &disk_path,
            &[
                ("README.md", b"# hi\n" as &[u8]),
                ("LICENSE", b"MIT\n"),
                ("src/main.rs", b"fn main() {}\n"),
                ("Cargo.lock", b"# not a real language\n"),
            ],
        )
        .await;
        let app = build_app(state);

        let (status, stats) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/stats")).await;
        assert_eq!(status, StatusCode::OK, "{stats}");
        assert_eq!(stats["size_bytes"], serde_json::json!(5 + 4 + 13 + 22), "must be the real sum of every file's own real byte count");
        assert_eq!(stats["fork_count"], serde_json::json!(0));
        assert_eq!(stats["star_count"], serde_json::json!(0));
        assert_eq!(stats["starred_by_me"], serde_json::json!(false));

        let community = &stats["community_standards"];
        assert_eq!(community["readme"], serde_json::json!(true));
        assert_eq!(community["license"], serde_json::json!(true));
        assert_eq!(community["security_policy"], serde_json::json!(false));
        assert_eq!(community["code_of_conduct"], serde_json::json!(false));
        assert_eq!(community["contributing"], serde_json::json!(false));

        let languages = stats["languages"].as_array().unwrap();
        assert_eq!(
            languages.len(),
            2,
            "src/main.rs (Rust) and README.md (Markdown) both have a recognized extension; LICENSE and Cargo.lock don't, so they're excluded: {languages:?}"
        );
        let rust = languages.iter().find(|l| l["name"] == "Rust").expect("Rust must be classified");
        assert_eq!(rust["bytes"], serde_json::json!(13));
    }

    /// The default-branch-has-no-commits-yet case: every number is
    /// honestly zero/empty/false, not an error -- the same "empty repo is
    /// a normal state" contract this codebase holds throughout.
    #[tokio::test]
    async fn repo_stats_on_an_empty_repository_is_honestly_all_zero() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let alice = authenticated_as(&state.db_pool, "alice").await;
        let (repo_id, _disk_path) = create_test_repo(&state, &format!("empty-stats-repo-{}", Uuid::new_v4().simple())).await;
        let app = build_app(state);

        let (status, stats) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/stats")).await;
        assert_eq!(status, StatusCode::OK, "{stats}");
        assert_eq!(stats["size_bytes"], serde_json::json!(0));
        assert_eq!(stats["languages"], serde_json::json!([]));
        assert_eq!(stats["community_standards"]["readme"], serde_json::json!(false));
    }

    /// Star/unstar, over real HTTP: idempotent-by-construction, per-viewer
    /// (`starred_by_me`), and the total count both a starrer and an
    /// unrelated viewer see identically.
    #[tokio::test]
    async fn starring_and_unstarring_a_repo_round_trips_over_real_http() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let alice = authenticated_as(&state.db_pool, "alice").await;
        let bob = authenticated_as(&state.db_pool, "bob").await;
        let (repo_id, _disk_path) = create_test_repo(&state, &format!("star-repo-{}", Uuid::new_v4().simple())).await;
        let app = build_app(state);

        let (status, _) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/star")).await;
        assert_eq!(status, StatusCode::NO_CONTENT);

        let (_, alice_view) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/stats")).await;
        assert_eq!(alice_view["starred_by_me"], serde_json::json!(true));
        assert_eq!(alice_view["star_count"], serde_json::json!(1));

        let (_, bob_view) = get_json_as(&app, Some(&bob), &format!("/repos/{repo_id}/stats")).await;
        assert_eq!(bob_view["starred_by_me"], serde_json::json!(false), "starring is per-viewer");
        assert_eq!(bob_view["star_count"], serde_json::json!(1), "but the total count is the same real number for every viewer");

        let (status, _) = delete_as(&app, Some(&alice), &format!("/repos/{repo_id}/star")).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (_, after) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/stats")).await;
        assert_eq!(after["starred_by_me"], serde_json::json!(false));
        assert_eq!(after["star_count"], serde_json::json!(0));
    }

    /// Backlog item 2: `PATCH /repos/{id}` grows a `description` field --
    /// round-trips through `GET /repos/{id}/stats`' own sibling read
    /// route, `GET /repos/{id}`, and clears back to unset on an empty
    /// string, the same contract `organization.architecture_doc`'s own
    /// `PATCH /orgs/{id}` already established.
    #[tokio::test]
    async fn repo_description_round_trips_through_patch_and_an_empty_string_clears_it() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let (org_id, _disk_path, address) = create_test_repo_in_new_org(&state).await;
        let repo_id = state.metadata.resolve_org_qualified_path(&address).await.unwrap();
        let alice = authenticated_as(&state.db_pool, "alice").await;
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let app = build_app(state);

        let (status, patched) =
            patch_json_as(&app, Some(&alice), &format!("/repos/{repo_id}"), serde_json::json!({ "description": "A real description" })).await;
        assert_eq!(status, StatusCode::OK, "{patched}");
        assert_eq!(patched["description"], "A real description");

        // No standalone `GET /repos/{id}` route exists -- `list_repos` is
        // the real, independent re-read that proves the write actually
        // persisted, not just that this one `RETURNING` clause echoed it
        // back.
        let (_, listed) = get_json_as(&app, Some(&alice), &format!("/repos?org_id={org_id}")).await;
        let fetched = listed.as_array().unwrap().iter().find(|r| r["id"] == serde_json::json!(repo_id.as_uuid())).expect("the repo must be listed");
        assert_eq!(fetched["description"], "A real description");

        let (status, cleared) = patch_json_as(&app, Some(&alice), &format!("/repos/{repo_id}"), serde_json::json!({ "description": "" })).await;
        assert_eq!(status, StatusCode::OK, "{cleared}");
        assert!(cleared.get("description").is_none(), "an empty string must clear it back to unset (skip_serializing_if omits it): {cleared}");
    }

    /// P3-7's real REST route, over real HTTP: `admin` may configure a
    /// pull-mirror, an ordinary caller with no standing may not, and an
    /// org-less repository refuses configuration entirely — the same
    /// "forbid at the edge" reasoning `branch_protection_cannot_be_configured_on_an_org_less_repository`
    /// already established for the identical `AllowedUnscoped` gap.
    #[tokio::test]
    async fn mirror_admin_api_round_trips_and_requires_admin_on_the_repo() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let alice = authenticated_as(&pool, "alice").await;
        let mallory = authenticated_as(&pool, "mallory").await;
        let app = build_app(state);

        let suffix = Uuid::new_v4().simple().to_string();
        let (_, org) = post_json_as(&app, Some(&alice), "/orgs", serde_json::json!({ "name": "Acme", "slug": format!("acme_{suffix}") })).await;
        let org_id = org["id"].as_str().unwrap().to_string();
        let (status, repo) =
            post_json_as(&app, Some(&alice), "/repos", serde_json::json!({ "path": format!("svc-{suffix}"), "org_id": org_id })).await;
        assert_eq!(status, StatusCode::CREATED);
        let repo_id = repo["id"].as_str().unwrap().to_string();

        let (status, _) = post_json_as(
            &app,
            Some(&mallory),
            &format!("/repos/{repo_id}/mirrors"),
            serde_json::json!({ "remote_url": "https://example.invalid/upstream.git" }),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "mallory has no admin standing on this repo");

        let (status, created) = post_json_as(
            &app,
            Some(&alice),
            &format!("/repos/{repo_id}/mirrors"),
            serde_json::json!({ "remote_url": "https://example.invalid/upstream.git" }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "alice holds admin via the org's auto-granted Owner binding");
        assert_eq!(created["remote_url"], "https://example.invalid/upstream.git");
        assert_eq!(created["repo_id"], repo_id);
        assert!(created["credentials_secret_id"].is_null(), "no credentials were given, so none should be stored");

        // UI-6: GET .../mirrors is gated the same way (mallory still has
        // no standing) and reports the real, just-created row back.
        //
        // Deliberately not asserting `last_sync_status`/`last_synced_at`
        // are null here: `mirror_scheduler::run_once` scans
        // `list_all_mirrors` -- unscoped, global, by design (its own
        // module doc) -- against this same shared test database every
        // other `#[tokio::test]` in this file also uses, and at least one
        // (`three_concurrent_scheduler_replicas_sync_a_mirror_exactly_once_per_tick`)
        // calls `run_once` directly rather than through `spawn_scheduler`'s
        // 300s delay. A real, once-observed race under a full
        // `cargo test --workspace` run: that unrelated test's own
        // immediate sweep can reach this mirror's row before this
        // assertion does, since Rust's test runner runs `#[tokio::test]`s
        // in parallel. The "freshly created mirror has never synced"
        // invariant is already covered without that race by
        // `crates/metadata::mirror::tests::create_then_list_round_trips`,
        // which asserts directly against `MirrorRepository` with no
        // scheduler in the picture at all.
        let (status, _) = get_json_as(&app, Some(&mallory), &format!("/repos/{repo_id}/mirrors")).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "mallory has no admin standing on this repo");

        let (status, mirrors) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/mirrors")).await;
        assert_eq!(status, StatusCode::OK);
        let mirrors = mirrors.as_array().unwrap();
        assert_eq!(mirrors.len(), 1);
        assert_eq!(mirrors[0]["remote_url"], "https://example.invalid/upstream.git");
    }

    /// NF-33's own real, end-to-end proof of "import via mirror-then-
    /// detach": `POST /repos/import` against a real, independent
    /// upstream bare repo (local disk, same "any git server, local or
    /// not" shape `crates/git`'s own `fetch_from_remote` test already
    /// established) must create the repository, a real working
    /// `mirror_config` row, and -- the actual point of this task, not
    /// just wiring a route -- bring the upstream's real content over
    /// **synchronously**, before this request ever returns, not after
    /// `mirror_scheduler`'s own next periodic tick.
    #[tokio::test]
    async fn import_repo_creates_a_repository_and_syncs_its_content_synchronously() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let alice = authenticated_as(&pool, "alice").await;
        let app = build_app(state);

        // A real, independent upstream -- just another bare repo on
        // local disk, real git seeing it as a genuine remote.
        let upstream_root = tempfile::tempdir().unwrap();
        let upstream_dir = upstream_root.path().join("upstream.git");
        run_git(&["init", "--bare", "--initial-branch=main", "upstream.git"], upstream_root.path().to_str().unwrap()).await;
        let work_root = tempfile::tempdir().unwrap();
        let work = work_root.path();
        run_git(&["init", "--initial-branch=main"], work.to_str().unwrap()).await;
        run_git(&["config", "user.email", "test@example.com"], work.to_str().unwrap()).await;
        run_git(&["config", "user.name", "Test"], work.to_str().unwrap()).await;
        std::fs::write(work.join("f.txt"), b"imported upstream content\n").unwrap();
        run_git(&["add", "f.txt"], work.to_str().unwrap()).await;
        run_git(&["commit", "-m", "upstream commit"], work.to_str().unwrap()).await;
        run_git(&["push", upstream_dir.to_str().unwrap(), "main"], work.to_str().unwrap()).await;

        let suffix = Uuid::new_v4().simple().to_string();
        let (_, org) = post_json_as(&app, Some(&alice), "/orgs", serde_json::json!({ "name": "Acme", "slug": format!("acme_{suffix}") })).await;
        let org_id = org["id"].as_str().unwrap().to_string();

        let (status, imported) = post_json_as(
            &app,
            Some(&alice),
            "/repos/import",
            serde_json::json!({
                "path": format!("imported-{suffix}"),
                "org_id": org_id,
                "remote_url": upstream_dir.to_str().unwrap(),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{imported}");
        assert_eq!(imported["org_id"], org_id);
        assert!(imported["mirror_id"].as_str().is_some(), "the response must carry the real mirror id needed to detach later");
        assert_eq!(imported["updated_refs"], 1, "the real synchronous first sync must have brought over the one real upstream ref");
        let repo_id = imported["id"].as_str().unwrap().to_string();

        // The real content, not just a ref pointer -- readable through
        // the ordinary browse API, exactly as if it had been pushed
        // directly.
        let (status, blob) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/blob?ref=main&path=f.txt")).await;
        assert_eq!(status, StatusCode::OK, "{blob}");
        assert_eq!(blob["content"], "imported upstream content\n");

        // The mirror is real, ordinary mirror_config machinery -- listed
        // back exactly like one created through the plain admin API.
        let (status, mirrors) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/mirrors")).await;
        assert_eq!(status, StatusCode::OK);
        let mirrors = mirrors.as_array().unwrap();
        assert_eq!(mirrors.len(), 1);
        assert_eq!(mirrors[0]["remote_url"], upstream_dir.to_str().unwrap());
        assert_eq!(mirrors[0]["id"], imported["mirror_id"]);
    }

    /// NF-33: import is "may I create a repo here", not a separate
    /// privilege level -- same real gate `create_repo` already applies
    /// to an org-scoped target.
    #[tokio::test]
    async fn import_repo_requires_admin_on_the_target_org() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let alice = authenticated_as(&pool, "alice").await;
        let mallory = authenticated_as(&pool, "mallory").await;
        let app = build_app(state);

        let suffix = Uuid::new_v4().simple().to_string();
        let (_, org) = post_json_as(&app, Some(&alice), "/orgs", serde_json::json!({ "name": "Acme", "slug": format!("acme_{suffix}") })).await;
        let org_id = org["id"].as_str().unwrap().to_string();

        let (status, body) = post_json_as(
            &app,
            Some(&mallory),
            "/repos/import",
            serde_json::json!({
                "path": format!("imported-{suffix}"),
                "org_id": org_id,
                "remote_url": "https://example.invalid/upstream.git",
            }),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "mallory has no admin standing on this org: {body}");
    }

    /// NF-33's "detach" half: removing the mirror config turns a
    /// mirror-imported repository into an ordinary, independently-owned
    /// one -- the repository and its already-synced content must
    /// survive detach untouched, only the mirror config itself is gone.
    #[tokio::test]
    async fn detach_removes_the_mirror_but_leaves_the_repository_and_its_content_intact() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let alice = authenticated_as(&pool, "alice").await;
        let mallory = authenticated_as(&pool, "mallory").await;
        let app = build_app(state);

        let suffix = Uuid::new_v4().simple().to_string();
        let (_, org) = post_json_as(&app, Some(&alice), "/orgs", serde_json::json!({ "name": "Acme", "slug": format!("acme_{suffix}") })).await;
        let org_id = org["id"].as_str().unwrap().to_string();
        let (status, repo) =
            post_json_as(&app, Some(&alice), "/repos", serde_json::json!({ "path": format!("svc-{suffix}"), "org_id": org_id })).await;
        assert_eq!(status, StatusCode::CREATED);
        let repo_id = repo["id"].as_str().unwrap().to_string();
        let (status, created) = post_json_as(
            &app,
            Some(&alice),
            &format!("/repos/{repo_id}/mirrors"),
            serde_json::json!({ "remote_url": "https://example.invalid/upstream.git" }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let mirror_id = created["id"].as_str().unwrap().to_string();

        async fn delete_mirror_as(app: &Router, auth: &str, repo_id: &str, mirror_id: &str) -> StatusCode {
            app.clone()
                .oneshot(
                    Request::builder()
                        .method("DELETE")
                        .uri(format!("/repos/{repo_id}/mirrors/{mirror_id}"))
                        .header("authorization", auth)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap()
                .status()
        }

        let status = delete_mirror_as(&app, &mallory, &repo_id, &mirror_id).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "mallory has no admin standing on this repo");

        let status = delete_mirror_as(&app, &alice, &repo_id, &mirror_id).await;
        assert_eq!(status, StatusCode::NO_CONTENT);

        let (status, mirrors) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/mirrors")).await;
        assert_eq!(status, StatusCode::OK);
        assert!(mirrors.as_array().unwrap().is_empty(), "the detached mirror must be gone");

        // The repository itself is untouched -- detach is real deletion
        // of the mirror config only, never the repository it pointed at.
        // No `GET /repos/{id}` route exists (only PATCH), so this checks
        // through the real list instead.
        let (status, repos) = get_json_as(&app, Some(&alice), "/repos").await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            repos.as_array().unwrap().iter().any(|r| r["id"] == repo_id),
            "the repository must still exist after detaching its mirror"
        );
    }

    // ------------------------------------------------------------------
    // POST /repos/{id}/import/gitlab-metadata -- end to end over real HTTP.
    // ------------------------------------------------------------------

    #[tokio::test]
    async fn import_gitlab_metadata_writes_real_rows_including_comments() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let admin = authenticated_as(&state.db_pool, "gitlab-import-admin").await;
        let (repo_id, _) = create_test_repo(&state, &format!("gitlab-import-repo-{}", Uuid::new_v4().simple())).await;

        let issue_notes = std::collections::HashMap::from([(1, vec![gitlab_import::tests::FakeNote { id: 100, body: "a real comment".to_string(), author: Some("carol".to_string()), created_at: chrono::Utc::now(), system: false }])]);
        let gitlab = gitlab_import::tests::spawn_reference_gitlab(vec![gitlab_import::tests::an_issuable(1, "a real imported bug")], vec![gitlab_import::tests::an_issuable(7, "a real imported mr")], issue_notes, std::collections::HashMap::new(), Some("s3cr3t-token".to_string()));

        let secret_id = state.secret_store.put_secret(b"s3cr3t-token").await.unwrap();
        let app = build_app(state.clone());

        let (status, body) = post_json_as(
            &app,
            Some(&admin),
            &format!("/repos/{repo_id}/import/gitlab-metadata"),
            serde_json::json!({ "gitlab_base_url": gitlab.base_url, "project_path": "group/project", "credentials_secret_id": secret_id.as_uuid() }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["issues_imported"], 1, "{body}");
        assert_eq!(body["merge_requests_imported"], 1, "{body}");
        assert_eq!(body["comments_imported"], 1, "{body}");

        let imported = state.external_issues.list_issues(repo_id).await.unwrap();
        assert_eq!(imported.len(), 2, "got {imported:?}");
        let issue = imported.iter().find(|i| i.kind == metadata::ExternalIssueKind::Issue).unwrap();
        assert_eq!(issue.title, "a real imported bug");
        assert_eq!(issue.author.as_deref(), Some("alice"));

        let comments = state.external_issues.list_comments(issue.id).await.unwrap();
        assert_eq!(comments.len(), 1, "got {comments:?}");
        assert_eq!(comments[0].body, "a real comment");
    }

    #[tokio::test]
    async fn import_gitlab_metadata_requires_admin_on_the_repo() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "GL Org", common::OrgSlug::new(format!("gl_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("gl-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();

        let non_admin_token = auth::pat::create(&pool, "gl-non-admin", "test", None).await.unwrap();
        let non_admin = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", non_admin_token.token)));
        let app = build_app(state);

        let (status, _) = post_json_as(&app, Some(&non_admin), &format!("/repos/{repo_id}/import/gitlab-metadata"), serde_json::json!({ "gitlab_base_url": "https://gitlab.example", "project_path": "group/project" })).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "a caller with no binding at all on this org must not be able to trigger an import");
    }

    #[tokio::test]
    async fn import_gitlab_metadata_rejects_an_empty_project_path() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let admin = authenticated_as(&state.db_pool, "gitlab-import-admin2").await;
        let (repo_id, _) = create_test_repo(&state, &format!("gitlab-import-repo2-{}", Uuid::new_v4().simple())).await;
        let app = build_app(state);

        let (status, _) = post_json_as(&app, Some(&admin), &format!("/repos/{repo_id}/import/gitlab-metadata"), serde_json::json!({ "gitlab_base_url": "https://gitlab.example", "project_path": "" })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn import_gitlab_metadata_is_idempotent_on_a_re_import() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let admin = authenticated_as(&state.db_pool, "gitlab-import-admin3").await;
        let (repo_id, _) = create_test_repo(&state, &format!("gitlab-import-repo3-{}", Uuid::new_v4().simple())).await;

        let gitlab = gitlab_import::tests::spawn_reference_gitlab(vec![gitlab_import::tests::an_issuable(1, "a real bug")], vec![], std::collections::HashMap::new(), std::collections::HashMap::new(), None);
        let app = build_app(state.clone());

        for _ in 0..2 {
            let (status, _) = post_json_as(&app, Some(&admin), &format!("/repos/{repo_id}/import/gitlab-metadata"), serde_json::json!({ "gitlab_base_url": gitlab.base_url, "project_path": "group/project" })).await;
            assert_eq!(status, StatusCode::OK);
        }

        let imported = state.external_issues.list_issues(repo_id).await.unwrap();
        assert_eq!(imported.len(), 1, "a re-import must update the existing row, not duplicate it: {imported:?}");
    }

    /// NF-34 (`tasks/new_features_plan.md` §3.9): Git LFS, end to end,
    /// against the real `git-lfs` client -- the same "spike before
    /// committing, never trust an unverified wire protocol" discipline
    /// this project always applies. A real binary file is tracked,
    /// committed, and pushed through the real Smart HTTP transport; its
    /// actual bytes go to the real dev MinIO via a real presigned PUT
    /// this server process never proxies (`apps/server::lfs`'s own
    /// module doc, and `ARCHITECTURE.md`'s "client <-> object store
    /// directly" design); a fresh clone smudges the real pointer back
    /// into the real original content, confirmed byte-for-byte; and the
    /// real `lfs_object_meta` row only exists because the real "verify"
    /// step actually ran (checked against an independently-computed
    /// sha256, not read back from git-lfs's own pointer file, so this
    /// can't accidentally just echo whatever the client claims).
    #[tokio::test]
    async fn git_lfs_push_and_clone_round_trips_real_binary_content_through_real_presigned_object_store_transfers() {
        let repo_root = tempfile::tempdir().unwrap();
        let mut state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        // The real batch response's own `verify.href` is built from
        // `git_clone_base_url` (`lfs.rs`'s own doc) -- must match this
        // test's own real bound address, not `build_state`'s hardcoded
        // production default, or the real `git-lfs` client's own verify
        // POST would go nowhere real.
        state.git_clone_base_url = format!("http://{addr}");
        let repo_path = format!("lfs-test-{}", Uuid::new_v4().simple());
        let (repo_id, _) = create_test_repo(&state, &repo_path).await;
        let lfs_repo = state.lfs.clone();
        let app = build_app(state);
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let remote_url = pat_remote_url(&pool, "alice", addr, &repo_path).await;

        let work_root = tempfile::tempdir().unwrap();
        let work = work_root.path().join("work");
        run_git(&["clone", &remote_url, work.to_str().unwrap()], work_root.path().to_str().unwrap()).await;
        let work_dir = work.to_str().unwrap();
        run_git(&["symbolic-ref", "HEAD", "refs/heads/main"], work_dir).await;
        run_git(&["config", "user.email", "test@example.com"], work_dir).await;
        run_git(&["config", "user.name", "Test"], work_dir).await;
        run_git(&["lfs", "install", "--local"], work_dir).await;
        run_git(&["lfs", "track", "*.bin"], work_dir).await;
        run_git(&["add", ".gitattributes"], work_dir).await;

        // A real binary payload, well past a few KB -- large enough that
        // a pointer-file mixup (the real content accidentally landing in
        // git itself instead of the object store) would be obvious from
        // the pushed pack's own size, not just from a byte comparison
        // that happens to pass on a trivially small fixture.
        let content: Vec<u8> = (0..65536u32).map(|i| (i % 256) as u8).collect();
        std::fs::write(work.join("asset.bin"), &content).unwrap();
        run_git(&["add", "asset.bin"], work_dir).await;
        run_git(&["commit", "-m", "add a real LFS-tracked binary asset"], work_dir).await;

        let push_output = tokio::process::Command::new("git")
            .args(["push", "origin", "main"])
            .current_dir(work_dir)
            .output()
            .await
            .expect("failed to spawn git push");
        assert!(push_output.status.success(), "real git-lfs push failed: {}", String::from_utf8_lossy(&push_output.stderr));

        let oid = {
            use sha2::{Digest, Sha256};
            let mut hasher = Sha256::new();
            hasher.update(&content);
            // `sha2` 0.11's own digest output doesn't implement
            // `LowerHex` the way 0.10's did (this workspace carries
            // both, pulled in transitively) -- hex-encoded by hand
            // rather than adding a dependency for one call site.
            hasher.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>()
        };
        let recorded = lfs_repo.get_object(repo_id, &oid).await.unwrap();
        assert!(recorded.is_some(), "the real verify step must have recorded lfs_object_meta for the real uploaded object");
        assert_eq!(recorded.unwrap().size, content.len() as i64);

        // The real round trip: a fresh clone must smudge the real
        // pointer file back into the exact original bytes, fetched over
        // a real presigned GET this process never proxied.
        let clone_root = tempfile::tempdir().unwrap();
        let clone_dir = clone_root.path().join("clone");
        assert!(try_git_clone(&remote_url, &clone_dir).await, "the real clone must succeed");
        let cloned_content = std::fs::read(clone_dir.join("asset.bin")).unwrap();
        assert_eq!(cloned_content, content, "a fresh clone's smudged content must match the real original bytes exactly");
    }

    /// NF-37 follow-up: `DELETE /repos/{id}` must actually remove a
    /// repository's real LFS objects from the object store, not just
    /// its `lfs_object_meta` rows (which cascade away for free -- the
    /// real gap this closes is the *bytes*, still sitting in MinIO with
    /// nothing left to ever reference them again otherwise). A real
    /// `git-lfs` push lands a real object via a real presigned PUT (same
    /// mechanism the round-trip test above proves), then a real `DELETE`
    /// removes the repository, then a real `BlobStore::stat` against the
    /// exact same key confirms the object is genuinely gone, not just
    /// unreferenced.
    #[tokio::test]
    async fn delete_repo_removes_its_real_lfs_objects_from_the_blob_store() {
        let repo_root = tempfile::tempdir().unwrap();
        let mut state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        state.git_clone_base_url = format!("http://{addr}");

        let org_id = common::OrgId::generate();
        let org = state.organizations.create_organization(org_id, None, "LFS Delete Org", common::OrgSlug::new(format!("lfsdel_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Owner, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        let repo_path = format!("lfs-delete-{}", Uuid::new_v4().simple());
        state.metadata.create_repository(repo_id, common::RepoPath::new(&repo_path).unwrap(), Some(org_id.as_uuid()), &state.storage.repo_dir(repo_id).to_string_lossy()).await.unwrap();
        // Org-qualified -- an org-scoped repo has no address in the
        // org-less path space `pat_remote_url`'s bare-path shape would
        // otherwise resolve against.
        let qualified_address = format!("{}/{repo_path}", org.path.replace('.', "/"));

        let blob_store = state.blob_store.clone();
        let app = build_app(state);
        let serve_app = app.clone();
        tokio::spawn(async move {
            axum::serve(listener, serve_app).await.unwrap();
        });

        let remote_url = pat_remote_url(&pool, "alice", addr, &qualified_address).await;
        let work_root = tempfile::tempdir().unwrap();
        let work = work_root.path().join("work");
        run_git(&["clone", &remote_url, work.to_str().unwrap()], work_root.path().to_str().unwrap()).await;
        let work_dir = work.to_str().unwrap();
        run_git(&["symbolic-ref", "HEAD", "refs/heads/main"], work_dir).await;
        run_git(&["config", "user.email", "test@example.com"], work_dir).await;
        run_git(&["config", "user.name", "Test"], work_dir).await;
        run_git(&["lfs", "install", "--local"], work_dir).await;
        run_git(&["lfs", "track", "*.bin"], work_dir).await;
        run_git(&["add", ".gitattributes"], work_dir).await;

        let content: Vec<u8> = (0..8192u32).map(|i| (i % 256) as u8).collect();
        std::fs::write(work.join("asset.bin"), &content).unwrap();
        run_git(&["add", "asset.bin"], work_dir).await;
        run_git(&["commit", "-m", "add a real LFS-tracked binary asset"], work_dir).await;
        let push_output = tokio::process::Command::new("git").args(["push", "origin", "main"]).current_dir(work_dir).output().await.unwrap();
        assert!(push_output.status.success(), "real git-lfs push failed: {}", String::from_utf8_lossy(&push_output.stderr));

        let oid = {
            use sha2::{Digest, Sha256};
            let mut hasher = Sha256::new();
            hasher.update(&content);
            hasher.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>()
        };
        let key = crate::lfs::object_key(repo_id, &oid);
        assert!(blob_store.stat(&key).await.is_ok(), "sanity: the real object must exist in the blob store before deletion");

        let alice = authenticated_as(&pool, "alice").await;
        let (status, body) = delete_as(&app, Some(&alice), &format!("/repos/{repo_id}")).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

        assert!(blob_store.stat(&key).await.is_err(), "the real LFS object must be gone from the blob store after the repository is deleted");
    }

    /// Phase 5, P5-3: the real end-to-end proof that a `direction: "push"`
    /// mirror config actually gets driven -- a real push into the source
    /// repo, through the real outbox/Kafka pipeline, reaching
    /// `push_mirror_indexer`'s own consumer, which runs a real
    /// `GitBackend::push_to_remote` against a real, independent bare repo
    /// standing in for a region-B platform's own git endpoint (the same
    /// "local bare repo as a real remote" shape `fetch_from_remote`'s own
    /// tests already use, one level up at the HTTP-pipeline layer instead
    /// of the `crates/git` unit layer). Proves the whole chain this
    /// phase's own P5-3 task claims: `mirror_scheduler.rs`'s long-named
    /// "push is real future scope" gap is genuinely closed, not just
    /// that `push_to_remote` itself works in isolation (`crates/git`'s
    /// own tests already cover that).
    #[tokio::test]
    async fn push_mirror_config_drives_a_real_push_to_the_remote_on_a_real_repository_update() {
        let _outbox_guard = OUTBOX_DRAIN_LOCK.lock().await;
        let repo_root = tempfile::tempdir().unwrap();
        let (hook_listener, hook_tls, callback_base_url) = prepare_hook_listener();
        let pool = test_support::ephemeral_db_pool().await;
        let state = build_state(
            repo_root.path(),
            &repo_root.path().join(".search-index"),
            pool.clone(),
            EventProducer::new("127.0.0.1:9092").await.expect("failed to construct event producer"),
            callback_base_url,
            hook_tls.client_paths.clone(),
            Arc::new(PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool.clone())),
            test_vault_config(),
            test_task_tracker_url(),
        )
        .await;
        std::mem::forget(repo_root);

        let alice = authenticated_as(&pool, "alice").await;
        let app = build_app(state.clone());
        spawn_hook_listener(hook_listener, hook_tls, state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let bound_addr = listener.local_addr().unwrap();
        let serve_app = app.clone();
        tokio::spawn(async move {
            axum::serve(listener, serve_app).await.unwrap();
        });

        let suffix = Uuid::new_v4().simple().to_string();
        let (_, org) = post_json_as(&app, Some(&alice), "/orgs", serde_json::json!({ "name": "Acme", "slug": format!("acme_{suffix}") })).await;
        let org_id = org["id"].as_str().unwrap().to_string();
        let (status, repo) =
            post_json_as(&app, Some(&alice), "/repos", serde_json::json!({ "path": format!("pushmirror-{suffix}"), "org_id": org_id })).await;
        assert_eq!(status, StatusCode::CREATED);
        let repo_id_str = repo["id"].as_str().unwrap().to_string();
        let repo_id = Uuid::parse_str(&repo_id_str).unwrap();

        // A real, independent bare repo standing in for a region-B
        // platform's own git endpoint -- `push_to_remote` shells out to
        // real `git push`, and a local filesystem path is a real,
        // genuine remote as far as git itself is concerned.
        let remote_root = tempfile::tempdir().unwrap();
        let remote_dir = remote_root.path().join("region-b-remote.git");
        run_git(&["init", "--bare", "--initial-branch=main", "region-b-remote.git"], remote_root.path().to_str().unwrap()).await;

        let (status, created) = post_json_as(
            &app,
            Some(&alice),
            &format!("/repos/{repo_id_str}/mirrors"),
            serde_json::json!({ "remote_url": remote_dir.to_str().unwrap(), "direction": "push" }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(created["direction"], "push");

        push_mirror_indexer::spawn_consumer(
            &cfg_kafka_brokers(),
            &format!("push-mirror-indexer-test-{}", Uuid::new_v4().simple()),
            state.git_backend.clone(),
            state.mirrors.clone(),
            state.secret_store.clone(),
        );
        // Same "let the consumer group actually join before racing it
        // with a push" wait `search_index_freshness_lag_is_measured_for_real`
        // already established for an identical `auto.offset.reset =
        // "latest"` consumer.
        tokio::time::sleep(Duration::from_secs(5)).await;

        let org_path_row: (String,) =
            sqlx::query_as("SELECT path::text FROM organization WHERE id = $1").bind(Uuid::parse_str(&org_id).unwrap()).fetch_one(&state.db_pool).await.unwrap();
        let address = format!("{}/pushmirror-{suffix}", org_path_row.0.replace('.', "/"));

        let issued = auth::pat::create(&state.db_pool, "alice", "push mirror test", None).await.expect("failed to mint a test PAT");
        let remote_url = format!("http://git:{}@{bound_addr}/{address}.git", issued.token);
        let work_root = tempfile::tempdir().unwrap();
        let work = work_root.path().join("work");
        run_git(&["clone", &remote_url, work.to_str().unwrap()], work_root.path().to_str().unwrap()).await;
        let work_dir = work.to_str().unwrap();
        run_git(&["symbolic-ref", "HEAD", "refs/heads/main"], work_dir).await;
        run_git(&["config", "user.email", "test@example.com"], work_dir).await;
        run_git(&["config", "user.name", "Test"], work_dir).await;
        std::fs::write(work.join("f.txt"), b"push-mirror fixture\n").unwrap();
        run_git(&["add", "f.txt"], work_dir).await;
        run_git(&["commit", "-m", "push mirror fixture commit"], work_dir).await;
        assert!(try_git_push(work_dir, &remote_url, "main", false).await, "the fixture push must succeed");
        let pushed_head = rev_parse(work_dir, "main").await;

        drain_until_repo_sent(&state.db_pool, &state.event_producer, repo_id).await;

        // 120s, not 60s: found flaky under a full `cargo test --workspace`
        // run (200+ tests, real system contention on top of the real
        // outbox-relay/Kafka/push_to_remote latency itself) despite being
        // rock solid in isolation -- the same class of widening
        // `search_index_freshness_lag_is_measured_for_real`'s own 60s
        // (from an original 20s) already documents for an identical
        // "latest"-offset consumer under the same kind of load.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
        loop {
            let output = tokio::process::Command::new("git")
                .args(["--git-dir", ".", "rev-parse", "refs/heads/main"])
                .current_dir(&remote_dir)
                .output()
                .await
                .unwrap();
            if output.status.success() && String::from_utf8_lossy(&output.stdout).trim() == pushed_head {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("the push mirror never propagated the real push to the remote within the deadline");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        // The strongest proof: the remote's own real content, not just a
        // matching ref oid (which a corrupted/partial push could still
        // produce if git's own transfer integrity checks were somehow
        // bypassed -- they aren't, but this is the same "verify the real
        // content resolves" discipline `fetch_from_remote`'s own test uses).
        let cat_file = tokio::process::Command::new("git")
            .args(["--git-dir", ".", "show", &format!("{pushed_head}:f.txt")])
            .current_dir(&remote_dir)
            .output()
            .await
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&cat_file.stdout), "push-mirror fixture\n");
    }

    // ------------------------------------------------------------------
    // Phase 5, P5-4: region-aware request routing.
    // ------------------------------------------------------------------

    /// The real end-to-end proof of `region_forwarding`'s whole job: two
    /// real servers (`region-a`, a real bound TCP listener the way
    /// `search_index_freshness_lag_is_measured_for_real` already
    /// establishes; `region-b`, driven in-process via `.oneshot()`, real
    /// enough since what's under test is *its own* outbound forwarding,
    /// not needing a second real listener) with **separate ephemeral
    /// databases** -- separate on purpose, so "did the write really only
    /// land on the primary, not locally on the replica" is answerable by
    /// directly inspecting each database, not just trusting a 201
    /// response.
    ///
    /// A read against `region-b` is served locally (region-a is never
    /// contacted -- proven by shutting region-a's own listener down
    /// first and confirming the read still succeeds). A write against
    /// `region-b` is transparently forwarded: region-b's own database
    /// never gets the row, region-a's real database does, and the HTTP
    /// response `region-b` hands back is the *primary's* real response
    /// (a genuine `201 Created` with the created org's real body), not
    /// a synthesized redirect a client would have to handle specially.
    #[tokio::test]
    async fn read_replica_serves_reads_locally_without_ever_contacting_an_unreachable_primary() {
        // A real, guaranteed-closed port: bind to get a real ephemeral
        // port number from the OS, then drop the listener immediately
        // without ever serving on it -- a connection attempt against it
        // afterward gets a real, fast `ECONNREFUSED`, not a hang. If
        // `region_forwarding` mistakenly classified this `GET` as a
        // write, forwarding would fail loudly (502) and the assertion
        // below would catch it -- this isn't "succeeds because
        // forwarding silently no-ops," it's "succeeds because forwarding
        // was correctly never attempted."
        let dead_addr = {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            listener.local_addr().unwrap()
        };

        let repo_root = tempfile::tempdir().unwrap();
        let mut state = test_state_real_db(repo_root.path()).await;
        std::mem::forget(repo_root);
        let pool = state.db_pool.clone();
        state.region_role = state::RegionRole::ReadReplica;
        state.primary_base_url = Some(format!("http://{dead_addr}"));
        let app = build_app(state);

        let alice = authenticated_as(&pool, "alice").await;
        let (status, _) = get_json_as(&app, Some(&alice), "/orgs").await;
        assert_eq!(status, StatusCode::OK, "a read must be served locally, never forwarded -- it must succeed even with the primary unreachable");
    }

    /// The write half of the same DoD, proven against a real, live
    /// primary: a real bound `region-a` listener (the same shape
    /// `search_index_freshness_lag_is_measured_for_real` already
    /// establishes) and a real, **separate** ephemeral database for
    /// `region-b`, so "did the write really only land on the primary,
    /// not locally on the replica" is answerable by directly inspecting
    /// each database afterward, not just trusting a `201` response.
    #[tokio::test]
    async fn read_replica_forwards_a_real_write_to_a_real_running_primary() {
        let repo_root_a = tempfile::tempdir().unwrap();
        let repo_root_a_path = repo_root_a.path().to_path_buf();
        let state_a = test_state_real_db(repo_root_a.path()).await;
        std::mem::forget(repo_root_a);
        let pool_a = state_a.db_pool.clone();
        let app_a = build_app(state_a);
        let listener_a = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_a = listener_a.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener_a, app_a).await.unwrap();
        });

        let repo_root_b = tempfile::tempdir().unwrap();
        let repo_root_b_path = repo_root_b.path().to_path_buf();
        let mut state_b = test_state_real_db(repo_root_b.path()).await;
        std::mem::forget(repo_root_b);
        state_b.region_role = state::RegionRole::ReadReplica;
        state_b.primary_base_url = Some(format!("http://{addr_a}"));
        let app_b = build_app(state_b);

        // region-a is where the write must actually authenticate and
        // land -- region-b's own forwarding carries the same
        // `Authorization` header straight through to the primary
        // untouched (`region_forwarding`'s own doc), so the identity
        // that matters here is whichever one the *primary* recognizes.
        let alice_a = authenticated_as(&pool_a, "alice").await;

        let suffix = Uuid::new_v4().simple().to_string();
        let (status, org) =
            post_json_as(&app_b, Some(&alice_a), "/orgs", serde_json::json!({ "name": "Acme", "slug": format!("acme_{suffix}") })).await;
        assert_eq!(status, StatusCode::CREATED, "an org-create write sent to the read-replica must succeed via real forwarding: {org:?}");
        let org_id = org["id"].as_str().unwrap().to_string();

        // The airtight distinguishing signal: `test_support::ephemeral_db_pool`
        // is one real database *shared by every test in this binary*
        // (documented gotcha, `UI-3a`'s own entry already found this the
        // hard way) — a Postgres-row check can't tell "landed on
        // region-a" apart from "landed on region-b" here, since they're
        // the same table. Each region's own `repo_root`, in contrast, is
        // a genuinely separate real tempdir — repository creation does a
        // real `git init --bare` on whichever process's own handler
        // actually runs it, so checking *which region's own disk* holds
        // the real bare repo is a correctness signal Postgres sharing
        // can't muddy.
        let (status, repo) = post_json_as(&app_b, Some(&alice_a), "/repos", serde_json::json!({ "path": format!("geo-{suffix}"), "org_id": org_id })).await;
        assert_eq!(status, StatusCode::CREATED, "a repo-create write sent to the read-replica must also succeed via real forwarding: {repo:?}");
        let repo_id = common::RepoId::new(Uuid::parse_str(repo["id"].as_str().unwrap()).unwrap());

        let on_primary = storage::LocalFilesystemRepositoryStorage::new(repo_root_a_path.as_path()).repo_dir(repo_id);
        assert!(on_primary.join("HEAD").exists(), "the forwarded repo-create must really run on the primary's own disk: {on_primary:?}");

        let on_replica = storage::LocalFilesystemRepositoryStorage::new(repo_root_b_path.as_path()).repo_dir(repo_id);
        assert!(!on_replica.exists(), "the read-replica's own disk must never receive the write directly -- only the primary's does, via real forwarding: {on_replica:?}");
    }

    /// A `Primary` node (the default `region_role`, every existing
    /// deployment) never forwards anything, even to a `primary_base_url`
    /// that would otherwise work -- `region_forwarding::maybe_forward`'s
    /// first check is `region_role != ReadReplica`, proven here by
    /// pointing a `Primary`-mode app at an address nothing is listening
    /// on and confirming a write still succeeds locally rather than
    /// failing with a forwarding error.
    #[tokio::test]
    async fn primary_role_never_forwards_even_with_a_primary_base_url_configured() {
        let repo_root = tempfile::tempdir().unwrap();
        let mut state = test_state_real_db(repo_root.path()).await;
        std::mem::forget(repo_root);
        // A real, deliberately unreachable address -- if this node
        // forwarded at all, the write below would fail with a real
        // connection error instead of succeeding locally.
        state.primary_base_url = Some("http://127.0.0.1:1".to_string());
        assert_eq!(state.region_role, state::RegionRole::Primary, "region_role must default to Primary");
        let pool = state.db_pool.clone();
        let app = build_app(state);

        let alice = authenticated_as(&pool, "alice").await;
        let suffix = Uuid::new_v4().simple().to_string();
        let (status, _) = post_json_as(&app, Some(&alice), "/orgs", serde_json::json!({ "name": "Acme", "slug": format!("acme_{suffix}") })).await;
        assert_eq!(status, StatusCode::CREATED, "a Primary node must handle the write locally, never attempt to forward it");
    }

    /// Same `AllowedUnscoped` gap `branch_protection_cannot_be_configured_on_an_org_less_repository`
    /// already found: an org-less repo's `admin` check passes for *any*
    /// authenticated caller, so a mirror configured there would be
    /// settable by anyone -- refused at the edge instead.
    #[tokio::test]
    async fn mirror_cannot_be_configured_on_an_org_less_repository() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let alice = authenticated_as(&pool, "alice").await;
        let app = build_app(state);

        let suffix = Uuid::new_v4().simple().to_string();
        let (status, repo) = post_json_as(&app, Some(&alice), "/repos", serde_json::json!({ "path": format!("orgless-{suffix}") })).await;
        assert_eq!(status, StatusCode::CREATED);
        let repo_id = repo["id"].as_str().unwrap().to_string();

        let (status, _) = post_json_as(
            &app,
            Some(&alice),
            &format!("/repos/{repo_id}/mirrors"),
            serde_json::json!({ "remote_url": "https://example.invalid/upstream.git" }),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "an org-less repo has no admin distinct from any other caller");
    }

    /// Finding 4 (2026-07-30 review), user's call: forbid at the edge. An
    /// org-less repo is `AllowedUnscoped` for `admin` too (any authenticated
    /// caller), so a branch-protection rule there would bind nobody -- the
    /// admin API must refuse to create one rather than silently accept a
    /// rule that enforces nothing. Also proves `alice`, an ordinary
    /// authenticated caller with no special standing, would otherwise have
    /// passed the (unconditional-on-org-less) admin check -- the exact
    /// mechanism the finding names.
    #[tokio::test]
    async fn branch_protection_cannot_be_configured_on_an_org_less_repository() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let alice = authenticated_as(&pool, "alice").await;
        let app = build_app(state);

        let suffix = Uuid::new_v4().simple().to_string();
        let (status, repo) =
            post_json_as(&app, Some(&alice), "/repos", serde_json::json!({ "path": format!("orgless-{suffix}") })).await;
        assert_eq!(status, StatusCode::CREATED, "sanity: org-less repo creation itself must still work");
        let repo_id = repo["id"].as_str().unwrap().to_string();

        let (status, _) = post_json_as(
            &app,
            Some(&alice),
            &format!("/repos/{repo_id}/branch-protection"),
            serde_json::json!({ "pattern": "main" }),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "an org-less repo's admin check is AllowedUnscoped for everyone -- a rule here would bind nobody, so \
             creation must be refused outright, not silently accepted"
        );
    }

    /// NF-9/NF-9b: same `AllowedUnscoped` reasoning as `mirror_cannot_be_configured_on_an_org_less_repository`
    /// and `branch_protection_cannot_be_configured_on_an_org_less_repository`
    /// -- an org-less repo's `admin` check passes for any authenticated
    /// caller, and it has no visibility/archive concept in
    /// `CasbinAuthorizer::enforce` to begin with (it's already maximally
    /// open via `Decision::AllowedUnscoped`), so `PATCH /repos/{id}` is
    /// refused outright rather than accepting a setting that would do
    /// nothing.
    #[tokio::test]
    async fn visibility_and_archive_cannot_be_set_on_an_org_less_repository() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let alice = authenticated_as(&pool, "alice").await;
        let app = build_app(state);

        let suffix = Uuid::new_v4().simple().to_string();
        let (status, repo) =
            post_json_as(&app, Some(&alice), "/repos", serde_json::json!({ "path": format!("orgless-{suffix}") })).await;
        assert_eq!(status, StatusCode::CREATED);
        let repo_id = repo["id"].as_str().unwrap().to_string();

        let (status, _) =
            patch_json_as(&app, Some(&alice), &format!("/repos/{repo_id}"), serde_json::json!({ "visibility": "internal" }))
                .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "an org-less repo has no admin distinct from any other caller");
    }

    /// `PATCH /repos/{id}` requires `admin` -- a `Reader` binding is not
    /// enough, matching `mirrors.rs`/`branch_protection.rs`'s own
    /// `authorize` helper.
    #[tokio::test]
    async fn patch_repo_requires_admin_on_the_repository() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let alice = authenticated_as(&pool, "alice").await;

        let suffix = Uuid::new_v4().simple().to_string();
        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "Acme", common::OrgSlug::new(format!("acme_{suffix}")).unwrap())
            .await
            .unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        let disk_path = state.storage.repo_dir(repo_id);
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("repo-{suffix}")).unwrap(), Some(org_id.as_uuid()), &disk_path.to_string_lossy())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Reader, metadata::Effect::Allow).await;

        let app = build_app(state);
        let (status, _) = patch_json_as(
            &app,
            Some(&alice),
            &format!("/repos/{}", repo_id.as_uuid()),
            serde_json::json!({ "visibility": "internal" }),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "a Reader holds no admin standing to change visibility/archive state");
    }

    /// NF-9/NF-9b end to end over the real HTTP API: `PATCH /repos/{id}`
    /// writes visibility/archive state, invalidates the authorizer's
    /// cache exactly like a role-binding write does, and the very next
    /// decision on a *different* endpoint (`POST .../comments`, `Write`-
    /// gated) reflects it immediately -- no restart, no waiting out
    /// `ORG_PATH_CACHE_TTL`. `crates/auth/tests/authz_matrix.rs` already
    /// proves the enforcer logic in isolation; this proves the real
    /// `repos.rs` handler is actually wired to it.
    #[tokio::test]
    async fn patching_a_repositorys_visibility_and_archive_state_takes_effect_on_the_very_next_request() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let alice = authenticated_as(&pool, "alice").await;
        let mallory = authenticated_as(&pool, "mallory").await;

        let suffix = Uuid::new_v4().simple().to_string();
        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "Acme", common::OrgSlug::new(format!("acme_{suffix}")).unwrap())
            .await
            .unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        let disk_path = state.storage.repo_dir(repo_id);
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("repo-{suffix}")).unwrap(), Some(org_id.as_uuid()), &disk_path.to_string_lossy())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Owner, metadata::Effect::Allow).await;
        let repo_url = format!("/repos/{}", repo_id.as_uuid());
        let comment_url = format!("/repos/{}/commits/{}/comments", repo_id.as_uuid(), "a".repeat(40));

        let app = build_app(state);

        // mallory holds no binding anywhere in this org -- both requests
        // below are the exact denial NF-9/NF-9b are meant to lift/impose.
        let (status, _) =
            post_json_as(&app, Some(&mallory), &comment_url, serde_json::json!({ "body": "x" })).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "sanity: mallory has no standing before any visibility change");

        let (status, body) = patch_json_as(&app, Some(&alice), &repo_url, serde_json::json!({ "visibility": "internal" })).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["visibility"], "internal");

        // NF-9: internal visibility opens Read, not Write -- mallory can
        // now clone/browse but still cannot comment.
        let (status, _) = get_json_as(&app, Some(&mallory), &format!("{repo_url}/tree")).await;
        assert_ne!(status, StatusCode::FORBIDDEN, "internal visibility should have opened Read to mallory immediately");
        let (status, _) = post_json_as(&app, Some(&mallory), &comment_url, serde_json::json!({ "body": "x" })).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "internal visibility must not open Write");

        // NF-9b: archiving denies alice's own Write, but she (an Admin)
        // can still unarchive it -- the trap the plan names by name.
        let (status, body) = patch_json_as(&app, Some(&alice), &repo_url, serde_json::json!({ "archived": true })).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body["archived_at"].is_string(), "archived_at should be set: {body}");

        let (status, _) = post_json_as(&app, Some(&alice), &comment_url, serde_json::json!({ "body": "x" })).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "an archived repository must deny Write, even for its own Owner");

        let (status, body) = patch_json_as(&app, Some(&alice), &repo_url, serde_json::json!({ "archived": false })).await;
        assert_eq!(status, StatusCode::OK, "an archived repository must still be unarchivable by an admin");
        assert!(body["archived_at"].is_null(), "archived_at should be cleared: {body}");

        let (status, _) = post_json_as(&app, Some(&alice), &comment_url, serde_json::json!({ "body": "x" })).await;
        assert_eq!(status, StatusCode::CREATED, "Write should be restored the moment the repository is unarchived");
    }

    // ------------------------------------------------------------------
    // NF-37 — repository delete: refuse rather than corrupt.
    // ------------------------------------------------------------------

    /// The real, successful path: `DELETE /repos/{id}` removes the
    /// Postgres row, publishes a real `RepositoryDeleted` outbox row (the
    /// signal `search_indexer`/`code_search_indexer` need — asserted here
    /// the same way NF-18's own `merge_request_lifecycle_events_land_real_outbox_rows_on_their_own_topics`
    /// asserts its events, not by waiting out a live Kafka round trip),
    /// and removes the real on-disk git directory.
    #[tokio::test]
    async fn delete_repo_removes_the_row_the_disk_directory_and_publishes_a_real_repository_deleted_event() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let alice = authenticated_as(&pool, "alice").await;

        let (org_id, bare_repo_path, repo_address) = create_test_repo_in_new_org(&state).await;
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Owner, metadata::Effect::Allow).await;
        seed_bare_repo(&bare_repo_path).await;
        let repo_id = state.metadata.resolve_org_qualified_path(&repo_address).await.unwrap();
        assert!(tokio::fs::metadata(&bare_repo_path).await.is_ok(), "sanity: the repo's own directory must exist before deletion");

        let app = build_app(state);

        let (status, body) = delete_as(&app, Some(&alice), &format!("/repos/{repo_id}")).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

        // The Postgres row is genuinely gone, not just hidden from list/read.
        let (status, _) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tree?ref=main")).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "the repository's own routes must 404 once it's deleted");

        // The real `RepositoryDeleted` outbox row -- the signal
        // `search_indexer`/`code_search_indexer` need, asserted the same
        // way NF-18's own MR-lifecycle test asserts its events.
        let deleted: (serde_json::Value,) = sqlx::query_as("SELECT payload FROM outbox WHERE topic = 'repository-deleted' AND event_key = $1")
            .bind(repo_id.to_string())
            .fetch_one(&pool)
            .await
            .expect("a real RepositoryDeleted outbox row must exist");
        assert_eq!(deleted.0["repo"], repo_id.to_string());

        // The real on-disk directory is gone, not just the metadata row.
        assert!(tokio::fs::metadata(&bare_repo_path).await.is_err(), "the repository's own on-disk directory must be removed");
    }

    /// Same restriction `patch_repo` already establishes for visibility/
    /// archive state, now for delete — an org-less repository has no
    /// `admin` distinct from any other authenticated caller, so deleting
    /// one through this route (rather than, say, direct DB access by an
    /// operator) is refused outright, not silently allowed for whichever
    /// authenticated caller happens to ask first.
    #[tokio::test]
    async fn delete_repo_refuses_an_org_less_repository() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let alice = authenticated_as(&pool, "alice").await;
        let (repo_id, _bare_repo_path) = create_test_repo(&state, &format!("orgless-delete-{}", Uuid::new_v4().simple())).await;

        let app = build_app(state);
        let (status, body) = delete_as(&app, Some(&alice), &format!("/repos/{repo_id}")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

        // Genuinely untouched -- a harmless no-op PATCH (`patch_repo`
        // itself 404s on a real `get_repository` miss) confirms the row
        // is still there. The repo itself has no commits yet, so its own
        // `/tree` route would 404 on an unborn HEAD regardless of
        // deletion state and isn't the right signal here.
        let (status, body) = patch_json_as(&app, Some(&alice), &format!("/repos/{repo_id}"), serde_json::json!({})).await;
        assert_ne!(status, StatusCode::NOT_FOUND, "a refused delete must not have removed the repository, got {body}");
    }

    /// The headline NF-37 proof, "refuse rather than corrupt": a
    /// fork-network root with a real, live fork cannot be deleted (409),
    /// exactly the case that would otherwise leave the fork's own
    /// `objects/info/alternates` pointing at a directory that no longer
    /// exists. Deleting the fork *first* (itself a real, successful
    /// delete — nothing else depends on it) clears the way, and the
    /// former root then deletes cleanly.
    #[tokio::test]
    async fn delete_repo_refuses_a_fork_network_root_with_live_forks_but_succeeds_once_they_are_gone() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let alice = authenticated_as(&pool, "alice").await;

        let (org_id, bare_repo_path, repo_address) = create_test_repo_in_new_org(&state).await;
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Owner, metadata::Effect::Allow).await;
        seed_bare_repo(&bare_repo_path).await;
        let root_id = state.metadata.resolve_org_qualified_path(&repo_address).await.unwrap();

        let app = build_app(state);

        let (status, forked) = post_json_as(
            &app,
            Some(&alice),
            &format!("/repos/{root_id}/fork"),
            serde_json::json!({ "path": format!("fork-{}", Uuid::new_v4().simple()), "org_id": org_id.as_uuid() }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{forked}");
        let fork_id = forked["id"].as_str().unwrap();

        // The root cannot be deleted while its real fork lives.
        let (status, body) = delete_as(&app, Some(&alice), &format!("/repos/{root_id}")).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        let (status, _) = get_json_as(&app, Some(&alice), &format!("/repos/{root_id}/tree")).await;
        assert_ne!(status, StatusCode::NOT_FOUND, "a refused delete must not have removed the network root");

        // The fork itself has no forks of its own -- it deletes cleanly.
        let (status, body) = delete_as(&app, Some(&alice), &format!("/repos/{fork_id}")).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

        // With its only fork gone, the former root now deletes cleanly too.
        let (status, body) = delete_as(&app, Some(&alice), &format!("/repos/{root_id}")).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    }

    /// Finding 5 (2026-07-30 review), user's call: forbid at the edge, same
    /// call as Finding 4. Forking an org-scoped repo with no destination
    /// `org_id` would land the fork -- a real ref/object share, not an
    /// empty shell -- in the org-less space, which is `read`/`write` for
    /// any authenticated caller: strictly wider than the source's own
    /// audience, with one authenticated POST and no other privilege.
    #[tokio::test]
    async fn forking_an_org_scoped_repository_requires_naming_a_destination_org() {
        let repo_root = tempfile::tempdir().unwrap();
        let (hook_listener, hook_tls, callback_base_url) = prepare_hook_listener();
        let pool = test_support::ephemeral_db_pool().await;
        let state = build_state(
            repo_root.path(),
            &repo_root.path().join(".search-index"),
            pool.clone(),
            EventProducer::new_without_ensuring_topic("127.0.0.1:9092").unwrap(),
            callback_base_url,
            hook_tls.client_paths.clone(),
            Arc::new(PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool.clone())),
        
        test_vault_config(),
        test_task_tracker_url(),
    )
        .await;
        let (org_id, bare_repo_path, address) = create_test_repo_in_new_org(&state).await;
        seed_bare_repo(&bare_repo_path).await;
        let repo_id = state.metadata.resolve_org_qualified_path(&address).await.unwrap();
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Reader, metadata::Effect::Allow).await;

        spawn_hook_listener(hook_listener, hook_tls, state.clone());
        let db_pool = state.db_pool.clone();
        let app = build_app(state);
        let alice = authenticated_as(&db_pool, "alice").await;

        let (status, _) = post_json_as(
            &app,
            Some(&alice),
            &format!("/repos/{repo_id}/fork"),
            serde_json::json!({ "path": format!("fork-{}", Uuid::new_v4().simple()) }),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "alice can read the org-scoped source, but forking it with no destination org_id would republish its \
             full history into the org-less, read/write-for-anyone space -- must be refused"
        );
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
            &repo_root.path().join(".search-index"),
            test_support::ephemeral_db_pool().await,
            EventProducer::new("127.0.0.1:9092").await.expect("failed to construct event producer"),
            callback_base_url,
            hook_tls.client_paths.clone(),
            real_test_jwt_verifier().await,
        
        test_vault_config(),
        test_task_tracker_url(),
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
            &repo_root.path().join(".search-index"),
            test_support::ephemeral_db_pool().await,
            EventProducer::new("127.0.0.1:9092").await.expect("failed to construct event producer"),
            format!("http://127.0.0.1:{}", addr.port()),
            internal_tls::HookClientPaths::unused(), // about lease timing, not hook outcomes
            real_test_jwt_verifier().await,
        
        test_vault_config(),
        test_task_tracker_url(),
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

    // ------------------------------------------------------------------
    // P1-10 — real multi-node concurrency, over a real shared filesystem
    // (`scripts/setup-shared-fs-mount.sh` — `sshfs`; real NFS/CephFS needs
    // root this sandbox doesn't have, user's call 2026-07-29).
    //
    // Every test below points TWO fully independent nodes' `repo_root` at
    // the same physical directory under the real mount, each a real
    // `AppState` + real `axum::serve` on its own socket, sharing one
    // Postgres pool the way two real cluster members would — not a
    // simulated foreign-holder string, which is as far as the single-node
    // tests elsewhere in this file (just above, and
    // `fence_check_reflects_real_lease_state_and_rejects_once_the_lease_is_taken_over`)
    // could go on their own.
    // ------------------------------------------------------------------

    /// A fresh, isolated subdirectory under the real shared-fs mount — the
    /// same per-test isolation `tempfile::tempdir()` gives everywhere else
    /// in this file, just rooted on the real mount instead of local NVMe.
    /// Checked against `/proc/mounts`, not `Path::is_dir()` — found by
    /// hand (`crates/storage`'s own copy of this exact check): an
    /// unmounted mountpoint directory still exists on disk and would
    /// otherwise silently look "mounted."
    /// Finding 11 (2026-07-30 review): `shared_fs_repo_root()` used to
    /// return a bare `PathBuf` with no cleanup, and every multi-node test
    /// below calls it once per run -- each `cargo test` permanently
    /// accumulated real bare repositories on the very filesystem §9's #1
    /// risk is about. `Deref<Target = Path>` means every existing call
    /// site (`&repo_root` passed to `spawn_test_node`'s `&Path` parameter)
    /// keeps compiling unchanged; the cleanup is now automatic on scope
    /// exit instead of relying on every test remembering to do it.
    struct SharedFsRoot(std::path::PathBuf);

    impl std::ops::Deref for SharedFsRoot {
        type Target = std::path::Path;
        fn deref(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl Drop for SharedFsRoot {
        fn drop(&mut self) {
            // Best-effort and silent: a real bare repo can be actively
            // mmap'd (open_pack) by a task this guard doesn't wait on, and
            // cleanup failing must never fail the test whose real
            // assertions already ran and passed.
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn shared_fs_repo_root() -> SharedFsRoot {
        let mount = std::path::PathBuf::from("/tmp/platform-shared-fs/mount");
        let mounts = std::fs::read_to_string("/proc/mounts").expect("failed to read /proc/mounts");
        let is_mounted =
            mounts.lines().any(|line| line.split_whitespace().nth(1) == Some(mount.to_str().unwrap()));
        assert!(
            is_mounted,
            "shared-fs mount not active at {} -- run ./scripts/setup-shared-fs-mount.sh first",
            mount.display()
        );
        let root = mount.join(format!("test-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        SharedFsRoot(root)
    }

    /// One simulated cluster node: a real `AppState` plus a real,
    /// separately bound `axum::serve` task. `state` is kept (not just the
    /// socket address) so a test can reach into it directly — its own
    /// `node_id`, its own `repo_address_cache`, its own `db_pool` handle —
    /// the way only that node's own process could see its own state.
    struct TestNode {
        state: AppState,
        addr: std::net::SocketAddr,
        /// NF-29: kept alive for exactly as long as `state` is — `state`'s
        /// own `search_index` has real open file handles into this
        /// directory (tantivy's mmap'd segments), so dropping this early
        /// (deleting the directory out from under a still-live index)
        /// would be the wrong lifetime, the same reasoning `SharedFsRoot`'s
        /// own doc gives for its identical Drop-based cleanup shape. Never
        /// read directly — its only job is outliving `state`.
        #[allow(dead_code)]
        search_index_dir: tempfile::TempDir,
    }

    async fn rev_parse(cwd: &str, rev: &str) -> String {
        let output = tokio::process::Command::new("git")
            .args(["rev-parse", rev])
            .current_dir(cwd)
            .output()
            .await
            .unwrap();
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    async fn spawn_test_node(repo_root: &std::path::Path, pool: sqlx::PgPool) -> TestNode {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        // NF-29: a real, independent, node-local directory -- **not**
        // nested under `repo_root`, which every caller of this helper
        // deliberately shares across simulated nodes (`shared_fs_repo_root`)
        // to exercise exactly the collision this on-disk index must not
        // hit. This is the real two-node proof for that: if this ever
        // regressed back to a `repo_root`-relative path, every multi-node
        // test using this helper would start failing with a real tantivy
        // `Error::FileAlreadyExists` the moment a second node started up.
        let search_index_dir = tempfile::tempdir().unwrap();
        let state = build_state(
            repo_root,
            search_index_dir.path(),
            pool.clone(),
            EventProducer::new_without_ensuring_topic("127.0.0.1:9092").unwrap(),
            format!("http://127.0.0.1:{}", addr.port()),
            internal_tls::HookClientPaths::unused(),
            Arc::new(PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool)),

        test_vault_config(),
        test_task_tracker_url(),
    )
        .await;
        let returned_state = state.clone();
        let app = build_app(state);
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        TestNode { state: returned_state, addr, search_index_dir }
    }

    /// **(a): the write lease genuinely serialises concurrent pushes to the
    /// same repository from *different* real nodes, over a real shared
    /// filesystem** — two racing pushes, neither lost, neither
    /// interleaved, the repository left `fsck`-clean. Each node pushes its
    /// own new branch (no git-level ref conflict at all), so any failure
    /// this test catches is about the lease/shared-filesystem interaction,
    /// not an ordinary non-fast-forward rejection.
    #[tokio::test]
    async fn concurrent_pushes_from_two_real_nodes_to_the_same_repo_over_shared_fs_never_corrupt_it() {
        let repo_root = shared_fs_repo_root();
        let pool = test_support::ephemeral_db_pool().await;
        let node_a = spawn_test_node(&repo_root, pool.clone()).await;
        let node_b = spawn_test_node(&repo_root, pool.clone()).await;
        assert_ne!(node_a.state.node_id, node_b.state.node_id, "two real nodes must have distinct identities");

        let repo_path = format!("racetest-{}", Uuid::new_v4().simple());
        let (_, bare_repo_path) = create_test_repo(&node_a.state, &repo_path).await;
        seed_bare_repo(&bare_repo_path).await;

        let url_a = pat_remote_url(&pool, "alice", node_a.addr, &repo_path).await;
        let url_b = pat_remote_url(&pool, "alice", node_b.addr, &repo_path).await;

        async fn prepare_and_push(remote_url: String, branch: String) -> (bool, Instant, Instant) {
            let work_root = tempfile::tempdir().unwrap();
            let work = work_root.path().join("work");
            run_git(&["clone", &remote_url, work.to_str().unwrap()], work_root.path().to_str().unwrap()).await;
            let work_dir = work.to_str().unwrap();
            run_git(&["checkout", "main"], work_dir).await;
            run_git(&["config", "user.email", "test@example.com"], work_dir).await;
            run_git(&["config", "user.name", "Test"], work_dir).await;
            run_git(&["checkout", "-b", &branch], work_dir).await;
            std::fs::write(work.join("seed.txt"), format!("{branch}\n")).unwrap();
            run_git(&["commit", "-am", &branch], work_dir).await;
            let start = Instant::now();
            let ok = try_git_push(work_dir, &remote_url, &branch, false).await;
            let end = Instant::now();
            (ok, start, end)
        }

        let push_a = tokio::spawn(prepare_and_push(url_a, "node-a-branch".to_string()));
        let push_b = tokio::spawn(prepare_and_push(url_b, "node-b-branch".to_string()));
        let (ok_a, start_a, end_a) = push_a.await.unwrap();
        let (ok_b, start_b, end_b) = push_b.await.unwrap();
        println!("node A push: {start_a:?}..{end_a:?}; node B push: {start_b:?}..{end_b:?}");
        assert!(ok_a, "node A's push must succeed");
        assert!(ok_b, "node B's push must succeed");

        let refs = git_for_each_ref(&bare_repo_path).await;
        assert!(refs.iter().any(|(name, _)| name == "refs/heads/node-a-branch"), "node A's branch must exist");
        assert!(refs.iter().any(|(name, _)| name == "refs/heads/node-b-branch"), "node B's branch must exist");

        // The real point of this test: the repository itself, on the real
        // shared filesystem, is not corrupted -- exactly the silent-loss
        // failure mode a filesystem with weaker-than-local-disk locking
        // guarantees could produce under two genuinely concurrent writers.
        let fsck = tokio::process::Command::new("git")
            .arg("-C")
            .arg(&bare_repo_path)
            .args(["fsck", "--full", "--strict"])
            .output()
            .await
            .unwrap();
        assert!(
            fsck.status.success(),
            "the repository must be fsck-clean after two real concurrent pushes over the shared fs: {}",
            String::from_utf8_lossy(&fsck.stderr)
        );
    }

    /// **(a), the direct mechanical proof** — the test above proves the
    /// *end state* survives two real racing pushes; this proves the
    /// *mechanism* that's supposed to make that true actually engages
    /// across two real, distinct node identities, not a same-process
    /// simulated foreign holder (`push_waits_for_a_write_lease_held_by_another_node`,
    /// above, is the single-process version of this same proof).
    ///
    /// **Verify-by-breaking note, recorded honestly rather than glossed
    /// over:** the corruption test above was also run with the lease
    /// acquisition disabled (`git_http.rs`'s `lease::acquire_waiting` call
    /// short-circuited), three times, against real `sshfs` — every run
    /// still passed. Different branches means no git-level ref conflict at
    /// all, and `sshfs`'s SFTP-backed semantics evidently held up without
    /// our own serialization in this shape of race, on this box. That is a
    /// real, useful data point about the specific substitute filesystem
    /// this session is using (`sshfs`, not real NFS/CephFS — see this
    /// section's own header comment for why), not evidence the lease is
    /// unnecessary: real NFS's locking semantics are documented as weaker
    /// than `sshfs`'s in exactly the way `ARCHITECTURE.md` §9's #1 risk
    /// names, and §3.3's design reasoning (two receive-pack processes must
    /// never touch the same repository directory concurrently, full stop)
    /// does not depend on any particular filesystem's forgiveness. This
    /// test is the one that actually fails if the mechanism itself breaks.
    #[tokio::test]
    async fn a_second_real_nodes_push_genuinely_waits_for_the_first_real_nodes_held_lease() {
        let repo_root = shared_fs_repo_root();
        let pool = test_support::ephemeral_db_pool().await;
        let node_a = spawn_test_node(&repo_root, pool.clone()).await;
        let node_b = spawn_test_node(&repo_root, pool.clone()).await;

        let repo_path = format!("blocktest-{}", Uuid::new_v4().simple());
        let (repo_id, bare_repo_path) = create_test_repo(&node_a.state, &repo_path).await;
        seed_bare_repo(&bare_repo_path).await;

        // Node A holds the lease for real, under its own real node_id --
        // not a fabricated "foreign-node" string.
        let node_a_lease = lease::try_acquire(&pool, repo_id.as_uuid(), lease::PUSH, &node_a.state.node_id)
            .await
            .unwrap()
            .expect("the lease should be free before the test starts");

        let url_b = pat_remote_url(&pool, "alice", node_b.addr, &repo_path).await;
        let work_root = tempfile::tempdir().unwrap();
        let work = work_root.path().join("work");
        run_git(&["clone", &url_b, work.to_str().unwrap()], work_root.path().to_str().unwrap()).await;
        let work_dir = work.to_str().unwrap().to_string();
        run_git(&["checkout", "main"], &work_dir).await;
        run_git(&["config", "user.email", "test@example.com"], &work_dir).await;
        run_git(&["config", "user.name", "Test"], &work_dir).await;
        std::fs::write(work.join("seed.txt"), b"node b\n").unwrap();
        run_git(&["commit", "-am", "node b"], &work_dir).await;

        let push = tokio::spawn(async move { try_git_push(&work_dir, &url_b, "main", false).await });
        // 3s, not the 400ms `push_waits_for_a_write_lease_held_by_another_node`
        // uses on local NVMe -- found by hand that 400ms is too short over
        // real `sshfs` to distinguish "genuinely blocked" from "just slow":
        // a real push with the lease bypassed entirely still hadn't
        // finished at 400ms purely from network-filesystem latency, which
        // would have made this assertion pass for the wrong reason. A full
        // clone+commit+push cycle with no lease involved measured ~1.8s
        // end to end on this box; 3s gives real margin above that while
        // staying far below the 30s `acquire_waiting` timeout a genuinely
        // still-waiting push would be nowhere near.
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(
            !push.is_finished(),
            "node B's push completed while node A's real lease was held -- cross-node serialization is not \
             actually happening, it just looked like it was"
        );

        lease::release(&pool, &node_a_lease).await.unwrap();
        let ok = tokio::time::timeout(Duration::from_secs(20), push)
            .await
            .expect("node B's push should complete once node A's lease is released")
            .expect("push task panicked");
        assert!(ok, "node B's push should succeed once it actually gets the lease");
    }

    /// **(c), part 1: pushes to *different* repositories, from two real
    /// nodes, over the real shared fs, stay parallel** — the write lease
    /// is per-repo, so node A pushing repo 1 must never wait on node B
    /// pushing repo 2. Proven by holding node A's lease on repo 1 for a
    /// real, deliberately-long window (well past what an unrelated push
    /// should ever need to wait) and confirming node B's push to repo 2
    /// still completes quickly regardless.
    #[tokio::test]
    async fn pushes_to_different_repos_from_two_real_nodes_stay_parallel_over_shared_fs() {
        let repo_root = shared_fs_repo_root();
        let pool = test_support::ephemeral_db_pool().await;
        let node_a = spawn_test_node(&repo_root, pool.clone()).await;
        let node_b = spawn_test_node(&repo_root, pool.clone()).await;

        let repo_1_path = format!("paralleltest-1-{}", Uuid::new_v4().simple());
        let (repo_1_id, _) = create_test_repo(&node_a.state, &repo_1_path).await;
        let repo_2_path = format!("paralleltest-2-{}", Uuid::new_v4().simple());
        let (_, bare_repo_2_path) = create_test_repo(&node_b.state, &repo_2_path).await;
        seed_bare_repo(&bare_repo_2_path).await;

        // Node A holds repo 1's lease for real, for a window well past any
        // reasonable time an unrelated push to a *different* repo should
        // ever need to wait.
        let node_a_lease = lease::try_acquire(&pool, repo_1_id.as_uuid(), lease::PUSH, &node_a.state.node_id)
            .await
            .unwrap()
            .expect("repo 1's lease should be free before the test starts");

        let url_b = pat_remote_url(&pool, "alice", node_b.addr, &repo_2_path).await;
        let work_root = tempfile::tempdir().unwrap();
        let work = work_root.path().join("work");
        run_git(&["clone", &url_b, work.to_str().unwrap()], work_root.path().to_str().unwrap()).await;
        let work_dir = work.to_str().unwrap().to_string();
        run_git(&["checkout", "main"], &work_dir).await;
        run_git(&["config", "user.email", "test@example.com"], &work_dir).await;
        run_git(&["config", "user.name", "Test"], &work_dir).await;
        std::fs::write(work.join("seed.txt"), b"repo 2\n").unwrap();
        run_git(&["commit", "-am", "repo 2"], &work_dir).await;

        let ok = tokio::time::timeout(Duration::from_secs(10), try_git_push(&work_dir, &url_b, "main", false))
            .await
            .expect(
                "node B's push to repo 2 must not wait on node A's unrelated lease on repo 1 -- \
                 the per-repo write lease has become a global one",
            );
        assert!(ok, "node B's push to its own unrelated repo should succeed");

        lease::release(&pool, &node_a_lease).await.unwrap();
    }

    /// **(c), part 2: reads take no lease at all, from a real second
    /// node, over the real shared fs.** Generalizes
    /// `clone_is_not_blocked_by_a_held_write_lease` (below, single-process)
    /// to two genuinely independent node identities and processes.
    #[tokio::test]
    async fn a_clone_from_one_node_is_not_blocked_by_another_real_nodes_held_write_lease() {
        let repo_root = shared_fs_repo_root();
        let pool = test_support::ephemeral_db_pool().await;
        let node_a = spawn_test_node(&repo_root, pool.clone()).await;
        let node_b = spawn_test_node(&repo_root, pool.clone()).await;

        let repo_path = format!("readtest-{}", Uuid::new_v4().simple());
        let (repo_id, bare_repo_path) = create_test_repo(&node_a.state, &repo_path).await;
        seed_bare_repo(&bare_repo_path).await;

        let node_a_lease = lease::try_acquire(&pool, repo_id.as_uuid(), lease::PUSH, &node_a.state.node_id)
            .await
            .unwrap()
            .expect("the lease should be free before the test starts");

        let url_b = pat_remote_url(&pool, "alice", node_b.addr, &repo_path).await;
        let dest = tempfile::tempdir().unwrap();
        let ok = tokio::time::timeout(Duration::from_secs(10), try_git_clone(&url_b, &dest.path().join("cloned")))
            .await
            .expect(
                "a clone from a second real node must not wait on another real node's held write lease -- \
                 reads are supposed to be fully stateless across every node (§4.3)",
            );
        assert!(ok, "the clone itself should succeed");

        lease::release(&pool, &node_a_lease).await.unwrap();
    }

    /// **(b): close-to-open consistency over the real shared fs mount** —
    /// once node A's push completes and releases the lease, the *next*
    /// holder (a genuinely different node, a genuinely different process,
    /// its own FUSE/SSH client-side state) must see node A's write
    /// immediately, not a stale pre-write view. This is the one property
    /// the task's own DoD singles out: *"if the mount cannot satisfy this,
    /// that is the trigger to reconsider the arbitration model — record
    /// it, don't work around it."* Two real, separate real `git` client
    /// processes (a fresh `clone` from node B, not a cached view any
    /// earlier command in this test might have warmed) is what makes this
    /// an honest test of the mount's own consistency, not of anything this
    /// codebase controls.
    #[tokio::test]
    async fn a_push_from_one_node_is_immediately_visible_to_the_next_holder_on_another_node_over_shared_fs() {
        let repo_root = shared_fs_repo_root();
        let pool = test_support::ephemeral_db_pool().await;
        let node_a = spawn_test_node(&repo_root, pool.clone()).await;
        let node_b = spawn_test_node(&repo_root, pool.clone()).await;

        let repo_path = format!("cotest-{}", Uuid::new_v4().simple());
        let (_, bare_repo_path) = create_test_repo(&node_a.state, &repo_path).await;
        seed_bare_repo(&bare_repo_path).await;

        // Node A pushes a real commit through its own real HTTP endpoint —
        // acquires the lease, runs the real receive-pack subprocess over
        // the shared fs, releases the lease, exactly the real push path.
        let url_a = pat_remote_url(&pool, "alice", node_a.addr, &repo_path).await;
        let work_root = tempfile::tempdir().unwrap();
        let work = work_root.path().join("work");
        run_git(&["clone", &url_a, work.to_str().unwrap()], work_root.path().to_str().unwrap()).await;
        let work_dir = work.to_str().unwrap();
        run_git(&["checkout", "main"], work_dir).await;
        run_git(&["config", "user.email", "test@example.com"], work_dir).await;
        run_git(&["config", "user.name", "Test"], work_dir).await;
        std::fs::write(work.join("seed.txt"), b"written by node a\n").unwrap();
        run_git(&["commit", "-am", "node a's write"], work_dir).await;
        assert!(try_git_push(work_dir, &url_a, "main", false).await, "node A's push should succeed");
        let expected_head = rev_parse(work_dir, "HEAD").await;

        // Immediately — no artificial delay — node B (a different real
        // process, a different real node identity) clones the SAME
        // repository through its OWN endpoint. If the shared filesystem
        // only gives eventual consistency (a stale attribute/data cache
        // window on the FUSE/SSH client side), this clone could see the
        // pre-write state.
        let url_b = pat_remote_url(&pool, "alice", node_b.addr, &repo_path).await;
        let dest = tempfile::tempdir().unwrap();
        let target = dest.path().join("cloned-by-b");
        assert!(try_git_clone(&url_b, &target).await, "node B's clone should succeed");
        let observed_head = rev_parse(target.to_str().unwrap(), "HEAD").await;

        assert_eq!(
            observed_head, expected_head,
            "node B must see node A's just-completed write immediately -- if this fails, the shared \
             filesystem does not provide close-to-open consistency, which is the §3.3 trigger to \
             reconsider the write-arbitration model, not to paper over with a retry"
        );
        assert_eq!(
            std::fs::read_to_string(target.join("seed.txt")).unwrap(),
            "written by node a\n",
            "and the actual content must match, not just the ref"
        );
    }

    /// **(d), part 1: renewal genuinely defeats a premature takeover
    /// attempt by a second *real* node.** Finding 4's own tests proved
    /// renewal and fencing work; this re-proves the specific thing P1-10
    /// asks for that single-node testing couldn't — that a renewal from
    /// node A's real identity is what stands between node B (a real,
    /// distinct node, genuinely trying to take over) and a successful
    /// takeover, not an artifact of both checks running in the same
    /// process.
    #[tokio::test]
    async fn lease_renewal_from_one_real_node_defeats_a_premature_takeover_by_another_real_node() {
        let repo_root = shared_fs_repo_root();
        let pool = test_support::ephemeral_db_pool().await;
        let node_a = spawn_test_node(&repo_root, pool.clone()).await;
        let node_b = spawn_test_node(&repo_root, pool.clone()).await;
        let repo_id = Uuid::new_v4();

        let handle = lease::try_acquire(&pool, repo_id, lease::PUSH, &node_a.state.node_id)
            .await
            .unwrap()
            .expect("the lease should be free before the test starts");

        // Simulate "about to expire, but node A is genuinely still
        // working" — a legitimately slow push, not a crash.
        sqlx::query("UPDATE job_lease SET expires_at = now() + interval '1 second' WHERE repo_id = $1")
            .bind(repo_id)
            .execute(&pool)
            .await
            .unwrap();

        assert!(
            lease::renew(&pool, &handle).await.unwrap(),
            "node A's real renewal call should succeed while it's still the real holder"
        );

        // Node B — a real, distinct node identity — now tries to take
        // over. It must fail: node A's renewal already pushed the expiry
        // back out.
        let takeover = lease::try_acquire(&pool, repo_id, lease::PUSH, &node_b.state.node_id).await.unwrap();
        assert!(
            takeover.is_none(),
            "node B must not be able to take over a lease node A just renewed -- if this fails, renewal from a \
             real holder isn't actually protecting a legitimately slow push from a real competing node"
        );

        lease::release(&pool, &handle).await.unwrap();
    }

    /// **(d), part 2: if node A genuinely stops renewing (a crash, not a
    /// slow push), a real second node's takeover succeeds, and node A's
    /// own real `pre-receive` fence check correctly reports the loss** —
    /// over the real internal mTLS listener, exactly what a real
    /// `pre-receive` hook would call right before applying any ref update.
    /// `fence_check_reflects_real_lease_state_and_rejects_once_the_lease_is_taken_over`
    /// (above) already proves this against a fabricated "impostor-node"
    /// string in one process; this is the same property with a real
    /// second node's own real identity and its own real internal listener
    /// doing the taking-over.
    #[tokio::test]
    async fn fencing_on_one_real_node_catches_a_genuine_takeover_by_another_real_node() {
        let repo_root = shared_fs_repo_root();
        let (hook_listener_a, hook_tls_a, callback_a) = prepare_hook_listener();
        let client_paths_a = hook_tls_a.client_paths.clone();
        let pool = test_support::ephemeral_db_pool().await;
        // NF-29: a real, independent, node-local dir -- `repo_root` here is
        // the *shared* multi-node mount (`shared_fs_repo_root()`), exactly
        // the case a repo_root-relative search index path must not share.
        let search_index_dir_a = tempfile::tempdir().unwrap();
        let state_a = build_state(
            &repo_root,
            search_index_dir_a.path(),
            pool.clone(),
            EventProducer::new_without_ensuring_topic("127.0.0.1:9092").unwrap(),
            callback_a.clone(),
            client_paths_a.clone(),
            Arc::new(PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool.clone())),
        
        test_vault_config(),
        test_task_tracker_url(),
    )
        .await;
        let node_a_id = state_a.node_id.clone();
        spawn_hook_listener(hook_listener_a, hook_tls_a, state_a);
        tokio::time::sleep(Duration::from_millis(100)).await;

        let node_b = spawn_test_node(&repo_root, pool.clone()).await;
        let repo_id = Uuid::new_v4();

        lease::try_acquire(&pool, repo_id, lease::PUSH, &node_a_id).await.unwrap().expect("lease should be free");

        // Node A genuinely stops renewing — simulate the TTL having
        // lapsed with no heartbeat, exactly a crashed node's shape.
        sqlx::query("UPDATE job_lease SET expires_at = now() - interval '1 second' WHERE repo_id = $1")
            .bind(repo_id)
            .execute(&pool)
            .await
            .unwrap();

        // Node B — real, distinct, its own identity — takes over for real.
        let takeover =
            lease::try_acquire(&pool, repo_id, lease::PUSH, &node_b.state.node_id).await.unwrap();
        assert!(takeover.is_some(), "node B's takeover of a genuinely expired lease should succeed");

        // Node A's own real fence-check, over its own real internal mTLS
        // listener, must now say "not held" -- the exact check its own
        // pre-receive hook would make before letting any ref update land.
        let fence_url = format!("{callback_a}/internal/hooks/fence-check");
        let output = tokio::process::Command::new("curl")
            .args([
                "-sS",
                "-o",
                "/dev/null",
                "-w",
                "%{http_code}",
                "-X",
                "POST",
                &fence_url,
                "--cert",
                client_paths_a.cert.to_str().unwrap(),
                "--key",
                client_paths_a.key.to_str().unwrap(),
                "--cacert",
                client_paths_a.ca.to_str().unwrap(),
                "-H",
                &format!("X-Repo-Id: {repo_id}"),
            ])
            .output()
            .await
            .unwrap();
        let status: i32 = String::from_utf8_lossy(&output.stdout).parse().unwrap();
        assert_eq!(
            status, 409,
            "node A's own fence check must report the lease lost to node B's real takeover, not still say 200"
        );
    }

    /// Finding 11 (2026-07-30 review): restarts the dev Postgres container
    /// on `drop`, which runs during a panicking unwind as well as a normal
    /// return -- unlike the `tokio::time::timeout(...).unwrap_or(false)`
    /// pattern the outage probe below uses, which only absorbs a
    /// *timeout*, not a panic inside the probed future. `Drop::drop` is
    /// synchronous, so this shells out via `std::process::Command`
    /// (blocking), not the `tokio::process` used everywhere else in this
    /// file -- acceptable here since nothing else needs this test's
    /// single-threaded runtime at the exact moment a `Drop` impl runs.
    struct PostgresRestartGuard<'a> {
        engine: &'a str,
        workspace_root: &'a std::path::Path,
    }

    impl Drop for PostgresRestartGuard<'_> {
        fn drop(&mut self) {
            let status = std::process::Command::new(self.engine)
                .args(["compose", "start", "postgres"])
                .current_dir(self.workspace_root)
                .status();
            match status {
                Ok(s) if s.success() => {}
                other => eprintln!(
                    "CRITICAL: failed to restart the dev Postgres container after a test stopped it ({other:?}) \
                     -- fix this by hand before trusting the stack"
                ),
            }
        }
    }

    /// **(e): reads keep serving from *each node's own* cache during a
    /// real Postgres outage, across two real nodes** — the exact property
    /// Finding 3 found false and fixed, re-proven here under the
    /// multi-node conditions that finding's own single-process
    /// verification could not cover (`tasks/phase-1-context.md`'s Finding
    /// 3 entry says so explicitly, and this task's DoD names it as the
    /// thing P1-10 should re-prove for real). `#[ignore]`d: this stops
    /// the real shared dev Postgres container, which would spuriously
    /// break every *other* concurrently-running test in a parallel
    /// `cargo test --workspace` sweep — run in isolation:
    /// `cargo test -p server -- --ignored --test-threads=1
    /// each_nodes_reads_keep_serving_from_its_own_cache_during_a_real_postgres_outage`.
    #[tokio::test]
    #[ignore]
    async fn each_nodes_reads_keep_serving_from_its_own_cache_during_a_real_postgres_outage() {
        let repo_root = shared_fs_repo_root();
        let pool = test_support::ephemeral_db_pool().await;
        let node_a = spawn_test_node(&repo_root, pool.clone()).await;
        let node_b = spawn_test_node(&repo_root, pool.clone()).await;

        let repo_path = format!("outagetest-{}", Uuid::new_v4().simple());
        let (_, bare_repo_path) = create_test_repo(&node_a.state, &repo_path).await;
        seed_bare_repo(&bare_repo_path).await;

        let url_a = pat_remote_url(&pool, "alice", node_a.addr, &repo_path).await;
        let url_b = pat_remote_url(&pool, "alice", node_b.addr, &repo_path).await;

        // Warm BOTH nodes' own caches with a real successful read via
        // their OWN endpoints -- `repo_address_cache` is per-`AppState`,
        // so node B warming its cache is not something node A's read
        // could ever do on its behalf.
        let warm_root = tempfile::tempdir().unwrap();
        assert!(try_git_clone(&url_a, &warm_root.path().join("warm-a")).await, "warm-up clone via node A should succeed");
        assert!(try_git_clone(&url_b, &warm_root.path().join("warm-b")).await, "warm-up clone via node B should succeed");

        let engine = std::env::var("CONTAINER_ENGINE").unwrap_or_else(|_| "podman".to_string());
        // `podman compose` resolves `docker-compose.yml` relative to its
        // own cwd, not this crate's -- `cargo test`'s cwd is the package
        // directory (`apps/server`), not the workspace root the compose
        // file actually lives in.
        let workspace_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let stop = tokio::process::Command::new(&engine)
            .args(["compose", "stop", "postgres"])
            .current_dir(&workspace_root)
            .status()
            .await;
        assert!(stop.is_ok_and(|s| s.success()), "failed to stop the dev Postgres container -- is the dev stack up?");

        // Finding 11 (2026-07-30 review): the previous shape restarted
        // Postgres with an explicit command placed *after* the outage
        // probes, reasoning "unconditionally, even if the assertions below
        // are about to fail." True for an assertion failure, but
        // `tokio::time::timeout(...).unwrap_or(false)` only absorbs a
        // *timeout* -- a panic inside the probed future (e.g.
        // `tempfile::tempdir().unwrap()`, or `try_git_clone`'s own
        // `.expect("failed to spawn git clone")`) unwinds straight past
        // that explicit restart, leaving the shared dev Postgres stopped
        // for every other test. A `Drop` guard is strictly stronger:
        // `drop` runs on unwind too, not just on a normal return.
        let _pg_restart_guard = PostgresRestartGuard { engine: &engine, workspace_root: &workspace_root };

        let outage_result = async {
            let dest_a = tempfile::tempdir().unwrap();
            let dest_b = tempfile::tempdir().unwrap();
            // 30s, not a tight bound: the DoD property is "still serves,"
            // not "serves within N ms" -- the pool's own 5s acquire_timeout
            // (test_support::ephemeral_db_pool, matching apps/server::main's
            // production tightening, Finding 3) already bounds the one real
            // cost, a failed Postgres attempt, before the cache fallback
            // takes over.
            let ok_a =
                tokio::time::timeout(Duration::from_secs(30), try_git_clone(&url_a, &dest_a.path().join("mid-outage-a")))
                    .await
                    .unwrap_or(false);
            let ok_b =
                tokio::time::timeout(Duration::from_secs(30), try_git_clone(&url_b, &dest_b.path().join("mid-outage-b")))
                    .await
                    .unwrap_or(false);
            (ok_a, ok_b)
        }
        .await;

        // The guard's `Drop` restarts Postgres, but `drop` is synchronous
        // and cannot itself sleep -- give it a moment to accept connections
        // again here, on the still-live happy path, before this test's own
        // connection pool (and every other test's) leans on it. If a panic
        // happened above, this line never runs, but the restart itself
        // still did (via `drop` during unwind) -- the sleep is a courtesy
        // to the *next* test, not a correctness requirement of this one.
        drop(_pg_restart_guard);
        tokio::time::sleep(Duration::from_secs(2)).await;

        let (ok_a, ok_b) = outage_result;
        assert!(
            ok_a,
            "node A's read must keep serving from its own warmed cache during a real Postgres outage -- \
             this is the property Finding 3 fixed; a regression here means it silently broke again"
        );
        assert!(
            ok_b,
            "node B's read must keep serving from its own warmed cache too -- proving this genuinely works \
             per-node, not just for whichever process happened to run the fix's own original verification"
        );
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
            &repo_root.path().join(".search-index"),
            test_support::ephemeral_db_pool().await,
            EventProducer::new("127.0.0.1:9092").await.expect("failed to construct event producer"),
            format!("http://127.0.0.1:{}", addr.port()),
            internal_tls::HookClientPaths::unused(), // clone-only test, no push
            real_test_jwt_verifier().await,
        
        test_vault_config(),
        test_task_tracker_url(),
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
            &repo_root.path().join(".search-index"),
            test_support::ephemeral_db_pool().await,
            EventProducer::new("127.0.0.1:9092")
                .await
                .expect("failed to construct event producer"),
            "http://127.0.0.1:0".to_string(), // unused: hook not installed here
            internal_tls::HookClientPaths::unused(),
            real_test_jwt_verifier().await,
        
        test_vault_config(),
        test_task_tracker_url(),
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
            &repo_root.path().join(".search-index"),
            test_support::ephemeral_db_pool().await,
            EventProducer::new("127.0.0.1:9092")
                .await
                .expect("failed to construct event producer"),
            "http://127.0.0.1:0".to_string(), // unused: no push happens here
            internal_tls::HookClientPaths::unused(),
            real_test_jwt_verifier().await,
        
        test_vault_config(),
        test_task_tracker_url(),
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

    /// NF-12 follow-up, found live rather than assumed: under strict
    /// mode `CasbinAuthorizer::enforce` denies *every* caller from ever
    /// reading or writing an org-less resource, with no carve-out for
    /// the resource's own creator — so `POST /repos` with no `org_id`
    /// used to succeed and hand back a `201` for a repository that was
    /// then permanently unreachable by anyone, including whoever just
    /// created it. `create_repo` now refuses that request outright
    /// (`400`) under strict mode, before anything is created on disk or
    /// in the database.
    #[tokio::test]
    async fn creating_an_org_less_repo_is_rejected_outright_under_strict_mode() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        state.authorizer.set_strict_org_scoping(true);
        let alice = authenticated_as(&state.db_pool, "alice").await;
        let app = build_app(state);

        let (status, body) =
            post_json_as(&app, Some(&alice), "/repos", serde_json::json!({ "path": format!("nf12-strict-{}", Uuid::new_v4().simple()) })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "an org-less repo must be refused under strict mode, not silently created unreachable: {body}");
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
            &repo_root.path().join(".search-index"),
            test_support::ephemeral_db_pool().await,
            EventProducer::new("127.0.0.1:9092")
                .await
                .expect("failed to construct event producer"),
            callback_base_url,
            hook_tls.client_paths.clone(),
            real_test_jwt_verifier().await,
        
        test_vault_config(),
        test_task_tracker_url(),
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
        let consumer = test_kafka_consumer(&format!("test-{}", Uuid::new_v4()), crate::events::REPOSITORY_UPDATED_TOPIC);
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

    /// P4-3: real partial clone, over the real HTTP transport, driven by
    /// the real `git` CLI -- the same "drive the real client, not a
    /// mock" discipline every other git-facing test in this file already
    /// follows. Reproduces this task's own kickoff spike (`tasks/phase-4-context.md`)
    /// as a real, committed regression: a monorepo-shaped fixture (three
    /// sibling directories, each with its own real, sizeable blob) is
    /// pushed once; a full clone and a sparse partial clone (`--filter=blob:none
    /// --sparse` + `sparse-checkout set` on just one directory) are each
    /// measured by real on-disk `.git` size (`du -sb`, raw bytes) and the
    /// partial clone must be markedly smaller -- proving both that the
    /// server actually advertises/honors the filter (a server that
    /// silently ignores it, this test's own real starting state before
    /// `create_repo` set `uploadpack.allowFilter`, would show *no*
    /// difference between the two clones) and that the on-demand fetch
    /// path for the one directory's own blobs still works (a checkout
    /// that fails to lazily resolve them would fail the clone outright,
    /// not just be the same size).
    #[tokio::test]
    async fn partial_clone_of_a_monorepo_fixture_transfers_measurably_fewer_bytes() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let issued = auth::pat::create(&state.db_pool, "alice", "partial clone test", None).await.expect("failed to mint a test PAT");
        let repo_path = format!("partialclone-{}", Uuid::new_v4().simple());
        let (_repo_id, _bare_repo_path) = create_test_repo(&state, &repo_path).await;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let bound_addr = listener.local_addr().unwrap();
        let app = build_app(state);
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let remote_url = format!("http://git:{}@127.0.0.1:{}/{repo_path}.git", issued.token, bound_addr.port());

        // Seed a real 3-directory "monorepo" -- each directory's own real,
        // sizeable (not trivially-compressible) blob, matching this
        // task's own kickoff spike exactly.
        let seed_root = tempfile::tempdir().unwrap();
        let seed = seed_root.path().join("seed");
        std::fs::create_dir_all(&seed).unwrap();
        run_git(&["init", "-q", "--initial-branch=main"], seed.to_str().unwrap()).await;
        run_git(&["config", "user.email", "test@example.com"], seed.to_str().unwrap()).await;
        run_git(&["config", "user.name", "Test"], seed.to_str().unwrap()).await;
        for svc in ["service-a", "service-b", "service-c"] {
            let dir = seed.join(svc);
            std::fs::create_dir_all(&dir).unwrap();
            // Real random bytes, not a hand-rolled generator -- found by
            // hand: a first cut used `(i * odd_constant) as u8`, which is
            // a bijective map mod 256 and so just cycles a 256-byte
            // pattern over and over, near-losslessly zlib-compressible
            // down to almost nothing. git's own object compression can't
            // do that to real entropy, so the resulting pack (and this
            // test's own byte-count assertion) reflects real bytes
            // actually moved, not a compression artifact.
            let blob: Vec<u8> = (0..3_000_000).map(|_| rand::random::<u8>()).collect();
            std::fs::write(dir.join("data.bin"), &blob).unwrap();
            std::fs::write(dir.join("main.rs"), format!("// {svc}\n")).unwrap();
        }
        run_git(&["add", "-A"], seed.to_str().unwrap()).await;
        run_git(&["commit", "-q", "-m", "monorepo with 3 services"], seed.to_str().unwrap()).await;
        run_git(&["push", "-q", &remote_url, "main"], seed.to_str().unwrap()).await;

        async fn git_dir_bytes(dir: &std::path::Path) -> u64 {
            let output = tokio::process::Command::new("du").args(["-sb"]).arg(dir).output().await.expect("failed to spawn du");
            let stdout = String::from_utf8_lossy(&output.stdout);
            stdout.split_whitespace().next().expect("du produced no output").parse().expect("du's own byte count wasn't a number")
        }

        let full_root = tempfile::tempdir().unwrap();
        run_git(&["clone", "-q", &remote_url, full_root.path().join("full").to_str().unwrap()], ".").await;
        let full_bytes = git_dir_bytes(&full_root.path().join("full").join(".git")).await;

        let sparse_root = tempfile::tempdir().unwrap();
        let sparse_work = sparse_root.path().join("sparse");
        run_git(
            &["clone", "-q", "--filter=blob:none", "--sparse", &remote_url, sparse_work.to_str().unwrap()],
            ".",
        )
        .await;
        run_git(&["sparse-checkout", "set", "service-a"], sparse_work.to_str().unwrap()).await;
        let sparse_bytes = git_dir_bytes(&sparse_work.join(".git")).await;

        // The one directory actually requested is really there.
        assert!(sparse_work.join("service-a").join("data.bin").exists());
        assert!(!sparse_work.join("service-b").exists(), "an unrequested directory should not be checked out");

        assert!(
            sparse_bytes < full_bytes * 6 / 10,
            "expected the sparse partial clone ({sparse_bytes} bytes) to be well under 60% of the full clone ({full_bytes} bytes) -- \
             if they're close, the server likely isn't honoring the filter at all (silently falling back to a full clone)"
        );
    }

    /// P1-11's audit DoD, proven end-to-end through the real composition
    /// root -- not just `crates/secrets`'s own unit-level
    /// `RecordingAuditSink` test. `AppState.secret_store` is wired with
    /// `secrets_audit::KafkaAuditSink`, so a real `resolve()` call here
    /// must produce a real message on the real `secret-decrypted` topic,
    /// with no relay/outbox step in between (unlike `RepositoryUpdated`,
    /// this path publishes directly -- see `events::SecretDecrypted`'s doc
    /// for why).
    #[tokio::test]
    async fn resolving_a_secret_through_app_state_publishes_a_real_secret_decrypted_event() {
        let repo_root = tempfile::tempdir().unwrap();
        // No live Keycloak needed -- this test never authenticates a
        // request, it drives `state.secret_store` directly.
        let pool = test_support::ephemeral_db_pool().await;
        let state = build_state(
            repo_root.path(),
            &repo_root.path().join(".search-index"),
            pool.clone(),
            EventProducer::new("127.0.0.1:9092").await.expect("failed to construct event producer"),
            "https://127.0.0.1:0".to_string(),
            internal_tls::HookClientPaths::unused(),
            Arc::new(PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool)),
            test_vault_config(),
            test_task_tracker_url(),
        )
        .await;

        let consumer = test_kafka_consumer(&format!("test-{}", Uuid::new_v4()), crate::events::SECRET_DECRYPTED_TOPIC);
        let _ = tokio::time::timeout(Duration::from_secs(2), consumer.recv()).await;

        let id = state.secret_store.put_secret(b"webhook-signing-key-material").await.unwrap();
        // put_secret must not itself be treated as a decrypt.
        let resolved = state.secret_store.resolve(id).await.unwrap();
        assert_eq!(resolved.as_bytes(), b"webhook-signing-key-material");

        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            let msg = tokio::time::timeout(remaining, consumer.recv())
                .await
                .expect("timed out waiting for the SecretDecrypted event")
                .expect("consumer error receiving message");
            let event: crate::events::SecretDecrypted =
                serde_json::from_slice(msg.payload().expect("event message should have a payload")).expect("event payload should be valid JSON");
            if event.secret_id == id.to_string() {
                break;
            }
        }
    }

    /// A tiny real local HTTP receiver for P1-14's webhook tests.
    /// Verifies the HMAC-SHA256 signature itself, using only the secret —
    /// the same thing a real Jenkins/ArgoCD endpoint would do, never
    /// touching this process's internal state — and fails the first
    /// `fail_first_n` requests with a real `500` before succeeding, so
    /// the DoD's "receiver fails N times then recovers" scenario is real
    /// HTTP behavior, not simulated.
    struct WebhookReceiver {
        addr: std::net::SocketAddr,
        /// One entry per request received, in order: whether that
        /// request's signature verified against the known secret.
        signature_checks: Arc<tokio::sync::Mutex<Vec<bool>>>,
        /// One entry per request received, in order: the exact bytes the
        /// receiver actually got — P4-2's own test needs to see whether
        /// those bytes carry a configured transform's effect, not just
        /// that *some* signature matched *some* body.
        received_bodies: Arc<tokio::sync::Mutex<Vec<Vec<u8>>>>,
    }

    fn spawn_webhook_receiver(secret: &'static str, fail_first_n: usize) -> WebhookReceiver {
        use axum::{body::Bytes, http::HeaderMap, routing::post};

        let signature_checks: Arc<tokio::sync::Mutex<Vec<bool>>> = Arc::new(tokio::sync::Mutex::new(Vec::new()));
        let received_bodies: Arc<tokio::sync::Mutex<Vec<Vec<u8>>>> = Arc::new(tokio::sync::Mutex::new(Vec::new()));
        let call_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let checks_for_handler = signature_checks.clone();
        let bodies_for_handler = received_bodies.clone();

        let handler = move |headers: HeaderMap, body: Bytes| {
            let checks = checks_for_handler.clone();
            let bodies = bodies_for_handler.clone();
            let call_count = call_count.clone();
            async move {
                let sig_header = headers.get("X-Hub-Signature-256").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
                let mut mac = <hmac::Hmac<sha2::Sha256> as hmac::KeyInit>::new_from_slice(secret.as_bytes()).unwrap();
                hmac::Mac::update(&mut mac, &body);
                let expected =
                    format!("sha256={}", hmac::Mac::finalize(mac).into_bytes().iter().map(|b| format!("{b:02x}")).collect::<String>());
                checks.lock().await.push(sig_header == expected);
                bodies.lock().await.push(body.to_vec());

                let n = call_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if n < fail_first_n {
                    StatusCode::INTERNAL_SERVER_ERROR
                } else {
                    StatusCode::OK
                }
            }
        };

        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("failed to bind webhook receiver");
        listener.set_nonblocking(true).expect("failed to set webhook receiver non-blocking");
        let addr = listener.local_addr().unwrap();
        let tokio_listener = tokio::net::TcpListener::from_std(listener).unwrap();
        let app = Router::new().route("/webhook", post(handler));
        tokio::spawn(async move {
            axum::serve(tokio_listener, app).await.unwrap();
        });
        WebhookReceiver { addr, signature_checks, received_bodies }
    }

    /// Sets up a repo, a real internal hook listener, and a registered
    /// webhook pointing at `receiver`; returns everything a caller needs
    /// to drive a real push through it. Shared by both chaos-test
    /// variants below so the only difference between them is the
    /// receiver's own failure pattern.
    async fn webhook_test_fixture(receiver: &WebhookReceiver, secret: &str, transform_wasm_base64: Option<&str>) -> (AppState, RepoId, String) {
        let repo_root = tempfile::tempdir().unwrap();
        let (hook_listener, hook_tls, callback_base_url) = prepare_hook_listener();
        let pool = test_support::ephemeral_db_pool().await;
        let state = build_state(
            repo_root.path(),
            &repo_root.path().join(".search-index"),
            pool.clone(),
            EventProducer::new("127.0.0.1:9092").await.expect("failed to construct event producer"),
            callback_base_url,
            hook_tls.client_paths.clone(),
            Arc::new(PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool)),
            test_vault_config(),
            test_task_tracker_url(),
        )
        .await;
        // Leaks `repo_root`'s tempdir path intentionally for the life of
        // the test process -- `TempDir` would delete it on drop at the
        // end of this function, before the git push below ever runs.
        std::mem::forget(repo_root);

        let repo_path = format!("webhooktest-{}", Uuid::new_v4().simple());
        let (repo_id, _bare_repo_path) = create_test_repo(&state, &repo_path).await;
        spawn_hook_listener(hook_listener, hook_tls, state.clone());

        let alice = authenticated_as(&state.db_pool, "alice").await;
        let app = build_app(state.clone());
        let webhook_url = format!("http://{}/webhook", receiver.addr);
        let mut body = serde_json::json!({ "url": webhook_url, "secret": secret });
        if let Some(wasm_b64) = transform_wasm_base64 {
            body["transform_wasm_base64"] = serde_json::Value::String(wasm_b64.to_string());
        }
        let (status, _body) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/webhooks"), body).await;
        assert_eq!(status, StatusCode::CREATED, "webhook registration should succeed");

        (state, repo_id, alice)
    }

    /// Drives one real `git clone` + commit + `push` (PAT auth, embedded
    /// in the remote URL) against `state`/`repo_id`, then drains the
    /// outbox so the resulting `RepositoryUpdated` actually reaches Kafka
    /// — same two-step shape `git_push_publishes_repository_updated_event`
    /// already established, reused here rather than re-invented.
    async fn push_and_drain_to_kafka(state: &AppState, repo_id: RepoId, listener: tokio::net::TcpListener) {
        let bound_addr = listener.local_addr().unwrap();
        let app = build_app(state.clone());
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let issued = auth::pat::create(&state.db_pool, "alice", "webhook test", None).await.unwrap();
        let repo_path_row: (String,) = sqlx::query_as("SELECT path FROM repository WHERE id = $1").bind(repo_id.as_uuid()).fetch_one(&state.db_pool).await.unwrap();
        let remote_url = format!("http://git:{}@127.0.0.1:{}/{}.git", issued.token, bound_addr.port(), repo_path_row.0);

        let clone_root = tempfile::tempdir().unwrap();
        let work = clone_root.path().join("work");
        run_git(&["clone", &remote_url, work.to_str().unwrap()], ".").await;
        run_git(&["symbolic-ref", "HEAD", "refs/heads/main"], work.to_str().unwrap()).await;
        run_git(&["config", "user.email", "test@example.com"], work.to_str().unwrap()).await;
        run_git(&["config", "user.name", "Test"], work.to_str().unwrap()).await;
        std::fs::write(work.join("f.txt"), b"webhook test\n").unwrap();
        run_git(&["add", "f.txt"], work.to_str().unwrap()).await;
        run_git(&["commit", "-m", "trigger webhook"], work.to_str().unwrap()).await;
        run_git(&["push", "origin", "main"], work.to_str().unwrap()).await;

        let _outbox_guard = OUTBOX_DRAIN_LOCK.lock().await;
        drain_until_repo_sent(&state.db_pool, &state.event_producer, repo_id.as_uuid()).await;
    }

    /// P1-14's chaos-test DoD, verbatim: "receiver fails N times then
    /// recovers -> correct backoff/retry count." A real receiver 500s
    /// twice, then 200s; asserts the delivery log shows `delivered` with
    /// exactly 3 attempts, and that all 3 real HTTP requests the receiver
    /// actually saw carried a valid HMAC-SHA256 signature (verified
    /// receiver-side, from the secret alone).
    #[tokio::test]
    async fn webhook_delivery_recovers_after_receiver_failures_with_correct_retry_count() {
        let secret = "chaos-recovery-secret";
        let receiver = spawn_webhook_receiver(secret, 2);
        let (state, repo_id, alice) = webhook_test_fixture(&receiver, secret, None).await;

        // A fresh group id per test, not the real production literal --
        // see webhooks::spawn_consumer's own doc.
        webhooks::spawn_consumer(
            &cfg_kafka_brokers(),
            state.db_pool.clone(),
            state.secret_store.clone(),
            state.wasm_host.clone(),
            reqwest::Client::new(),
            &format!("webhook-notifier-test-{}", Uuid::new_v4()),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        push_and_drain_to_kafka(&state, repo_id, listener).await;

        let app = build_app(state.clone());
        let (status, webhooks_body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/webhooks")).await;
        assert_eq!(status, StatusCode::OK);
        let webhook_id = webhooks_body[0]["id"].as_str().unwrap();

        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        let delivery = loop {
            let (_, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/webhooks/{webhook_id}/deliveries")).await;
            if let Some(row) = body.as_array().and_then(|rows| rows.first()) {
                if row["status"] == "delivered" {
                    break row.clone();
                }
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("webhook delivery never reached 'delivered': {body}");
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        };
        // >= 3 (2 failures + 1 success), not ==: the already-delivered
        // guard in `webhooks.rs` is a real, documented TOCTOU race (see
        // its own module doc), so a genuine Kafka redelivery of this same
        // message can legitimately push the count above the minimum --
        // an accepted at-least-once cost, not a bug this test should fail
        // on. The property this test actually owns is "retried on
        // failure, eventually delivered, every attempt validly signed."
        let attempt_count = delivery["attempt_count"].as_i64().expect("attempt_count must be an integer");
        assert!(attempt_count >= 3, "expected at least 2 failures + 1 success = 3 attempts, got {attempt_count}");
        assert!(delivery["delivered_at"].is_string());

        let checks = receiver.signature_checks.lock().await;
        assert!(checks.len() >= 3, "the receiver should have seen at least 3 real HTTP requests, got {}", checks.len());
        assert!(checks.iter().all(|valid| *valid), "every request's HMAC signature should have verified: {checks:?}");
    }

    /// P1-14's other chaos-test half: "or correct dead-letter after max
    /// attempts." A receiver that always fails must produce a
    /// `dead_lettered` row, not an infinitely-retried one.
    #[tokio::test]
    async fn webhook_delivery_dead_letters_after_exhausting_retries_when_receiver_always_fails() {
        let secret = "chaos-dead-letter-secret";
        let receiver = spawn_webhook_receiver(secret, usize::MAX); // never succeeds
        let (state, repo_id, alice) = webhook_test_fixture(&receiver, secret, None).await;

        // A fresh group id per test, not the real production literal --
        // see webhooks::spawn_consumer's own doc.
        webhooks::spawn_consumer(
            &cfg_kafka_brokers(),
            state.db_pool.clone(),
            state.secret_store.clone(),
            state.wasm_host.clone(),
            reqwest::Client::new(),
            &format!("webhook-notifier-test-{}", Uuid::new_v4()),
        );

        // Subscribed *before* the push, exactly like every other test in
        // this workspace that asserts on a specific Kafka message --
        // `test_kafka_consumer` uses "latest", so a consumer created
        // after the dead-letter has already been published would simply
        // never see it (this failed for exactly that reason on the first
        // cut of this test, before this comment/ordering existed).
        let dlq_consumer = test_kafka_consumer(&format!("webhook-dlq-check-{}", Uuid::new_v4()), "webhook-deliveries.dlq");
        let _ = tokio::time::timeout(Duration::from_secs(2), dlq_consumer.recv()).await;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        push_and_drain_to_kafka(&state, repo_id, listener).await;

        let app = build_app(state.clone());
        let (_, webhooks_body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/webhooks")).await;
        let webhook_id = webhooks_body[0]["id"].as_str().unwrap();

        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        let delivery = loop {
            let (_, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/webhooks/{webhook_id}/deliveries")).await;
            if let Some(row) = body.as_array().and_then(|rows| rows.first()) {
                if row["status"] == "dead_lettered" {
                    break row.clone();
                }
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("webhook delivery never reached 'dead_lettered': {body}");
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        };
        assert!(delivery["last_error"].is_string(), "a dead-lettered row should record why");
        assert!(delivery["delivered_at"].is_null());

        // The underlying Kafka message itself is dead-lettered too, not
        // just the row in `webhook_delivery` -- the two are meant to move
        // together (see `webhooks::deliver`'s own doc).
        let msg = tokio::time::timeout(Duration::from_secs(10), dlq_consumer.recv())
            .await
            .expect("timed out waiting for the dead-lettered Kafka message")
            .expect("consumer error");
        assert!(msg.payload().is_some());
    }

    /// P4-2's own real, end-to-end vertical slice: a webhook registered
    /// with a real WASM transform plugin actually has that plugin run on
    /// the payload before it's signed and delivered — not just that
    /// `crates/plugin`'s own host can run a module in isolation
    /// (`P4-1`'s job), and not just that a plugin *could* be wired in
    /// (this is the first and only real caller). Same WAT fixture as
    /// `plugin::tests::a_real_wasm_plugin_transforms_a_real_byte_buffer`
    /// (the byte-buffer ABI: `memory`/`alloc`/`transform` exports, a
    /// bump allocator, a passive data segment prepended via
    /// `memory.init`/`memory.copy`) — this test's own job is proving the
    /// real delivery pipeline actually invokes it, not re-proving the
    /// ABI itself.
    #[tokio::test]
    async fn webhook_delivery_applies_a_configured_wasm_transform_to_the_payload_before_signing_and_sending() {
        let wat = r#"
            (module
                (memory (export "memory") 4)
                (data $prefix "WASM-TRANSFORMED:")
                (global $next_free (mut i32) (i32.const 65536))

                (func $alloc (export "alloc") (param $size i32) (result i32)
                    (local $ptr i32)
                    global.get $next_free
                    local.set $ptr
                    global.get $next_free
                    local.get $size
                    i32.add
                    global.set $next_free
                    local.get $ptr)

                (func (export "transform") (param $in_ptr i32) (param $in_len i32) (result i64)
                    (local $out_ptr i32)
                    local.get $in_len
                    i32.const 17
                    i32.add
                    call $alloc
                    local.set $out_ptr

                    local.get $out_ptr
                    i32.const 0
                    i32.const 17
                    memory.init $prefix

                    local.get $out_ptr
                    i32.const 17
                    i32.add
                    local.get $in_ptr
                    local.get $in_len
                    memory.copy

                    local.get $out_ptr
                    i64.extend_i32_u
                    i64.const 32
                    i64.shl
                    local.get $in_len
                    i32.const 17
                    i32.add
                    i64.extend_i32_u
                    i64.or))
        "#;
        let wasm_b64 = {
            use base64::Engine;
            base64::engine::general_purpose::STANDARD.encode(wat.as_bytes())
        };

        let secret = "transform-secret";
        let receiver = spawn_webhook_receiver(secret, 0);
        let (state, repo_id, alice) = webhook_test_fixture(&receiver, secret, Some(&wasm_b64)).await;

        webhooks::spawn_consumer(
            &cfg_kafka_brokers(),
            state.db_pool.clone(),
            state.secret_store.clone(),
            state.wasm_host.clone(),
            reqwest::Client::new(),
            &format!("webhook-notifier-test-{}", Uuid::new_v4()),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        push_and_drain_to_kafka(&state, repo_id, listener).await;

        let app = build_app(state.clone());
        let (status, webhooks_body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/webhooks")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(webhooks_body[0]["has_transform"], serde_json::json!(true), "the registered webhook should report has_transform");
        let webhook_id = webhooks_body[0]["id"].as_str().unwrap();

        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let (_, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/webhooks/{webhook_id}/deliveries")).await;
            if let Some(row) = body.as_array().and_then(|rows| rows.first()) {
                if row["status"] == "delivered" {
                    break;
                }
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("webhook delivery never reached 'delivered': {body}");
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }

        // The real proof: the receiver's own signature check (computed
        // independently, from the secret and the bytes it actually got)
        // already passed above, or this test would have hung waiting for
        // 'delivered' -- receiver-side verification failure returns 200
        // only when the signature matches. What that alone *doesn't*
        // prove is that the bytes were actually transformed rather than
        // sent raw, which is what the captured body checks below are for.
        // `>= 1`, not `== 1`: the already-delivered guard in
        // `webhooks.rs` is a real, documented TOCTOU race (see that
        // module's own doc) that the other two webhook tests in this
        // file already accommodate the same way -- under real contention
        // (this test running concurrently with the rest of the suite)
        // the receiver can legitimately see more than one delivery of
        // the same push. Every one of them must still carry the
        // transform, which is the property this test actually owns.
        let bodies = receiver.received_bodies.lock().await;
        assert!(!bodies.is_empty(), "the receiver should have seen at least one request");
        for raw in bodies.iter() {
            let received = String::from_utf8(raw.clone()).expect("received body should be valid UTF-8");
            assert!(received.starts_with("WASM-TRANSFORMED:"), "the delivered payload should carry the transform's prefix, got: {received}");
            assert!(
                received.contains(&repo_id.to_string()),
                "the transformed payload should still contain the original RepositoryUpdated event's own repo id, got: {received}"
            );
        }

        let checks = receiver.signature_checks.lock().await;
        assert!(checks.iter().all(|valid| *valid), "the receiver's own signature check must pass against the transformed bytes, not the original: {checks:?}");
    }

    /// NF-13's first gap, verbatim: `webhook_delivery` never recorded the
    /// real HTTP response a receiver sent back. A receiver that answers
    /// `200` with a real body, and one that answers `500` with a real
    /// body, should each leave that exact status/body on the delivery
    /// row -- not just "delivered"/"dead_lettered" with no evidence of
    /// what the receiver actually said.
    #[tokio::test]
    async fn webhook_delivery_records_the_real_http_response_status_and_body() {
        use axum::{routing::post, Router as AxumRouter};

        let status_body = Arc::new(tokio::sync::Mutex::new(("received: rejected payload".to_string(),)));
        let handler_body = status_body.clone();
        let handler = move |_headers: axum::http::HeaderMap, _body: axum::body::Bytes| {
            let handler_body = handler_body.clone();
            async move {
                let (body,) = handler_body.lock().await.clone();
                (StatusCode::UNPROCESSABLE_ENTITY, body)
            }
        };
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let tokio_listener = tokio::net::TcpListener::from_std(listener).unwrap();
        let app_router = AxumRouter::new().route("/webhook", post(handler));
        tokio::spawn(async move {
            axum::serve(tokio_listener, app_router).await.unwrap();
        });

        let secret = "response-capture-secret";
        let repo_root = tempfile::tempdir().unwrap();
        let (hook_listener, hook_tls, callback_base_url) = prepare_hook_listener();
        let pool = test_support::ephemeral_db_pool().await;
        let state = build_state(
            repo_root.path(),
            &repo_root.path().join(".search-index"),
            pool.clone(),
            EventProducer::new("127.0.0.1:9092").await.expect("failed to construct event producer"),
            callback_base_url,
            hook_tls.client_paths.clone(),
            Arc::new(PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool)),
            test_vault_config(),
            test_task_tracker_url(),
        )
        .await;
        std::mem::forget(repo_root);

        let repo_path = format!("webhooktest-{}", Uuid::new_v4().simple());
        let (repo_id, _bare_repo_path) = create_test_repo(&state, &repo_path).await;
        spawn_hook_listener(hook_listener, hook_tls, state.clone());

        let alice = authenticated_as(&state.db_pool, "alice").await;
        let app = build_app(state.clone());
        let webhook_url = format!("http://{addr}/webhook");
        let (status, _body) =
            post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/webhooks"), serde_json::json!({ "url": webhook_url, "secret": secret })).await;
        assert_eq!(status, StatusCode::CREATED);

        webhooks::spawn_consumer(
            &cfg_kafka_brokers(),
            state.db_pool.clone(),
            state.secret_store.clone(),
            state.wasm_host.clone(),
            reqwest::Client::new(),
            &format!("webhook-notifier-test-{}", Uuid::new_v4()),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        push_and_drain_to_kafka(&state, repo_id, listener).await;

        let (_, webhooks_body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/webhooks")).await;
        let webhook_id = webhooks_body[0]["id"].as_str().unwrap();

        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        let delivery = loop {
            let (_, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/webhooks/{webhook_id}/deliveries")).await;
            if let Some(row) = body.as_array().and_then(|rows| rows.first()) {
                if row["status"] == "dead_lettered" {
                    break row.clone();
                }
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("webhook delivery never reached 'dead_lettered': {body}");
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        };
        assert_eq!(delivery["response_status"], serde_json::json!(422), "the real receiver status code should be recorded, got: {delivery}");
        assert_eq!(
            delivery["response_body"],
            serde_json::json!("received: rejected payload"),
            "the real receiver body should be recorded, got: {delivery}"
        );
    }

    /// NF-13's second gap: `POST .../deliveries/{id}/redeliver` re-sends a
    /// past delivery on demand. Drives one real automatic delivery to a
    /// receiver that always fails (so the row lands `dead_lettered`),
    /// then flips the *same, still-listening* receiver to succeed (via a
    /// shared runtime flag -- `spawn_webhook_receiver`'s own
    /// `fail_first_n` is fixed at spawn time and can't do this) and
    /// redelivers manually -- proving the endpoint updates the *same*
    /// row in place (not a new one) and actually reaches the receiver
    /// over the real HTTP/HMAC path, not just flips a status column.
    #[tokio::test]
    async fn redeliver_endpoint_resends_a_dead_lettered_delivery_and_updates_the_same_row() {
        use axum::{routing::post, Router as AxumRouter};

        let secret = "redeliver-secret";
        let should_succeed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let signature_checks: Arc<tokio::sync::Mutex<Vec<bool>>> = Arc::new(tokio::sync::Mutex::new(Vec::new()));
        let handler_succeed = should_succeed.clone();
        let handler_checks = signature_checks.clone();
        let handler = move |headers: axum::http::HeaderMap, body: axum::body::Bytes| {
            let should_succeed = handler_succeed.clone();
            let checks = handler_checks.clone();
            async move {
                let sig_header = headers.get("X-Hub-Signature-256").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
                let mut mac = <hmac::Hmac<sha2::Sha256> as hmac::KeyInit>::new_from_slice(secret.as_bytes()).unwrap();
                hmac::Mac::update(&mut mac, &body);
                let expected = format!("sha256={}", hmac::Mac::finalize(mac).into_bytes().iter().map(|b| format!("{b:02x}")).collect::<String>());
                checks.lock().await.push(sig_header == expected);
                if should_succeed.load(std::sync::atomic::Ordering::SeqCst) {
                    StatusCode::OK
                } else {
                    StatusCode::INTERNAL_SERVER_ERROR
                }
            }
        };
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let tokio_listener = tokio::net::TcpListener::from_std(listener).unwrap();
        let app_router = AxumRouter::new().route("/webhook", post(handler));
        tokio::spawn(async move {
            axum::serve(tokio_listener, app_router).await.unwrap();
        });

        let repo_root = tempfile::tempdir().unwrap();
        let (hook_listener, hook_tls, callback_base_url) = prepare_hook_listener();
        let pool = test_support::ephemeral_db_pool().await;
        let state = build_state(
            repo_root.path(),
            &repo_root.path().join(".search-index"),
            pool.clone(),
            EventProducer::new("127.0.0.1:9092").await.expect("failed to construct event producer"),
            callback_base_url,
            hook_tls.client_paths.clone(),
            Arc::new(PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool)),
            test_vault_config(),
            test_task_tracker_url(),
        )
        .await;
        std::mem::forget(repo_root);

        let repo_path = format!("webhooktest-{}", Uuid::new_v4().simple());
        let (repo_id, _bare_repo_path) = create_test_repo(&state, &repo_path).await;
        spawn_hook_listener(hook_listener, hook_tls, state.clone());

        let alice = authenticated_as(&state.db_pool, "alice").await;
        let app = build_app(state.clone());
        let webhook_url = format!("http://{addr}/webhook");
        let (status, _) =
            post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/webhooks"), serde_json::json!({ "url": webhook_url, "secret": secret })).await;
        assert_eq!(status, StatusCode::CREATED);

        webhooks::spawn_consumer(
            &cfg_kafka_brokers(),
            state.db_pool.clone(),
            state.secret_store.clone(),
            state.wasm_host.clone(),
            reqwest::Client::new(),
            &format!("webhook-notifier-test-{}", Uuid::new_v4()),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        push_and_drain_to_kafka(&state, repo_id, listener).await;

        let (_, webhooks_body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/webhooks")).await;
        let webhook_id = webhooks_body[0]["id"].as_str().unwrap();

        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        let dead_letter = loop {
            let (_, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/webhooks/{webhook_id}/deliveries")).await;
            if let Some(row) = body.as_array().and_then(|rows| rows.first()) {
                if row["status"] == "dead_lettered" {
                    break row.clone();
                }
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("webhook delivery never reached 'dead_lettered': {body}");
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        };
        let delivery_id = dead_letter["id"].as_str().unwrap().to_string();

        // Now let the receiver succeed, and redeliver manually.
        should_succeed.store(true, std::sync::atomic::Ordering::SeqCst);
        let receiver_calls_before = signature_checks.lock().await.len();

        let (status, _) =
            post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/webhooks/{webhook_id}/deliveries/{delivery_id}/redeliver"), serde_json::json!({}))
                .await;
        assert_eq!(status, StatusCode::OK, "redeliver should succeed once the receiver accepts");

        let (status, redelivered) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/webhooks/{webhook_id}/deliveries")).await;
        assert_eq!(status, StatusCode::OK);
        let rows = redelivered.as_array().unwrap();
        assert_eq!(rows.len(), 1, "redelivery must update the same row in place, not insert a new one -- got {} rows", rows.len());
        assert_eq!(rows[0]["id"], serde_json::json!(delivery_id));
        assert_eq!(rows[0]["status"], serde_json::json!("delivered"), "the row should now reflect the successful manual redelivery: {rows:?}");
        assert_eq!(rows[0]["response_status"], serde_json::json!(200));

        let receiver_calls_after = signature_checks.lock().await.len();
        assert!(receiver_calls_after > receiver_calls_before, "the redeliver call should have made a real new HTTP request to the receiver");
        assert!(signature_checks.lock().await.iter().all(|valid| *valid), "every request, including the redelivery, should carry a valid HMAC signature");
    }

    /// NF-13's third gap: editing a webhook's URL. `PATCH
    /// /repos/{id}/webhooks/{webhook_id}` should update just the URL and
    /// leave everything else (id, created_at, has_transform) alone.
    #[tokio::test]
    async fn patch_webhook_updates_the_url_in_place() {
        let secret = "patch-secret";
        let receiver = spawn_webhook_receiver(secret, 0);
        let (state, repo_id, alice) = webhook_test_fixture(&receiver, secret, None).await;
        let app = build_app(state.clone());

        let (_, webhooks_body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/webhooks")).await;
        let webhook_id = webhooks_body[0]["id"].as_str().unwrap();
        let original_created_at = webhooks_body[0]["created_at"].clone();

        let (status, patched) = patch_json_as(
            &app,
            Some(&alice),
            &format!("/repos/{repo_id}/webhooks/{webhook_id}"),
            serde_json::json!({ "url": "http://example.invalid/new-webhook-url" }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(patched["url"], serde_json::json!("http://example.invalid/new-webhook-url"));
        assert_eq!(patched["id"], serde_json::json!(webhook_id));
        assert_eq!(patched["created_at"], original_created_at, "editing the URL should not touch created_at");

        let (empty_url_status, _) = patch_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/webhooks/{webhook_id}"), serde_json::json!({ "url": "" })).await;
        assert_eq!(empty_url_status, StatusCode::BAD_REQUEST, "an empty url must be rejected, not applied");
        let (_, webhooks_after) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/webhooks")).await;
        assert_eq!(webhooks_after[0]["url"], serde_json::json!("http://example.invalid/new-webhook-url"), "the rejected empty-url patch must not have applied");
    }

    /// NF-13's third gap, the dangerous half, verbatim from the plan's own
    /// DoD: "rotate in place -- delete+recreate would `CASCADE`-destroy
    /// the delivery log (`0014-webhook.sql:42`)." Drives one real
    /// delivery to build up delivery-log history, rotates the secret, and
    /// proves (a) the delivery log survives with the exact same rows and
    /// (b) a *new* delivery, signed with the *new* secret, still
    /// verifies at the receiver -- proving the rotation is real, not just
    /// a no-op that happens to leave the old secret working.
    #[tokio::test]
    async fn rotate_webhook_secret_replaces_the_signing_key_without_destroying_the_delivery_log() {
        let old_secret = "old-rotate-secret";
        let receiver = spawn_webhook_receiver(old_secret, 0);
        let (state, repo_id, alice) = webhook_test_fixture(&receiver, old_secret, None).await;

        webhooks::spawn_consumer(
            &cfg_kafka_brokers(),
            state.db_pool.clone(),
            state.secret_store.clone(),
            state.wasm_host.clone(),
            reqwest::Client::new(),
            &format!("webhook-notifier-test-{}", Uuid::new_v4()),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        push_and_drain_to_kafka(&state, repo_id, listener).await;

        let app = build_app(state.clone());
        let (_, webhooks_body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/webhooks")).await;
        let webhook_id = webhooks_body[0]["id"].as_str().unwrap();

        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let (_, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/webhooks/{webhook_id}/deliveries")).await;
            if let Some(row) = body.as_array().and_then(|rows| rows.first()) {
                if row["status"] == "delivered" {
                    break;
                }
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("webhook delivery never reached 'delivered' before rotation: {body}");
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }

        let (_, before_rows) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/webhooks/{webhook_id}/deliveries")).await;
        let before_rows = before_rows.as_array().unwrap().clone();
        assert_eq!(before_rows.len(), 1, "should have exactly one delivery row before rotation");

        // Point the (still-listening) receiver at the new secret so a
        // post-rotation delivery actually verifies -- the receiver
        // computes its own HMAC purely from whatever secret it's told,
        // exactly like a real external receiver would after being told
        // "the secret changed."
        let new_secret = "new-rotate-secret";
        let new_receiver = spawn_webhook_receiver(new_secret, 0);

        let (status, rotated) =
            post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/webhooks/{webhook_id}/rotate-secret"), serde_json::json!({ "secret": new_secret }))
                .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(rotated["id"], serde_json::json!(webhook_id));

        // The delivery log must be untouched by rotation itself.
        let (_, after_rotation_rows) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/webhooks/{webhook_id}/deliveries")).await;
        assert_eq!(after_rotation_rows.as_array().unwrap(), &before_rows, "rotating the secret must not touch the existing delivery log");

        // Repoint the webhook's URL at the new receiver (a different
        // listener address than the original), then redeliver: this
        // should now sign with the *new* secret, which only the new
        // receiver knows, proving the rotation is live.
        let webhook_url = format!("http://{}/webhook", new_receiver.addr);
        let (status, _) = patch_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/webhooks/{webhook_id}"), serde_json::json!({ "url": webhook_url })).await;
        assert_eq!(status, StatusCode::OK);

        let delivery_id = before_rows[0]["id"].as_str().unwrap();
        let (status, _) =
            post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/webhooks/{webhook_id}/deliveries/{delivery_id}/redeliver"), serde_json::json!({}))
                .await;
        assert_eq!(status, StatusCode::OK);

        let checks = new_receiver.signature_checks.lock().await;
        assert_eq!(checks.len(), 1, "the new receiver should have seen exactly one request, signed with the rotated secret");
        assert!(checks[0], "the redelivered request should verify against the *new* secret, proving rotation actually took effect");
    }

    fn cfg_kafka_brokers() -> String {
        "127.0.0.1:9092".to_string()
    }

    async fn try_git(args: &[&str], cwd: &str) -> bool {
        tokio::process::Command::new("git")
            .args(args)
            .current_dir(cwd)
            .status()
            .await
            .unwrap_or_else(|e| panic!("failed to spawn git {args:?}: {e}"))
            .success()
    }

    /// **The Phase 1 exit criteria's own words, made real and literal:**
    /// "An org admin can provision a hierarchical org, onboard users via
    /// Keycloak, set branch protection, fork a repo, and see every
    /// privileged action in the audit log — demonstrated end-to-end."
    /// One continuous flow, entirely through the real REST API and real
    /// `git` — the per-task fixtures (`create_test_repo_in_new_org` and
    /// friends) exist elsewhere precisely to *skip* this ceremony; this
    /// test's whole point is not skipping it.
    ///
    /// **What "see every privileged action in the audit log" turns out
    /// to mean, proven rather than assumed — a real, named gap, not a
    /// silent one.** Only `RepositoryUpdated` (a real push) reaches
    /// `audit_event` today. Org creation, the role grant, the
    /// branch-protection rule, and the fork are REST/DB writes with no
    /// domain event published behind any of them — P1-13's own
    /// context-log entry already named this (none of the three domain
    /// events that exist carry actor identity, and only three exist at
    /// all). This test proves the one push in the flow *is* correctly
    /// audited, and does not pretend the other four actions are, which
    /// a test that only checked "something showed up" could have hidden.
    #[tokio::test]
    async fn admin_journey_provision_org_onboard_protect_fork_and_audit() {
        let owner_token = fetch_test_keycloak_token().await;
        let repo_root = tempfile::tempdir().unwrap();
        let (hook_listener, hook_tls, callback_base_url) = prepare_hook_listener();
        let pool = test_support::ephemeral_db_pool().await;
        let state = build_state(
            repo_root.path(),
            &repo_root.path().join(".search-index"),
            pool.clone(),
            EventProducer::new("127.0.0.1:9092").await.expect("failed to construct event producer"),
            callback_base_url,
            hook_tls.client_paths.clone(),
            real_test_jwt_verifier().await,
            test_vault_config(),
            test_task_tracker_url(),
        )
        .await;
        std::mem::forget(repo_root); // outlives this fn; the git push below needs it on disk
        spawn_hook_listener(hook_listener, hook_tls, state.clone());
        // A fresh group id per test, not the real production literal --
        // see audit::spawn_consumer's own doc for why sharing
        // "audit-service" here would compete with every other test doing
        // the identical thing for single-partition-topic assignment.
        audit::spawn_consumer(&cfg_kafka_brokers(), state.db_pool.clone(), &format!("audit-service-test-{}", Uuid::new_v4()));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = build_app(state.clone());
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let http = reqwest::Client::new();
        let suffix = Uuid::new_v4().simple().to_string();

        // 1. Provision a hierarchical org, the owner onboarded via a
        // real Keycloak JWT -- a root org needs only authentication
        // (ARCHITECTURE.md §4.4a's own bootstrap note) and auto-grants
        // its creator Owner.
        let org_resp = http
            .post(format!("http://{addr}/orgs"))
            .bearer_auth(&owner_token)
            .json(&serde_json::json!({ "name": "Acme", "slug": format!("acme_{suffix}") }))
            .send()
            .await
            .unwrap();
        assert_eq!(org_resp.status(), reqwest::StatusCode::CREATED, "org creation should succeed");
        let org: serde_json::Value = org_resp.json().await.unwrap();
        let org_id = org["id"].as_str().unwrap();

        // 2. A repository inside that org.
        let repo_path = format!("journey-{suffix}");
        let repo_resp = http
            .post(format!("http://{addr}/repos"))
            .bearer_auth(&owner_token)
            .json(&serde_json::json!({ "path": repo_path, "org_id": org_id }))
            .send()
            .await
            .unwrap();
        assert_eq!(repo_resp.status(), reqwest::StatusCode::CREATED, "repo creation should succeed");
        let repo: serde_json::Value = repo_resp.json().await.unwrap();
        let repo_id = repo["id"].as_str().unwrap();

        // 3. Branch protection: main is fully locked (block_direct_push).
        let bp_resp = http
            .post(format!("http://{addr}/repos/{repo_id}/branch-protection"))
            .bearer_auth(&owner_token)
            .json(&serde_json::json!({ "pattern": "main", "block_direct_push": true }))
            .send()
            .await
            .unwrap();
        assert_eq!(bp_resp.status(), reqwest::StatusCode::CREATED, "branch protection should be set");

        // 4. Onboard a second user (PAT, P1-3's own onboarding path for
        // clients that can't do an OIDC redirect) with write, not admin.
        let rb_resp = http
            .post(format!("http://{addr}/orgs/{org_id}/role-bindings"))
            .bearer_auth(&owner_token)
            .json(&serde_json::json!({ "subject": "alice", "role": "developer" }))
            .send()
            .await
            .unwrap();
        assert_eq!(rb_resp.status(), reqwest::StatusCode::CREATED, "granting alice a role should succeed");

        let org_path_row: (String,) =
            sqlx::query_as("SELECT path::text FROM organization WHERE id = $1").bind(Uuid::parse_str(org_id).unwrap()).fetch_one(&state.db_pool).await.unwrap();
        let address = format!("{}/{repo_path}", org_path_row.0.replace('.', "/"));

        let alice_pat = auth::pat::create(&state.db_pool, "alice", "journey", None).await.unwrap();
        let alice_url = format!("http://git:{}@{addr}/{address}.git", alice_pat.token);

        let clone_root = tempfile::tempdir().unwrap();
        let work = clone_root.path().join("work");
        assert!(try_git(&["clone", &alice_url, work.to_str().unwrap()], ".").await, "alice (developer) should be able to clone");
        let work_dir = work.to_str().unwrap();
        run_git(&["symbolic-ref", "HEAD", "refs/heads/main"], work_dir).await;
        run_git(&["config", "user.email", "test@example.com"], work_dir).await;
        run_git(&["config", "user.name", "Test"], work_dir).await;
        std::fs::write(work.join("f.txt"), b"admin journey\n").unwrap();
        run_git(&["add", "f.txt"], work_dir).await;
        run_git(&["commit", "-m", "c1"], work_dir).await;

        // 5. Alice (developer, non-admin) cannot create `main` on a
        // fully-locked branch -- real branch protection, over real HTTP.
        assert!(!try_git(&["push", "origin", "main"], work_dir).await, "alice (developer, non-admin) must not be able to push to the fully-protected main");

        // The owner (admin) pushes the same local commit and succeeds.
        let owner_push_url = format!("http://{addr}/{address}.git");
        run_git_authed(&["push", &owner_push_url, "main"], work_dir, &owner_token).await;

        // 6. Fork the repo (owner holds `read` on the source and `admin`
        // on the target org).
        let fork_resp = http
            .post(format!("http://{addr}/repos/{repo_id}/fork"))
            .bearer_auth(&owner_token)
            .json(&serde_json::json!({ "path": format!("journey-fork-{suffix}"), "org_id": org_id }))
            .send()
            .await
            .unwrap();
        assert_eq!(fork_resp.status(), reqwest::StatusCode::CREATED, "fork should succeed");

        // 7. See the real, privileged action that *is* audited today:
        // the owner's push. (Org creation / the role grant / branch
        // protection / the fork are not -- see this test's own doc.)
        let _outbox_guard = OUTBOX_DRAIN_LOCK.lock().await;
        drain_until_repo_sent(&state.db_pool, &state.event_producer, Uuid::parse_str(repo_id).unwrap()).await;
        drop(_outbox_guard);

        let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
        loop {
            let audit_resp = http
                .get(format!("http://{addr}/audit-events?event_type=repository-updated&limit=200"))
                .bearer_auth(&owner_token)
                .send()
                .await
                .unwrap();
            assert_eq!(audit_resp.status(), reqwest::StatusCode::OK);
            let rows: serde_json::Value = audit_resp.json().await.unwrap();
            let found = rows.as_array().unwrap().iter().any(|r| r["payload"]["repo"] == repo_id && r["payload"]["ref"] == "refs/heads/main");
            if found {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("the owner's push never showed up in the audit log: {rows}");
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    /// Cross-tenant guard on the delivery log: reading repo A's admin
    /// mustn't be able to read repo B's webhook deliveries just by
    /// guessing a `webhook_id` and pairing it with their own `{id}` in
    /// the URL -- the same cross-tenant hole
    /// `role_bindings::delete_binding`/`branch_protection::delete_rule`
    /// already close for their own resources, closed here too.
    #[tokio::test]
    async fn webhook_deliveries_are_not_readable_through_a_mismatched_repo_id() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let alice = authenticated_as(&state.db_pool, "alice").await;
        let app = build_app(state.clone());

        let (_, repo_a) = post_json_as(&app, Some(&alice), "/repos", serde_json::json!({ "path": format!("wha-{}", Uuid::new_v4().simple()) })).await;
        let (_, repo_b) = post_json_as(&app, Some(&alice), "/repos", serde_json::json!({ "path": format!("whb-{}", Uuid::new_v4().simple()) })).await;
        let repo_a_id = repo_a["id"].as_str().unwrap();
        let repo_b_id = repo_b["id"].as_str().unwrap();

        let (status, webhook) = post_json_as(
            &app,
            Some(&alice),
            &format!("/repos/{repo_a_id}/webhooks"),
            serde_json::json!({ "url": "http://127.0.0.1:1/webhook", "secret": "s" }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED);
        let webhook_id = webhook["id"].as_str().unwrap();

        // Alice is admin on both repos (both org-less), so this is purely
        // the URL-pairing check, not an authorization gap.
        let (status, _) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_b_id}/webhooks/{webhook_id}/deliveries")).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "a webhook_id that belongs to a different repo must not be readable through it");

        let (status, _) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_a_id}/webhooks/{webhook_id}/deliveries")).await;
        assert_eq!(status, StatusCode::OK, "the correct (repo, webhook) pairing should still work");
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
        let consumer = test_kafka_consumer(&format!("test-{}", Uuid::new_v4()), crate::events::REPOSITORY_UPDATED_TOPIC);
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
            &repo_root.path().join(".search-index"),
            test_support::ephemeral_db_pool().await,
            EventProducer::new("127.0.0.1:9092")
                .await
                .expect("failed to construct event producer"),
            "http://127.0.0.1:0".to_string(), // unused: no push in this test
            internal_tls::HookClientPaths::unused(),
            real_test_jwt_verifier().await,
        
        test_vault_config(),
        test_task_tracker_url(),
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
    fn test_kafka_consumer(group_id: &str, topic: &str) -> rdkafka::consumer::StreamConsumer {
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
        consumer.subscribe(&[topic]).unwrap_or_else(|e| panic!("failed to subscribe to {topic}: {e}"));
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
            &repo_root.join(".search-index"),
            pool.clone(),
            EventProducer::new_without_ensuring_topic("127.0.0.1:9092")
                .expect("failed to construct event producer"),
            "http://127.0.0.1:0".to_string(),
            internal_tls::HookClientPaths::unused(),
            Arc::new(PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool)),
        
        test_vault_config(),
        test_task_tracker_url(),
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
            &repo_root.join(".search-index"),
            pool.clone(),
            EventProducer::new_without_ensuring_topic("127.0.0.1:9092").unwrap(),
            "http://127.0.0.1:0".to_string(),
            internal_tls::HookClientPaths::unused(),
            Arc::new(PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool)),
        
        test_vault_config(),
        test_task_tracker_url(),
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

    /// `get_json_as`'s `DELETE` counterpart -- NF-37's own `DELETE
    /// /repos/{id}` is the first route this file's own test suite needs
    /// a dedicated DELETE helper for (every earlier delete-shaped test
    /// built its `Request` by hand at the one call site that needed it).
    async fn delete_as(app: &Router, auth: Option<&str>, uri: &str) -> (StatusCode, serde_json::Value) {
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
    async fn get_raw_as(app: &Router, auth: Option<&str>, uri: &str) -> (StatusCode, Option<String>, Vec<u8>) {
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
    async fn patch_json_as(app: &Router, auth: Option<&str>, uri: &str, body: serde_json::Value) -> (StatusCode, serde_json::Value) {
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

    /// P2-4: a bodyless `POST` (the state-machine action routes —
    /// close/mark-ready/merge), same response handling as `post_json_as`.
    async fn post_empty_as(app: &Router, auth: Option<&str>, uri: &str) -> (StatusCode, serde_json::Value) {
        let mut builder = Request::builder().method("POST").uri(uri);
        if let Some(auth) = auth {
            builder = builder.header("authorization", auth);
        }
        let response = app.clone().oneshot(builder.body(Body::empty()).unwrap()).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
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

    /// "Наброски" idea #1 (`tasks/impr_and_errors.md`, "Project"):
    /// `PATCH /orgs/{id}` real end to end -- `is_project`/
    /// `architecture_doc` apply independently of `slug` and of each
    /// other, a real rename still works exactly as before this task
    /// generalized the route, and an empty `architecture_doc` really
    /// clears it back to `null` without silently flipping `is_project`
    /// back off.
    #[tokio::test]
    async fn patch_org_applies_project_fields_and_rename_independently() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let alice = authenticated_as(&state.db_pool, "alice").await;
        let app = build_app(state);

        let (_, org) = post_json_as(&app, Some(&alice), "/orgs", serde_json::json!({ "name": "Platform", "slug": format!("proj{}", Uuid::new_v4().simple()) })).await;
        let org_id = org["id"].as_str().unwrap();
        assert_eq!(org["is_project"], false, "a fresh org must not default to being a project: {org}");
        assert!(org.get("architecture_doc").is_none() || org["architecture_doc"].is_null(), "{org}");

        // is_project alone -- slug/architecture_doc untouched.
        let (status, patched) = patch_json_as(&app, Some(&alice), &format!("/orgs/{org_id}"), serde_json::json!({ "is_project": true })).await;
        assert_eq!(status, StatusCode::OK, "{patched}");
        assert_eq!(patched["is_project"], true, "{patched}");
        assert_eq!(patched["slug"], org["slug"], "a PATCH that doesn't mention slug must not touch it");

        // architecture_doc alone -- is_project (already true) untouched.
        let (status, patched) = patch_json_as(&app, Some(&alice), &format!("/orgs/{org_id}"), serde_json::json!({ "architecture_doc": "# Real architecture doc" })).await;
        assert_eq!(status, StatusCode::OK, "{patched}");
        assert_eq!(patched["architecture_doc"], "# Real architecture doc", "{patched}");
        assert_eq!(patched["is_project"], true, "must still be true, unrelated to this PATCH's own field");

        // Both fields plus a real rename in the same request.
        let new_slug = format!("renamed{}", Uuid::new_v4().simple());
        let (status, patched) =
            patch_json_as(&app, Some(&alice), &format!("/orgs/{org_id}"), serde_json::json!({ "slug": new_slug, "is_project": false, "architecture_doc": "updated doc" })).await;
        assert_eq!(status, StatusCode::OK, "{patched}");
        assert_eq!(patched["slug"], new_slug);
        assert_eq!(patched["is_project"], false);
        assert_eq!(patched["architecture_doc"], "updated doc");

        // An empty string really clears the doc, without touching is_project.
        let (status, patched) = patch_json_as(&app, Some(&alice), &format!("/orgs/{org_id}"), serde_json::json!({ "is_project": true, "architecture_doc": "" })).await;
        assert_eq!(status, StatusCode::OK, "{patched}");
        assert!(patched.get("architecture_doc").is_none() || patched["architecture_doc"].is_null(), "an empty string must clear the doc back to null: {patched}");
        assert_eq!(patched["is_project"], true);

        let (_, fetched) = get_json_as(&app, Some(&alice), &format!("/orgs/{org_id}")).await;
        assert_eq!(fetched, patched, "GET must reflect exactly what the last PATCH left behind");
    }

    #[tokio::test]
    async fn patch_org_requires_admin_on_the_org() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let alice = authenticated_as(&state.db_pool, "alice").await;
        let mallory = authenticated_as(&state.db_pool, "mallory").await;
        let app = build_app(state);

        let (_, org) = post_json_as(&app, Some(&alice), "/orgs", serde_json::json!({ "name": "Guarded", "slug": format!("guarded{}", Uuid::new_v4().simple()) })).await;
        let org_id = org["id"].as_str().unwrap();

        let (status, _) = patch_json_as(&app, Some(&mallory), &format!("/orgs/{org_id}"), serde_json::json!({ "is_project": true })).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "mallory has no standing on alice's own org at all");
    }

    /// The real server-side motivation for `?org_id=` on `GET /repos`
    /// (`repos::ListReposQuery`'s own doc): a caller asking for one
    /// org's repos must not have to fetch every repo the platform
    /// knows about first.
    #[tokio::test]
    async fn list_repos_with_org_id_query_is_scoped_server_side() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let alice = authenticated_as(&state.db_pool, "alice").await;
        let app = build_app(state);

        let (_, org_a) = post_json_as(&app, Some(&alice), "/orgs", serde_json::json!({ "name": "A", "slug": format!("orga{}", Uuid::new_v4().simple()) })).await;
        let org_a_id = org_a["id"].as_str().unwrap().to_string();
        let (_, org_b) = post_json_as(&app, Some(&alice), "/orgs", serde_json::json!({ "name": "B", "slug": format!("orgb{}", Uuid::new_v4().simple()) })).await;
        let org_b_id = org_b["id"].as_str().unwrap().to_string();

        let (_, repo_a) = post_json_as(&app, Some(&alice), "/repos", serde_json::json!({ "path": format!("repo-a-{}", Uuid::new_v4().simple()), "org_id": org_a_id })).await;
        post_json_as(&app, Some(&alice), "/repos", serde_json::json!({ "path": format!("repo-b-{}", Uuid::new_v4().simple()), "org_id": org_b_id })).await;

        let (status, repos) = get_json_as(&app, Some(&alice), &format!("/repos?org_id={org_a_id}")).await;
        assert_eq!(status, StatusCode::OK);
        let repos = repos.as_array().unwrap();
        assert_eq!(repos.len(), 1, "org_b's own repo must not leak into org_a's filtered list: {repos:?}");
        assert_eq!(repos[0]["id"], repo_a["id"]);
    }

    /// P1-13's REST half: `GET /audit-events` requires authentication
    /// (the GATED_ROUTES sweep already covers the 401 case generically),
    /// paginates newest-first via the `before` cursor, and `event_type`
    /// filters correctly. Rows are inserted directly against
    /// `state.db_pool` rather than driven through Kafka -- the consumer
    /// side (topic -> row, poison handling, completeness) is
    /// `audit.rs`'s own test module's job; this test is purely the query
    /// API's contract.
    #[tokio::test]
    async fn audit_events_query_api_requires_auth_and_paginates_newest_first() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let alice = authenticated_as(&state.db_pool, "alice").await;
        let event_type = format!("test-event-{}", Uuid::new_v4().simple());

        // Three rows, strictly increasing timestamps, so "newest first"
        // and the `before` cursor both have an unambiguous real order to
        // prove against.
        let base = chrono::Utc::now() - chrono::Duration::seconds(10);
        for i in 0..3i64 {
            sqlx::query("INSERT INTO audit_event (event_type, payload, occurred_at) VALUES ($1, $2, $3)")
                .bind(&event_type)
                .bind(serde_json::json!({ "seq": i }))
                .bind(base + chrono::Duration::seconds(i))
                .execute(&state.db_pool)
                .await
                .unwrap();
        }

        let app = build_app(state);

        let (status, body) = get_json_as(&app, Some(&alice), &format!("/audit-events?event_type={event_type}&limit=2")).await;
        assert_eq!(status, StatusCode::OK);
        let rows = body.as_array().unwrap();
        assert_eq!(rows.len(), 2, "unexpected page: {body}");
        assert_eq!(rows[0]["payload"]["seq"], 2, "newest (seq=2) should come first");
        assert_eq!(rows[1]["payload"]["seq"], 1);

        let cursor = rows[1]["occurred_at"].as_str().unwrap();
        let (status, body) = get_json_as(&app, Some(&alice), &format!("/audit-events?event_type={event_type}&before={cursor}&limit=2")).await;
        assert_eq!(status, StatusCode::OK);
        let rows = body.as_array().unwrap();
        assert_eq!(rows.len(), 1, "second page should have exactly the one remaining (oldest) row: {body}");
        assert_eq!(rows[0]["payload"]["seq"], 0);
    }

    // ------------------------------------------------------------------
    // P2-4 — Merge Request lifecycle: schema + REST API + real merge.
    //
    // Every route here is plain REST/JSON (`oneshot`, no real bound
    // listener needed) -- the git *content* fixtures are real, but pushed
    // straight to the bare repo's disk path over git's local transport
    // (`run_git`), never through our own HTTP route, so these tests never
    // depend on the thing under test for their own setup.
    // ------------------------------------------------------------------
    mod merge_request_lifecycle {
        use super::*;

        /// Initializes a *new* bare-repo-backed branch with one commit and
        /// pushes it — for the very first branch a fixture repo needs.
        async fn init_branch_with_commit(disk_path: &std::path::Path, branch: &str, file_name: &str, content: &[u8]) -> String {
            let work_dir = tempfile::tempdir().unwrap();
            let dir = work_dir.path().to_str().unwrap();
            run_git(&["init", &format!("--initial-branch={branch}")], dir).await;
            run_git(&["config", "user.email", "test@example.com"], dir).await;
            run_git(&["config", "user.name", "Test"], dir).await;
            std::fs::write(work_dir.path().join(file_name), content).unwrap();
            run_git(&["add", file_name], dir).await;
            run_git(&["commit", "-m", "init"], dir).await;
            run_git(&["push", disk_path.to_str().unwrap(), branch], dir).await;
            rev_parse_local(dir, branch).await
        }

        /// Branches `new_branch` off `base_branch`'s current tip, adds one
        /// commit, and pushes only the new branch — the shape every MR
        /// fixture below needs (a target branch that already exists, and a
        /// source branch that diverges from it by exactly one real commit).
        async fn branch_off_with_commit(disk_path: &std::path::Path, base_branch: &str, new_branch: &str, file_name: &str, content: &[u8]) -> String {
            let work_dir = tempfile::tempdir().unwrap();
            let dir = work_dir.path().to_str().unwrap();
            run_git(&["clone", "--branch", base_branch, disk_path.to_str().unwrap(), "."], dir).await;
            run_git(&["config", "user.email", "test@example.com"], dir).await;
            run_git(&["config", "user.name", "Test"], dir).await;
            run_git(&["checkout", "-b", new_branch], dir).await;
            std::fs::write(work_dir.path().join(file_name), content).unwrap();
            run_git(&["add", file_name], dir).await;
            run_git(&["commit", "-m", &format!("commit on {new_branch}")], dir).await;
            run_git(&["push", disk_path.to_str().unwrap(), new_branch], dir).await;
            rev_parse_local(dir, new_branch).await
        }

        async fn rev_parse_local(dir: &str, rev: &str) -> String {
            let output = tokio::process::Command::new("git").args(["rev-parse", rev]).current_dir(dir).output().await.unwrap();
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        }

        fn unique(prefix: &str) -> String {
            format!("{prefix}-{}", Uuid::new_v4().simple())
        }

        #[tokio::test]
        async fn create_rejects_a_nonexistent_branch() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("mr-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"base\n").await;
            let app = build_app(state);

            let (status, body) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/merge-requests"),
                serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "does-not-exist", "target_branch": "main", "title": "x" }),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        }

        #[tokio::test]
        async fn create_then_get_then_list_round_trip_over_real_http() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("mr-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"base\n").await;
            branch_off_with_commit(&disk_path, "main", "feature", "g.txt", b"new\n").await;
            let app = build_app(state);

            let (status, created) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/merge-requests"),
                serde_json::json!({
                    "source_repo_id": repo_id.as_uuid(), "source_branch": "feature", "target_branch": "main",
                    "title": "Add feature", "description": "a real description", "draft": true
                }),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            assert_eq!(created["status"], "open");
            assert_eq!(created["is_draft"], true);
            assert!(created["merge_commit_oid"].is_null());
            let mr_id = created["id"].as_str().unwrap();

            let (status, mut fetched) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}")).await;
            assert_eq!(status, StatusCode::OK);
            // The single-MR GET returns the richer MergeRequestDetailResponse
            // (adds `stacked_on`/`children` on top of the flat shape POST and
            // the list route return) -- stripped here so the rest of this
            // round-trip can still assert plain equality against `created`.
            assert_eq!(fetched["stacked_on"], serde_json::Value::Null, "an unstacked MR has no parent");
            assert_eq!(fetched["children"], serde_json::json!([]), "a freshly created MR has no children");
            let fetched = fetched.as_object_mut().unwrap();
            fetched.remove("stacked_on");
            fetched.remove("children");
            assert_eq!(serde_json::Value::Object(fetched.clone()), created);

            let (status, listed) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests")).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(listed.as_array().unwrap(), &vec![created]);
        }

        /// The headline correctness proof: a real merge, driven entirely
        /// through this API, checked against real `git` output on the
        /// bare repo -- not just the JSON response.
        #[tokio::test]
        async fn merging_a_merge_request_produces_a_real_two_parent_commit_and_moves_the_target_branch() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("mr-repo")).await;
            let base_oid = init_branch_with_commit(&disk_path, "main", "f.txt", b"base\n").await;
            let feature_oid = branch_off_with_commit(&disk_path, "main", "feature", "g.txt", b"new content\n").await;
            let app = build_app(state.clone());

            let (status, created) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/merge-requests"),
                serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature", "target_branch": "main", "title": "Add feature" }),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            let mr_id = created["id"].as_str().unwrap();

            let (status, merged) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/merge")).await;
            assert_eq!(status, StatusCode::OK, "{merged}");
            assert_eq!(merged["status"], "merged");
            let merge_commit = merged["merge_commit_oid"].as_str().expect("a real merge commit oid").to_string();

            // The target branch itself really moved, on disk.
            let new_tip = rev_parse_local(disk_path.to_str().unwrap(), "refs/heads/main").await;
            assert_eq!(new_tip, merge_commit, "refs/heads/main on the bare repo should now point at the merge commit");

            // A real two-parent commit, the two real tips this MR named.
            let cat_file = tokio::process::Command::new("git")
                .args(["cat-file", "-p", &merge_commit])
                .current_dir(&disk_path)
                .output()
                .await
                .unwrap();
            let body = String::from_utf8_lossy(&cat_file.stdout);
            let parents: Vec<&str> = body.lines().filter_map(|l| l.strip_prefix("parent ")).collect();
            assert_eq!(parents.len(), 2, "a merge commit must have exactly two parents: {body}");
            assert!(parents.contains(&base_oid.as_str()));
            assert!(parents.contains(&feature_oid.as_str()));

            // The content the source branch introduced is really there.
            let show = tokio::process::Command::new("git")
                .args(["show", &format!("{merge_commit}:g.txt")])
                .current_dir(&disk_path)
                .output()
                .await
                .unwrap();
            assert_eq!(String::from_utf8_lossy(&show.stdout), "new content\n");

            // The same durability/read-model pipeline a real push gets --
            // this merge went through `outbox::record_push` +
            // `refs::mirror_transaction` directly, not a git hook.
            let outbox_row: Option<(serde_json::Value,)> = sqlx::query_as(
                "SELECT payload FROM outbox WHERE repo_id = $1 AND topic = 'repository-updated' AND payload->>'ref' = 'refs/heads/main' ORDER BY id DESC LIMIT 1",
            )
            .bind(repo_id.as_uuid())
            .fetch_optional(&state.db_pool)
            .await
            .unwrap();
            assert_eq!(
                outbox_row.and_then(|(p,)| p.get("new").and_then(|v| v.as_str()).map(str::to_string)),
                Some(merge_commit.clone()),
                "the merge should have recorded a real outbox row"
            );

            let ref_row: Option<(String,)> = sqlx::query_as("SELECT target_oid FROM ref WHERE repo_id = $1 AND name = 'refs/heads/main'")
                .bind(repo_id.as_uuid())
                .fetch_optional(&state.db_pool)
                .await
                .unwrap();
            assert_eq!(ref_row.map(|(t,)| t), Some(merge_commit), "the REF read-model should reflect the merge");
        }

        /// NF-5 (`tasks/new_features_plan.md`): merging/closing a merge
        /// request used to leave the `agent_provenance` row
        /// `open_merge_request` wrote for it permanently `outcome = NULL`
        /// -- "what fraction of agent-opened MRs merge as-is" was a
        /// claim, not a query. Proves both real outcomes land on the
        /// real row through the real REST routes, not just that the
        /// merge/close calls themselves still succeed.
        #[tokio::test]
        async fn merging_and_closing_a_merge_request_updates_its_own_agent_provenance_outcome() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let pool = state.db_pool.clone();
            let alice = authenticated_as(&pool, "alice").await;
            let agent_token = auth::pat::create_agent(&pool, "nf5-agent", "test agent token", None).await.unwrap();
            let bearer = format!("Bearer {}", agent_token.token);

            // --- Scenario 1: a real merge must record outcome = "merged" ---
            let (repo_id, disk_path) = create_test_repo(&state, &unique("nf5-merge-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"base\n").await;
            branch_off_with_commit(&disk_path, "main", "feature", "g.txt", b"new content\n").await;
            let app = build_app(state.clone());

            let session_id = mcp_initialize(&app).await;
            let opened = mcp_call_tool(
                &app,
                &session_id,
                Some(&bearer),
                "open_merge_request",
                serde_json::json!({ "repo_id": repo_id.as_uuid(), "source_branch": "feature", "target_branch": "main", "title": "NF-5 merge scenario", "is_draft": false }),
            )
            .await;
            let mr_id = opened["result"]["structuredContent"]["id"].as_str().unwrap_or_else(|| panic!("expected a real mr id, got {opened}")).to_string();

            let (status, merged) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/merge")).await;
            assert_eq!(status, StatusCode::OK, "{merged}");
            assert_eq!(merged["status"], "merged", "{merged}");

            let row: (Option<String>, Option<chrono::DateTime<chrono::Utc>>) =
                sqlx::query_as("SELECT outcome, outcome_at FROM agent_provenance WHERE action = 'open_merge_request' AND resource_ref = $1")
                    .bind(&mr_id)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            assert_eq!(row.0.as_deref(), Some("merged"), "the real merge must be reflected on the real provenance row, not left null");
            assert!(row.1.is_some(), "outcome_at must be set alongside outcome");

            // --- Scenario 2: a real close must record outcome = "closed" ---
            // `close_merge_request` never touches git -- the source branch
            // doesn't need to be mergeable, or even to differ from main.
            let (repo_id_2, disk_path_2) = create_test_repo(&state, &unique("nf5-close-repo")).await;
            init_branch_with_commit(&disk_path_2, "main", "f.txt", b"base\n").await;
            branch_off_with_commit(&disk_path_2, "main", "feature", "h.txt", b"unrelated\n").await;

            let session_id_2 = mcp_initialize(&app).await;
            let opened_2 = mcp_call_tool(
                &app,
                &session_id_2,
                Some(&bearer),
                "open_merge_request",
                serde_json::json!({ "repo_id": repo_id_2.as_uuid(), "source_branch": "feature", "target_branch": "main", "title": "NF-5 close scenario", "is_draft": false }),
            )
            .await;
            let mr_id_2 = opened_2["result"]["structuredContent"]["id"].as_str().unwrap_or_else(|| panic!("expected a real mr id, got {opened_2}")).to_string();

            let (status, closed) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id_2}/merge-requests/{mr_id_2}/close")).await;
            assert_eq!(status, StatusCode::OK, "{closed}");
            assert_eq!(closed["status"], "closed", "{closed}");

            let row2: (Option<String>, Option<chrono::DateTime<chrono::Utc>>) =
                sqlx::query_as("SELECT outcome, outcome_at FROM agent_provenance WHERE action = 'open_merge_request' AND resource_ref = $1")
                    .bind(&mr_id_2)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            assert_eq!(row2.0.as_deref(), Some("closed"), "the real close must be reflected on the real provenance row, not left null");
            assert!(row2.1.is_some(), "outcome_at must be set alongside outcome");
        }

        #[tokio::test]
        async fn merging_a_draft_is_rejected() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("mr-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"base\n").await;
            branch_off_with_commit(&disk_path, "main", "feature", "g.txt", b"new\n").await;
            let app = build_app(state);

            let (_, created) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/merge-requests"),
                serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature", "target_branch": "main", "title": "x", "draft": true }),
            )
            .await;
            let mr_id = created["id"].as_str().unwrap();

            let (status, body) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/merge")).await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}");

            let (status, fetched) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}")).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(fetched["status"], "open", "a rejected merge attempt must not silently change state");
        }

        #[tokio::test]
        async fn mark_ready_then_merge_succeeds() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("mr-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"base\n").await;
            branch_off_with_commit(&disk_path, "main", "feature", "g.txt", b"new\n").await;
            let app = build_app(state);

            let (_, created) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/merge-requests"),
                serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature", "target_branch": "main", "title": "x", "draft": true }),
            )
            .await;
            let mr_id = created["id"].as_str().unwrap();

            let (status, ready) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/mark-ready")).await;
            assert_eq!(status, StatusCode::OK, "{ready}");
            assert_eq!(ready["is_draft"], false);

            let (status, err) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/mark-ready")).await;
            assert_eq!(status, StatusCode::CONFLICT, "marking an already-ready MR ready again should be a real rejection: {err}");

            let (status, merged) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/merge")).await;
            assert_eq!(status, StatusCode::OK, "{merged}");
        }

        /// UI-4h: a merged MR's `/diff` and `/commits` must keep showing
        /// what it actually merged, forever -- not silently drift once
        /// `target_branch` moves on with further, unrelated pushes. Found
        /// live, user-reported: `resolve_mr_diff_tips` used to always
        /// re-resolve `target_branch`'s own *current* tip even for an
        /// already-merged MR, so a later push to `main` made an old MR's
        /// diff mix in an unrelated file it never touched.
        #[tokio::test]
        async fn a_merged_mrs_diff_and_commits_survive_a_later_unrelated_push_to_target() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("mr-merged-diff-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"base\n").await;
            branch_off_with_commit(&disk_path, "main", "feature", "g.txt", b"new\n").await;

            let app = build_app(state);
            let (_, created) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/merge-requests"),
                serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature", "target_branch": "main", "title": "x" }),
            )
            .await;
            let mr_id = created["id"].as_str().unwrap();

            let (status, merged) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/merge")).await;
            assert_eq!(status, StatusCode::OK, "{merged}");

            // A real, later, wholly unrelated push straight to `main` --
            // the exact shape that used to corrupt the merged MR's own
            // diff once `resolve_mr_diff_tips` re-resolved main's *live*
            // tip instead of using the merge commit's own frozen parents.
            let work_dir = tempfile::tempdir().unwrap();
            let dir = work_dir.path().to_str().unwrap();
            run_git(&["clone", "--branch", "main", disk_path.to_str().unwrap(), "."], dir).await;
            run_git(&["config", "user.email", "test@example.com"], dir).await;
            run_git(&["config", "user.name", "Test"], dir).await;
            std::fs::write(work_dir.path().join("h.txt"), b"unrelated later push\n").unwrap();
            run_git(&["add", "h.txt"], dir).await;
            run_git(&["commit", "-m", "unrelated later commit"], dir).await;
            run_git(&["push", disk_path.to_str().unwrap(), "main"], dir).await;

            let (status, diff) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/diff")).await;
            assert_eq!(status, StatusCode::OK, "{diff}");
            let files = diff["files"].as_array().unwrap();
            let paths: Vec<&str> = files.iter().map(|f| f["path"].as_str().unwrap()).collect();
            assert_eq!(paths, vec!["g.txt"], "must keep showing exactly what this MR merged, not h.txt from the later push: {paths:?}");
            assert_eq!(files[0]["kind"], "added");

            let (status, commits) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/commits")).await;
            assert_eq!(status, StatusCode::OK, "{commits}");
            let messages: Vec<&str> = commits.as_array().unwrap().iter().map(|c| c["message"].as_str().unwrap().trim()).collect();
            assert_eq!(messages, vec!["commit on feature"], "must keep showing exactly the commits this MR merged, not the later unrelated one: {messages:?}");
        }

        #[tokio::test]
        async fn merge_detects_a_real_conflict_and_leaves_the_mr_open() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("mr-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"base\n").await;
            // Both branches edit the *same* line of the *same* file,
            // differently -- a real, unresolvable conflict.
            branch_off_with_commit(&disk_path, "main", "feature", "f.txt", b"feature version\n").await;

            // A second commit on main itself, after feature branched off,
            // touching the same file differently -- so main and feature
            // have genuinely diverged, not just "feature is ahead".
            let work_dir = tempfile::tempdir().unwrap();
            let dir = work_dir.path().to_str().unwrap();
            run_git(&["clone", "--branch", "main", disk_path.to_str().unwrap(), "."], dir).await;
            run_git(&["config", "user.email", "test@example.com"], dir).await;
            run_git(&["config", "user.name", "Test"], dir).await;
            std::fs::write(work_dir.path().join("f.txt"), b"main version\n").unwrap();
            run_git(&["commit", "-am", "diverge main"], dir).await;
            run_git(&["push", disk_path.to_str().unwrap(), "main"], dir).await;

            let app = build_app(state);
            let (_, created) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/merge-requests"),
                serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature", "target_branch": "main", "title": "x" }),
            )
            .await;
            let mr_id = created["id"].as_str().unwrap();

            let (status, body) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/merge")).await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}");

            let (status, fetched) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}")).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(fetched["status"], "open", "a real conflict must leave the MR open, not silently transition it");
        }

        #[tokio::test]
        async fn closing_a_merge_request_makes_every_further_transition_a_rejection() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("mr-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"base\n").await;
            branch_off_with_commit(&disk_path, "main", "feature", "g.txt", b"new\n").await;
            let app = build_app(state);

            let (_, created) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/merge-requests"),
                serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature", "target_branch": "main", "title": "x" }),
            )
            .await;
            let mr_id = created["id"].as_str().unwrap();

            let (status, closed) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/close")).await;
            assert_eq!(status, StatusCode::OK, "{closed}");
            assert_eq!(closed["status"], "closed");

            let (status, _) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/close")).await;
            assert_eq!(status, StatusCode::CONFLICT, "closing an already-closed MR must be rejected");

            let (status, _) = patch_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}"), serde_json::json!({ "title": "new" })).await;
            assert_eq!(status, StatusCode::CONFLICT, "editing a closed MR must be rejected");

            let (status, _) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/mark-ready")).await;
            assert_eq!(status, StatusCode::CONFLICT, "marking a closed MR ready must be rejected");

            let (status, _) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/merge")).await;
            assert_eq!(status, StatusCode::CONFLICT, "merging a closed MR must be rejected");
        }

        #[tokio::test]
        async fn merging_a_merge_request_makes_every_further_transition_a_rejection() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("mr-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"base\n").await;
            branch_off_with_commit(&disk_path, "main", "feature", "g.txt", b"new\n").await;
            let app = build_app(state);

            let (_, created) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/merge-requests"),
                serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature", "target_branch": "main", "title": "x" }),
            )
            .await;
            let mr_id = created["id"].as_str().unwrap();

            let (status, merged) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/merge")).await;
            assert_eq!(status, StatusCode::OK, "{merged}");

            let (status, _) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/merge")).await;
            assert_eq!(status, StatusCode::CONFLICT, "merging an already-merged MR must be rejected");

            let (status, _) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/close")).await;
            assert_eq!(status, StatusCode::CONFLICT, "closing a merged MR must be rejected");

            let (status, _) = patch_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}"), serde_json::json!({ "title": "new" })).await;
            assert_eq!(status, StatusCode::CONFLICT, "editing a merged MR must be rejected");
        }

        #[tokio::test]
        async fn a_merge_request_from_a_different_repo_is_not_reachable_through_a_mismatched_repo_id() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_a, disk_a) = create_test_repo(&state, &unique("mr-repo-a")).await;
            let (repo_b, _disk_b) = create_test_repo(&state, &unique("mr-repo-b")).await;
            init_branch_with_commit(&disk_a, "main", "f.txt", b"base\n").await;
            branch_off_with_commit(&disk_a, "main", "feature", "g.txt", b"new\n").await;
            let app = build_app(state);

            let (_, created) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_a}/merge-requests"),
                serde_json::json!({ "source_repo_id": repo_a.as_uuid(), "source_branch": "feature", "target_branch": "main", "title": "x" }),
            )
            .await;
            let mr_id = created["id"].as_str().unwrap();

            let (status, _) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_b}/merge-requests/{mr_id}")).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "an MR belonging to repo A must not be reachable through repo B's URL");

            let (status, _) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_b}/merge-requests/{mr_id}/merge")).await;
            assert_eq!(status, StatusCode::NOT_FOUND);

            let (status, real) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_a}/merge-requests/{mr_id}")).await;
            assert_eq!(status, StatusCode::OK, "the correct (repo, mr) pairing should still work: {real}");
        }

        /// The DoD's own explicitly named case: `source_repo_id !=
        /// target_repo_id`, source is a real fork (`§4.6`), merged for
        /// real via `GitBackend::import_ref` -- not two unrelated repos
        /// that happen to differ, an actual fork network.
        #[tokio::test]
        async fn cross_fork_merge_request_merges_a_forks_commit_into_its_real_upstream() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (upstream_id, upstream_disk) = create_test_repo(&state, &unique("upstream")).await;
            let base_oid = init_branch_with_commit(&upstream_disk, "main", "f.txt", b"base\n").await;
            let app = build_app(state.clone());

            // A real fork, through the real REST route (P1-8) -- not a
            // hand-rolled fixture, so this test proves the actual thing
            // P2-4's DoD names, not a stand-in for it.
            let (status, fork) =
                post_json_as(&app, Some(&alice), &format!("/repos/{upstream_id}/fork"), serde_json::json!({ "path": unique("fork") })).await;
            assert_eq!(status, StatusCode::CREATED, "{fork}");
            let fork_id = RepoId::new(Uuid::parse_str(fork["id"].as_str().unwrap()).unwrap());
            let fork_disk = state.storage.repo_dir(fork_id);

            // A fork-unique commit, on a new branch that only exists in
            // the fork -- exactly the object `import_ref` has to make
            // resolvable inside upstream's own store before a merge can
            // work at all.
            let fork_oid = branch_off_with_commit(&fork_disk, "main", "fork-feature", "g.txt", b"from the fork\n").await;

            let (status, created) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{upstream_id}/merge-requests"),
                serde_json::json!({ "source_repo_id": fork_id.as_uuid(), "source_branch": "fork-feature", "target_branch": "main", "title": "from a fork" }),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            let mr_id = created["id"].as_str().unwrap();

            let (status, merged) = post_empty_as(&app, Some(&alice), &format!("/repos/{upstream_id}/merge-requests/{mr_id}/merge")).await;
            assert_eq!(status, StatusCode::OK, "{merged}");
            let merge_commit = merged["merge_commit_oid"].as_str().unwrap().to_string();

            let cat_file = tokio::process::Command::new("git").args(["cat-file", "-p", &merge_commit]).current_dir(&upstream_disk).output().await.unwrap();
            let body = String::from_utf8_lossy(&cat_file.stdout);
            let parents: Vec<&str> = body.lines().filter_map(|l| l.strip_prefix("parent ")).collect();
            assert!(parents.contains(&base_oid.as_str()));
            assert!(parents.contains(&fork_oid.as_str()), "the fork's own commit should be a real parent of the upstream merge commit");

            let show = tokio::process::Command::new("git").args(["show", &format!("{merge_commit}:g.txt")]).current_dir(&upstream_disk).output().await.unwrap();
            assert_eq!(String::from_utf8_lossy(&show.stdout), "from the fork\n", "upstream's merge commit should really contain the fork's content");
        }

        // ------------------------------------------------------------------
        // P2-9 — the Merge Gate, real end to end. The decision-table logic
        // itself has its own exhaustive 20-cell matrix in `merge_gate.rs`'s
        // own unit tests; these prove the real wiring: a real
        // branch-protection rule's `required_approvals`, real `mr_review`
        // rows, and real `mr_status_check` rows all actually gate a real
        // merge attempt, and that a blocked merge never touches the target
        // branch at all.
        // ------------------------------------------------------------------

        async fn open_mr(app: &Router, auth: &str, repo_id: RepoId) -> String {
            let (_, created) = post_json_as(
                app,
                Some(auth),
                &format!("/repos/{repo_id}/merge-requests"),
                serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature", "target_branch": "main", "title": "x" }),
            )
            .await;
            created["id"].as_str().unwrap().to_string()
        }

        #[tokio::test]
        async fn merge_is_blocked_when_required_approvals_are_not_yet_satisfied() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("gate-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"base\n").await;
            branch_off_with_commit(&disk_path, "main", "feature", "g.txt", b"new\n").await;
            // A real branch-protection rule requiring two approvals --
            // created directly against the trait (bypassing the REST
            // route's own org-scoping requirement, which isn't what this
            // test is about) the same way other fixtures here bypass the
            // thing under test when it isn't the point.
            state.branch_protection.create_rule(Uuid::new_v4(), repo_id, "main", false, true, 2, 0, &[]).await.unwrap();
            let app = build_app(state);

            let mr_id = open_mr(&app, &alice, repo_id).await;

            let (status, body) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/merge")).await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert!(body.as_str().unwrap_or_default().contains("approvals"), "the reason should name approvals: {body}");

            let (_, fetched) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}")).await;
            assert_eq!(fetched["status"], "open", "a gate-blocked merge must leave the MR open");
        }

        /// The security-critical proof: an org-level default's own
        /// `required_approvals` actually governs the Merge Gate for a
        /// repository that declares no rule of its own -- the same real
        /// `POST .../merge` path the sibling test above already proves for
        /// a repo-level rule, here driven by an inherited one instead
        /// (`apps/server::merge_requests`'s own `list_effective_rules`
        /// call site, backlog item 6).
        #[tokio::test]
        async fn merge_gate_honors_an_inherited_org_level_required_approvals_default() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let (org_id, disk_path, address) = create_test_repo_in_new_org(&state).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"base\n").await;
            branch_off_with_commit(&disk_path, "main", "feature", "g.txt", b"new\n").await;
            let repo_id = state.metadata.resolve_org_qualified_path(&address).await.unwrap();

            // A real org-level default, created directly against the trait
            // -- the REST route's own authorization/round-trip is proven
            // separately (`org_branch_protection_defaults_admin_api_round_trips_and_the_repo_view_shows_inheritance`);
            // this test is about enforcement, not the admin API.
            state.branch_protection.create_org_default(Uuid::new_v4(), org_id, "main", false, true, 2, 0, &[]).await.unwrap();

            let alice = authenticated_as(&state.db_pool, "alice").await;
            bind_and_invalidate(&state, org_id, "alice", metadata::Role::Maintainer, metadata::Effect::Allow).await;
            let branch_protection = state.branch_protection.clone();
            let app = build_app(state);

            let (status, created) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/merge-requests"),
                serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature", "target_branch": "main", "title": "x" }),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            let mr_id = created["id"].as_str().unwrap();

            let (status, body) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/merge")).await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert!(body.as_str().unwrap_or_default().contains("approvals"), "the reason should name approvals, driven by the inherited org default: {body}");

            // A repo-level rule for the identical pattern overrides the
            // inherited default outright -- zero required approvals now,
            // so the merge that was just blocked must succeed unchanged.
            branch_protection.create_rule(Uuid::new_v4(), repo_id, "main", false, true, 0, 0, &[]).await.unwrap();
            let (status, body) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/merge")).await;
            assert_eq!(status, StatusCode::OK, "a repo-level rule for the same pattern must override the inherited org default: {body}");
        }

        #[tokio::test]
        async fn merge_succeeds_once_enough_real_approvals_are_submitted() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let bob = authenticated_as(&state.db_pool, "bob").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("gate-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"base\n").await;
            branch_off_with_commit(&disk_path, "main", "feature", "g.txt", b"new\n").await;
            state.branch_protection.create_rule(Uuid::new_v4(), repo_id, "main", false, true, 2, 0, &[]).await.unwrap();
            let app = build_app(state);

            let mr_id = open_mr(&app, &alice, repo_id).await;

            let (status, _) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/merge")).await;
            assert_eq!(status, StatusCode::CONFLICT, "should still be blocked with zero approvals");

            let (_, alice_review) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/reviews"), serde_json::json!({ "state": "approved" })).await;
            // NF-41: REST has no kind-aware auth path yet -- every review
            // it can produce is honestly recorded as `human`.
            assert_eq!(alice_review["author_kind"], "human", "{alice_review}");
            let (status, _) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/merge")).await;
            assert_eq!(status, StatusCode::CONFLICT, "one approval should still be short of the required two");

            post_json_as(&app, Some(&bob), &format!("/repos/{repo_id}/merge-requests/{mr_id}/reviews"), serde_json::json!({ "state": "approved" })).await;
            let (status, merged) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/merge")).await;
            assert_eq!(status, StatusCode::OK, "two distinct reviewers' approvals should satisfy a minimum of two: {merged}");
        }

        /// NF-41/§5.3's real enforcement, "configurable per repository": an
        /// agent's own review satisfies the plain `required_approvals`
        /// total but must never, by itself, satisfy a repo's stricter
        /// `required_human_approvals` — only a real human-authored review
        /// can. Drives an actual agent-kind review through the real `/mcp`
        /// `submit_review` tool (the only path that can ever produce an
        /// `agent`-kind review, per `NF-41`'s own note that REST cannot),
        /// alongside a real REST review from a human, on the same MR.
        #[tokio::test]
        async fn merge_is_blocked_by_an_unsatisfied_required_human_approval_even_once_an_agent_has_approved() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let pool = state.db_pool.clone();
            let alice = authenticated_as(&pool, "alice").await;
            let agent_token = auth::pat::create_agent(&pool, "nf41-gate-agent", "nf41 gate agent", None).await.unwrap();
            let agent_bearer = format!("Bearer {}", agent_token.token);
            let (repo_id, disk_path) = create_test_repo(&state, &unique("gate-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"base\n").await;
            branch_off_with_commit(&disk_path, "main", "feature", "g.txt", b"new\n").await;
            // required_approvals=1 (an agent alone can satisfy this),
            // required_human_approvals=1 (only a human review can).
            state.branch_protection.create_rule(Uuid::new_v4(), repo_id, "main", false, true, 1, 1, &[]).await.unwrap();
            let app = build_app(state);

            let mr_id = open_mr(&app, &alice, repo_id).await;

            let session_id = mcp_initialize(&app).await;
            let reviewed = mcp_call_tool(&app, &session_id, Some(&agent_bearer), "submit_review", serde_json::json!({ "repo_id": repo_id.as_uuid(), "mr_id": mr_id, "state": "approved" })).await;
            assert_eq!(reviewed["result"]["structuredContent"]["author_kind"], "agent", "{reviewed}");

            let (status, body) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/merge")).await;
            assert_eq!(status, StatusCode::CONFLICT, "an agent-only approval must not satisfy required_human_approvals: {body}");
            assert!(body.as_str().unwrap_or_default().contains("human approvals"), "the reason should name the unmet human-approval minimum: {body}");

            let (_, alice_review) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/reviews"), serde_json::json!({ "state": "approved" })).await;
            assert_eq!(alice_review["author_kind"], "human", "{alice_review}");

            let (status, merged) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/merge")).await;
            assert_eq!(status, StatusCode::OK, "a real human approval alongside the agent's should now satisfy both minimums: {merged}");
        }

        #[tokio::test]
        async fn merge_is_blocked_by_a_real_failing_check_and_allowed_once_it_passes() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("gate-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"base\n").await;
            let source_sha = branch_off_with_commit(&disk_path, "main", "feature", "g.txt", b"new\n").await;
            let app = build_app(state);

            let mr_id = open_mr(&app, &alice, repo_id).await;

            post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/commits/{source_sha}/check-runs"),
                serde_json::json!({ "context": "ci/build", "status": "completed", "conclusion": "failure" }),
            )
            .await;
            let (status, body) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/merge")).await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert!(body.as_str().unwrap_or_default().contains("check"), "the reason should name the failing check: {body}");

            post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/commits/{source_sha}/check-runs"),
                serde_json::json!({ "context": "ci/build", "status": "completed", "conclusion": "success" }),
            )
            .await;
            let (status, merged) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/merge")).await;
            assert_eq!(status, StatusCode::OK, "a fixed, now-passing check should unblock the merge: {merged}");
        }

        #[tokio::test]
        async fn merge_is_blocked_by_a_stale_pending_check() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("gate-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"base\n").await;
            let source_sha = branch_off_with_commit(&disk_path, "main", "feature", "g.txt", b"new\n").await;
            let app = build_app(state.clone());

            let mr_id = open_mr(&app, &alice, repo_id).await;

            post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/commits/{source_sha}/check-runs"),
                serde_json::json!({ "context": "ci/build", "status": "in_progress" }),
            )
            .await;
            // Backdate the check's own `updated_at` past the staleness
            // window directly -- the real API always writes `now()`, so a
            // genuinely stale check can only be simulated this way in a
            // fast test, not waited out for real.
            sqlx::query("UPDATE mr_status_check SET updated_at = now() - interval '1 hour' WHERE repo_id = $1 AND sha = $2")
                .bind(repo_id.as_uuid())
                .bind(&source_sha)
                .execute(&state.db_pool)
                .await
                .unwrap();

            let (status, body) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/merge")).await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert!(body.as_str().unwrap_or_default().contains("stale"), "a check stuck pending past the window should surface as stale, not a generic pending message: {body}");
        }

        #[tokio::test]
        async fn a_gate_blocked_merge_never_touches_the_target_branch() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("gate-repo")).await;
            let base_oid = init_branch_with_commit(&disk_path, "main", "f.txt", b"base\n").await;
            branch_off_with_commit(&disk_path, "main", "feature", "g.txt", b"new\n").await;
            state.branch_protection.create_rule(Uuid::new_v4(), repo_id, "main", false, true, 1, 0, &[]).await.unwrap();
            let app = build_app(state);

            let mr_id = open_mr(&app, &alice, repo_id).await;
            let (status, _) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/merge")).await;
            assert_eq!(status, StatusCode::CONFLICT);

            let tip = rev_parse_local(disk_path.to_str().unwrap(), "refs/heads/main").await;
            assert_eq!(tip, base_oid, "a gate-blocked merge attempt must never move the target branch -- the gate runs before any git work");
        }

        // ------------------------------------------------------------------
        // Phase 8, 8d-4f -- `architecture/conformance` tied to the real
        // Merge Gate, end to end. `run_and_publish` is called directly
        // (a plain function call, not through Kafka) -- 8d-4d/8d-4e's own
        // trigger mechanisms are already proven elsewhere; what these two
        // tests prove is that once a real check run lands, `merge_gate`
        // actually honors it, the same way `merge_is_blocked_by_a_real_
        // failing_check_and_allowed_once_it_passes` already proves for an
        // ordinary CI-reported check.
        // ------------------------------------------------------------------

        async fn conformance_deps(state: &AppState) -> crate::architecture_conformance::ConformanceDeps {
            crate::architecture_conformance::ConformanceDeps {
                git_backend: state.git_backend.clone(),
                metadata: state.metadata.clone(),
                architecture: state.architecture.clone(),
                code_intel: state.code_intel.clone(),
                check_runs: state.check_runs.clone(),
            }
        }

        /// Pushes `architecture.yaml` declaring `Billing`/`Ledger` (no
        /// relation between them, both bound to `repo_id`'s own path) to
        /// `main`, branches `feature` off it with one real file, and
        /// seeds two `code_symbol_occurrence` rows that make `Billing`
        /// reference `Ledger` -- the exact real fixture
        /// `architecture_conformance.rs`'s own `3-C1` test already uses,
        /// reused here at the HTTP layer instead of calling `run_and_publish`
        /// in isolation.
        async fn seed_undeclared_relation_finding(state: &AppState, repo_id: RepoId, disk_path: &std::path::Path) -> String {
            let repo_path = state.metadata.get_repository(repo_id).await.unwrap().path.to_string();
            let yaml = format!(
                "elements:\n  - name: Billing\n    kind: component\n    bindings:\n      - repo: \"{repo_path}\"\n        path_glob: \"src/billing/**\"\n  - name: Ledger\n    kind: component\n    bindings:\n      - repo: \"{repo_path}\"\n        path_glob: \"src/ledger/**\"\n"
            );
            init_branch_with_commit(disk_path, "main", "architecture.yaml", yaml.as_bytes()).await;
            // A flat filename -- `branch_off_with_commit` writes straight
            // into its own fresh temp checkout with no parent-directory
            // creation, unlike the nested SCIP paths seeded below, which
            // never need to correspond to a real file in the git tree at
            // all (only the commit sha itself, and any real commit works).
            let source_sha = branch_off_with_commit(disk_path, "main", "feature", "billing_handler.rs", b"// touches billing\n").await;

            sqlx::query(
                "INSERT INTO code_symbol_occurrence (repo_id, commit_sha, symbol, display_name, relative_path, is_definition, start_line, start_char, end_line, end_char) \
                 VALUES ($1, $2, 'sym1', NULL, 'src/ledger/lib.rs', true, 1, 0, 1, 1)",
            )
            .bind(repo_id.as_uuid())
            .bind(&source_sha)
            .execute(&state.db_pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO code_symbol_occurrence (repo_id, commit_sha, symbol, display_name, relative_path, is_definition, start_line, start_char, end_line, end_char) \
                 VALUES ($1, $2, 'sym1', NULL, 'src/billing/handler.rs', false, 1, 0, 1, 1)",
            )
            .bind(repo_id.as_uuid())
            .bind(&source_sha)
            .execute(&state.db_pool)
            .await
            .unwrap();
            source_sha
        }

        /// `3-C2`: blocking on + a real finding -> `Failure` -> the real
        /// merge route refuses.
        #[tokio::test]
        async fn with_blocking_enabled_a_finding_turns_the_check_run_into_a_failure_and_the_merge_gate_refuses() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("conformance-gate-repo")).await;
            let source_sha = seed_undeclared_relation_finding(&state, repo_id, &disk_path).await;

            state.architecture.set_blocking(repo_id, true).await.unwrap();
            let deps = conformance_deps(&state).await;
            let oid = common::Oid::new(source_sha).unwrap();
            let check_run = crate::architecture_conformance::run_and_publish(&deps, repo_id, &oid).await.unwrap();
            assert_eq!(check_run.conclusion, Some(metadata::CheckConclusion::Failure), "sanity: blocking on + a real finding must publish Failure: {:?}", check_run.details);

            let app = build_app(state);
            let mr_id = open_mr(&app, &alice, repo_id).await;
            let (status, body) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/merge")).await;
            assert_eq!(status, StatusCode::CONFLICT, "a real architectural finding with blocking enabled must actually stop the merge: {body}");
            assert!(body.as_str().unwrap_or_default().contains("check"), "the reason should name the failing check: {body}");
        }

        /// `3-C3`: the identical finding, blocking left at its default
        /// (off) -> `Success` -> the merge is allowed. Proves the default
        /// is genuinely safe, not just documented as such.
        #[tokio::test]
        async fn with_blocking_disabled_the_same_finding_leaves_the_merge_allowed() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("conformance-gate-repo")).await;
            let source_sha = seed_undeclared_relation_finding(&state, repo_id, &disk_path).await;

            // Blocking is never enabled -- the default.
            let deps = conformance_deps(&state).await;
            let oid = common::Oid::new(source_sha).unwrap();
            let check_run = crate::architecture_conformance::run_and_publish(&deps, repo_id, &oid).await.unwrap();
            assert_eq!(check_run.conclusion, Some(metadata::CheckConclusion::Success), "sanity: the same finding with blocking off must still publish Success: {:?}", check_run.details);
            assert!(!check_run.details["l3"]["findings"].as_array().unwrap().is_empty(), "sanity: the finding must be real, not an empty fixture that trivially passes");

            let app = build_app(state);
            let mr_id = open_mr(&app, &alice, repo_id).await;
            let (status, body) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/merge")).await;
            assert_eq!(status, StatusCode::OK, "the default (blocking off) must leave the merge allowed despite the real finding: {body}");
        }

        // ------------------------------------------------------------------
        // Phase 8, 8b -- the web editor's own write route, end to end over
        // real HTTP. `1b-W1`..`1b-W6`, `S-22`, `S-23`.
        // ------------------------------------------------------------------

        const EDIT_ARCH_V1: &str = "elements:\n  - name: Billing\n    kind: component\n";
        const EDIT_ARCH_V2: &str = "elements:\n  - name: Billing\n    kind: component\n  - name: Ledger\n    kind: component\n";

        async fn propose_edit(app: &Router, auth: &str, repo_id: RepoId, source_sha: &str, content: &str, branch: &str, title: &str) -> (StatusCode, serde_json::Value) {
            post_json_as(
                app,
                Some(auth),
                &format!("/repos/{repo_id}/architecture/edits"),
                serde_json::json!({ "source_sha": source_sha, "content": content, "branch": branch, "title": title }),
            )
            .await
        }

        /// A plain `test_state_real_db` fixture never runs
        /// `architecture_import.rs`'s own real consumer (no Kafka wired,
        /// and a raw filesystem `git push` against the bare repo doesn't
        /// produce a `RepositoryUpdated` event either way -- the same
        /// real finding `8a-8`'s own context-log entry already recorded).
        /// This stands in for what that consumer would have done after a
        /// real push: seeds `ArchitectureStore` directly with the exact
        /// sha the git side just committed, so
        /// `ArchitectureStore::current_source_sha` -- this route's own
        /// CAS anchor -- reflects it, the same substitution this
        /// session's other HTTP-level architecture tests already make.
        async fn seed_arch_source(state: &AppState, repo_id: RepoId, sha: &str, content: &str) {
            let model = architecture::parse(content).unwrap();
            state.architecture.replace_model(repo_id, None, sha, &model).await.unwrap();
        }

        /// Pushes a second real commit onto an *existing* branch (no
        /// `checkout -b`, unlike [`branch_off_with_commit`], which always
        /// creates a new one) -- what `1b-W3`'s own fixture needs: the
        /// default branch moving forward again after its first commit.
        async fn push_second_commit(disk_path: &std::path::Path, branch: &str, file_name: &str, content: &[u8]) -> String {
            let work_dir = tempfile::tempdir().unwrap();
            let dir = work_dir.path().to_str().unwrap();
            run_git(&["clone", "--branch", branch, disk_path.to_str().unwrap(), "."], dir).await;
            run_git(&["config", "user.email", "test@example.com"], dir).await;
            run_git(&["config", "user.name", "Test"], dir).await;
            let file_path = work_dir.path().join(file_name);
            if let Some(parent) = file_path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(&file_path, content).unwrap();
            run_git(&["add", file_name], dir).await;
            run_git(&["commit", "-m", &format!("second commit on {branch}")], dir).await;
            run_git(&["push", disk_path.to_str().unwrap(), branch], dir).await;
            rev_parse_local(dir, branch).await
        }

        /// Lists real branch ref names (`refs/heads/...`) over HTTP,
        /// authenticated as `auth` -- reaching into `AppState` directly
        /// isn't an option once it's already been moved into `app`.
        async fn state_git_refs(app: &Router, auth: &str, repo_id: RepoId) -> Vec<String> {
            let (_, body) = get_json_as(app, Some(auth), &format!("/repos/{repo_id}/branches")).await;
            body.as_array().map(|a| a.iter().filter_map(|b| b["name"].as_str().map(str::to_string)).collect()).unwrap_or_default()
        }

        /// `1b-W1`: a real MR against a real new branch, and the default
        /// branch itself is never touched -- the whole point of routing
        /// an edit through a proposal instead of a direct commit.
        #[tokio::test]
        async fn saving_from_the_ui_opens_a_real_mr_against_a_new_branch_never_committing_to_the_default_branch() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("edit-repo")).await;
            let base_sha = init_branch_with_commit(&disk_path, "main", "architecture.yaml", EDIT_ARCH_V1.as_bytes()).await;
            seed_arch_source(&state, repo_id, &base_sha, EDIT_ARCH_V1).await;
            let app = build_app(state);

            let (status, body) = propose_edit(&app, &alice, repo_id, &base_sha, EDIT_ARCH_V2, "architecture-edit-w1", "Add Ledger").await;
            assert_eq!(status, StatusCode::CREATED, "{body}");
            let mr_id = body["mr_id"].as_str().unwrap();

            let tip = rev_parse_local(disk_path.to_str().unwrap(), "refs/heads/main").await;
            assert_eq!(tip, base_sha, "the default branch must never move as a side effect of proposing an edit");

            let (status, mr) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}")).await;
            assert_eq!(status, StatusCode::OK, "{mr}");
            assert_eq!(mr["source_branch"], "architecture-edit-w1");
            assert_eq!(mr["target_branch"], "main");
            assert_eq!(mr["status"], "open");
        }

        /// `1b-W2`: the opened MR is an ordinary MR in every way that
        /// matters -- a real branch-protection rule on the target branch
        /// still blocks its merge exactly like any other MR would be.
        #[tokio::test]
        async fn the_opened_mr_is_subject_to_the_repos_own_branch_protection_like_any_other() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("edit-repo")).await;
            let base_sha = init_branch_with_commit(&disk_path, "main", "architecture.yaml", EDIT_ARCH_V1.as_bytes()).await;
            seed_arch_source(&state, repo_id, &base_sha, EDIT_ARCH_V1).await;
            state.branch_protection.create_rule(Uuid::new_v4(), repo_id, "main", false, true, 1, 0, &[]).await.unwrap();
            let app = build_app(state);

            let (status, body) = propose_edit(&app, &alice, repo_id, &base_sha, EDIT_ARCH_V2, "architecture-edit-w2", "Add Ledger").await;
            assert_eq!(status, StatusCode::CREATED, "{body}");
            let mr_id = body["mr_id"].as_str().unwrap();

            let (status, body) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/merge")).await;
            assert_eq!(status, StatusCode::CONFLICT, "a proposed edit's own MR must still need its target branch's real required approvals: {body}");
        }

        /// `1b-W3`/§2.1, the main CAS test: the default branch moved
        /// since `source_sha` was loaded (a real second push, not a
        /// contrived value) -- a real `409`, and no branch or MR created
        /// as a side effect of the rejected attempt.
        #[tokio::test]
        async fn saving_against_a_stale_source_sha_is_a_conflict_not_a_silent_overwrite() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("edit-repo")).await;
            let stale_sha = init_branch_with_commit(&disk_path, "main", "architecture.yaml", EDIT_ARCH_V1.as_bytes()).await;
            seed_arch_source(&state, repo_id, &stale_sha, EDIT_ARCH_V1).await;
            // A real second push moves the default branch's own current
            // tip forward, `current_source_sha`'s own tracked value along
            // with it (`architecture_import.rs`'s own consumer reimports
            // on *every* default-branch push, this file touched or not --
            // stood in for here the same way the first push's own import
            // already was).
            let new_tip = push_second_commit(&disk_path, "main", "other.txt", b"unrelated\n").await;
            seed_arch_source(&state, repo_id, &new_tip, EDIT_ARCH_V1).await;
            let app = build_app(state);

            let (status, body) = propose_edit(&app, &alice, repo_id, &stale_sha, EDIT_ARCH_V2, "architecture-edit-w3", "Add Ledger").await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}");

            let refs = state_git_refs(&app, &alice, repo_id).await;
            assert!(!refs.iter().any(|r| r.ends_with("architecture-edit-w3")), "a rejected CAS attempt must not create the branch anyway: {refs:?}");
        }

        /// `1b-W4`: two saves race the *identical* branch name from the
        /// same, still-current `source_sha` (a realistic double-click or
        /// two-tabs scenario) -- `GitBackend::update_ref`'s own
        /// create-time CAS (`old = zero`) is what actually decides the
        /// winner; this proves exactly one MR survives, not that both
        /// silently coexist.
        #[tokio::test]
        async fn two_concurrent_ui_saves_from_the_same_source_sha_leave_exactly_one_mr() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("edit-repo")).await;
            let base_sha = init_branch_with_commit(&disk_path, "main", "architecture.yaml", EDIT_ARCH_V1.as_bytes()).await;
            seed_arch_source(&state, repo_id, &base_sha, EDIT_ARCH_V1).await;
            let app = build_app(state.clone());

            let (r1, r2) = tokio::join!(
                propose_edit(&app, &alice, repo_id, &base_sha, EDIT_ARCH_V2, "architecture-edit-race", "Add Ledger"),
                propose_edit(&app, &alice, repo_id, &base_sha, EDIT_ARCH_V2, "architecture-edit-race", "Add Ledger (again)"),
            );
            let statuses = [r1.0, r2.0];
            assert_eq!(statuses.iter().filter(|s| **s == StatusCode::CREATED).count(), 1, "exactly one concurrent save on the identical branch name must win, got {statuses:?}: {r1:?} {r2:?}");

            let open_count: i64 = sqlx::query_scalar("SELECT count(*) FROM merge_request WHERE target_repo_id = $1 AND source_branch = 'architecture-edit-race'")
                .bind(repo_id.as_uuid())
                .fetch_one(&state.db_pool)
                .await
                .unwrap();
            assert_eq!(open_count, 1, "exactly one real MR row must exist for the raced branch name, not zero and not two");
        }

        /// `1b-W6`/`S-23`: `read` is not enough to save the model --
        /// closing a real privilege-escalation path, the same reasoning
        /// every other write route in this codebase already applies.
        #[tokio::test]
        async fn a_caller_with_read_but_not_write_cannot_save_the_model() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let (org_id, _, _) = create_test_repo_in_new_org(&state).await;
            let repo_id = create_repo_in_org(&state, org_id, &unique("edit-repo")).await;
            let disk_path = state.storage.repo_dir(repo_id);
            let base_sha = init_branch_with_commit(&disk_path, "main", "architecture.yaml", EDIT_ARCH_V1.as_bytes()).await;
            seed_arch_source(&state, repo_id, &base_sha, EDIT_ARCH_V1).await;

            let bob = authenticated_as(&state.db_pool, "bob-reader").await;
            bind_and_invalidate(&state, org_id, "bob-reader", metadata::Role::Reader, metadata::Effect::Allow).await;
            let app = build_app(state);

            let (status, body) = propose_edit(&app, &bob, repo_id, &base_sha, EDIT_ARCH_V2, "architecture-edit-w6", "Add Ledger").await;
            assert_eq!(status, StatusCode::FORBIDDEN, "a reader must not be able to save the model: {body}");
        }

        /// `S-22`/§10.11/СРЕД-4: a handful of real, dangerous branch
        /// names, each refused outright -- never silently sanitized into
        /// something harmless, and never allowed to create a real ref.
        #[tokio::test]
        async fn a_branch_name_with_path_traversal_or_control_characters_is_refused() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("edit-repo")).await;
            let base_sha = init_branch_with_commit(&disk_path, "main", "architecture.yaml", EDIT_ARCH_V1.as_bytes()).await;
            seed_arch_source(&state, repo_id, &base_sha, EDIT_ARCH_V1).await;
            let app = build_app(state);

            for bad_branch in ["../../etc/passwd", "foo\nbar", "-x", "a/../b", "a\0b", "trailing/", "/leading"] {
                let (status, body) = propose_edit(&app, &alice, repo_id, &base_sha, EDIT_ARCH_V2, bad_branch, "Add Ledger").await;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{bad_branch:?}: {body}");
            }

            let refs = state_git_refs(&app, &alice, repo_id).await;
            assert_eq!(refs, vec!["refs/heads/main".to_string()], "no rejected branch name may have created a real ref: {refs:?}");
        }

        // ------------------------------------------------------------------
        // Real user feedback on the live architecture UI: environments[].
        // sources[] editable from within the architecture page too, not
        // only architecture.yaml itself. Same MR mechanism as 8b's own
        // `propose_architecture_edit`, generalized -- `POST
        // .../architecture/sources/edit`.
        // ------------------------------------------------------------------

        #[allow(clippy::too_many_arguments)]
        async fn propose_source_edit(app: &Router, auth: &str, repo_id: RepoId, source_sha: &str, path: &str, content: &str, branch: &str, title: &str) -> (StatusCode, serde_json::Value) {
            post_json_as(
                app,
                Some(auth),
                &format!("/repos/{repo_id}/architecture/sources/edit"),
                serde_json::json!({ "source_sha": source_sha, "path": path, "content": content, "branch": branch, "title": title }),
            )
            .await
        }

        /// A real, declared, same-repo source can be edited through this
        /// route the same way `architecture.yaml` itself can — a real
        /// commit against the file's own current content, a real new
        /// branch, a real MR, the default branch never touched.
        #[tokio::test]
        async fn editing_a_real_declared_source_opens_a_real_mr() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("source-edit-repo")).await;
            let arch = "elements:\n  - name: Billing\n    kind: component\nenvironments:\n  - name: prod\n    sources:\n      - path: deploy/prod.conf\n        dialect: properties\n";
            let base_sha = init_branch_with_commit(&disk_path, "main", "architecture.yaml", arch.as_bytes()).await;
            push_second_commit(&disk_path, "main", "deploy/prod.conf", b"billing.endpoint.http=http://billing:8080\n").await;
            seed_arch_source(&state, repo_id, &base_sha, arch).await;

            let env_id = state.architecture.ensure_environment(Uuid::new_v4(), "prod").await.unwrap();
            state
                .architecture
                .replace_environment_sources(
                    env_id,
                    repo_id,
                    &[architecture::NewEnvironmentSource {
                        repo_id: None,
                        git_ref: None,
                        path: "deploy/prod.conf".to_string(),
                        overlay: None,
                        dialect: "properties".to_string(),
                        layer_index: 0,
                        source_ref: "repo:sha:deploy/prod.conf".to_string(),
                        content_digest: "digest".to_string(),
                    }],
                )
                .await
                .unwrap();

            let app = build_app(state);
            let (status, body) =
                propose_source_edit(&app, &alice, repo_id, &base_sha, "deploy/prod.conf", "billing.endpoint.http=http://billing:9090\n", "edit-prod-conf", "Bump billing port").await;
            assert_eq!(status, StatusCode::CREATED, "{body}");
            assert!(body["mr_id"].as_str().is_some(), "{body}");

            let refs = state_git_refs(&app, &alice, repo_id).await;
            assert!(refs.contains(&"refs/heads/edit-prod-conf".to_string()), "{refs:?}");
            assert!(refs.contains(&"refs/heads/main".to_string()), "the default branch must still exist, untouched: {refs:?}");
        }

        /// The whole point of validating `path` against the real,
        /// currently-declared sources: this is not a general "write any
        /// file" route. A path that was never declared as a source (even
        /// a real file that exists in the repo) is refused outright.
        #[tokio::test]
        async fn editing_a_path_that_is_not_a_declared_source_is_refused() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("source-edit-repo")).await;
            let base_sha = init_branch_with_commit(&disk_path, "main", "architecture.yaml", EDIT_ARCH_V1.as_bytes()).await;
            seed_arch_source(&state, repo_id, &base_sha, EDIT_ARCH_V1).await;
            let app = build_app(state);

            let (status, body) = propose_source_edit(&app, &alice, repo_id, &base_sha, "some/random/path.conf", "x=1\n", "edit-random-path", "Edit").await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

            let refs = state_git_refs(&app, &alice, repo_id).await;
            assert_eq!(refs, vec!["refs/heads/main".to_string()], "an undeclared path must never create a real branch: {refs:?}");
        }

        // ------------------------------------------------------------------
        // P2-5 — reviews + CODEOWNERS routing, end to end over real HTTP.
        // The pattern-matching correctness itself has its own fixture suite
        // in `codeowners.rs`'s unit tests; these prove the real wiring: a
        // real CODEOWNERS file on disk, a real diff via P2-3's diff_tree, a
        // real review upsert.
        // ------------------------------------------------------------------

        #[tokio::test]
        async fn submitting_a_review_twice_updates_it_in_place_not_a_second_row() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("mr-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"base\n").await;
            branch_off_with_commit(&disk_path, "main", "feature", "g.txt", b"new\n").await;
            let app = build_app(state);

            let (_, created) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/merge-requests"),
                serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature", "target_branch": "main", "title": "x" }),
            )
            .await;
            let mr_id = created["id"].as_str().unwrap();

            let (status, review1) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/merge-requests/{mr_id}/reviews"),
                serde_json::json!({ "state": "changes_requested" }),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{review1}");
            assert_eq!(review1["state"], "changes_requested");

            let (status, review2) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/merge-requests/{mr_id}/reviews"),
                serde_json::json!({ "state": "approved" }),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{review2}");
            assert_eq!(review2["id"], review1["id"], "the same reviewer's resubmission must update the same row");
            assert_eq!(review2["state"], "approved");

            let (status, listed) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/reviews")).await;
            assert_eq!(status, StatusCode::OK);
            let reviews = listed.as_array().unwrap();
            assert_eq!(reviews.len(), 1, "only one row per (mr, reviewer): {reviews:?}");
            assert_eq!(reviews[0]["state"], "approved");
        }

        /// NF-18: the real REST lifecycle (open, mark ready, review, close)
        /// each lands a real outbox row on its own new topic -- not just
        /// the generic `outbox::record_event` unit coverage `outbox.rs`
        /// already has, but proof the actual handlers wire it in.
        #[tokio::test]
        async fn merge_request_lifecycle_events_land_real_outbox_rows_on_their_own_topics() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let pool = state.db_pool.clone();
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("mr-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"base\n").await;
            branch_off_with_commit(&disk_path, "main", "feature", "g.txt", b"new\n").await;
            let app = build_app(state);

            let (status, created) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/merge-requests"),
                serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature", "target_branch": "main", "title": "x", "draft": true }),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            let mr_id = created["id"].as_str().unwrap();

            let opened: (serde_json::Value,) =
                sqlx::query_as("SELECT payload FROM outbox WHERE topic = 'merge-request-opened' AND event_key = $1").bind(mr_id).fetch_one(&pool).await.unwrap();
            assert_eq!(opened.0["mr_id"], mr_id);
            assert_eq!(opened.0["target_branch"], "main");
            assert_eq!(opened.0["source_branch"], "feature");

            let (status, review) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/reviews"), serde_json::json!({ "state": "approved" })).await;
            assert_eq!(status, StatusCode::OK, "{review}");
            let review_id = review["id"].as_str().unwrap();
            let submitted: (serde_json::Value,) =
                sqlx::query_as("SELECT payload FROM outbox WHERE topic = 'review-submitted' AND event_key = $1").bind(review_id).fetch_one(&pool).await.unwrap();
            assert_eq!(submitted.0["mr_id"], mr_id);
            assert_eq!(submitted.0["reviewer_subject"], "alice");
            assert_eq!(submitted.0["state"], "approved");

            let (status, _) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/mark-ready")).await;
            assert_eq!(status, StatusCode::OK);
            let (status, _) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/close")).await;
            assert_eq!(status, StatusCode::OK);

            let updated_count: i64 = sqlx::query_scalar("SELECT count(*) FROM outbox WHERE topic = 'merge-request-updated' AND event_key = $1").bind(mr_id).fetch_one(&pool).await.unwrap();
            assert_eq!(updated_count, 2, "mark-ready and close each publish their own merge-request-updated row");
            let closed: (serde_json::Value,) = sqlx::query_as(
                "SELECT payload FROM outbox WHERE topic = 'merge-request-updated' AND event_key = $1 ORDER BY created_at DESC LIMIT 1",
            )
            .bind(mr_id)
            .fetch_one(&pool)
            .await
            .unwrap();
            assert_eq!(closed.0["status"], "closed");
        }

        #[tokio::test]
        async fn submitting_an_unknown_review_state_is_rejected() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("mr-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"base\n").await;
            branch_off_with_commit(&disk_path, "main", "feature", "g.txt", b"new\n").await;
            let app = build_app(state);

            let (_, created) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/merge-requests"),
                serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature", "target_branch": "main", "title": "x" }),
            )
            .await;
            let mr_id = created["id"].as_str().unwrap();

            let (status, body) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/merge-requests/{mr_id}/reviews"),
                serde_json::json!({ "state": "lgtm" }),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        }

        #[tokio::test]
        async fn codeowners_routes_a_real_diff_through_a_real_committed_codeowners_file() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("mr-repo")).await;

            // A real CODEOWNERS file, committed to main -- routing has to
            // read this back through GitBackend::read_blob_at_path, not a
            // value handed in some other way.
            let work_dir = tempfile::tempdir().unwrap();
            let dir = work_dir.path().to_str().unwrap();
            run_git(&["init", "--initial-branch=main"], dir).await;
            run_git(&["config", "user.email", "test@example.com"], dir).await;
            run_git(&["config", "user.name", "Test"], dir).await;
            std::fs::write(work_dir.path().join("CODEOWNERS"), "* @global-owner\n/docs/ @doc-team\n").unwrap();
            std::fs::write(work_dir.path().join("base.txt"), b"base\n").unwrap();
            run_git(&["add", "-A"], dir).await;
            run_git(&["commit", "-m", "base"], dir).await;
            run_git(&["push", disk_path.to_str().unwrap(), "main"], dir).await;

            // A feature branch that touches both a docs/ path (routed by
            // the more specific rule) and a src/ path (routed by the
            // global fallback) -- a real diff, not a hand-fed path list.
            run_git(&["checkout", "-q", "-b", "feature"], dir).await;
            std::fs::create_dir_all(work_dir.path().join("docs")).unwrap();
            std::fs::write(work_dir.path().join("docs").join("guide.md"), b"doc change\n").unwrap();
            std::fs::write(work_dir.path().join("src_change.rs"), b"code change\n").unwrap();
            run_git(&["add", "-A"], dir).await;
            run_git(&["commit", "-m", "feature work"], dir).await;
            run_git(&["push", disk_path.to_str().unwrap(), "feature"], dir).await;

            let app = build_app(state);
            let (_, created) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/merge-requests"),
                serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature", "target_branch": "main", "title": "x" }),
            )
            .await;
            let mr_id = created["id"].as_str().unwrap();

            let (status, owners) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/codeowners")).await;
            assert_eq!(status, StatusCode::OK, "{owners}");
            assert_eq!(owners["codeowners_file_found"], true);
            assert_eq!(owners["routed"]["docs/guide.md"], serde_json::json!(["@doc-team"]));
            assert_eq!(owners["routed"]["src_change.rs"], serde_json::json!(["@global-owner"]));
            let mut required = owners["required_reviewers"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect::<Vec<_>>();
            required.sort_unstable();
            assert_eq!(required, vec!["@doc-team", "@global-owner"]);
        }

        #[tokio::test]
        async fn codeowners_reports_not_found_when_no_codeowners_file_exists() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("mr-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"base\n").await;
            branch_off_with_commit(&disk_path, "main", "feature", "g.txt", b"new\n").await;
            let app = build_app(state);

            let (_, created) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/merge-requests"),
                serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature", "target_branch": "main", "title": "x" }),
            )
            .await;
            let mr_id = created["id"].as_str().unwrap();

            let (status, owners) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/codeowners")).await;
            assert_eq!(status, StatusCode::OK, "{owners}");
            assert_eq!(owners["codeowners_file_found"], false);
            assert_eq!(owners["required_reviewers"], serde_json::json!([]));
        }

        /// **UI-4a's own headline test.** A real modified file (real
        /// hunks, not a hand-fed diff) plus a real added file, diffed
        /// through the real HTTP route.
        #[tokio::test]
        async fn get_mr_diff_returns_the_real_changed_content() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("mr-repo")).await;

            let work_dir = tempfile::tempdir().unwrap();
            let dir = work_dir.path().to_str().unwrap();
            run_git(&["init", "-q", "--initial-branch=main"], dir).await;
            run_git(&["config", "user.email", "test@example.com"], dir).await;
            run_git(&["config", "user.name", "Test"], dir).await;
            std::fs::write(work_dir.path().join("f.txt"), "one\ntwo\nthree\n").unwrap();
            run_git(&["add", "-A"], dir).await;
            run_git(&["commit", "-q", "-m", "base"], dir).await;
            run_git(&["push", "-q", disk_path.to_str().unwrap(), "main"], dir).await;

            run_git(&["checkout", "-q", "-b", "feature"], dir).await;
            std::fs::write(work_dir.path().join("f.txt"), "one\nTWO\nthree\n").unwrap();
            std::fs::write(work_dir.path().join("new.txt"), "brand new\n").unwrap();
            run_git(&["add", "-A"], dir).await;
            run_git(&["commit", "-q", "-m", "feature work"], dir).await;
            run_git(&["push", "-q", disk_path.to_str().unwrap(), "feature"], dir).await;

            let app = build_app(state);
            let (_, created) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/merge-requests"),
                serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature", "target_branch": "main", "title": "x" }),
            )
            .await;
            let mr_id = created["id"].as_str().unwrap();

            let (status, diff) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/diff")).await;
            assert_eq!(status, StatusCode::OK, "{diff}");
            assert!(diff["target_oid"].as_str().unwrap().len() == 40, "expected a real 40-char sha, got {diff}");
            assert_ne!(diff["target_oid"], diff["source_oid"]);

            let files = diff["files"].as_array().unwrap();
            let f_txt = files.iter().find(|f| f["path"] == "f.txt").expect("f.txt must be in the diff");
            assert_eq!(f_txt["kind"], "modified");
            assert_eq!(f_txt["is_binary"], false);
            let hunks = f_txt["hunks"].as_array().unwrap();
            assert!(!hunks.is_empty(), "a real one-line change must produce at least one real hunk");
            let all_lines: Vec<String> = hunks
                .iter()
                .flat_map(|h| h["lines"].as_array().unwrap())
                .map(|l| format!("{}:{}", l["kind"].as_str().unwrap(), l["content"].as_str().unwrap()))
                .collect();
            assert!(all_lines.contains(&"removed:two".to_string()), "expected a real removed line, got {all_lines:?}");
            assert!(all_lines.contains(&"added:TWO".to_string()), "expected a real added line, got {all_lines:?}");

            let new_txt = files.iter().find(|f| f["path"] == "new.txt").expect("new.txt must be in the diff");
            assert_eq!(new_txt["kind"], "added");
            assert!(new_txt["old_oid"].is_null(), "an added file has no old_oid");
            assert!(new_txt["new_oid"].is_string());

            // Unauthenticated -> 401.
            let (status, _) = get_json_as(&app, None, &format!("/repos/{repo_id}/merge-requests/{mr_id}/diff")).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
        }

        /// UI-4d: `/commits` is the real `target..source` range, not
        /// every commit reachable from the source branch -- the base
        /// commit both branches share must be excluded, only the two
        /// real feature commits included, newest first.
        #[tokio::test]
        async fn get_mr_commits_returns_only_the_real_range_ahead_of_target() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("mr-commits-repo")).await;

            let work_dir = tempfile::tempdir().unwrap();
            let dir = work_dir.path().to_str().unwrap();
            run_git(&["init", "-q", "--initial-branch=main"], dir).await;
            run_git(&["config", "user.email", "test@example.com"], dir).await;
            run_git(&["config", "user.name", "Test"], dir).await;
            std::fs::write(work_dir.path().join("f.txt"), "one\n").unwrap();
            run_git(&["add", "-A"], dir).await;
            run_git(&["commit", "-q", "-m", "base commit"], dir).await;
            run_git(&["push", "-q", disk_path.to_str().unwrap(), "main"], dir).await;

            run_git(&["checkout", "-q", "-b", "feature"], dir).await;
            std::fs::write(work_dir.path().join("f.txt"), "one\ntwo\n").unwrap();
            run_git(&["commit", "-q", "-am", "first feature commit"], dir).await;
            std::fs::write(work_dir.path().join("f.txt"), "one\ntwo\nthree\n").unwrap();
            run_git(&["commit", "-q", "-am", "second feature commit"], dir).await;
            run_git(&["push", "-q", disk_path.to_str().unwrap(), "feature"], dir).await;

            let app = build_app(state);
            let (_, created) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/merge-requests"),
                serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature", "target_branch": "main", "title": "x" }),
            )
            .await;
            let mr_id = created["id"].as_str().unwrap();

            let (status, commits) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/commits")).await;
            assert_eq!(status, StatusCode::OK, "{commits}");
            let commits = commits.as_array().unwrap();
            let messages: Vec<&str> = commits.iter().map(|c| c["message"].as_str().unwrap().trim()).collect();
            assert_eq!(messages, vec!["second feature commit", "first feature commit"], "newest first, base commit excluded, got {messages:?}");
            assert!(commits.iter().all(|c| c["oid"].as_str().unwrap().len() == 40));

            // Unauthenticated -> 401.
            let (status, _) = get_json_as(&app, None, &format!("/repos/{repo_id}/merge-requests/{mr_id}/commits")).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
        }

        /// Found live: a real reviewer's inline comment, left while an
        /// MR's source tip was `sha1`, went silently invisible the
        /// moment a later, unrelated push moved the tip to `sha2` --
        /// `/comments` must still surface it, since `sha1` is a real
        /// ancestor of `sha2` (a linear push history, never a rebase).
        #[tokio::test]
        async fn get_mr_comments_finds_a_comment_left_on_an_earlier_push_of_the_same_mr() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("mr-comments-repo")).await;

            let work_dir = tempfile::tempdir().unwrap();
            let dir = work_dir.path().to_str().unwrap();
            run_git(&["init", "-q", "--initial-branch=main"], dir).await;
            run_git(&["config", "user.email", "test@example.com"], dir).await;
            run_git(&["config", "user.name", "Test"], dir).await;
            std::fs::write(work_dir.path().join("f.txt"), "one\n").unwrap();
            run_git(&["add", "-A"], dir).await;
            run_git(&["commit", "-q", "-m", "base"], dir).await;
            run_git(&["push", "-q", disk_path.to_str().unwrap(), "main"], dir).await;

            run_git(&["checkout", "-q", "-b", "feature"], dir).await;
            std::fs::write(work_dir.path().join("f.txt"), "one\ntwo\n").unwrap();
            run_git(&["add", "-A"], dir).await;
            run_git(&["commit", "-q", "-m", "first push"], dir).await;
            run_git(&["push", "-q", disk_path.to_str().unwrap(), "feature"], dir).await;
            let sha1 = rev_parse(dir, "feature").await;

            let app = build_app(state);
            let (_, created) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/merge-requests"),
                serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature", "target_branch": "main", "title": "x" }),
            )
            .await;
            let mr_id = created["id"].as_str().unwrap();

            // A real reviewer comment, anchored at today's source tip --
            // exactly what `DiffView`'s own `sha` prop does.
            let (status, _) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/commits/{sha1}/comments"),
                serde_json::json!({ "body": "hardcoded string, why?", "file_path": "f.txt", "line": 2 }),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED);

            // A later, unrelated push -- a new file, f.txt untouched --
            // moves the MR's own source tip forward.
            std::fs::write(work_dir.path().join("g.txt"), "unrelated\n").unwrap();
            run_git(&["add", "-A"], dir).await;
            run_git(&["commit", "-q", "-m", "second push, unrelated file"], dir).await;
            run_git(&["push", "-q", disk_path.to_str().unwrap(), "feature"], dir).await;

            let (status, comments) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/comments")).await;
            assert_eq!(status, StatusCode::OK, "{comments}");
            let comments = comments.as_array().unwrap();
            assert_eq!(comments.len(), 1, "the comment from the superseded tip must still be found: {comments:?}");
            assert_eq!(comments[0]["body"], "hardcoded string, why?");
            assert_eq!(comments[0]["file_path"], "f.txt");
            assert_eq!(comments[0]["line"], 2);
            assert_eq!(comments[0]["sha"], sha1, "the comment keeps its own real anchor sha, not today's tip");

            // Unauthenticated -> 401.
            let (status, _) = get_json_as(&app, None, &format!("/repos/{repo_id}/merge-requests/{mr_id}/comments")).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
        }

        #[tokio::test]
        async fn codeowners_works_across_a_real_fork_too() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (upstream_id, upstream_disk) = create_test_repo(&state, &unique("upstream")).await;

            let work_dir = tempfile::tempdir().unwrap();
            let dir = work_dir.path().to_str().unwrap();
            run_git(&["init", "--initial-branch=main"], dir).await;
            run_git(&["config", "user.email", "test@example.com"], dir).await;
            run_git(&["config", "user.name", "Test"], dir).await;
            std::fs::write(work_dir.path().join("CODEOWNERS"), "* @global-owner\n").unwrap();
            std::fs::write(work_dir.path().join("base.txt"), b"base\n").unwrap();
            run_git(&["add", "-A"], dir).await;
            run_git(&["commit", "-m", "base"], dir).await;
            run_git(&["push", upstream_disk.to_str().unwrap(), "main"], dir).await;

            let app = build_app(state.clone());
            let (_, fork) = post_json_as(&app, Some(&alice), &format!("/repos/{upstream_id}/fork"), serde_json::json!({ "path": unique("fork") })).await;
            let fork_id = RepoId::new(Uuid::parse_str(fork["id"].as_str().unwrap()).unwrap());
            let fork_disk = state.storage.repo_dir(fork_id);
            branch_off_with_commit(&fork_disk, "main", "fork-feature", "new_file.txt", b"from the fork\n").await;

            let (_, created) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{upstream_id}/merge-requests"),
                serde_json::json!({ "source_repo_id": fork_id.as_uuid(), "source_branch": "fork-feature", "target_branch": "main", "title": "x" }),
            )
            .await;
            let mr_id = created["id"].as_str().unwrap();

            let (status, owners) = get_json_as(&app, Some(&alice), &format!("/repos/{upstream_id}/merge-requests/{mr_id}/codeowners")).await;
            assert_eq!(status, StatusCode::OK, "{owners}");
            assert_eq!(owners["required_reviewers"], serde_json::json!(["@global-owner"]));
        }

        // ------------------------------------------------------------------
        // Stacked pull requests (tasks/impr_and_errors.md's own "Наброски"
        // backlog): a new MR whose target_branch is another *open* MR's own
        // source_branch, so the next change can start before the previous
        // one is reviewed/merged.
        // ------------------------------------------------------------------

        /// `target_branch` is entirely server-derived when `stacked_on_mr_id`
        /// is set -- proven by deliberately sending a *wrong* target_branch
        /// in the request body and asserting the server ignored it.
        #[tokio::test]
        async fn create_with_stacked_on_mr_id_ignores_client_supplied_target_branch_and_uses_the_parents_source_branch() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("stack-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"base\n").await;
            branch_off_with_commit(&disk_path, "main", "feature-b", "b.txt", b"b\n").await;
            branch_off_with_commit(&disk_path, "feature-b", "feature-c", "c.txt", b"c\n").await;
            let app = build_app(state);

            let (_, parent) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/merge-requests"),
                serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature-b", "target_branch": "main", "title": "B" }),
            )
            .await;
            let parent_id = parent["id"].as_str().unwrap();

            let (status, child) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/merge-requests"),
                serde_json::json!({
                    "source_repo_id": repo_id.as_uuid(),
                    "source_branch": "feature-c",
                    "target_branch": "main", // deliberately wrong -- must be ignored
                    "title": "C",
                    "stacked_on_mr_id": parent_id,
                }),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{child}");
            assert_eq!(child["target_branch"], "feature-b", "server must derive target_branch from the parent, ignoring the client's own value");
            assert_eq!(child["stacked_on_mr_id"], serde_json::json!(parent_id));
        }

        #[tokio::test]
        async fn create_rejects_stacking_on_a_closed_merge_request() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("stack-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"base\n").await;
            branch_off_with_commit(&disk_path, "main", "feature-b", "b.txt", b"b\n").await;
            let app = build_app(state);

            let (_, parent) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/merge-requests"),
                serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature-b", "target_branch": "main", "title": "B" }),
            )
            .await;
            let parent_id = parent["id"].as_str().unwrap();
            let (status, _) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{parent_id}/close")).await;
            assert_eq!(status, StatusCode::OK);

            let (status, body) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/merge-requests"),
                serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature-b", "target_branch": "main", "title": "C", "stacked_on_mr_id": parent_id }),
            )
            .await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}");
        }

        #[tokio::test]
        async fn create_rejects_stacking_on_an_mr_from_a_different_repository() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_a, disk_a) = create_test_repo(&state, &unique("stack-repo-a")).await;
            init_branch_with_commit(&disk_a, "main", "f.txt", b"base\n").await;
            branch_off_with_commit(&disk_a, "main", "feature-b", "b.txt", b"b\n").await;
            let (repo_b, disk_b) = create_test_repo(&state, &unique("stack-repo-b")).await;
            init_branch_with_commit(&disk_b, "main", "f.txt", b"base\n").await;
            let app = build_app(state);

            let (_, parent) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_a}/merge-requests"),
                serde_json::json!({ "source_repo_id": repo_a.as_uuid(), "source_branch": "feature-b", "target_branch": "main", "title": "B" }),
            )
            .await;
            let parent_id = parent["id"].as_str().unwrap();

            // Try to stack a new MR against repo_b on an MR whose source
            // branch actually lives in repo_a.
            let (status, body) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_b}/merge-requests"),
                serde_json::json!({ "source_repo_id": repo_b.as_uuid(), "source_branch": "main", "target_branch": "main", "title": "C", "stacked_on_mr_id": parent_id }),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        }

        /// The single most important proof for this feature: today's
        /// `diff_tree(target_tip, source_tip)` already does the right thing
        /// for a stacked MR with zero diff-code changes, since a child
        /// branch forked from a parent branch's own tip only ever differs
        /// from it by the child's own commits.
        #[tokio::test]
        async fn stacking_diff_and_commits_show_only_the_incremental_change() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("stack-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"base\n").await;
            branch_off_with_commit(&disk_path, "main", "feature-b", "b.txt", b"b content\n").await;
            branch_off_with_commit(&disk_path, "feature-b", "feature-c", "c.txt", b"c content\n").await;
            let app = build_app(state);

            let (_, parent) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/merge-requests"),
                serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature-b", "target_branch": "main", "title": "B" }),
            )
            .await;
            let parent_id = parent["id"].as_str().unwrap();

            let (status, child) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/merge-requests"),
                serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature-c", "target_branch": "", "title": "C", "stacked_on_mr_id": parent_id }),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{child}");
            let child_id = child["id"].as_str().unwrap();

            let (status, diff) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{child_id}/diff")).await;
            assert_eq!(status, StatusCode::OK, "{diff}");
            let paths: Vec<&str> = diff["files"].as_array().unwrap().iter().map(|f| f["path"].as_str().unwrap()).collect();
            assert_eq!(paths, vec!["c.txt"], "a stacked MR's diff must show only its own incremental change, not the parent's: {paths:?}");

            let (status, commits) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{child_id}/commits")).await;
            assert_eq!(status, StatusCode::OK, "{commits}");
            let messages: Vec<&str> = commits.as_array().unwrap().iter().map(|c| c["message"].as_str().unwrap().trim()).collect();
            assert_eq!(messages, vec!["commit on feature-c"], "must show only the child's own commit, not the parent's: {messages:?}");
        }

        #[tokio::test]
        async fn merging_a_stacked_on_mr_retargets_its_open_child_and_leaves_closed_children_alone() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("stack-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"base\n").await;
            branch_off_with_commit(&disk_path, "main", "feature-b", "b.txt", b"b\n").await;
            branch_off_with_commit(&disk_path, "feature-b", "feature-c", "c.txt", b"c\n").await;
            branch_off_with_commit(&disk_path, "feature-b", "feature-d", "d.txt", b"d\n").await;
            let app = build_app(state);

            let (_, parent) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/merge-requests"),
                serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature-b", "target_branch": "main", "title": "B" }),
            )
            .await;
            let parent_id = parent["id"].as_str().unwrap();

            let (_, open_child) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/merge-requests"),
                serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature-c", "target_branch": "", "title": "C", "stacked_on_mr_id": parent_id }),
            )
            .await;
            let open_child_id = open_child["id"].as_str().unwrap();

            let (_, closed_child) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/merge-requests"),
                serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature-d", "target_branch": "", "title": "D", "stacked_on_mr_id": parent_id }),
            )
            .await;
            let closed_child_id = closed_child["id"].as_str().unwrap();
            let (status, _) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{closed_child_id}/close")).await;
            assert_eq!(status, StatusCode::OK);

            let (status, merged) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{parent_id}/merge")).await;
            assert_eq!(status, StatusCode::OK, "{merged}");

            let (status, fetched_open_child) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{open_child_id}")).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(fetched_open_child["target_branch"], "main", "an open child must telescope onto the parent's own real target after it merges");
            assert_eq!(fetched_open_child["target_repo_id"], serde_json::json!(repo_id.as_uuid()));

            let (status, fetched_closed_child) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{closed_child_id}")).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(fetched_closed_child["target_branch"], "feature-b", "a closed child must never be retargeted");

            let (status, branches) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/branches")).await;
            assert_eq!(status, StatusCode::OK);
            let names: Vec<&str> = branches.as_array().unwrap().iter().map(|b| b["name"].as_str().unwrap()).collect();
            assert!(names.contains(&"refs/heads/feature-b"), "the merged parent's own branch is not deleted (accepted, dangling behavior): {names:?}");
        }

        #[tokio::test]
        async fn merging_a_stacked_on_mr_does_not_retarget_when_the_merge_itself_fails() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("stack-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"base\n").await;
            // Both branches edit the same line of the same file, differently.
            branch_off_with_commit(&disk_path, "main", "feature-b", "f.txt", b"b version\n").await;
            branch_off_with_commit(&disk_path, "feature-b", "feature-c", "c.txt", b"c\n").await;

            // Diverge main after feature-b branched off -- a real,
            // unresolvable conflict for B's own merge.
            let work_dir = tempfile::tempdir().unwrap();
            let dir = work_dir.path().to_str().unwrap();
            run_git(&["clone", "--branch", "main", disk_path.to_str().unwrap(), "."], dir).await;
            run_git(&["config", "user.email", "test@example.com"], dir).await;
            run_git(&["config", "user.name", "Test"], dir).await;
            std::fs::write(work_dir.path().join("f.txt"), b"main version\n").unwrap();
            run_git(&["commit", "-am", "diverge main"], dir).await;
            run_git(&["push", disk_path.to_str().unwrap(), "main"], dir).await;

            let app = build_app(state);
            let (_, parent) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/merge-requests"),
                serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature-b", "target_branch": "main", "title": "B" }),
            )
            .await;
            let parent_id = parent["id"].as_str().unwrap();

            let (_, child) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/merge-requests"),
                serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature-c", "target_branch": "", "title": "C", "stacked_on_mr_id": parent_id }),
            )
            .await;
            let child_id = child["id"].as_str().unwrap();

            let (status, body) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{parent_id}/merge")).await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}");

            let (status, fetched_child) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{child_id}")).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(fetched_child["target_branch"], "feature-b", "a failed parent merge must never retarget its child");
        }

        #[tokio::test]
        async fn getting_a_stacked_merge_requests_detail_includes_its_parent_summary_and_the_parent_lists_it_as_a_child() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("stack-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"base\n").await;
            branch_off_with_commit(&disk_path, "main", "feature-b", "b.txt", b"b\n").await;
            branch_off_with_commit(&disk_path, "feature-b", "feature-c", "c.txt", b"c\n").await;
            let app = build_app(state);

            let (_, parent) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/merge-requests"),
                serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature-b", "target_branch": "main", "title": "B" }),
            )
            .await;
            let parent_id = parent["id"].as_str().unwrap();

            let (_, child) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/merge-requests"),
                serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature-c", "target_branch": "", "title": "C", "stacked_on_mr_id": parent_id }),
            )
            .await;
            let child_id = child["id"].as_str().unwrap();

            let (status, fetched_child) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{child_id}")).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(fetched_child["stacked_on"]["id"], serde_json::json!(parent_id));
            assert_eq!(fetched_child["stacked_on"]["title"], "B");
            assert_eq!(fetched_child["stacked_on"]["status"], "open");
            assert_eq!(fetched_child["children"], serde_json::json!([]));

            let (status, fetched_parent) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{parent_id}")).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(fetched_parent["stacked_on"], serde_json::Value::Null);
            let children = fetched_parent["children"].as_array().unwrap();
            assert_eq!(children.len(), 1);
            assert_eq!(children[0]["id"], serde_json::json!(child_id));
            assert_eq!(children[0]["title"], "C");
        }

        /// The passive-surfacing behavior for an abandoned stack (point 4
        /// of the plan): a parent closed without merging leaves its child's
        /// own target untouched, but the child's detail view shows the
        /// parent's real (closed, not merged) status.
        #[tokio::test]
        async fn closing_a_stacked_on_mr_without_merging_does_not_retarget_its_child() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("stack-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"base\n").await;
            branch_off_with_commit(&disk_path, "main", "feature-b", "b.txt", b"b\n").await;
            branch_off_with_commit(&disk_path, "feature-b", "feature-c", "c.txt", b"c\n").await;
            let app = build_app(state);

            let (_, parent) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/merge-requests"),
                serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature-b", "target_branch": "main", "title": "B" }),
            )
            .await;
            let parent_id = parent["id"].as_str().unwrap();

            let (_, child) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/merge-requests"),
                serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature-c", "target_branch": "", "title": "C", "stacked_on_mr_id": parent_id }),
            )
            .await;
            let child_id = child["id"].as_str().unwrap();

            let (status, _) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{parent_id}/close")).await;
            assert_eq!(status, StatusCode::OK);

            let (status, fetched_child) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{child_id}")).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(fetched_child["target_branch"], "feature-b", "an abandoned (closed, not merged) parent must not retarget its child");
            assert_eq!(fetched_child["stacked_on"]["status"], "closed", "the child's own detail view must surface the parent's real (abandoned) status");
        }

        /// The MCP-facing path (the actual "AI agents can keep going"
        /// motivation this backlog item names) gets the identical
        /// derivation as the REST route.
        #[tokio::test]
        async fn stacking_through_the_open_merge_request_mcp_tool_uses_the_parents_source_branch() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let pool = state.db_pool.clone();
            let agent_token = auth::pat::create_agent(&pool, "stack-agent", "test agent token", None).await.unwrap();
            let bearer = format!("Bearer {}", agent_token.token);
            let (repo_id, disk_path) = create_test_repo(&state, &unique("stack-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"base\n").await;
            branch_off_with_commit(&disk_path, "main", "feature-b", "b.txt", b"b\n").await;
            branch_off_with_commit(&disk_path, "feature-b", "feature-c", "c.txt", b"c\n").await;
            let app = build_app(state);

            let session_id = mcp_initialize(&app).await;
            let opened_parent = mcp_call_tool(
                &app,
                &session_id,
                Some(&bearer),
                "open_merge_request",
                serde_json::json!({ "repo_id": repo_id.as_uuid(), "source_branch": "feature-b", "target_branch": "main", "title": "B", "is_draft": false }),
            )
            .await;
            let parent_id =
                opened_parent["result"]["structuredContent"]["id"].as_str().unwrap_or_else(|| panic!("expected a real mr id, got {opened_parent}")).to_string();

            let opened_child = mcp_call_tool(
                &app,
                &session_id,
                Some(&bearer),
                "open_merge_request",
                serde_json::json!({ "repo_id": repo_id.as_uuid(), "source_branch": "feature-c", "title": "C", "is_draft": false, "stacked_on_mr_id": parent_id }),
            )
            .await;
            let child_id = opened_child["result"]["structuredContent"]["id"].as_str().unwrap_or_else(|| panic!("expected a real mr id, got {opened_child}")).to_string();

            let alice = authenticated_as(&pool, "alice").await;
            let (status, fetched) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{child_id}")).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(fetched["target_branch"], "feature-b", "the MCP tool must also derive target_branch from the parent's own source_branch");
        }
    }

    /// PFIX-6 (P0-T8): OpenAPI contract test. `openapi.yaml` is the one
    // ------------------------------------------------------------------
    // P2-8 — Check Run API, real HTTP, a real PAT-authenticated caller
    // (`ARCHITECTURE.md` §4.2a: "access for CI/CD is just another
    // identity-path credential").
    // ------------------------------------------------------------------
    mod check_run_lifecycle {
        use super::*;

        fn unique(prefix: &str) -> String {
            format!("{prefix}-{}", Uuid::new_v4().simple())
        }

        fn a_sha() -> String {
            "a".repeat(40)
        }

        /// NF-12's own named acceptance test, verbatim, closing the
        /// merge-gate-bypass instance found while scoping `NF-6`:
        /// `report_check_run` gates on `Action::Write`, which is
        /// `AllowedUnscoped` on an org-less repo -- so with strict mode
        /// off, any authenticated principal (zero bindings, no standing
        /// at all) can `POST` a fabricated "passing" check run on an
        /// org-less repo's commit, and `merge_gate` would honor it as
        /// real. Strict mode closes exactly that.
        #[tokio::test]
        async fn an_unbound_principal_cannot_post_a_passing_check_run_on_an_org_less_repo_under_strict_mode() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            state.authorizer.set_strict_org_scoping(true);
            let mallory = authenticated_as(&state.db_pool, "mallory-no-bindings").await;
            let (repo_id, _) = create_test_repo(&state, &unique("strict-check-repo")).await;
            let app = build_app(state);
            let sha = a_sha();

            let (status, _) = post_json_as(
                &app,
                Some(&mallory),
                &format!("/repos/{repo_id}/commits/{sha}/check-runs"),
                serde_json::json!({ "context": "agent/validate", "status": "completed", "conclusion": "success" }),
            )
            .await;
            assert_eq!(
                status,
                StatusCode::FORBIDDEN,
                "strict mode must deny an unbound principal posting a check run on an org-less repo"
            );
        }

        /// NF-18: a real `completed` check run lands a real outbox row on
        /// `check-run-completed`; a non-terminal report (`queued`) does not.
        #[tokio::test]
        async fn a_completed_check_run_lands_a_real_outbox_row_but_a_queued_one_does_not() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let pool = state.db_pool.clone();
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, _) = create_test_repo(&state, &unique("check-repo")).await;
            let app = build_app(state);
            let sha = a_sha();

            let (status, _) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/commits/{sha}/check-runs"),
                serde_json::json!({ "context": "ci/build", "status": "queued" }),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            let queued_count: i64 =
                sqlx::query_scalar("SELECT count(*) FROM outbox WHERE topic = 'check-run-completed' AND repo_id = $1").bind(repo_id.as_uuid()).fetch_one(&pool).await.unwrap();
            assert_eq!(queued_count, 0, "a non-terminal check status must not publish check-run-completed");

            let (status, _) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/commits/{sha}/check-runs"),
                serde_json::json!({ "context": "ci/build", "status": "completed", "conclusion": "success" }),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            let completed: (serde_json::Value,) =
                sqlx::query_as("SELECT payload FROM outbox WHERE topic = 'check-run-completed' AND repo_id = $1").bind(repo_id.as_uuid()).fetch_one(&pool).await.unwrap();
            assert_eq!(completed.0["repo_id"], repo_id.to_string());
            assert_eq!(completed.0["sha"], sha);
            assert_eq!(completed.0["context"], "ci/build");
            assert_eq!(completed.0["conclusion"], "success");
        }

        #[tokio::test]
        async fn reporting_a_check_run_over_a_real_pat_round_trips_every_field() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let ci = authenticated_as(&state.db_pool, "ci-bot").await;
            let (repo_id, _) = create_test_repo(&state, &unique("check-repo")).await;
            let app = build_app(state);
            let sha = a_sha();

            let (status, body) = post_json_as(
                &app,
                Some(&ci),
                &format!("/repos/{repo_id}/commits/{sha}/check-runs"),
                serde_json::json!({
                    "context": "jenkins/build",
                    "status": "completed",
                    "conclusion": "failure",
                    "details_json": {"summary": "1 test failed"},
                    "target_url": "https://ci.example.com/build/1",
                    "annotations": [{"file": "src/main.rs", "line": 42, "message": "unused variable"}]
                }),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["context"], "jenkins/build");
            assert_eq!(body["status"], "completed");
            assert_eq!(body["conclusion"], "failure");
            assert_eq!(body["details_json"]["summary"], "1 test failed");
            assert_eq!(body["target_url"], "https://ci.example.com/build/1");
            assert_eq!(body["annotations"].as_array().unwrap().len(), 1);
            assert_eq!(body["annotations"][0]["line"], 42);
        }

        #[tokio::test]
        async fn reporting_the_same_context_twice_updates_the_same_check_not_a_second_one() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let ci = authenticated_as(&state.db_pool, "ci-bot").await;
            let (repo_id, _) = create_test_repo(&state, &unique("check-repo")).await;
            let app = build_app(state);
            let sha = a_sha();

            let (status, first) = post_json_as(
                &app,
                Some(&ci),
                &format!("/repos/{repo_id}/commits/{sha}/check-runs"),
                serde_json::json!({ "context": "jenkins/build", "status": "queued" }),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{first}");
            assert_eq!(first["status"], "queued");
            assert!(first["conclusion"].is_null());

            // PATCH, the same route -- the real "progress" transition.
            let (status, second) = patch_json_as(
                &app,
                Some(&ci),
                &format!("/repos/{repo_id}/commits/{sha}/check-runs"),
                serde_json::json!({ "context": "jenkins/build", "status": "completed", "conclusion": "success" }),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{second}");
            assert_eq!(second["id"], first["id"], "reporting the same context again must update the same check, not create a second one");
            assert_eq!(second["status"], "completed");
            assert_eq!(second["conclusion"], "success");

            let (status, listed) = get_json_as(&app, Some(&ci), &format!("/repos/{repo_id}/commits/{sha}/check-runs")).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(listed.as_array().unwrap().len(), 1, "queued-then-completed for the same context should still be exactly one check: {listed}");
        }

        #[tokio::test]
        async fn a_completed_status_without_a_conclusion_is_rejected() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let ci = authenticated_as(&state.db_pool, "ci-bot").await;
            let (repo_id, _) = create_test_repo(&state, &unique("check-repo")).await;
            let app = build_app(state);
            let sha = a_sha();

            let (status, body) = post_json_as(
                &app,
                Some(&ci),
                &format!("/repos/{repo_id}/commits/{sha}/check-runs"),
                serde_json::json!({ "context": "jenkins/build", "status": "completed" }),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        }

        #[tokio::test]
        async fn an_unknown_status_is_rejected() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let ci = authenticated_as(&state.db_pool, "ci-bot").await;
            let (repo_id, _) = create_test_repo(&state, &unique("check-repo")).await;
            let app = build_app(state);
            let sha = a_sha();

            let (status, body) = post_json_as(
                &app,
                Some(&ci),
                &format!("/repos/{repo_id}/commits/{sha}/check-runs"),
                serde_json::json!({ "context": "jenkins/build", "status": "running" }),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        }

        #[tokio::test]
        async fn two_different_contexts_on_one_commit_are_both_listed_newest_first() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let ci = authenticated_as(&state.db_pool, "ci-bot").await;
            let (repo_id, _) = create_test_repo(&state, &unique("check-repo")).await;
            let app = build_app(state);
            let sha = a_sha();

            post_json_as(
                &app,
                Some(&ci),
                &format!("/repos/{repo_id}/commits/{sha}/check-runs"),
                serde_json::json!({ "context": "jenkins/build", "status": "completed", "conclusion": "success" }),
            )
            .await;
            post_json_as(
                &app,
                Some(&ci),
                &format!("/repos/{repo_id}/commits/{sha}/check-runs"),
                serde_json::json!({ "context": "argocd/deploy", "status": "completed", "conclusion": "success" }),
            )
            .await;

            let (status, listed) = get_json_as(&app, Some(&ci), &format!("/repos/{repo_id}/commits/{sha}/check-runs")).await;
            assert_eq!(status, StatusCode::OK);
            let contexts: Vec<&str> = listed.as_array().unwrap().iter().map(|c| c["context"].as_str().unwrap()).collect();
            assert_eq!(contexts.len(), 2, "{listed}");
            assert!(contexts.contains(&"jenkins/build") && contexts.contains(&"argocd/deploy"));
        }

        #[tokio::test]
        async fn a_second_report_replaces_annotations_over_real_http() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let ci = authenticated_as(&state.db_pool, "ci-bot").await;
            let (repo_id, _) = create_test_repo(&state, &unique("check-repo")).await;
            let app = build_app(state);
            let sha = a_sha();

            post_json_as(
                &app,
                Some(&ci),
                &format!("/repos/{repo_id}/commits/{sha}/check-runs"),
                serde_json::json!({ "context": "ci/lint", "status": "completed", "conclusion": "failure", "annotations": [{"file": "a.rs", "line": 1, "message": "first"}] }),
            )
            .await;
            let (status, second) = post_json_as(
                &app,
                Some(&ci),
                &format!("/repos/{repo_id}/commits/{sha}/check-runs"),
                serde_json::json!({ "context": "ci/lint", "status": "completed", "conclusion": "success", "annotations": [] }),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{second}");
            assert_eq!(second["annotations"], serde_json::json!([]), "a fixed build re-reporting with no findings should show none, not the stale ones: {second}");
        }

        // --------------------------------------------------------------
        // P2-10 — Failure Summary Poster, riding this same route.
        // --------------------------------------------------------------

        #[tokio::test]
        async fn reporting_a_failed_check_auto_posts_a_real_failure_summary_comment() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let ci = authenticated_as(&state.db_pool, "ci-bot").await;
            let (repo_id, _) = create_test_repo(&state, &unique("failsummary-repo")).await;
            let returned_state = state.clone();
            let app = build_app(state);
            let sha = a_sha();

            let (status, _) = post_json_as(
                &app,
                Some(&ci),
                &format!("/repos/{repo_id}/commits/{sha}/check-runs"),
                serde_json::json!({
                    "context": "jenkins/build",
                    "status": "completed",
                    "conclusion": "failure",
                    "details_json": {"summary": "1 test failed"},
                    "annotations": [{"file": "src/main.rs", "line": 42, "message": "unused variable"}]
                }),
            )
            .await;
            assert_eq!(status, StatusCode::OK);

            let sha_oid = common::Oid::new(sha).unwrap();
            let comments = returned_state.commit_comments.list_comments(repo_id, &sha_oid).await.unwrap();
            assert_eq!(comments.len(), 1, "a failed check should auto-post exactly one comment: {comments:?}");
            assert_eq!(comments[0].author_subject, "jenkins/build (auto)");
            assert_eq!(comments[0].body, "**jenkins/build** failed\n\n1 test failed\n\n- `src/main.rs:42`: unused variable");
        }

        #[tokio::test]
        async fn reporting_a_successful_check_never_auto_posts_a_comment() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let ci = authenticated_as(&state.db_pool, "ci-bot").await;
            let (repo_id, _) = create_test_repo(&state, &unique("failsummary-ok-repo")).await;
            let returned_state = state.clone();
            let app = build_app(state);
            let sha = a_sha();

            let (status, _) = post_json_as(
                &app,
                Some(&ci),
                &format!("/repos/{repo_id}/commits/{sha}/check-runs"),
                serde_json::json!({ "context": "jenkins/build", "status": "completed", "conclusion": "success" }),
            )
            .await;
            assert_eq!(status, StatusCode::OK);

            let sha_oid = common::Oid::new(sha).unwrap();
            let comments = returned_state.commit_comments.list_comments(repo_id, &sha_oid).await.unwrap();
            assert!(comments.is_empty(), "a passing check must never auto-post a failure summary: {comments:?}");
        }

        #[tokio::test]
        async fn reporting_a_still_in_progress_check_never_auto_posts_a_comment() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let ci = authenticated_as(&state.db_pool, "ci-bot").await;
            let (repo_id, _) = create_test_repo(&state, &unique("failsummary-progress-repo")).await;
            let returned_state = state.clone();
            let app = build_app(state);
            let sha = a_sha();

            let (status, _) = post_json_as(
                &app,
                Some(&ci),
                &format!("/repos/{repo_id}/commits/{sha}/check-runs"),
                serde_json::json!({ "context": "jenkins/build", "status": "in_progress" }),
            )
            .await;
            assert_eq!(status, StatusCode::OK);

            let sha_oid = common::Oid::new(sha).unwrap();
            let comments = returned_state.commit_comments.list_comments(repo_id, &sha_oid).await.unwrap();
            assert!(comments.is_empty(), "an in-progress (not yet completed) check must never auto-post a summary: {comments:?}");
        }
    }

    // ------------------------------------------------------------------
    // P2-7 — Commit Comment + Task Reference API, real HTTP, a real
    // PAT-authenticated caller.
    // ------------------------------------------------------------------
    mod commit_comment_and_task_reference_api {
        use super::*;

        fn a_sha() -> String {
            "a".repeat(40)
        }

        #[tokio::test]
        async fn a_general_comment_and_an_inline_comment_round_trip_and_list_oldest_first() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let dev = authenticated_as(&state.db_pool, "commenter").await;
            let (repo_id, _) = create_test_repo(&state, "commenttest").await;
            let app = build_app(state);
            let sha = a_sha();

            let (status, general) = post_json_as(
                &app,
                Some(&dev),
                &format!("/repos/{repo_id}/commits/{sha}/comments"),
                serde_json::json!({ "body": "looks good" }),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{general}");
            assert_eq!(general["body"], "looks good");
            assert!(general["file_path"].is_null());
            assert!(general["line"].is_null());

            let (status, inline) = post_json_as(
                &app,
                Some(&dev),
                &format!("/repos/{repo_id}/commits/{sha}/comments"),
                serde_json::json!({ "body": "typo here", "file_path": "src/main.rs", "line": 42 }),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{inline}");
            assert_eq!(inline["file_path"], "src/main.rs");
            assert_eq!(inline["line"], 42);

            let (status, listed) = get_json_as(&app, Some(&dev), &format!("/repos/{repo_id}/commits/{sha}/comments")).await;
            assert_eq!(status, StatusCode::OK);
            let listed = listed.as_array().unwrap();
            assert_eq!(listed.len(), 2, "{listed:?}");
            assert_eq!(listed[0]["body"], "looks good", "oldest first: {listed:?}");
            assert_eq!(listed[1]["body"], "typo here");
        }

        #[tokio::test]
        async fn a_half_specified_inline_location_is_rejected() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let dev = authenticated_as(&state.db_pool, "commenter").await;
            let (repo_id, _) = create_test_repo(&state, "commenttest-half").await;
            let app = build_app(state);
            let sha = a_sha();

            let (status, body) = post_json_as(
                &app,
                Some(&dev),
                &format!("/repos/{repo_id}/commits/{sha}/comments"),
                serde_json::json!({ "body": "orphan line", "line": 7 }),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "file_path without line (or vice versa) must be rejected, not silently treated as general: {body}");
        }

        #[tokio::test]
        async fn task_reference_pattern_create_list_delete_round_trips_over_real_http() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let (org_id, _bare_repo_path, _address) = create_test_repo_in_new_org(&state).await;
            let owner = authenticated_as(&state.db_pool, "pattern-owner").await;
            bind_and_invalidate(&state, org_id, "pattern-owner", metadata::Role::Owner, metadata::Effect::Allow).await;
            let app = build_app(state);

            let (status, created) = post_json_as(
                &app,
                Some(&owner),
                &format!("/orgs/{org_id}/task-reference-patterns"),
                serde_json::json!({ "tracker_name": "jira", "pattern": "[A-Z]+-[0-9]+", "url_template": "https://acme.atlassian.net/browse/{ref}" }),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            assert_eq!(created["tracker_name"], "jira");
            assert_eq!(created["url_template"], "https://acme.atlassian.net/browse/{ref}", "{created}");
            let pattern_id = created["id"].as_str().unwrap();

            let (status, listed) = get_json_as(&app, Some(&owner), &format!("/orgs/{org_id}/task-reference-patterns")).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(listed.as_array().unwrap().len(), 1, "{listed:?}");

            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("DELETE")
                        .uri(format!("/orgs/{org_id}/task-reference-patterns/{pattern_id}"))
                        .header("authorization", &owner)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NO_CONTENT);

            let (status, listed_after) = get_json_as(&app, Some(&owner), &format!("/orgs/{org_id}/task-reference-patterns")).await;
            assert_eq!(status, StatusCode::OK);
            assert!(listed_after.as_array().unwrap().is_empty());
        }

        #[tokio::test]
        async fn a_malformed_regex_pattern_is_rejected() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let (org_id, _bare_repo_path, _address) = create_test_repo_in_new_org(&state).await;
            let owner = authenticated_as(&state.db_pool, "pattern-owner-2").await;
            bind_and_invalidate(&state, org_id, "pattern-owner-2", metadata::Role::Owner, metadata::Effect::Allow).await;
            let app = build_app(state);

            let (status, body) = post_json_as(
                &app,
                Some(&owner),
                &format!("/orgs/{org_id}/task-reference-patterns"),
                serde_json::json!({ "tracker_name": "jira", "pattern": "[unclosed" }),
            )
            .await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "an invalid regex must be rejected at creation time, not stored to fail silently every time it's used: {body}");
        }

        #[tokio::test]
        async fn a_maintainer_cannot_administer_task_reference_patterns() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let (org_id, _bare_repo_path, _address) = create_test_repo_in_new_org(&state).await;
            let reader = authenticated_as(&state.db_pool, "just-a-reader").await;
            bind_and_invalidate(&state, org_id, "just-a-reader", metadata::Role::Reader, metadata::Effect::Allow).await;
            let app = build_app(state);

            let (status, body) = post_json_as(
                &app,
                Some(&reader),
                &format!("/orgs/{org_id}/task-reference-patterns"),
                serde_json::json!({ "tracker_name": "jira", "pattern": "[A-Z]+-[0-9]+" }),
            )
            .await;
            assert_eq!(status, StatusCode::FORBIDDEN, "configuring task-reference patterns needs admin, not just read: {body}");
        }

        /// The rows this route reads are written by `indexer::spawn_consumer`'s
        /// own extraction step (P2-7, `indexer.rs`'s own tests prove that half
        /// end-to-end over a real push) — here, seeded directly through the
        /// same `TaskReferenceRepository` the indexer itself writes through,
        /// to prove the read side of the route on its own.
        #[tokio::test]
        async fn listing_task_references_for_a_commit_returns_what_was_extracted() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let dev = authenticated_as(&state.db_pool, "ref-reader").await;
            let (repo_id, _) = create_test_repo(&state, "task-ref-list-test").await;
            let sha = a_sha();
            let sha_oid = common::Oid::new(sha.clone()).unwrap();
            state.task_references.upsert_reference(Uuid::new_v4(), repo_id, &sha_oid, "ACME-42", "jira").await.unwrap();
            state.task_references.set_resolved_title(repo_id, &sha_oid, "ACME-42", "Fix the widget").await.unwrap();
            let app = build_app(state);

            let (status, listed) = get_json_as(&app, Some(&dev), &format!("/repos/{repo_id}/commits/{sha}/task-references")).await;
            assert_eq!(status, StatusCode::OK);
            let listed = listed.as_array().unwrap();
            assert_eq!(listed.len(), 1, "{listed:?}");
            assert_eq!(listed[0]["reference_text"], "ACME-42");
            assert_eq!(listed[0]["resolved_title"], "Fix the widget");
            // This repo has no org (`create_test_repo`, not
            // `create_test_repo_in_new_org`) -- patterns are org-scoped,
            // so there's nothing to resolve a `url` against here. That's
            // the real, expected shape (asserted explicitly so a
            // regression that silently drops the field, rather than
            // nulling it, doesn't slip past `listed[0]["url"] ==
            // serde_json::Value::Null` accidentally matching a *missing*
            // key too).
            assert!(listed[0].get("url").is_some(), "{listed:?}");
            assert_eq!(listed[0]["url"], serde_json::Value::Null, "{listed:?}");
        }

        /// UI-8a end to end: a pattern's own `url_template` resolves a
        /// matched reference into a real, clickable `url` -- not just
        /// stored and echoed back on the pattern itself (already covered
        /// above), but actually substituted (with percent-encoding) on
        /// every reference `list_references` returns.
        #[tokio::test]
        async fn a_matched_reference_resolves_a_real_url_from_its_org_own_pattern() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let org_id = common::OrgId::generate();
            state
                .organizations
                .create_organization(org_id, None, "Acme", common::OrgSlug::new(format!("acme_{}", Uuid::new_v4().simple())).unwrap())
                .await
                .unwrap();
            let repo_id = RepoId::generate();
            state.git_backend.create_repo(repo_id).await.unwrap();
            let disk_path = state.storage.repo_dir(repo_id);
            state
                .metadata
                .create_repository(repo_id, common::RepoPath::new("url-pattern-repo").unwrap(), Some(org_id.as_uuid()), &disk_path.to_string_lossy())
                .await
                .unwrap();
            let owner = authenticated_as(&state.db_pool, "url-pattern-owner").await;
            bind_and_invalidate(&state, org_id, "url-pattern-owner", metadata::Role::Owner, metadata::Effect::Allow).await;

            state
                .task_references
                .create_pattern(Uuid::new_v4(), org_id.as_uuid(), "jira", "[A-Z]+-[0-9]+", Some("https://acme.atlassian.net/browse/{ref}"))
                .await
                .unwrap();
            let sha = a_sha();
            let sha_oid = common::Oid::new(sha.clone()).unwrap();
            state.task_references.upsert_reference(Uuid::new_v4(), repo_id, &sha_oid, "ACME-42", "jira").await.unwrap();
            // A tracker_name with no matching pattern (a real case: an
            // org that removed a pattern, or a reference extracted under
            // a tracker this org never configured a url_template for)
            // resolves to no url, not an error or a broken link.
            state.task_references.upsert_reference(Uuid::new_v4(), repo_id, &sha_oid, "Fixes #7", "unconfigured-tracker").await.unwrap();
            let app = build_app(state);

            let (status, listed) = get_json_as(&app, Some(&owner), &format!("/repos/{repo_id}/commits/{sha}/task-references")).await;
            assert_eq!(status, StatusCode::OK);
            let listed = listed.as_array().unwrap();
            assert_eq!(listed.len(), 2, "{listed:?}");

            let jira_ref = listed.iter().find(|r| r["reference_text"] == "ACME-42").expect("ACME-42 present");
            assert_eq!(jira_ref["url"], "https://acme.atlassian.net/browse/ACME-42", "{listed:?}");

            let unconfigured_ref = listed.iter().find(|r| r["reference_text"] == "Fixes #7").expect("Fixes #7 present");
            assert_eq!(unconfigured_ref["url"], serde_json::Value::Null, "{listed:?}");
        }

        /// "Наброски" idea #4: the reverse lookup over real HTTP -- two
        /// different commits both referencing the same task come back
        /// together, oldest first; a third commit referencing a
        /// *different* task, and a reference in a *different* repo
        /// entirely, must both be excluded.
        #[tokio::test]
        async fn searching_task_references_by_text_finds_every_commit_that_references_it() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let dev = authenticated_as(&state.db_pool, "searcher").await;
            let (repo_id, _) = create_test_repo(&state, "task-ref-search-test").await;
            let (other_repo_id, _) = create_test_repo(&state, "task-ref-search-other-repo").await;
            let sha1 = a_sha();
            let sha1_oid = common::Oid::new(sha1.clone()).unwrap();
            let sha2 = "b".repeat(40);
            let sha2_oid = common::Oid::new(sha2.clone()).unwrap();

            state.task_references.upsert_reference(Uuid::new_v4(), repo_id, &sha1_oid, "ACME-42", "jira").await.unwrap();
            state.task_references.upsert_reference(Uuid::new_v4(), repo_id, &sha2_oid, "ACME-42", "jira").await.unwrap();
            state.task_references.upsert_reference(Uuid::new_v4(), repo_id, &sha1_oid, "ACME-999", "jira").await.unwrap();
            state.task_references.upsert_reference(Uuid::new_v4(), other_repo_id, &sha1_oid, "ACME-42", "jira").await.unwrap();
            let app = build_app(state);

            let (status, found) = get_json_as(&app, Some(&dev), &format!("/repos/{repo_id}/task-references?reference_text=ACME-42")).await;
            assert_eq!(status, StatusCode::OK, "{found}");
            let found = found.as_array().unwrap();
            assert_eq!(found.len(), 2, "must find both sha1 and sha2 in repo_id, but no ACME-999 row and no other_repo_id row: {found:?}");
            let shas: Vec<&str> = found.iter().map(|r| r["sha"].as_str().unwrap()).collect();
            assert!(shas.contains(&sha1.as_str()) && shas.contains(&sha2.as_str()), "{found:?}");

            let (status, empty) = get_json_as(&app, Some(&dev), &format!("/repos/{repo_id}/task-references?reference_text=NO-SUCH-TASK")).await;
            assert_eq!(status, StatusCode::OK);
            assert!(empty.as_array().unwrap().is_empty());

            let (status, _) = get_json_as(&app, Some(&dev), &format!("/repos/{repo_id}/task-references?reference_text=")).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "an empty reference_text must be rejected, not silently return everything");

            let (status, _) = get_json_as(&app, None, &format!("/repos/{repo_id}/task-references?reference_text=ACME-42")).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
        }

        /// "Наброски" idea #3 (the AI-agent-metadata half): the same
        /// rationale bundle `explain_commit` already exposes over MCP,
        /// now reachable as a real REST route -- and, unlike that MCP
        /// tool's own test-free history, this is the first place any of
        /// this bundle-assembly logic gets proven end to end over real
        /// HTTP with real auth, not just called in isolation from
        /// `crates/intelligence`'s own unit tests.
        #[tokio::test]
        async fn get_rationale_returns_the_full_bundle_for_a_merge_commit_over_real_http() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let dev = authenticated_as(&state.db_pool, "rationale-reader").await;
            let (target_repo, _) = create_test_repo(&state, "rationale-target").await;
            let (source_repo, _) = create_test_repo(&state, "rationale-source").await;

            let mr = state
                .merge_requests
                .create(Uuid::new_v4(), target_repo, "main", source_repo, "feature", "Add widget", "desc", "alice", false, None)
                .await
                .unwrap();
            let merge_sha = common::Oid::new("c".repeat(40)).unwrap();
            state.merge_requests.merge_into(mr.id, merge_sha.clone()).await.unwrap();
            state.mr_reviews.submit_review(Uuid::new_v4(), mr.id, "bob", metadata::ReviewState::Approved, metadata::ReviewAuthorKind::Human).await.unwrap();
            state.task_references.upsert_reference(Uuid::new_v4(), target_repo, &merge_sha, "ACME-42", "jira").await.unwrap();
            state
                .commit_index
                .upsert_commits(
                    target_repo,
                    &[metadata::NewCommit {
                        sha: merge_sha.clone(),
                        parents: vec![],
                        author_name: "Alice".to_string(),
                        author_email: "alice@example.com".to_string(),
                        author_time: chrono::Utc::now(),
                        committer_name: "Alice".to_string(),
                        committer_email: "alice@example.com".to_string(),
                        committer_time: chrono::Utc::now(),
                        message: "Merge widget feature".to_string(),
                    }],
                )
                .await
                .unwrap();
            state
                .rationale_graph
                .create_decision_record(Uuid::new_v4(), target_repo, "Why this shape", "because X", "alice", Some(&merge_sha), None, "human", None)
                .await
                .unwrap();
            let app = build_app(state);

            let (status, bundle) = get_json_as(&app, Some(&dev), &format!("/repos/{target_repo}/commits/{merge_sha}/rationale")).await;
            assert_eq!(status, StatusCode::OK, "{bundle}");
            assert_eq!(bundle["commit"]["message"], "Merge widget feature", "{bundle}");
            assert_eq!(bundle["merge_request"]["id"], mr.id.to_string(), "a real merge commit must resolve the MR it came through: {bundle}");
            assert_eq!(bundle["mr_reviews"].as_array().unwrap().len(), 1, "{bundle}");
            assert_eq!(bundle["mr_reviews"][0]["reviewer_subject"], "bob", "{bundle}");
            assert_eq!(bundle["decision_records"].as_array().unwrap().len(), 1, "{bundle}");
            assert_eq!(bundle["decision_records"][0]["title"], "Why this shape", "{bundle}");
            assert_eq!(bundle["task_references"].as_array().unwrap().len(), 1, "{bundle}");
            assert_eq!(bundle["task_references"][0]["reference_text"], "ACME-42", "{bundle}");

            let (status, _) = get_json_as(&app, None, &format!("/repos/{target_repo}/commits/{merge_sha}/rationale")).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
        }
    }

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
                openapiv3::StatusCode::Range(r) => *r * 100 <= status && status < (*r + 1) * 100,
            })
        }

        #[test]
        fn spec_parses_as_valid_openapi_and_declares_every_real_route() {
            let spec = spec();
            // `/healthz`, the wildcard git route, and `/mcp` aren't in
            // `GATED_ROUTES` (see its doc — `/mcp` is excluded because its
            // auth failure is a JSON-RPC-level error, not a raw HTTP 401,
            // so the sweep's own "expect a 401" assumption doesn't apply)
            // but are still part of the public contract, so they're
            // checked here explicitly rather than via that list.
            let mut paths: Vec<&str> = vec!["/healthz", "/{path}", "/mcp"];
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
                &repo_root.path().join(".search-index"),
                db_pool.clone(),
                EventProducer::new_without_ensuring_topic("127.0.0.1:9092").unwrap(),
                "http://127.0.0.1:0".to_string(),
                internal_tls::HookClientPaths::unused(),
                Arc::new(PlatformIdentityProvider::new(
                    Arc::new(KeycloakJwtVerifier::empty_for_test()),
                    db_pool.clone(),
                )),
            
        test_vault_config(),
        test_task_tracker_url(),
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

    // ------------------------------------------------------------------
    // P3-6 — the SSH git transport. The operation-parity proof P0-T2/T3's
    // own corpus would have given `git_clone_and_push_via_pat_over_smart_http_succeeds`
    // and `a_reader_may_clone_an_org_scoped_repository_but_may_not_push_to_it`
    // no longer exist as a reusable harness (that suite is ad-hoc test
    // bodies, not a parameterized one) — these tests instead prove the
    // same key properties directly against the real `ssh`/`ssh-keygen`
    // CLI: clone/push succeeds with a registered key, is rejected for an
    // unregistered or revoked one, and authorization decisions match the
    // HTTP transport's own (`ssh_authorization_matches_http_...` mirrors
    // `a_reader_may_clone_an_org_scoped_repository_but_may_not_push_to_it`
    // step for step).
    // ------------------------------------------------------------------

    /// Spawns a real `russh` server for one test node, sharing `state`
    /// with (optionally) an HTTP listener the same way `main()`'s two
    /// listeners share one `AppState` — mirrors `spawn_test_node`'s
    /// "state kept, real socket bound" shape for the SSH transport.
    async fn spawn_test_ssh_listener(state: AppState) -> std::net::SocketAddr {
        let std_listener = std::net::TcpListener::bind("127.0.0.1:0").expect("failed to bind test SSH listener");
        std_listener.set_nonblocking(true).expect("failed to set test SSH listener non-blocking");
        let addr = std_listener.local_addr().unwrap();
        let tokio_listener = tokio::net::TcpListener::from_std(std_listener).expect("failed to adopt test SSH listener");
        let host_key = russh::keys::PrivateKey::random(&mut rand::rng(), russh::keys::Algorithm::Ed25519)
            .expect("failed to generate a test SSH host key");
        let config = ssh_server::build_config(host_key);
        let mut server = ssh_server::SshServer::new(state);
        tokio::spawn(async move {
            use russh::server::Server as _;
            server.run_on_socket(config, &tokio_listener).await.expect("test SSH server error");
        });
        addr
    }

    /// A fresh real ed25519 keypair via the real `ssh-keygen` CLI —
    /// returns the private key's path and the public key's full OpenSSH
    /// line (`"ssh-ed25519 AAAA... test"`), exactly the string shape a
    /// real user pastes into `POST /ssh-keys`.
    async fn generate_ssh_keypair(dir: &std::path::Path, name: &str) -> (std::path::PathBuf, String) {
        let key_path = dir.join(name);
        let status = tokio::process::Command::new("ssh-keygen")
            .args(["-t", "ed25519", "-N", "", "-C", "test", "-f"])
            .arg(&key_path)
            .status()
            .await
            .expect("failed to spawn ssh-keygen");
        assert!(status.success(), "ssh-keygen should succeed");
        let public_key = std::fs::read_to_string(format!("{}.pub", key_path.display()))
            .expect("failed to read the generated public key")
            .trim()
            .to_string();
        (key_path, public_key)
    }

    fn ssh_remote_url(addr: std::net::SocketAddr, address: &str) -> String {
        // The username is free text and ignored (ssh_server.rs's own
        // doc) -- "git" here only because that's the real-world convention.
        format!("ssh://git@{addr}/{address}.git")
    }

    /// `-o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null`: each
    /// test's server mints a fresh, never-before-seen host key (real
    /// `ssh` would otherwise prompt interactively). `-o IdentitiesOnly=yes`:
    /// forces the client to offer *only* the key given via `-i`, not
    /// whatever an ambient `ssh-agent` might also hold — otherwise the
    /// "an unregistered key is rejected" test could pass for the wrong
    /// reason (a *different*, agent-held key happening to be registered).
    fn git_ssh_command(private_key_path: &std::path::Path) -> String {
        format!(
            "ssh -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o IdentitiesOnly=yes -i {}",
            private_key_path.display()
        )
    }

    async fn try_git_clone_ssh(remote_url: &str, target: &std::path::Path, key_path: &std::path::Path) -> bool {
        tokio::process::Command::new("git")
            .arg("clone")
            .arg(remote_url)
            .arg(target)
            .env("GIT_SSH_COMMAND", git_ssh_command(key_path))
            .status()
            .await
            .expect("failed to spawn git clone")
            .success()
    }

    async fn try_git_push_ssh(cwd: &str, remote_url: &str, refspec: &str, key_path: &std::path::Path) -> bool {
        tokio::process::Command::new("git")
            .args(["push", remote_url, refspec])
            .current_dir(cwd)
            .env("GIT_SSH_COMMAND", git_ssh_command(key_path))
            .status()
            .await
            .expect("failed to spawn git push")
            .success()
    }

    /// **The headline P3-6 test**, mirroring
    /// `git_clone_and_push_via_pat_over_smart_http_succeeds`'s own shape
    /// one transport over: register a key through the real `POST
    /// /ssh-keys` route (Bearer JWT), then clone and push over a real
    /// `ssh` connection using that key, and confirm the push actually
    /// landed by reading the bare repo directly rather than trusting the
    /// client's exit code alone.
    #[tokio::test]
    async fn ssh_key_registered_over_http_then_clone_and_push_over_real_ssh_succeeds() {
        let token = fetch_test_keycloak_token().await;
        let repo_root = tempfile::tempdir().unwrap();
        let http_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let http_addr = http_listener.local_addr().unwrap();
        let state = build_state(
            repo_root.path(),
            &repo_root.path().join(".search-index"),
            test_support::ephemeral_db_pool().await,
            EventProducer::new("127.0.0.1:9092").await.expect("failed to construct event producer"),
            format!("http://127.0.0.1:{}", http_addr.port()),
            internal_tls::HookClientPaths::unused(),
            real_test_jwt_verifier().await,

        test_vault_config(),
        test_task_tracker_url(),
    ).await;

        let repo_path = format!("sshtest-{}", Uuid::new_v4().simple());
        let (_repo_id, bare_repo_path) = create_test_repo(&state, &repo_path).await;

        let ssh_addr = spawn_test_ssh_listener(state.clone()).await;
        let http_app = build_app(state);
        tokio::spawn(async move {
            axum::serve(http_listener, http_app).await.unwrap();
        });

        let keys_dir = tempfile::tempdir().unwrap();
        let (key_path, public_key) = generate_ssh_keypair(keys_dir.path(), "id_ed25519").await;

        let register_resp = reqwest::Client::new()
            .post(format!("http://{http_addr}/ssh-keys"))
            .bearer_auth(&token)
            .json(&serde_json::json!({ "name": "laptop", "public_key_openssh": public_key }))
            .send()
            .await
            .unwrap();
        assert_eq!(register_resp.status(), reqwest::StatusCode::CREATED, "registering a real SSH key should succeed");

        let remote_url = ssh_remote_url(ssh_addr, &repo_path);
        let clone_dest = tempfile::tempdir().unwrap();
        let target = clone_dest.path().join("cloned");
        assert!(
            try_git_clone_ssh(&remote_url, &target, &key_path).await,
            "clone over real SSH with a registered key should succeed"
        );

        let target_dir = target.to_str().unwrap();
        run_git(&["symbolic-ref", "HEAD", "refs/heads/main"], target_dir).await;
        run_git(&["config", "user.email", "test@example.com"], target_dir).await;
        run_git(&["config", "user.name", "Test"], target_dir).await;
        std::fs::write(target.join("f.txt"), b"ssh push\n").unwrap();
        run_git(&["add", "f.txt"], target_dir).await;
        run_git(&["commit", "-m", "c1"], target_dir).await;
        assert!(
            try_git_push_ssh(target_dir, &remote_url, "main", &key_path).await,
            "push over real SSH with a registered key should succeed"
        );

        assert!(
            git_for_each_ref(&bare_repo_path).await.iter().any(|(name, _)| name == "refs/heads/main"),
            "push over SSH should have actually written the ref"
        );
    }

    /// A key that was never registered must never authenticate — proven
    /// against the real transport, not just `auth::ssh_key`'s own unit
    /// tests (`an_unregistered_fingerprint_is_rejected`), since this is
    /// the property `ssh_server::SshSession::auth_publickey` exists to
    /// enforce end to end.
    #[tokio::test]
    async fn an_unregistered_ssh_key_is_rejected() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_ephemeral_db(repo_root.path()).await;
        let repo_path = format!("sshreject-{}", Uuid::new_v4().simple());
        create_test_repo(&state, &repo_path).await;
        let ssh_addr = spawn_test_ssh_listener(state).await;

        let keys_dir = tempfile::tempdir().unwrap();
        let (key_path, _public_key) = generate_ssh_keypair(keys_dir.path(), "id_ed25519").await;

        let remote_url = ssh_remote_url(ssh_addr, &repo_path);
        let clone_dest = tempfile::tempdir().unwrap();
        let target = clone_dest.path().join("cloned");
        assert!(
            !try_git_clone_ssh(&remote_url, &target, &key_path).await,
            "an unregistered key must not be accepted"
        );
    }

    /// Revocation takes effect on the very next connection attempt — no
    /// cache/TTL delay (mirrors `auth::ssh_key::revoke`'s own doc: "the
    /// very next `resolve_by_fingerprint` call rejects it"), proven here
    /// against the real transport end to end via the real `DELETE
    /// /ssh-keys/{id}` route.
    #[tokio::test]
    async fn a_revoked_ssh_key_is_rejected_immediately() {
        let token = fetch_test_keycloak_token().await;
        let repo_root = tempfile::tempdir().unwrap();
        let http_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let http_addr = http_listener.local_addr().unwrap();
        let state = build_state(
            repo_root.path(),
            &repo_root.path().join(".search-index"),
            test_support::ephemeral_db_pool().await,
            EventProducer::new("127.0.0.1:9092").await.expect("failed to construct event producer"),
            format!("http://127.0.0.1:{}", http_addr.port()),
            internal_tls::HookClientPaths::unused(),
            real_test_jwt_verifier().await,

        test_vault_config(),
        test_task_tracker_url(),
    ).await;
        let repo_path = format!("sshrevoke-{}", Uuid::new_v4().simple());
        create_test_repo(&state, &repo_path).await;
        let ssh_addr = spawn_test_ssh_listener(state.clone()).await;
        let http_app = build_app(state);
        tokio::spawn(async move {
            axum::serve(http_listener, http_app).await.unwrap();
        });

        let keys_dir = tempfile::tempdir().unwrap();
        let (key_path, public_key) = generate_ssh_keypair(keys_dir.path(), "id_ed25519").await;

        let register_resp = reqwest::Client::new()
            .post(format!("http://{http_addr}/ssh-keys"))
            .bearer_auth(&token)
            .json(&serde_json::json!({ "name": "laptop", "public_key_openssh": public_key }))
            .send()
            .await
            .unwrap();
        assert_eq!(register_resp.status(), reqwest::StatusCode::CREATED);
        let registered: serde_json::Value = register_resp.json().await.unwrap();
        let key_id = registered["id"].as_str().unwrap();

        let remote_url = ssh_remote_url(ssh_addr, &repo_path);
        let clone_dest = tempfile::tempdir().unwrap();
        assert!(
            try_git_clone_ssh(&remote_url, &clone_dest.path().join("first"), &key_path).await,
            "should succeed before revocation"
        );

        let revoke_resp = reqwest::Client::new()
            .delete(format!("http://{http_addr}/ssh-keys/{key_id}"))
            .bearer_auth(&token)
            .send()
            .await
            .unwrap();
        assert_eq!(revoke_resp.status(), reqwest::StatusCode::NO_CONTENT);

        assert!(
            !try_git_clone_ssh(&remote_url, &clone_dest.path().join("second"), &key_path).await,
            "a revoked key must be rejected immediately, with no cache/TTL delay"
        );
    }

    /// **Operation parity with HTTP**, step for step mirroring
    /// `a_reader_may_clone_an_org_scoped_repository_but_may_not_push_to_it`:
    /// the same org, the same role ladder, the same "Reader may clone but
    /// not push, Developer may push" progression — only the transport
    /// differs. Registers the SSH key straight into `auth::ssh_key`
    /// (bypassing `POST /ssh-keys`, the same "fixture setup, not the
    /// thing under test" shape `bind_and_invalidate` uses for role
    /// bindings) so the test can pick its own subject and line it up with
    /// `bind_and_invalidate` without depending on a live Keycloak's own
    /// fixed service-account subject.
    #[tokio::test]
    async fn ssh_authorization_matches_http_a_reader_may_clone_but_not_push_over_ssh() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;

        let (org_id, bare_repo_path, address) = create_test_repo_in_new_org(&state).await;
        seed_bare_repo(&bare_repo_path).await;

        let subject = "ssh-bob";
        bind_and_invalidate(&state, org_id, subject, metadata::Role::Reader, metadata::Effect::Allow).await;

        let keys_dir = tempfile::tempdir().unwrap();
        let (key_path, public_key) = generate_ssh_keypair(keys_dir.path(), "id_ed25519").await;
        let parsed = russh::keys::PublicKey::from_openssh(&public_key).expect("ssh-keygen output should parse");
        let fingerprint = parsed.fingerprint(russh::keys::HashAlg::Sha256).to_string();
        auth::ssh_key::register(&state.db_pool, subject, "laptop", parsed.algorithm().as_str(), &fingerprint, &public_key)
            .await
            .expect("failed to register SSH key fixture");

        let ssh_addr = spawn_test_ssh_listener(state.clone()).await;

        let remote_url = ssh_remote_url(ssh_addr, &address);
        let checkout = tempfile::tempdir().unwrap();
        let target = checkout.path().join("cloned");
        assert!(try_git_clone_ssh(&remote_url, &target, &key_path).await, "a Reader must be able to clone over SSH");

        let target_dir = target.to_str().unwrap();
        run_git(&["config", "user.email", "test@example.com"], target_dir).await;
        run_git(&["config", "user.name", "Test"], target_dir).await;
        std::fs::write(target.join("f.txt"), b"reader push attempt\n").unwrap();
        run_git(&["add", "f.txt"], target_dir).await;
        run_git(&["commit", "-m", "c1"], target_dir).await;

        assert!(
            !try_git_push_ssh(target_dir, &remote_url, "main", &key_path).await,
            "a Reader must not be able to push over SSH"
        );

        state
            .role_bindings
            .create_binding(Uuid::new_v4(), org_id, subject, metadata::Role::Developer, metadata::Effect::Allow)
            .await
            .unwrap();
        let org_path = state.organizations.get_organization(org_id).await.unwrap().path;
        state.authorizer.invalidate(&org_path).await.unwrap();

        assert!(
            try_git_push_ssh(target_dir, &remote_url, "main", &key_path).await,
            "a Developer must be able to push over SSH"
        );
        assert!(
            git_for_each_ref(&bare_repo_path).await.iter().any(|(name, _)| name == "refs/heads/main"),
            "the Developer's push should have actually landed"
        );
    }

    // ------------------------------------------------------------------
    // P3-1 — Ref-CAS load test under stateless multi-node concurrency.
    //
    // Deliberately `#[ignore]`d: this is a bench, not a correctness gate,
    // and must never slow down a normal `cargo test`. Invoked instead via
    // `cargo run -p xtask -- load-test`, which shells out to `cargo test
    // --release -p server --bin server
    // load_test_ref_cas_under_multi_node_concurrency -- --ignored
    // --nocapture` with `LOAD_TEST_*` env vars — see
    // `apps/xtask/src/load_test.rs`'s own doc for why the harness lives
    // *here* (this test module already has every real piece it needs:
    // `spawn_test_node`, `shared_fs_repo_root`, real Postgres/shared-fs)
    // rather than `apps/server` growing a library surface just for one
    // CLI wrapper.
    //
    // Reuses PFIX-7's own established shape
    // (`concurrent_pushes_from_two_real_nodes_to_the_same_repo_over_shared_fs_never_corrupt_it`)
    // scaled from a fixed 2 nodes/1 repo/1 racer-pair/one shot to a
    // configurable N nodes / M repos / K concurrent racers per repo,
    // racing for a sustained duration instead of a single push each.
    // ------------------------------------------------------------------

    fn load_test_env_usize(name: &str, default: usize) -> usize {
        std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
    }

    /// One racer's one iteration's outcome. `Won` and `CorrectlyRejected`
    /// are both *successes of the mechanism under test* — a real ref-CAS
    /// either accepts the fast-forward or rejects the loser cleanly.
    /// `Unexpected` is a genuine problem (infra, auth, a real bug) and is
    /// the only variant this test's own assertions treat as a failure.
    enum PushOutcome {
        Won,
        CorrectlyRejected,
        Unexpected(String),
    }

    /// A fresh clone of the repo's *current* state, a unique change, a
    /// commit, a push — deliberately no persistent checkout/rebase-retry
    /// loop: each racer behaves like an independent client that either
    /// wins the race from the state it saw or gets bounced, which is
    /// exactly the property under test (nothing here manufactures a
    /// textual merge conflict — every racer changes only its own
    /// `racer-<id>.txt`, so a rejection can only ever be about the ref
    /// pointer itself, never blob-level content).
    async fn racer_iteration(remote_url: &str, racer_id: usize, iteration: usize) -> PushOutcome {
        let work_root = tempfile::tempdir().unwrap();
        let work = work_root.path().join("work");
        let clone_status = tokio::process::Command::new("git")
            .args(["clone", "-q", remote_url])
            .arg(&work)
            .status()
            .await
            .expect("failed to spawn git clone");
        if !clone_status.success() {
            return PushOutcome::Unexpected("clone failed".to_string());
        }
        let dir = work.to_str().unwrap();
        run_git(&["config", "user.email", "loadtest@example.com"], dir).await;
        run_git(&["config", "user.name", "Loadtest"], dir).await;
        std::fs::write(work.join(format!("racer-{racer_id}.txt")), format!("{iteration}\n")).unwrap();
        run_git(&["add", "."], dir).await;
        run_git(&["commit", "-q", "-m", &format!("racer {racer_id} iter {iteration}")], dir).await;

        let output = tokio::process::Command::new("git")
            .args(["push", "-q", "origin", "main"])
            .current_dir(dir)
            .output()
            .await
            .expect("failed to spawn git push");
        if output.status.success() {
            PushOutcome::Won
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr);
            // Real git's own message for exactly this scenario (a stale
            // local HEAD losing the ref-CAS race) is "non-fast-forward";
            // our own `pre-receive`/`update-ref` path additionally
            // surfaces "rejected" on the client side. Anything else is
            // an unexplained failure, not a correct rejection.
            if stderr.contains("non-fast-forward") || stderr.contains("rejected") {
                PushOutcome::CorrectlyRejected
            } else {
                PushOutcome::Unexpected(stderr.trim().to_string())
            }
        }
    }

    #[ignore]
    #[tokio::test]
    async fn load_test_ref_cas_under_multi_node_concurrency() {
        let nodes_n = load_test_env_usize("LOAD_TEST_NODES", 3);
        let repos_m = load_test_env_usize("LOAD_TEST_REPOS", 3);
        let racers_k = load_test_env_usize("LOAD_TEST_CONCURRENCY", 4);
        let duration_secs = load_test_env_usize("LOAD_TEST_DURATION_SECS", 15) as u64;

        println!("LOADTEST_CONFIG nodes={nodes_n} repos={repos_m} racers_per_repo={racers_k} duration_secs={duration_secs}");

        let repo_root = shared_fs_repo_root();
        let pool = test_support::ephemeral_db_pool().await;

        let mut nodes = Vec::with_capacity(nodes_n);
        for _ in 0..nodes_n {
            nodes.push(spawn_test_node(&repo_root, pool.clone()).await);
        }
        let node_ids: std::collections::HashSet<_> = nodes.iter().map(|n| n.state.node_id.clone()).collect();
        assert_eq!(node_ids.len(), nodes_n, "every simulated node must have a distinct real node_id");

        // One PAT for every racer (an org-less repo allows any
        // authenticated subject — see `authz::Decision::OrgLess`'s own
        // doc), minted once rather than per (repo, node) pair.
        let issued = auth::pat::create(&pool, "loadtest-racer", "loadtest", None).await.expect("failed to mint load-test PAT");
        let token = issued.token;

        let mut repo_urls: Vec<(std::path::PathBuf, Vec<String>)> = Vec::with_capacity(repos_m);
        for i in 0..repos_m {
            let repo_path = format!("loadtest-{}-{i}", Uuid::new_v4().simple());
            let (_repo_id, bare_repo_path) = create_test_repo(&nodes[0].state, &repo_path).await;
            seed_bare_repo(&bare_repo_path).await;
            let urls = nodes.iter().map(|node| format!("http://git:{token}@{}/{repo_path}.git", node.addr)).collect();
            repo_urls.push((bare_repo_path, urls));
        }

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(duration_secs);
        let won = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let rejected = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let unexpected: Arc<tokio::sync::Mutex<Vec<String>>> = Arc::new(tokio::sync::Mutex::new(Vec::new()));

        let mut handles = Vec::new();
        for (repo_idx, (_bare_path, urls)) in repo_urls.iter().enumerate() {
            for racer_id in 0..racers_k {
                let urls = urls.clone();
                let won = won.clone();
                let rejected = rejected.clone();
                let unexpected = unexpected.clone();
                handles.push(tokio::spawn(async move {
                    let mut iteration = 0usize;
                    while tokio::time::Instant::now() < deadline {
                        // Round-robins across every node's own remote URL
                        // -- the whole point is contention *across* nodes,
                        // not just across tasks on one.
                        let url = &urls[iteration % urls.len()];
                        match racer_iteration(url, repo_idx * 1000 + racer_id, iteration).await {
                            PushOutcome::Won => {
                                won.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            }
                            PushOutcome::CorrectlyRejected => {
                                rejected.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            }
                            PushOutcome::Unexpected(msg) => {
                                unexpected.lock().await.push(msg);
                            }
                        }
                        iteration += 1;
                    }
                }));
            }
        }
        for h in handles {
            h.await.unwrap();
        }

        let won = won.load(std::sync::atomic::Ordering::Relaxed);
        let rejected = rejected.load(std::sync::atomic::Ordering::Relaxed);
        let unexpected = unexpected.lock().await;
        let total = won + rejected + unexpected.len() as u64;
        let throughput = won as f64 / duration_secs as f64;

        println!("LOADTEST_RESULT total_attempts={total}");
        println!("LOADTEST_RESULT successful_pushes={won}");
        println!("LOADTEST_RESULT correctly_rejected={rejected}");
        println!("LOADTEST_RESULT unexpected_failures={}", unexpected.len());
        println!("LOADTEST_RESULT throughput_pushes_per_sec={throughput:.2}");
        if let Some(first) = unexpected.first() {
            println!("LOADTEST_RESULT sample_unexpected_error={first:?}");
        }

        // The DoD's other half: this barrage must never leave a repo
        // corrupted. Unlike `git_push_over_smart_http_is_visible_to_a_fresh_clone`'s
        // own fsck check, `stdout` here is *expected* to be non-empty —
        // every correctly-rejected racer's commit is real, was really
        // written to the object store during the push negotiation, and
        // is now unreachable from any ref (a real, harmless "dangling
        // commit" `fsck` reports, eventually swept by a real `git gc`,
        // matching P3-3's own future scope — not corruption). `fsck`'s
        // own exit status is the real signal: a genuine problem (a
        // missing object, a broken link, a hash mismatch) makes it exit
        // non-zero and print `error:`-prefixed lines; "dangling ..." on
        // its own does not.
        for (bare_path, _urls) in &repo_urls {
            let fsck = tokio::process::Command::new("git")
                .args(["fsck", "--full"])
                .current_dir(bare_path)
                .output()
                .await
                .expect("failed to spawn git fsck");
            assert!(
                fsck.status.success(),
                "repo {} failed fsck after the load test: stdout={:?} stderr={:?}",
                bare_path.display(),
                String::from_utf8_lossy(&fsck.stdout),
                String::from_utf8_lossy(&fsck.stderr)
            );
        }
        println!("LOADTEST_RESULT fsck_clean=true");

        assert!(
            unexpected.is_empty(),
            "every rejected push must be a genuine non-fast-forward rejection, not an unexplained failure: {:?}",
            *unexpected
        );
        assert!(won > 0, "the load test should have landed at least one push");
    }

    // ------------------------------------------------------------------
    // P3-3 — repository maintenance (gc/repack) using the lease pattern.
    // ------------------------------------------------------------------

    /// **P3-3's own chaos test.** `gc.rs`'s own module doc makes a
    /// specific, checkable claim: the `GC` lease exists to dedupe *gc
    /// against gc* across nodes, not to serialize gc against a concurrent
    /// push — real git's own concurrency safety (the `gc.pruneExpire`
    /// grace period on loose objects, atomic file-locked ref updates) is
    /// what's supposed to make a push landing mid-`git gc` safe. This is
    /// where that claim gets checked against the real filesystem instead
    /// of just trusted from git's own documentation: real pushes racing a
    /// real, lease-guarded `git gc`, N iterations, `fsck --full --strict`
    /// clean after *every* iteration (not just at the end, so damage from
    /// iteration 3 that a later gc happened to sweep away can't hide).
    #[tokio::test]
    async fn repeated_concurrent_push_during_gc_never_corrupts_the_repository() {
        let repo_root = shared_fs_repo_root();
        let pool = test_support::ephemeral_db_pool().await;
        let node = spawn_test_node(&repo_root, pool.clone()).await;

        let repo_path = format!("gctest-{}", Uuid::new_v4().simple());
        let (repo_id, bare_repo_path) = create_test_repo(&node.state, &repo_path).await;
        seed_bare_repo(&bare_repo_path).await;
        let remote_url = pat_remote_url(&pool, "alice", node.addr, &repo_path).await;

        for i in 0..8 {
            let push_remote = remote_url.clone();
            let push_task = tokio::spawn(async move {
                let work_root = tempfile::tempdir().unwrap();
                let work = work_root.path().join("work");
                run_git(&["clone", &push_remote, work.to_str().unwrap()], work_root.path().to_str().unwrap()).await;
                let work_dir = work.to_str().unwrap();
                run_git(&["config", "user.email", "test@example.com"], work_dir).await;
                run_git(&["config", "user.name", "Test"], work_dir).await;
                std::fs::write(work.join(format!("gc-iter-{i}.txt")), format!("{i}\n")).unwrap();
                run_git(&["add", "."], work_dir).await;
                run_git(&["commit", "-m", &format!("iteration {i}")], work_dir).await;
                try_git_push(work_dir, &push_remote, "main", false).await
            });

            let pool_for_gc = pool.clone();
            let git_backend = node.state.git_backend.clone();
            let node_id = node.state.node_id.clone();
            let gc_task = tokio::spawn(async move {
                match lease::try_acquire(&pool_for_gc, repo_id.as_uuid(), lease::GC, &node_id).await {
                    Ok(Some(handle)) => {
                        let result = git_backend.gc(repo_id).await;
                        lease::release(&pool_for_gc, &handle).await.unwrap();
                        result
                    }
                    // This test runs against a single node, so the gc
                    // lease is always uncontended -- Ok(None) would mean
                    // a real bug in try_acquire, not a legitimate race.
                    Ok(None) => panic!("the gc lease should never be already held on an uncontended single node"),
                    Err(e) => panic!("failed to claim the gc lease: {e}"),
                }
            });

            let (push_ok, gc_result) = tokio::join!(push_task, gc_task);
            assert!(push_ok.unwrap(), "iteration {i}: a push racing a real git gc must still succeed");
            gc_result.unwrap().unwrap_or_else(|e| panic!("iteration {i}: git gc should succeed: {e}"));

            let fsck = tokio::process::Command::new("git")
                .arg("-C")
                .arg(&bare_repo_path)
                .args(["fsck", "--full", "--strict"])
                .output()
                .await
                .unwrap();
            assert!(
                fsck.status.success(),
                "iteration {i}: the repository must be fsck-clean after a push racing a real git gc: {}",
                String::from_utf8_lossy(&fsck.stderr)
            );
        }
    }

    // ------------------------------------------------------------------
    // P3-7 — mirror-service, lease-based scheduler dedup.
    // ------------------------------------------------------------------

    /// Wraps a real node's real Smart HTTP app with a counter that
    /// increments on every real incoming request shaped like an
    /// upload-pack fetch (`GET .../info/refs?service=git-upload-pack` or
    /// `POST .../git-upload-pack`) — an *external* observation point, not
    /// anything internal to the mirror scheduler's own bookkeeping, which
    /// is what "verified via the actual remote-fetch call count" (P3-7's
    /// own DoD) means.
    async fn spawn_test_node_with_fetch_counter(repo_root: &std::path::Path, pool: sqlx::PgPool) -> (TestNode, Arc<std::sync::atomic::AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let search_index_dir = tempfile::tempdir().unwrap();
        let state = build_state(
            repo_root,
            search_index_dir.path(),
            pool.clone(),
            EventProducer::new_without_ensuring_topic("127.0.0.1:9092").unwrap(),
            format!("http://127.0.0.1:{}", addr.port()),
            internal_tls::HookClientPaths::unused(),
            Arc::new(PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool)),

        test_vault_config(),
        test_task_tracker_url(),
    ).await;
        let returned_state = state.clone();
        let counter = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter_for_layer = counter.clone();
        let app = build_app(state).layer(axum::middleware::from_fn(move |req: axum::extract::Request, next: axum::middleware::Next| {
            let counter = counter_for_layer.clone();
            async move {
                let path = req.uri().path().to_string();
                if path.ends_with("git-upload-pack") || path.ends_with("/info/refs") {
                    counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                next.run(req).await
            }
        }));
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (TestNode { state: returned_state, addr, search_index_dir }, counter)
    }

    /// **P3-7's own chaos test.** Three simulated node replicas
    /// (different `node_id`s, same lease table) fire
    /// `mirror_scheduler::run_once` for the same mirror config at
    /// literally the same moment — exactly the scenario `ARCHITECTURE.md`
    /// §4.7 describes ("if all N replicas run ... independently, each
    /// would fire the same scheduled job simultaneously with no
    /// coordination"). Verified two ways: the *external* upstream node's
    /// own request counter shows exactly one fetch's worth of real HTTP
    /// traffic (not three), and the mirrored content actually landed.
    /// Also reports a real sync-lag number (upstream commit -> local
    /// mirror visibility), the other half of this task's own DoD.
    #[tokio::test]
    async fn three_concurrent_scheduler_replicas_sync_a_mirror_exactly_once_per_tick() {
        let upstream_root = tempfile::tempdir().unwrap();
        let pool = test_support::ephemeral_db_pool().await;
        let (upstream, fetch_count) = spawn_test_node_with_fetch_counter(upstream_root.path(), pool.clone()).await;

        let upstream_repo_path = format!("mirror-upstream-{}", Uuid::new_v4().simple());
        let (_upstream_repo_id, upstream_bare_path) = create_test_repo(&upstream.state, &upstream_repo_path).await;
        seed_bare_repo(&upstream_bare_path).await;

        // A real PAT, the real credential shape the scheduler's own
        // resolve_credentials expects ("user:token"), encrypted through
        // the real SecretStore -- this is the full real path, not a
        // shortcut around auth.
        let issued = auth::pat::create(&pool, "mirror-bot", "mirror", None).await.expect("failed to mint a mirror PAT");
        let upstream_remote_url = format!("http://127.0.0.1:{}/{upstream_repo_path}.git", upstream.addr.port());

        let local_root = tempfile::tempdir().unwrap();
        let local_state = authz_test_state(local_root.path(), "http://127.0.0.1:0".to_string()).await;
        let secret_id = local_state.secret_store.put_secret(format!("git:{}", issued.token).as_bytes()).await.expect("failed to store the mirror credential");
        let local_repo_path = format!("mirror-local-{}", Uuid::new_v4().simple());
        let (local_repo_id, _local_bare_path) = create_test_repo(&local_state, &local_repo_path).await;

        let mirror = local_state
            .mirrors
            .create_mirror(Uuid::new_v4(), local_repo_id, metadata::MirrorDirection::Pull, &upstream_remote_url, Some(secret_id))
            .await
            .expect("failed to create the mirror config fixture");

        // Calibration: one real sync, so "how many real HTTP requests does
        // ONE fetch actually produce" is measured for this git version,
        // not assumed -- the dedup assertion below compares against this
        // real number rather than a hardcoded guess.
        let before_calibration = fetch_count.load(std::sync::atomic::Ordering::SeqCst);
        mirror_scheduler::run_once(&pool, local_state.git_backend.as_ref(), local_state.mirrors.as_ref(), local_state.secret_store.as_ref(), "calibration-node").await;
        let one_fetch_request_count = fetch_count.load(std::sync::atomic::Ordering::SeqCst) - before_calibration;
        assert!(one_fetch_request_count > 0, "a real sync should have produced at least one real HTTP request to the upstream");

        // Advance the upstream -- something genuinely new to mirror, and
        // the moment sync lag is measured from.
        let work_root = tempfile::tempdir().unwrap();
        let work = work_root.path().join("work");
        run_git(&["clone", &upstream_remote_url.replacen("http://", &format!("http://git:{}@", issued.token), 1), work.to_str().unwrap()], work_root.path().to_str().unwrap()).await;
        let work_dir = work.to_str().unwrap();
        run_git(&["config", "user.email", "test@example.com"], work_dir).await;
        run_git(&["config", "user.name", "Test"], work_dir).await;
        std::fs::write(work.join("mirrored.txt"), b"real content from upstream\n").unwrap();
        run_git(&["add", "mirrored.txt"], work_dir).await;
        run_git(&["commit", "-m", "advance upstream"], work_dir).await;
        let push_url = format!("http://git:{}@127.0.0.1:{}/{upstream_repo_path}.git", issued.token, upstream.addr.port());
        assert!(try_git_push(work_dir, &push_url, "main", false).await, "seeding the upstream's new commit should succeed");
        let sync_lag_start = Instant::now();

        let before_concurrent = fetch_count.load(std::sync::atomic::Ordering::SeqCst);
        let (pool_a, backend_a, mirrors_a, secrets_a) = (pool.clone(), local_state.git_backend.clone(), local_state.mirrors.clone(), local_state.secret_store.clone());
        let (pool_b, backend_b, mirrors_b, secrets_b) = (pool.clone(), local_state.git_backend.clone(), local_state.mirrors.clone(), local_state.secret_store.clone());
        let (pool_c, backend_c, mirrors_c, secrets_c) = (pool.clone(), local_state.git_backend.clone(), local_state.mirrors.clone(), local_state.secret_store.clone());
        tokio::join!(
            mirror_scheduler::run_once(&pool_a, backend_a.as_ref(), mirrors_a.as_ref(), secrets_a.as_ref(), "node-a"),
            mirror_scheduler::run_once(&pool_b, backend_b.as_ref(), mirrors_b.as_ref(), secrets_b.as_ref(), "node-b"),
            mirror_scheduler::run_once(&pool_c, backend_c.as_ref(), mirrors_c.as_ref(), secrets_c.as_ref(), "node-c"),
        );
        let sync_lag = sync_lag_start.elapsed();

        let after_concurrent = fetch_count.load(std::sync::atomic::Ordering::SeqCst);
        let concurrent_request_count = after_concurrent - before_concurrent;
        // Not an exact match against the calibration count: git's own
        // smart-HTTP request shape for one logical `git fetch` (how many
        // `info/refs`/`ls-refs`/`upload-pack` round trips it takes) can
        // vary run to run under real system load -- observed for real,
        // running this suite fully parallel, e.g. one calibration
        // measuring 3 requests and a legitimate single-winner concurrent
        // tick measuring 5. What must never happen is *three separate
        // real fetches* -- this session's own verify-by-break run (each
        // replica racing for its own lease instead of sharing one)
        // produced 8 requests against the same 3-request calibration, a
        // clearly distinguishable multiple, not jitter. The threshold
        // below sits well below "two independent fetches" while
        // comfortably absorbing one real fetch's own request-count noise.
        let one_fetch_request_ceiling = one_fetch_request_count * 2;
        assert!(
            concurrent_request_count <= one_fetch_request_ceiling,
            "three concurrent scheduler replicas must produce at most one real fetch's worth of HTTP traffic to the upstream (with headroom for normal jitter), not multiple real fetches -- got {concurrent_request_count} requests, a single fetch measured {one_fetch_request_count} (ceiling {one_fetch_request_ceiling})"
        );

        println!("P3-7 sync lag baseline: {sync_lag:?} (upstream commit -> local mirror visible, after a scheduler tick)");

        let local_refs = local_state.git_backend.list_refs(local_repo_id).await.unwrap();
        let local_main = local_refs.iter().find(|r| r.name == "refs/heads/main").expect("the local mirror must now have a real main branch");
        let mirrored_content = local_state.git_backend.read_blob_at_path(local_repo_id, local_main.target.clone(), "mirrored.txt").await.unwrap();
        assert_eq!(mirrored_content, Some(b"real content from upstream\n".to_vec()), "the mirror must have actually pulled the new upstream content into its own store");

        let updated = local_state.mirrors.list_all_mirrors().await.unwrap();
        let updated_mirror = updated.iter().find(|m| m.id == mirror.id).unwrap();
        assert_eq!(updated_mirror.last_sync_status.as_deref(), Some("success"), "the winning replica must have recorded a real success status");
        assert!(updated_mirror.last_synced_at.is_some());
    }

    // ------------------------------------------------------------------
    // P3-8 — backup, restore, and cross-store consistency.
    // ------------------------------------------------------------------

    /// **P3-8's own chaos test.** Manufactures the real residual-gap
    /// scenario `backup.rs`'s own module doc describes rather than
    /// trusting the ordering rule alone to prevent it: a real second push
    /// lands strictly *after* the object snapshot completes but *before*
    /// the ref read-model is read, so its ref update is captured in the
    /// backup manifest even though its object never made it into the
    /// object snapshot. Restore must never write that ref back as if it
    /// were live — it must be quarantined, reported, and its object must
    /// genuinely be absent from the restored store (not just "the code
    /// says so").
    #[tokio::test]
    async fn restore_quarantines_a_ref_whose_object_landed_after_the_object_snapshot() {
        let token = fetch_test_keycloak_token().await;
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        // Real hook listener: the reference-transaction hook has to
        // really reach us for the `ref` read-model this test's whole
        // point depends on to be populated at all.
        let (hook_listener, hook_tls, callback_base_url) = prepare_hook_listener();
        let state = build_state(
            repo_root.path(),
            &repo_root.path().join(".search-index"),
            test_support::ephemeral_db_pool().await,
            EventProducer::new("127.0.0.1:9092").await.expect("failed to construct event producer"),
            callback_base_url,
            hook_tls.client_paths.clone(),
            real_test_jwt_verifier().await,

        test_vault_config(),
        test_task_tracker_url(),
    ).await;
        let repo_path = format!("backuptest-{}", Uuid::new_v4().simple());
        let (repo_id, _bare_repo_path) = create_test_repo(&state, &repo_path).await;
        let pool = state.db_pool.clone();

        spawn_hook_listener(hook_listener, hook_tls, state.clone());
        let app = build_app(state);
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let remote_url = format!("http://{addr}/{repo_path}.git");

        // First push -- this commit's objects WILL be in the object snapshot.
        let work_root = tempfile::tempdir().unwrap();
        let work = work_root.path().join("work");
        run_git_authed(&["clone", &remote_url, work.to_str().unwrap()], ".", &token).await;
        let work_dir = work.to_str().unwrap();
        run_git(&["symbolic-ref", "HEAD", "refs/heads/main"], work_dir).await;
        run_git(&["config", "user.email", "test@example.com"], work_dir).await;
        run_git(&["config", "user.name", "Test"], work_dir).await;
        std::fs::write(work.join("f.txt"), b"first\n").unwrap();
        run_git(&["add", "f.txt"], work_dir).await;
        run_git(&["commit", "-m", "c1"], work_dir).await;
        run_git_authed(&["push", "origin", "main"], work_dir, &token).await;

        // The object snapshot -- captures only the first commit's objects.
        let backup_dir = tempfile::tempdir().unwrap();
        backup::snapshot_objects(repo_root.path(), backup_dir.path()).await.unwrap();

        // A second push, landing strictly AFTER the object snapshot but
        // BEFORE the ref read-model is read below -- manufactured for
        // real, not assumed away by the ordering rule.
        std::fs::write(work.join("f.txt"), b"second\n").unwrap();
        run_git(&["commit", "-am", "c2"], work_dir).await;
        run_git_authed(&["push", "origin", "main"], work_dir, &token).await;
        let second_commit_oid = rev_parse(work_dir, "main").await;

        let refs = backup::snapshot_refs(&pool, Some(&[repo_id.as_uuid()])).await.unwrap();
        let manifest = backup::BackupManifest { refs, taken_at: chrono::Utc::now() };

        let restore_root = tempfile::tempdir().unwrap();
        let restore_storage = storage::LocalFilesystemRepositoryStorage::new(restore_root.path());
        let report = backup::restore(&manifest, backup_dir.path(), restore_root.path(), &restore_storage, &pool).await.unwrap();

        assert!(
            report.quarantined.iter().any(|r| r.repo_id == repo_id.as_uuid() && r.target_oid == second_commit_oid),
            "the ref pointing at the second commit's object must be quarantined, got {:?}",
            report.quarantined
        );
        assert!(
            report.quarantined.iter().all(|r| r.name.starts_with(backup::RECOVERED_PREFIX)),
            "every quarantined row must be renamed under the recovered/ namespace, got {:?}",
            report.quarantined
        );
        assert!(
            !report.restored_refs.iter().any(|r| r.target_oid == second_commit_oid),
            "the dangling ref must never be written back as a live ref, got {:?}",
            report.restored_refs
        );

        let restored_repo_dir = restore_storage.repo_dir(repo_id);
        let probe = tokio::process::Command::new("git")
            .args(["--git-dir", ".", "cat-file", "-e", &second_commit_oid])
            .current_dir(&restored_repo_dir)
            .status()
            .await
            .unwrap();
        assert!(!probe.success(), "the second commit's object must genuinely be missing from the restored store, not just nominally quarantined");

        let recovered_name = format!("{}heads/main", backup::RECOVERED_PREFIX);
        let (stored_oid,): (String,) = sqlx::query_as("SELECT target_oid FROM ref WHERE repo_id = $1 AND name = $2")
            .bind(repo_id.as_uuid())
            .bind(&recovered_name)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(stored_oid, second_commit_oid, "the quarantined row must really be in the ref table, reported, not silently dropped");
    }

    /// The clean path: when the object snapshot is taken *after* every
    /// push that's happened, nothing needs quarantining — proving the
    /// mechanism doesn't over-trigger on an ordinary, fully-consistent
    /// backup.
    #[tokio::test]
    async fn restore_quarantines_nothing_when_the_object_snapshot_is_fully_caught_up() {
        let token = fetch_test_keycloak_token().await;
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (hook_listener, hook_tls, callback_base_url) = prepare_hook_listener();
        let state = build_state(
            repo_root.path(),
            &repo_root.path().join(".search-index"),
            test_support::ephemeral_db_pool().await,
            EventProducer::new("127.0.0.1:9092").await.expect("failed to construct event producer"),
            callback_base_url,
            hook_tls.client_paths.clone(),
            real_test_jwt_verifier().await,

        test_vault_config(),
        test_task_tracker_url(),
    ).await;
        let repo_path = format!("backupclean-{}", Uuid::new_v4().simple());
        let (repo_id, _bare_repo_path) = create_test_repo(&state, &repo_path).await;
        let pool = state.db_pool.clone();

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
        std::fs::write(work.join("f.txt"), b"only\n").unwrap();
        run_git(&["add", "f.txt"], work_dir).await;
        run_git(&["commit", "-m", "c1"], work_dir).await;
        run_git_authed(&["push", "origin", "main"], work_dir, &token).await;
        let head_oid = rev_parse(work_dir, "main").await;

        let backup_dir = tempfile::tempdir().unwrap();
        let manifest = backup::backup(repo_root.path(), &pool, backup_dir.path(), Some(&[repo_id.as_uuid()])).await.unwrap();

        let restore_root = tempfile::tempdir().unwrap();
        let restore_storage = storage::LocalFilesystemRepositoryStorage::new(restore_root.path());
        let report = backup::restore(&manifest, backup_dir.path(), restore_root.path(), &restore_storage, &pool).await.unwrap();

        assert!(report.quarantined.is_empty(), "a fully caught-up backup must quarantine nothing, got {:?}", report.quarantined);
        assert!(report.restored_refs.iter().any(|r| r.repo_id == repo_id.as_uuid() && r.target_oid == head_oid), "the real ref must have been restored as a live ref");

        let restored_repo_dir = restore_storage.repo_dir(repo_id);
        let probe = tokio::process::Command::new("git")
            .args(["--git-dir", ".", "cat-file", "-e", &head_oid])
            .current_dir(&restored_repo_dir)
            .status()
            .await
            .unwrap();
        assert!(probe.success(), "the restored store must really contain the object a fully caught-up backup was supposed to capture");
    }

    // ------------------------------------------------------------------
    // P3-4 — cluster-service membership and failover.
    // ------------------------------------------------------------------

    /// `GET /cluster/nodes` — the route half: any authenticated caller can
    /// read real membership, and a node this test itself just heartbeated
    /// shows up.
    #[tokio::test]
    async fn cluster_nodes_route_reports_a_node_that_just_heartbeated() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let node_id = state.node_id.clone();
        cluster_membership::heartbeat_once(&pool, &node_id).await.unwrap();

        let alice = authenticated_as(&pool, "alice").await;
        let app = build_app(state);
        let (status, body) = get_json_as(&app, Some(&alice), "/cluster/nodes").await;
        assert_eq!(status, StatusCode::OK);
        let nodes = body.as_array().expect("response should be a JSON array");
        assert!(
            nodes.iter().any(|n| n["node_id"] == serde_json::json!(node_id)),
            "a node that just heartbeated must be reported by GET /cluster/nodes, got {body}"
        );

        // No credential at all must be refused, same gate every other
        // platform-wide admin-ish read (`GET /audit-events`) already has.
        let (unauth_status, _) = get_json_as(&app, None, "/cluster/nodes").await;
        assert_eq!(unauth_status, StatusCode::UNAUTHORIZED);
    }

    /// **The headline P3-4 test**: "a killed node's in-flight requests fail
    /// over with zero manual intervention" (this file's own task-table
    /// wording), proven for real rather than just asserted.
    ///
    /// Two real nodes share one repository over a real shared filesystem
    /// (`shared_fs_repo_root`, the same multi-node shape
    /// `concurrent_pushes_from_two_real_nodes_to_the_same_repo_over_shared_fs_never_corrupt_it`
    /// and the gc chaos test already establish). Node A self-registers
    /// into `cluster_node` for real, then takes the repository's real
    /// `PUSH` write lease -- standing in for "mid-push" -- and is killed
    /// outright: its own `axum::serve` task is aborted (no graceful
    /// shutdown, matching what an actual `kill -9` would do), while it is
    /// still holding that lease.
    ///
    /// Node A's now-abandoned `cluster_node` row and `job_lease` row are
    /// then aged past [`cluster_membership::STALE_AFTER`]/`lease::LEASE_TTL`
    /// via direct SQL -- the same "manufacture the real post-crash
    /// timeline" precedent `lease::tests::an_expired_lease_can_be_taken_over`
    /// already established, rather than a real multi-minute wall-clock
    /// wait for `lease::LEASE_TTL` (300s) inside an ordinary test run.
    ///
    /// What this actually proves: (1) membership correctly stops
    /// reporting the killed node once its heartbeat is stale, while the
    /// surviving node stays reported; (2) node A truly cannot serve
    /// anything any more (a clone against its address fails outright);
    /// (3) with **zero manual intervention** -- no row edited by a human,
    /// no restart, no config change, only the client aiming at a
    /// *different* address -- a brand-new push against the *surviving*
    /// node succeeds and lands correctly, because `lease::try_acquire`'s
    /// own expired-lease takeover just works once called from a
    /// genuinely different node/process. That's "no sticky routing" made
    /// concrete.
    #[tokio::test]
    async fn a_killed_nodes_in_flight_lease_fails_over_to_a_live_node_with_zero_manual_intervention() {
        let repo_root = shared_fs_repo_root();
        let pool = test_support::ephemeral_db_pool().await;

        // Node A, spawned by hand (not via `spawn_test_node`) so this test
        // can keep its `axum::serve` JoinHandle and really abort it later
        // -- the literal "kill a node" step.
        let listener_a = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_a = listener_a.local_addr().unwrap();
        // NF-29: real, independent, node-local -- `repo_root` here is the
        // shared multi-node mount, same reasoning as `spawn_test_node`'s
        // own doc.
        let search_index_dir_a = tempfile::tempdir().unwrap();
        let state_a = build_state(
            &repo_root,
            search_index_dir_a.path(),
            pool.clone(),
            EventProducer::new_without_ensuring_topic("127.0.0.1:9092").unwrap(),
            format!("http://127.0.0.1:{}", addr_a.port()),
            internal_tls::HookClientPaths::unused(),
            Arc::new(PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool.clone())),
            test_vault_config(),
            test_task_tracker_url(),
        )
        .await;
        let node_a_id = state_a.node_id.clone();
        let app_a = build_app(state_a.clone());
        let serve_handle_a = tokio::spawn(async move {
            axum::serve(listener_a, app_a).await.unwrap();
        });

        let node_b = spawn_test_node(&repo_root, pool.clone()).await;

        // Both nodes self-register for real, exactly as `main()` does at
        // boot (`cluster_membership::spawn_heartbeat`'s own first,
        // immediate call).
        cluster_membership::heartbeat_once(&pool, &node_a_id).await.unwrap();
        cluster_membership::heartbeat_once(&pool, &node_b.state.node_id).await.unwrap();
        let live_before = cluster_membership::list_live_nodes(&pool).await.unwrap();
        assert!(live_before.iter().any(|n| n.node_id == node_a_id), "node A must be live before it's killed");
        assert!(live_before.iter().any(|n| n.node_id == node_b.state.node_id), "node B must be live before node A is killed");

        let repo_path = format!("failover-{}", Uuid::new_v4().simple());
        let (repo_id, bare_repo_path) = create_test_repo(&state_a, &repo_path).await;
        seed_bare_repo(&bare_repo_path).await;

        // Node A takes the repo's write lease -- standing in for
        // "mid-push" -- and is killed while still holding it: no
        // release, no clean shutdown.
        let stuck_lease = lease::try_acquire(&pool, repo_id.as_uuid(), lease::PUSH, &node_a_id)
            .await
            .unwrap()
            .expect("node A should win the uncontended lease");

        // The kill, for real: abort node A's own serving task.
        serve_handle_a.abort();
        let clone_after_kill = try_git_clone(
            &pat_remote_url(&pool, "alice", addr_a, &repo_path).await,
            tempfile::tempdir().unwrap().path(),
        )
        .await;
        assert!(!clone_after_kill, "a killed node must no longer be reachable at all");

        // The post-crash timeline: node A's heartbeat and its lease are
        // both now long past their real staleness/TTL windows.
        sqlx::query("UPDATE cluster_node SET last_heartbeat_at = now() - interval '1 hour' WHERE node_id = $1")
            .bind(&node_a_id)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("UPDATE job_lease SET expires_at = now() - interval '1 minute' WHERE repo_id = $1 AND job_kind = $2")
            .bind(stuck_lease.repo_id)
            .bind(&stuck_lease.job_kind)
            .execute(&pool)
            .await
            .unwrap();

        let live_after_kill = cluster_membership::list_live_nodes(&pool).await.unwrap();
        assert!(!live_after_kill.iter().any(|n| n.node_id == node_a_id), "the killed node must no longer be reported live");
        assert!(live_after_kill.iter().any(|n| n.node_id == node_b.state.node_id), "the surviving node must still be reported live");

        // The failover itself: a brand-new push, sent to the *other*
        // node's real HTTP address. Nothing about this push knows or
        // cares that node A ever existed -- no human touched the
        // database or the lease in between.
        let remote_url = pat_remote_url(&pool, "alice", node_b.addr, &repo_path).await;
        let work_root = tempfile::tempdir().unwrap();
        let work = work_root.path().join("work");
        run_git(&["clone", &remote_url, work.to_str().unwrap()], work_root.path().to_str().unwrap()).await;
        let work_dir = work.to_str().unwrap();
        run_git(&["config", "user.email", "test@example.com"], work_dir).await;
        run_git(&["config", "user.name", "Test"], work_dir).await;
        std::fs::write(work.join("failover.txt"), b"after failover\n").unwrap();
        run_git(&["add", "."], work_dir).await;
        run_git(&["commit", "-m", "post-failover push"], work_dir).await;
        assert!(
            try_git_push(work_dir, &remote_url, "main", false).await,
            "a push to the surviving node must succeed once the dead node's stale lease is taken over -- zero manual intervention"
        );

        let fsck = tokio::process::Command::new("git")
            .arg("-C")
            .arg(&bare_repo_path)
            .args(["fsck", "--full", "--strict"])
            .output()
            .await
            .unwrap();
        assert!(
            fsck.status.success(),
            "the repository must be fsck-clean after a real failover: {}",
            String::from_utf8_lossy(&fsck.stderr)
        );
    }

    // ------------------------------------------------------------------
    // P3-5 — tantivy commit search.
    // ------------------------------------------------------------------

    /// **Index freshness lag, measured for real** (P3-5's own DoD:
    /// "index freshness lag measured (baseline first)") — same "print a
    /// real number, don't assert a made-up SLO" shape P3-7's own mirror
    /// sync-lag baseline already established. A real `search_indexer::spawn_consumer`
    /// runs against real Kafka; a real push lands a commit whose message
    /// carries a unique, generated term; the search index is polled
    /// (`state.search_index.search`, bypassing HTTP/authz — this measures
    /// the indexing pipeline itself, not request latency on top of it)
    /// until that term becomes findable. Also proves the whole pipeline
    /// end to end: real push -> real `RepositoryUpdated` -> real Kafka
    /// delivery -> real `commit_log` walk -> real tantivy commit -> a real
    /// search finding it.
    #[tokio::test]
    async fn search_index_freshness_lag_is_measured_for_real() {
        // This test drains the outbox with a real producer
        // (`drain_until_repo_sent` below) -- `OUTBOX_DRAIN_LOCK`'s own doc:
        // "held for the duration of any test that calls `outbox::drain_once`
        // with a real producer, so those tests run one at a time relative
        // to each other." Without this, this test's own drain could race
        // `outbox_survives_the_broker_being_unreachable_at_write_time`'s
        // and steal/send that test's row out from under its own
        // still-unsent assertion -- confirmed for real: omitting this
        // guard reliably broke that unrelated test under a full
        // `cargo test --workspace` run.
        let _outbox_guard = OUTBOX_DRAIN_LOCK.lock().await;
        let repo_root = tempfile::tempdir().unwrap();
        let (hook_listener, hook_tls, callback_base_url) = prepare_hook_listener();
        let pool = test_support::ephemeral_db_pool().await;
        let state = build_state(
            repo_root.path(),
            &repo_root.path().join(".search-index"),
            pool.clone(),
            EventProducer::new("127.0.0.1:9092").await.expect("failed to construct event producer"),
            callback_base_url,
            hook_tls.client_paths.clone(),
            Arc::new(PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool.clone())),
            test_vault_config(),
            test_task_tracker_url(),
        )
        .await;
        // Leaks `repo_root`'s tempdir intentionally, same reason
        // `webhook_test_fixture` does -- it must outlive this function's
        // own scope for the push below to have somewhere real to land.
        std::mem::forget(repo_root);

        let repo_path = format!("searchlag-{}", Uuid::new_v4().simple());
        let (repo_id, _bare_repo_path) = create_test_repo(&state, &repo_path).await;
        spawn_hook_listener(hook_listener, hook_tls, state.clone());
        search_indexer::spawn_consumer(&cfg_kafka_brokers(), &state.node_id, state.git_backend.clone(), state.search_index.clone());
        // `auto.offset.reset = "latest"` (see `search_indexer`'s own doc)
        // means the fixture push below must not race the consumer group's
        // own join — same precedent this workspace's other `"latest"`
        // consumer tests already established (`policy_relay`'s own test).
        // 5s, not 2s: found flaky at 2s specifically under a full
        // `cargo test --workspace` run (real system contention from ~170
        // tests running concurrently slows down the consumer group's own
        // rebalance) even though 2s was rock solid in isolation — this is
        // the fix, verified by re-running the full suite, not just the
        // isolated test, after raising it.
        tokio::time::sleep(Duration::from_secs(5)).await;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let bound_addr = listener.local_addr().unwrap();
        let app = build_app(state.clone());
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let issued = auth::pat::create(&state.db_pool, "alice", "search lag test", None).await.expect("failed to mint a test PAT");
        let remote_url = format!("http://git:{}@{bound_addr}/{repo_path}.git", issued.token);
        // A unique term per run -- this ephemeral database and Kafka topic
        // are shared with every other concurrently-running test, so a
        // generic word could already be "findable" from an unrelated
        // fixture's own commit before this test ever pushes anything.
        // Short on purpose: tantivy's default tokenizer drops tokens of
        // 40+ characters (`RemoveLongFilter::limit(40)`, confirmed against
        // its own source) -- a full UUID-suffixed term would silently
        // never become indexed or matchable at all.
        let unique_term = format!("xyzzyfr{}", &Uuid::new_v4().simple().to_string()[..10]);

        let work_root = tempfile::tempdir().unwrap();
        let work = work_root.path().join("work");
        run_git(&["clone", &remote_url, work.to_str().unwrap()], work_root.path().to_str().unwrap()).await;
        let work_dir = work.to_str().unwrap();
        run_git(&["symbolic-ref", "HEAD", "refs/heads/main"], work_dir).await;
        run_git(&["config", "user.email", "test@example.com"], work_dir).await;
        run_git(&["config", "user.name", "Test"], work_dir).await;
        std::fs::write(work.join("f.txt"), b"search freshness lag fixture\n").unwrap();
        run_git(&["add", "f.txt"], work_dir).await;
        run_git(&["commit", "-m", &format!("{unique_term} marks this commit")], work_dir).await;
        assert!(try_git_push(work_dir, &remote_url, "main", false).await, "the fixture push must succeed");
        // The moment lag is measured from -- after the push has actually
        // landed, matching P3-7's own "upstream commit -> visible" framing.
        let freshness_lag_start = Instant::now();

        drain_until_repo_sent(&state.db_pool, &state.event_producer, repo_id.as_uuid()).await;

        // 60s, generous on purpose: this consumer subscribes to the whole
        // shared `repository-updated` topic (unscoped, by design -- see
        // `search_indexer`'s own doc), so under a full `cargo test
        // --workspace` run it also receives every *other* concurrently-
        // running test's own events first. Each one whose repo has
        // already been torn down costs real wall-clock retry/backoff
        // time (`dlq::run_with_dlq`'s linear backoff, up to ~1.5s per
        // failing message across `MAX_RETRIES` attempts) before this
        // consumer reaches this test's own event. Found by hand: 20s was
        // reliable in isolation but flaked under full-suite contention;
        // this only widens the ceiling on real, already-correct retry
        // behavior, it does not paper over a bug in it.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        loop {
            let hits = state.search_index.search(&unique_term, None, 10).expect("search must not error");
            if !hits.is_empty() {
                assert_eq!(hits.len(), 1);
                assert_eq!(hits[0].repo_id, repo_id);
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("the pushed commit never became searchable within the deadline");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let freshness_lag = freshness_lag_start.elapsed();
        tracing::info!(freshness_lag_ms = freshness_lag.as_millis() as u64, "P3-5 search index freshness lag baseline");
        println!("P3-5 search index freshness lag baseline: {freshness_lag:?} (push landed -> commit searchable)");
    }

    /// **NF-29's own mandatory real two-node proof** — "a real two-node
    /// test on the existing shared-FS chaos fixture is mandatory, or the
    /// fix is a regression wearing an optimization's clothes." Two real
    /// nodes, over a real `shared_fs_repo_root()` — the same *shared*
    /// mount every other multi-node chaos test in this file uses,
    /// deliberately, to prove `repo_root` sharing is exactly what a
    /// `repo_root`-relative on-disk tantivy directory can't survive.
    /// `spawn_test_node` gives each node its own, real, node-local
    /// `search_index_dir` (a fresh `tempfile::tempdir()`, never nested
    /// under the shared `repo_root`) — this test's job is proving that
    /// choice actually works end to end, not just that it compiles:
    /// both nodes' real on-disk `CommitSearchIndex::open_or_create` calls
    /// must succeed side by side (the actual regression this guards --
    /// before NF-29, colliding on one `repo_root`-relative path would
    /// have failed the *second* one outright with a real tantivy
    /// `Error::FileAlreadyExists`), and each node's own independent index
    /// must go on to correctly, independently index the same real push
    /// traffic (each runs its own real `search_indexer::spawn_consumer`,
    /// per-node `group.id`, exactly `main()`'s own production shape).
    #[tokio::test]
    async fn two_real_nodes_each_keep_their_own_node_local_on_disk_search_index_over_a_real_shared_fs_repo_root() {
        let _outbox_guard = OUTBOX_DRAIN_LOCK.lock().await;
        let repo_root = shared_fs_repo_root();
        let pool = test_support::ephemeral_db_pool().await;

        // Node A is built by hand, not via `spawn_test_node` -- it's the
        // one that actually pushes, and `spawn_test_node`'s own
        // `HookClientPaths::unused()` means its nodes have no real
        // internal hooks listener wired up (fine for the many chaos tests
        // that never assert on hook side effects, wrong here: this test
        // needs a real `RepositoryUpdated` event on the bus). Same real
        // listener setup `search_index_freshness_lag_is_measured_for_real`
        // already uses.
        let (hook_listener_a, hook_tls_a, callback_a) = prepare_hook_listener();
        let search_index_dir_a = tempfile::tempdir().unwrap();
        let listener_a = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_a = listener_a.local_addr().unwrap();
        let state_a = build_state(
            &repo_root,
            search_index_dir_a.path(),
            pool.clone(),
            EventProducer::new("127.0.0.1:9092").await.expect("failed to construct event producer"),
            callback_a.clone(),
            hook_tls_a.client_paths.clone(),
            Arc::new(PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool.clone())),
            test_vault_config(),
            test_task_tracker_url(),
        )
        .await;
        spawn_hook_listener(hook_listener_a, hook_tls_a, state_a.clone());
        let app_a = build_app(state_a.clone());
        tokio::spawn(async move {
            axum::serve(listener_a, app_a).await.unwrap();
        });

        // Node B is a passive second node -- it never receives a push
        // directly, only independently consumes the same real broadcast
        // `RepositoryUpdated` event via its own per-node consumer group,
        // so `spawn_test_node`'s lighter-weight construction is fine here.
        let node_b = spawn_test_node(&repo_root, pool.clone()).await;

        // The actual regression this guards against: before NF-29, both
        // nodes' search indices would have collided on the same
        // `repo_root`-relative path. They must be real, distinct,
        // node-local directories.
        assert_ne!(
            search_index_dir_a.path(),
            node_b.search_index_dir.path(),
            "each node's on-disk search index must live at its own node-local path, not a shared one"
        );

        let repo_path = format!("nf29-{}", Uuid::new_v4().simple());
        let (repo_id, bare_repo_path) = create_test_repo(&state_a, &repo_path).await;
        seed_bare_repo(&bare_repo_path).await;

        // Each node runs its own real consumer, per-node `group.id` --
        // exactly `main()`'s own production shape, not a test shortcut.
        search_indexer::spawn_consumer(&cfg_kafka_brokers(), &state_a.node_id, state_a.git_backend.clone(), state_a.search_index.clone());
        search_indexer::spawn_consumer(&cfg_kafka_brokers(), &node_b.state.node_id, node_b.state.git_backend.clone(), node_b.state.search_index.clone());
        // `auto.offset.reset = "latest"` -- same join-race precedent
        // `search_index_freshness_lag_is_measured_for_real` already
        // documents for this exact consumer shape.
        tokio::time::sleep(Duration::from_secs(5)).await;

        let unique_term = format!("xyzzynf29{}", &Uuid::new_v4().simple().to_string()[..8]);
        let remote_url = pat_remote_url(&pool, "alice", addr_a, &repo_path).await;
        let work_root = tempfile::tempdir().unwrap();
        let work = work_root.path().join("work");
        run_git(&["clone", &remote_url, work.to_str().unwrap()], work_root.path().to_str().unwrap()).await;
        let work_dir = work.to_str().unwrap();
        run_git(&["symbolic-ref", "HEAD", "refs/heads/main"], work_dir).await;
        run_git(&["config", "user.email", "test@example.com"], work_dir).await;
        run_git(&["config", "user.name", "Test"], work_dir).await;
        std::fs::write(work.join("f.txt"), b"nf-29 two-node on-disk search index fixture\n").unwrap();
        run_git(&["add", "f.txt"], work_dir).await;
        run_git(&["commit", "-m", &format!("{unique_term} marks this commit")], work_dir).await;
        assert!(try_git_push(work_dir, &remote_url, "main", false).await, "the fixture push must succeed");

        drain_until_repo_sent(&state_a.db_pool, &state_a.event_producer, repo_id.as_uuid()).await;

        // Both nodes' independent real on-disk indices must each,
        // independently, become able to find the same real push --
        // proof this is a genuinely functioning per-node replica, not
        // just a directory that happened to open without error.
        for (label, state) in [("node A", &state_a), ("node B", &node_b.state)] {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
            loop {
                let hits = state.search_index.search(&unique_term, None, 10).expect("search must not error");
                if !hits.is_empty() {
                    assert_eq!(hits.len(), 1, "{label} should find exactly one match");
                    assert_eq!(hits[0].repo_id, repo_id);
                    break;
                }
                if tokio::time::Instant::now() >= deadline {
                    panic!("{label}'s own on-disk search index never found the pushed commit within the deadline");
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    }

    /// **The cold-start backfill gap, closed for real.** Found live
    /// against the running demo server: a restart for an unrelated fix
    /// left a search for a common commit-message word turning up only
    /// the handful of commits pushed since that restart -- exactly the
    /// gap `search_indexer`'s own doc used to name as accepted, deferred
    /// scope ("a node's search index has no results for repository
    /// activity that predates that node's own boot"). This test proves
    /// `build_state` no longer has that gap: a commit is seeded directly
    /// into `commit_index` (P2-6's own persistent read-model) via a real
    /// `upsert_commits` call -- no push, no Kafka event, nothing this
    /// node's own consumer would ever see -- and then a *second*,
    /// independent `build_state` call against the *same* Postgres pool
    /// (a fresh in-memory `search_index`, simulating a fresh node boot)
    /// must find it immediately, with `search_indexer::spawn_consumer`
    /// never even invoked for that second state.
    #[tokio::test]
    async fn search_index_backfills_from_commit_index_on_cold_start() {
        let repo_root = tempfile::tempdir().unwrap();
        let (hook_listener, hook_tls, callback_base_url) = prepare_hook_listener();
        let pool = test_support::ephemeral_db_pool().await;
        let state = build_state(
            repo_root.path(),
            &repo_root.path().join(".search-index"),
            pool.clone(),
            EventProducer::new("127.0.0.1:9092").await.expect("failed to construct event producer"),
            callback_base_url.clone(),
            hook_tls.client_paths.clone(),
            Arc::new(PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool.clone())),
            test_vault_config(),
            test_task_tracker_url(),
        )
        .await;
        std::mem::forget(repo_root);
        drop(hook_listener);

        let repo_path = format!("backfill-{}", Uuid::new_v4().simple());
        let (repo_id, _bare_repo_path) = create_test_repo(&state, &repo_path).await;

        let unique_term = format!("xyzzybf{}", &Uuid::new_v4().simple().to_string()[..10]);
        let sha = common::Oid::new("a".repeat(40)).unwrap();
        state
            .commit_index
            .upsert_commits(
                repo_id,
                &[metadata::NewCommit {
                    sha,
                    parents: vec![],
                    author_name: "Test".to_string(),
                    author_email: "test@example.com".to_string(),
                    author_time: chrono::Utc::now(),
                    committer_name: "Test".to_string(),
                    committer_email: "test@example.com".to_string(),
                    committer_time: chrono::Utc::now(),
                    message: format!("{unique_term} never touched search_indexer or Kafka"),
                }],
            )
            .await
            .expect("failed to seed commit_index directly");

        // A second, independent `build_state` against the *same* pool --
        // simulating a fresh node boot that finds this commit already
        // sitting in `commit_index` from before it existed.
        let repo_root2 = tempfile::tempdir().unwrap();
        let (hook_listener2, hook_tls2, callback_base_url2) = prepare_hook_listener();
        let state2 = build_state(
            repo_root2.path(),
            &repo_root2.path().join(".search-index"),
            pool.clone(),
            EventProducer::new("127.0.0.1:9092").await.expect("failed to construct event producer"),
            callback_base_url2,
            hook_tls2.client_paths.clone(),
            Arc::new(PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool.clone())),
            test_vault_config(),
            test_task_tracker_url(),
        )
        .await;
        std::mem::forget(repo_root2);
        drop(hook_listener2);

        // Deliberately never calls `search_indexer::spawn_consumer` for
        // `state2` -- if this passes, it can only be because `build_state`
        // itself backfilled it, not because a live Kafka consumer caught
        // the (nonexistent) event.
        let hits = state2.search_index.search(&unique_term, None, 10).expect("search must not error");
        assert_eq!(hits.len(), 1, "the commit seeded directly into commit_index must be found by a freshly booted node's search index");
        assert_eq!(hits[0].repo_id, repo_id);
    }

    /// The REST half: `GET /search/commits` requires authentication, and
    /// a caller with no `Read` access to the matched repository never
    /// sees that repository's commit in the response — the ACL-filter
    /// property `search_api.rs`'s own module doc calls a correctness
    /// requirement, checked directly rather than assumed from the
    /// `Authorizer` trait's own unit tests.
    #[tokio::test]
    async fn search_commits_route_requires_auth_and_hides_repos_the_caller_cannot_read() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        // A repo alice can read (org-scoped, real Reader binding) and a
        // repo she cannot (a *second*, unrelated org she has no binding
        // in — an org-less repo would legitimately pass, per
        // `Authorizer::enforce`'s own `AllowedUnscoped` doc, so it
        // wouldn't prove the filter).
        let (readable_org, _bare_repo_path, _address) = create_test_repo_in_new_org(&state).await;
        bind_and_invalidate(&state, readable_org, "alice", metadata::Role::Reader, metadata::Effect::Allow).await;
        let readable_repo_id = RepoId::generate();
        state.git_backend.create_repo(readable_repo_id).await.unwrap();
        state
            .metadata
            .create_repository(readable_repo_id, common::RepoPath::new(format!("readable-{}", Uuid::new_v4().simple())).unwrap(), Some(readable_org.as_uuid()), "/tmp/unused")
            .await
            .unwrap();

        let unreadable_org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(unreadable_org_id, None, "Other Org", common::OrgSlug::new(format!("other_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        let unreadable_repo_id = RepoId::generate();
        state.git_backend.create_repo(unreadable_repo_id).await.unwrap();
        state
            .metadata
            .create_repository(unreadable_repo_id, common::RepoPath::new(format!("unreadable-{}", Uuid::new_v4().simple())).unwrap(), Some(unreadable_org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();

        // Short on purpose -- see the freshness-lag test's own comment:
        // tantivy's default tokenizer drops tokens of 40+ characters.
        let unique_term = format!("xyzzyacl{}", &Uuid::new_v4().simple().to_string()[..10]);
        state
            .search_index
            .index_commits(&[
                search::IndexedCommit {
                    repo_id: readable_repo_id,
                    sha: "a".repeat(40),
                    message: format!("{unique_term} in a repo alice can read"),
                    author_name: "Test".to_string(),
                    author_email: "test@example.com".to_string(),
                    author_time: chrono::Utc::now(),
                },
                search::IndexedCommit {
                    repo_id: unreadable_repo_id,
                    sha: "b".repeat(40),
                    message: format!("{unique_term} in a repo alice cannot read"),
                    author_name: "Test".to_string(),
                    author_email: "test@example.com".to_string(),
                    author_time: chrono::Utc::now(),
                },
            ])
            .unwrap();


        let app = build_app(state);

        let (status, _) = get_json_as(&app, None, &format!("/search/commits?q={unique_term}")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "no credential at all must be refused");

        let alice = authenticated_as(&pool, "alice").await;
        let (status, body) = get_json_as(&app, Some(&alice), &format!("/search/commits?q={unique_term}")).await;
        assert_eq!(status, StatusCode::OK);
        let hits = body["results"].as_array().expect("response should carry a results array");
        assert_eq!(hits.len(), 1, "alice must see only the commit in the repo she can read, got {body}");
        assert_eq!(hits[0]["repo_id"], serde_json::json!(readable_repo_id.as_uuid()));
        assert_eq!(body["has_more"], false, "one real result under the default limit must not report a further page");
    }

    // ------------------------------------------------------------------
    // NF-35 — code search over file content.
    // ------------------------------------------------------------------

    /// The real end-to-end proof of this task's own DoD line ("incremental
    /// indexing off each push's own diff, not a full-tree walk") and its
    /// exclusion policy, driven by two real git pushes (`code_search_indexer::index`
    /// called directly against each push's own real `diff_tree`, skipping
    /// only the Kafka delivery hop — the `RepositoryUpdated` production/
    /// delivery mechanism itself is already proven elsewhere, e.g.
    /// `indexer.rs`'s own tests).
    ///
    /// Push 1 (branch creation, `old` = the all-zero oid) exercises the
    /// `git::EMPTY_TREE_OID` cold-start path: a real, indexable source
    /// file alongside a binary (by extension), a vendored path, and an
    /// over-the-ceiling file, proving all three exclusion axes for real,
    /// not just against `code_search_indexer::excluded_from_code_search`
    /// in isolation.
    ///
    /// Push 2 adds one new file and leaves the first push's own file
    /// completely untouched, then re-searches for the first push's own
    /// unique term and asserts **exactly one** hit, not two — the
    /// decisive proof that `diff_tree(push1_oid, push2_oid)` reported only
    /// the genuinely new file, so the unchanged file was never re-read or
    /// re-indexed as a side effect of the second push. A full-tree walk on
    /// every push would have silently re-added it, and this assertion
    /// would fail exactly the way a full-tree-walk regression should.
    #[tokio::test]
    async fn code_search_indexer_indexes_a_pushs_own_diff_not_a_full_tree_walk_and_respects_the_exclusion_policy() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let (repo_id, bare_repo_path) = create_test_repo(&state, &format!("codesearch-{}", Uuid::new_v4().simple())).await;
        let bare = bare_repo_path.to_str().unwrap();

        let work = tempfile::tempdir().unwrap();
        let w = work.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;

        let term_a = format!("uniqueTermAuthXXXX{}", &Uuid::new_v4().simple().to_string()[..8]);
        let term_binary = format!("uniqueTermBinaryXXXX{}", &Uuid::new_v4().simple().to_string()[..8]);
        let term_vendored = format!("uniqueTermVendoredXXXX{}", &Uuid::new_v4().simple().to_string()[..8]);
        let term_huge = format!("uniqueTermHugeXXXX{}", &Uuid::new_v4().simple().to_string()[..8]);
        let term_b = format!("uniqueTermSecondPushXXXX{}", &Uuid::new_v4().simple().to_string()[..8]);

        std::fs::create_dir_all(std::path::Path::new(w).join("src")).unwrap();
        std::fs::write(std::path::Path::new(w).join("src").join("auth.rs"), format!("fn authenticate() {{ /* {term_a} */ }}\n")).unwrap();
        std::fs::write(std::path::Path::new(w).join("logo.png"), format!("PNG marker {term_binary}\n")).unwrap();
        std::fs::create_dir_all(std::path::Path::new(w).join("node_modules").join("dep")).unwrap();
        std::fs::write(std::path::Path::new(w).join("node_modules").join("dep").join("index.js"), format!("// {term_vendored}\n")).unwrap();
        // Over the real 512 KiB ceiling.
        let huge_content = format!("// {term_huge}\n{}\n", "x".repeat(600_000));
        std::fs::write(std::path::Path::new(w).join("huge.rs"), huge_content).unwrap();

        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "c1"], w).await;
        run_git(&["push", bare, "main"], w).await;
        let c1 = rev_parse(w, "main").await;

        let push1_event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/main".to_string(), old: "0".repeat(40), new: c1.clone() };
        let outcome = code_search_indexer::index(state.git_backend.as_ref(), &state.file_content_index, 8 * 1024 * 1024, &serde_json::to_vec(&push1_event).unwrap()).await;
        assert!(matches!(outcome, dlq::HandlerOutcome::Handled), "expected Handled, got {outcome:?}");

        let search_for = |term: &str| state.file_content_index.search(term, Some(repo_id), 10).unwrap();
        assert_eq!(search_for(&term_a).len(), 1, "the real, indexable source file must be found");
        assert_eq!(search_for(&term_binary).len(), 0, "a binary extension must be excluded even though its content is valid UTF-8 text");
        assert_eq!(search_for(&term_vendored).len(), 0, "a file under node_modules/ must be excluded");
        assert_eq!(search_for(&term_huge).len(), 0, "a file over the size ceiling must be excluded");

        // Push 2: one new file, `src/auth.rs` from push 1 left untouched.
        std::fs::write(std::path::Path::new(w).join("src").join("new_file.rs"), format!("fn helper() {{ /* {term_b} */ }}\n")).unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "c2"], w).await;
        run_git(&["push", bare, "main"], w).await;
        let c2 = rev_parse(w, "main").await;

        let push2_event = RepositoryUpdated { repo: repo_id.as_uuid().to_string(), r#ref: "refs/heads/main".to_string(), old: c1, new: c2 };
        let outcome = code_search_indexer::index(state.git_backend.as_ref(), &state.file_content_index, 8 * 1024 * 1024, &serde_json::to_vec(&push2_event).unwrap()).await;
        assert!(matches!(outcome, dlq::HandlerOutcome::Handled), "expected Handled, got {outcome:?}");

        assert_eq!(search_for(&term_b).len(), 1, "the new file added in push 2 must be found");
        assert_eq!(search_for(&term_a).len(), 1, "push 2's own diff must not have re-indexed push 1's unchanged file a second time -- a full-tree walk would have");
    }

    /// The cold-start backfill: a repository with real content that
    /// existed *before* the backfill ever ran (simulating a node booting
    /// against pre-existing history, not merely receiving a live push)
    /// must have that content indexed and searchable afterward.
    #[tokio::test]
    async fn code_search_backfill_indexes_every_existing_repositorys_current_file_tree() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let (repo_id, bare_repo_path) = create_test_repo(&state, &format!("codesearch-backfill-{}", Uuid::new_v4().simple())).await;
        let bare = bare_repo_path.to_str().unwrap();

        let work = tempfile::tempdir().unwrap();
        let w = work.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;

        let term = format!("uniqueTermBackfillXXXX{}", &Uuid::new_v4().simple().to_string()[..8]);
        std::fs::write(std::path::Path::new(w).join("pre_existing.rs"), format!("// {term}\n")).unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "pre-existing content, never delivered through the consumer"], w).await;
        run_git(&["push", bare, "main"], w).await;

        // Nothing indexed yet -- this repo's content predates the backfill.
        assert!(state.file_content_index.search(&term, Some(repo_id), 10).unwrap().is_empty());

        let indexed = code_search_indexer::backfill_all_repositories(state.metadata.clone(), state.git_backend.clone(), state.file_content_index.clone(), 8 * 1024 * 1024).await;
        assert!(indexed >= 1, "expected the backfill to index at least the one real file just pushed, got {indexed}");

        let hits = state.file_content_index.search(&term, Some(repo_id), 10).unwrap();
        assert_eq!(hits.len(), 1, "the backfill must have indexed this repository's pre-existing content");
        assert_eq!(hits[0].path, "pre_existing.rs");
    }

    /// The real regression risk of batching by accumulated byte size
    /// (the OOM-blocker fix, `tasks/impr_and_errors.md`): a file must
    /// never go missing at a batch boundary. A tiny `batch_bytes` forces
    /// `index_files_in_batches` to flush several times over one
    /// repository's tree, each flush a real, separate
    /// `FileContentIndex::index_files` call (its own `commit`+`reload`) —
    /// every file pushed must still be searchable afterward, regardless
    /// of which batch it landed in.
    #[tokio::test]
    async fn code_search_backfill_with_a_tiny_batch_size_still_indexes_every_file_across_several_flushes() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let (repo_id, bare_repo_path) = create_test_repo(&state, &format!("codesearch-tinybatch-{}", Uuid::new_v4().simple())).await;
        let bare = bare_repo_path.to_str().unwrap();

        let work = tempfile::tempdir().unwrap();
        let w = work.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;

        let marker = format!("tinyBatchMarkerXXXX{}", &Uuid::new_v4().simple().to_string()[..8]);
        const NUM_FILES: usize = 10;
        for i in 0..NUM_FILES {
            std::fs::write(std::path::Path::new(w).join(format!("f{i}.rs")), format!("// {marker} file {i}\n")).unwrap();
        }
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "several small files, to be indexed across several tiny-batch flushes"], w).await;
        run_git(&["push", bare, "main"], w).await;

        // Small enough that any two of these ~30-byte files already cross
        // it -- a real multi-flush backfill, not a single-batch one in
        // disguise.
        const TINY_BATCH_BYTES: usize = 40;
        let indexed = code_search_indexer::backfill_all_repositories(state.metadata.clone(), state.git_backend.clone(), state.file_content_index.clone(), TINY_BATCH_BYTES).await;
        assert_eq!(indexed, NUM_FILES, "expected every one of the {NUM_FILES} files to be indexed across several flushes, got {indexed}");

        let hits = state.file_content_index.search(&marker, Some(repo_id), NUM_FILES + 5).unwrap();
        assert_eq!(hits.len(), NUM_FILES, "every file must be searchable after a multi-flush backfill, not just the ones in the last batch: {hits:?}");
        let mut found_paths: Vec<&str> = hits.iter().map(|h| h.path.as_str()).collect();
        found_paths.sort_unstable();
        let mut expected_paths: Vec<String> = (0..NUM_FILES).map(|i| format!("f{i}.rs")).collect();
        expected_paths.sort_unstable();
        assert_eq!(found_paths, expected_paths, "no file should be dropped or duplicated at a batch boundary");
    }

    /// NF-37's own consumer-side proof: `search_indexer::delete`/
    /// `code_search_indexer::delete`, called directly with a synthetic
    /// `RepositoryDeleted` payload (skipping the Kafka hop, the same
    /// pattern `code_search_indexer::index`'s own real end-to-end test
    /// already established) — both real tantivy indexes actually lose
    /// that repository's documents, and a sibling repository's
    /// identically-worded content survives untouched.
    #[tokio::test]
    async fn repository_deleted_handlers_remove_that_repos_own_documents_from_both_search_indexes() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;

        let repo_a = RepoId::generate();
        let repo_b = RepoId::generate();
        let marker = format!("uniqueTermDeleteXXXX{}", &Uuid::new_v4().simple().to_string()[..8]);
        state
            .search_index
            .index_commits(&[
                search::IndexedCommit { repo_id: repo_a, sha: "a".repeat(40), message: marker.clone(), author_name: "A".to_string(), author_email: "a@example.com".to_string(), author_time: chrono::Utc::now() },
                search::IndexedCommit { repo_id: repo_b, sha: "b".repeat(40), message: marker.clone(), author_name: "B".to_string(), author_email: "b@example.com".to_string(), author_time: chrono::Utc::now() },
            ])
            .unwrap();
        state
            .file_content_index
            .index_files(vec![
                search::IndexedFile { repo_id: repo_a, path: "a.rs".to_string(), blob_oid: "a1".to_string(), content: marker.clone() },
                search::IndexedFile { repo_id: repo_b, path: "b.rs".to_string(), blob_oid: "b1".to_string(), content: marker.clone() },
            ])
            .unwrap();
        assert_eq!(state.search_index.search(&marker, None, 10).unwrap().len(), 2);
        assert_eq!(state.file_content_index.search(&marker, None, 10).unwrap().len(), 2);

        let event = events::RepositoryDeleted { repo: repo_a.as_uuid().to_string() };
        let payload = serde_json::to_vec(&event).unwrap();
        assert!(matches!(search_indexer::delete(&state.search_index, &payload), dlq::HandlerOutcome::Handled));
        assert!(matches!(code_search_indexer::delete(&state.file_content_index, &payload), dlq::HandlerOutcome::Handled));

        let remaining_commits = state.search_index.search(&marker, None, 10).unwrap();
        assert_eq!(remaining_commits.len(), 1, "only repo_a's commit should be gone, got {remaining_commits:?}");
        assert_eq!(remaining_commits[0].repo_id, repo_b);

        let remaining_files = state.file_content_index.search(&marker, None, 10).unwrap();
        assert_eq!(remaining_files.len(), 1, "only repo_a's file should be gone, got {remaining_files:?}");
        assert_eq!(remaining_files[0].repo_id, repo_b);
    }

    /// `GET /search/code` — `search_commits_route_requires_auth_and_hides_repos_the_caller_cannot_read`'s
    /// exact sibling test, same structure, proving the identical
    /// unauthenticated-401 and per-hit-ACL-recheck behavior for file
    /// content.
    #[tokio::test]
    async fn search_code_route_requires_auth_and_hides_repos_the_caller_cannot_read() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let (readable_org, _bare_repo_path, _address) = create_test_repo_in_new_org(&state).await;
        bind_and_invalidate(&state, readable_org, "alice", metadata::Role::Reader, metadata::Effect::Allow).await;
        let readable_repo_id = RepoId::generate();
        state.git_backend.create_repo(readable_repo_id).await.unwrap();
        state
            .metadata
            .create_repository(readable_repo_id, common::RepoPath::new(format!("readable-code-{}", Uuid::new_v4().simple())).unwrap(), Some(readable_org.as_uuid()), "/tmp/unused")
            .await
            .unwrap();

        let unreadable_org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(unreadable_org_id, None, "Other Org", common::OrgSlug::new(format!("other_code_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        let unreadable_repo_id = RepoId::generate();
        state.git_backend.create_repo(unreadable_repo_id).await.unwrap();
        state
            .metadata
            .create_repository(unreadable_repo_id, common::RepoPath::new(format!("unreadable-code-{}", Uuid::new_v4().simple())).unwrap(), Some(unreadable_org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();

        let unique_term = format!("xyzzycodeacl{}", &Uuid::new_v4().simple().to_string()[..10]);
        state
            .file_content_index
            .index_files(vec![
                search::IndexedFile { repo_id: readable_repo_id, path: "a.rs".to_string(), blob_oid: "a".repeat(40), content: format!("{unique_term} in a repo alice can read") },
                search::IndexedFile { repo_id: unreadable_repo_id, path: "b.rs".to_string(), blob_oid: "b".repeat(40), content: format!("{unique_term} in a repo alice cannot read") },
            ])
            .unwrap();

        let app = build_app(state);

        let (status, _) = get_json_as(&app, None, &format!("/search/code?q={unique_term}")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "no credential at all must be refused");

        let alice = authenticated_as(&pool, "alice").await;
        let (status, body) = get_json_as(&app, Some(&alice), &format!("/search/code?q={unique_term}")).await;
        assert_eq!(status, StatusCode::OK);
        let hits = body["results"].as_array().expect("response should carry a results array");
        assert_eq!(hits.len(), 1, "alice must see only the file in the repo she can read, got {body}");
        assert_eq!(hits[0]["repo_id"], serde_json::json!(readable_repo_id.as_uuid()));
        assert_eq!(body["has_more"], false, "one real result under the default limit must not report a further page");
    }

    /// A real user request ("all long outputs need paging"): `GET
    /// /search/code?limit=&offset=` must produce real, non-overlapping
    /// pages -- not just a non-empty `results` array. Indexes more files
    /// than one page holds, walks every page via `offset`, and asserts
    /// the *exact* set of paths seen across all pages matches the exact
    /// set indexed, with no duplicate and no gap -- the same
    /// "exact expected set, not just non-emptiness" discipline this
    /// codebase's other relevance suites already hold themselves to.
    #[tokio::test]
    async fn search_code_pagination_walks_every_result_exactly_once_across_pages() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let (readable_org, _bare_repo_path, _address) = create_test_repo_in_new_org(&state).await;
        bind_and_invalidate(&state, readable_org, "alice", metadata::Role::Reader, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("paged-{}", Uuid::new_v4().simple())).unwrap(), Some(readable_org.as_uuid()), "/tmp/unused")
            .await
            .unwrap();

        let unique_term = format!("xyzzypage{}", &Uuid::new_v4().simple().to_string()[..10]);
        let expected_paths: Vec<String> = (0..7).map(|i| format!("f{i}.rs")).collect();
        let files: Vec<search::IndexedFile> = expected_paths
            .iter()
            .map(|path| search::IndexedFile { repo_id, path: path.clone(), blob_oid: Uuid::new_v4().simple().to_string(), content: format!("{unique_term} in {path}") })
            .collect();
        state.file_content_index.index_files(files).unwrap();

        let app = build_app(state);
        let alice = authenticated_as(&pool, "alice").await;

        let mut seen_paths: Vec<String> = Vec::new();
        let mut offset = 0usize;
        let page_size = 3usize;
        loop {
            let (status, body) = get_json_as(&app, Some(&alice), &format!("/search/code?q={unique_term}&limit={page_size}&offset={offset}")).await;
            assert_eq!(status, StatusCode::OK);
            let page = body["results"].as_array().expect("response should carry a results array");
            assert!(page.len() <= page_size, "a page must never exceed the requested limit, got {}", page.len());
            for hit in page {
                seen_paths.push(hit["path"].as_str().unwrap().to_string());
            }
            let has_more = body["has_more"].as_bool().unwrap();
            if !has_more {
                break;
            }
            offset += page.len();
            assert!(offset <= expected_paths.len(), "walked past the real result count without has_more ever going false, seen so far: {seen_paths:?}");
        }

        seen_paths.sort();
        let mut expected_sorted = expected_paths.clone();
        expected_sorted.sort();
        assert_eq!(seen_paths, expected_sorted, "paging through every offset must see the exact indexed set exactly once, no duplicate, no gap");
    }

    // ------------------------------------------------------------------
    // UI-1a — repo list, tree, and blob browse REST API.
    // ------------------------------------------------------------------

    /// `GET /repos` must return only repositories the caller may `Read`
    /// — the second real adopter of the "ACL-filter at the query
    /// boundary" shape `search_api::search_commits` (P3-5) established.
    #[tokio::test]
    async fn list_repos_returns_only_repositories_the_caller_can_read() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let readable_org = common::OrgId::generate();
        state
            .organizations
            .create_organization(readable_org, None, "Readable Org", common::OrgSlug::new(format!("readable_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, readable_org, "alice", metadata::Role::Reader, metadata::Effect::Allow).await;
        let readable_repo_id = RepoId::generate();
        state.git_backend.create_repo(readable_repo_id).await.unwrap();
        state
            .metadata
            .create_repository(readable_repo_id, common::RepoPath::new(format!("readable-{}", Uuid::new_v4().simple())).unwrap(), Some(readable_org.as_uuid()), "/tmp/unused")
            .await
            .unwrap();

        let unreadable_org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(unreadable_org_id, None, "Other Org", common::OrgSlug::new(format!("other_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        let unreadable_repo_id = RepoId::generate();
        state.git_backend.create_repo(unreadable_repo_id).await.unwrap();
        state
            .metadata
            .create_repository(unreadable_repo_id, common::RepoPath::new(format!("unreadable-{}", Uuid::new_v4().simple())).unwrap(), Some(unreadable_org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();

        let app = build_app(state);
        let alice = authenticated_as(&pool, "alice").await;

        let (status, body) = get_json_as(&app, Some(&alice), "/repos").await;
        assert_eq!(status, StatusCode::OK);
        let repo_ids: Vec<String> = body.as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap().to_string()).collect();
        assert!(repo_ids.contains(&readable_repo_id.as_uuid().to_string()), "alice must see the repo she can read, got {body}");
        assert!(!repo_ids.contains(&unreadable_repo_id.as_uuid().to_string()), "alice must not see a repo she cannot read, got {body}");

        let (unauth_status, _) = get_json_as(&app, None, "/repos").await;
        assert_eq!(unauth_status, StatusCode::UNAUTHORIZED);
    }

    /// UI: `GET /repos`'s own `updated_at` must be the real last-*activity*
    /// time (`MetadataRepository::last_activity_at`'s own doc: the newest
    /// `ref.updated_at`, a real push landing) — not `created_at`, which
    /// never moves again once a repo exists. Found live: the repo list
    /// had no way to tell "pushed to five minutes ago" from "created a
    /// year ago and never touched since," which is exactly the freshness
    /// signal a real operator needs to scan a large repo list by eye.
    #[tokio::test]
    async fn list_repos_reports_real_last_activity_not_just_creation_time() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let alice = authenticated_as(&pool, "alice").await;
        let app = build_app(state);

        let suffix = Uuid::new_v4().simple().to_string();
        let (status, active_repo) =
            post_json_as(&app, Some(&alice), "/repos", serde_json::json!({ "path": format!("active-{suffix}") })).await;
        assert_eq!(status, StatusCode::CREATED, "{active_repo}");
        let active_id = active_repo["id"].as_str().unwrap().to_string();
        let created_at: chrono::DateTime<chrono::Utc> = active_repo["updated_at"].as_str().unwrap().parse().unwrap();

        let (status, untouched_repo) =
            post_json_as(&app, Some(&alice), "/repos", serde_json::json!({ "path": format!("untouched-{suffix}") })).await;
        assert_eq!(status, StatusCode::CREATED, "{untouched_repo}");
        let untouched_id = untouched_repo["id"].as_str().unwrap().to_string();

        // A real ref row, well after both repos' own creation time --
        // this test's own boundary is the REST layer, so the ref update
        // is inserted directly rather than driving a real git push
        // (`list_repos_returns_only_repositories_the_caller_can_read`'s
        // own sibling tests already cover the push -> REF pipeline
        // itself at the `refs.rs` layer).
        let ref_time = created_at + chrono::Duration::hours(1);
        sqlx::query("INSERT INTO ref (repo_id, name, target_oid, updated_at) VALUES ($1, 'refs/heads/main', $2, $3)")
            .bind(uuid::Uuid::parse_str(&active_id).unwrap())
            .bind("a".repeat(40))
            .bind(ref_time)
            .execute(&pool)
            .await
            .unwrap();

        let (status, repos) = get_json_as(&app, Some(&alice), "/repos").await;
        assert_eq!(status, StatusCode::OK);
        let repos = repos.as_array().unwrap();
        let active = repos.iter().find(|r| r["id"] == active_id).expect("the active repo must be listed");
        let untouched = repos.iter().find(|r| r["id"] == untouched_id).expect("the untouched repo must be listed");

        let active_updated_at: chrono::DateTime<chrono::Utc> = active["updated_at"].as_str().unwrap().parse().unwrap();
        assert!(
            (active_updated_at - ref_time).num_milliseconds().abs() < 1000,
            "the actively-pushed repo's updated_at must reflect the real ref update time, got {active_updated_at}, expected close to {ref_time}"
        );

        let untouched_updated_at: chrono::DateTime<chrono::Utc> = untouched["updated_at"].as_str().unwrap().parse().unwrap();
        assert!(
            untouched_updated_at < ref_time,
            "a repo with no real ref activity must not report the other repo's ref time"
        );
        assert!(
            active_updated_at > untouched_updated_at,
            "the actively-pushed repo must sort as more recently updated than the untouched one"
        );
    }

    // ------------------------------------------------------------------
    // 7A — Agent Gateway (MCP server, `crates/agentgw`).
    // ------------------------------------------------------------------

    /// Sends one real MCP `initialize` POST to `/mcp` and returns the
    /// `Mcp-Session-Id` the server assigns — every subsequent call in a
    /// session must carry it back, the same handshake a real MCP client
    /// (not just this test) has to do first.
    async fn mcp_initialize(app: &Router) -> String {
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
    async fn mcp_call_tool(app: &Router, session_id: &str, auth: Option<&str>, tool: &str, arguments: serde_json::Value) -> serde_json::Value {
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

    /// The real point of 7A: an MCP tool call is authenticated (a PAT
    /// Bearer token, resolved through the exact same `auth::pat` every
    /// other HTTPS caller uses) and ACL-filtered per repository through
    /// the real `Authorizer` — not a second, weaker check. Mirrors
    /// `list_repos_returns_only_repositories_the_caller_can_read`'s own
    /// fixture shape, driven through the MCP protocol instead of the
    /// plain REST route, proving the two enforce the identical policy.
    #[tokio::test]
    async fn mcp_list_repositories_tool_is_authenticated_and_acl_filtered() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let readable_org = common::OrgId::generate();
        state
            .organizations
            .create_organization(readable_org, None, "Readable Org", common::OrgSlug::new(format!("mcp_readable_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, readable_org, "mcp-agent", metadata::Role::Reader, metadata::Effect::Allow).await;
        let readable_repo_id = RepoId::generate();
        state.git_backend.create_repo(readable_repo_id).await.unwrap();
        state
            .metadata
            .create_repository(readable_repo_id, common::RepoPath::new(format!("mcp-readable-{}", Uuid::new_v4().simple())).unwrap(), Some(readable_org.as_uuid()), "/tmp/unused")
            .await
            .unwrap();

        let unreadable_org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(unreadable_org_id, None, "MCP Other Org", common::OrgSlug::new(format!("mcp_other_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        let unreadable_repo_id = RepoId::generate();
        state.git_backend.create_repo(unreadable_repo_id).await.unwrap();
        state
            .metadata
            .create_repository(unreadable_repo_id, common::RepoPath::new(format!("mcp-unreadable-{}", Uuid::new_v4().simple())).unwrap(), Some(unreadable_org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();

        let agent_token = auth::pat::create_agent(&pool, "mcp-agent", "test agent token", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);

        let app = build_app(state);

        // No Authorization header at all -- the tool call must fail at
        // the JSON-RPC level (isError, or a top-level error), never
        // silently return an unfiltered (or empty-but-200) result.
        let session_id = mcp_initialize(&app).await;
        let unauthenticated = mcp_call_tool(&app, &session_id, None, "list_repositories", serde_json::json!({})).await;
        let unauthenticated_is_error =
            unauthenticated["error"].is_object() || unauthenticated["result"]["isError"] == serde_json::json!(true);
        assert!(unauthenticated_is_error, "an unauthenticated MCP tool call must be rejected, got {unauthenticated}");

        // With a real agent PAT: only the repo `mcp-agent` can actually
        // read comes back, exactly matching the REST route's own ACL
        // filtering -- the two are meant to enforce the identical policy.
        let session_id = mcp_initialize(&app).await;
        let authenticated = mcp_call_tool(&app, &session_id, Some(&bearer), "list_repositories", serde_json::json!({})).await;
        let structured = &authenticated["result"]["structuredContent"];
        let repo_ids: Vec<String> =
            structured["repositories"].as_array().unwrap_or_else(|| panic!("expected a repositories array, got {authenticated}")).iter().map(|r| r["id"].as_str().unwrap().to_string()).collect();
        assert!(repo_ids.contains(&readable_repo_id.as_uuid().to_string()), "the agent must see the repo it can read, got {authenticated}");
        assert!(!repo_ids.contains(&unreadable_repo_id.as_uuid().to_string()), "the agent must not see a repo it cannot read, got {authenticated}");
    }

    /// The second MCP slice (2026-08-15): `list_repositories` alone can't
    /// "work with the code," only enumerate repo names -- `get_repo_tree`/
    /// `get_file_content` are the tools that actually close that gap.
    /// Same ACL shape as the tool above (an agent PAT with `Read` on one
    /// repo, none on another), but this time proving it against real,
    /// pushed git content rather than just metadata rows.
    #[tokio::test]
    async fn mcp_repo_browse_tools_read_real_content_and_stay_acl_filtered() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let readable_org = common::OrgId::generate();
        state
            .organizations
            .create_organization(readable_org, None, "MCP Browse Org", common::OrgSlug::new(format!("mcp_browse_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, readable_org, "mcp-browse-agent", metadata::Role::Reader, metadata::Effect::Allow).await;
        let readable_repo_id = RepoId::generate();
        state.git_backend.create_repo(readable_repo_id).await.unwrap();
        state
            .metadata
            .create_repository(readable_repo_id, common::RepoPath::new(format!("mcp-browse-readable-{}", Uuid::new_v4().simple())).unwrap(), Some(readable_org.as_uuid()), "/tmp/unused")
            .await
            .unwrap();
        seed_bare_repo(&state.storage.repo_dir(readable_repo_id)).await;

        let unreadable_org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(unreadable_org_id, None, "MCP Browse Other Org", common::OrgSlug::new(format!("mcp_browse_other_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        let unreadable_repo_id = RepoId::generate();
        state.git_backend.create_repo(unreadable_repo_id).await.unwrap();
        state
            .metadata
            .create_repository(unreadable_repo_id, common::RepoPath::new(format!("mcp-browse-unreadable-{}", Uuid::new_v4().simple())).unwrap(), Some(unreadable_org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();
        seed_bare_repo(&state.storage.repo_dir(unreadable_repo_id)).await;

        let agent_token = auth::pat::create_agent(&pool, "mcp-browse-agent", "test agent token", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let app = build_app(state);

        // Real content, real tree: `seed_bare_repo` pushes one file,
        // `seed.txt`, containing `"seed\n"`.
        let session_id = mcp_initialize(&app).await;
        let tree = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "get_repo_tree",
            serde_json::json!({ "repo_id": readable_repo_id.as_uuid(), "path": "" }),
        )
        .await;
        let entries = tree["result"]["structuredContent"]["entries"].as_array().unwrap_or_else(|| panic!("expected an entries array, got {tree}"));
        assert!(entries.iter().any(|e| e["name"] == serde_json::json!("seed.txt")), "expected seed.txt in the tree, got {tree}");

        let session_id = mcp_initialize(&app).await;
        let blob = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "get_file_content",
            serde_json::json!({ "repo_id": readable_repo_id.as_uuid(), "path": "seed.txt" }),
        )
        .await;
        assert_eq!(blob["result"]["structuredContent"]["content"], serde_json::json!("seed\n"), "expected the real pushed content, got {blob}");

        // The exact same tool, same agent, against the repo it has no
        // grant on: rejected, not a silently empty/degraded result.
        let session_id = mcp_initialize(&app).await;
        let denied = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "get_repo_tree",
            serde_json::json!({ "repo_id": unreadable_repo_id.as_uuid(), "path": "" }),
        )
        .await;
        let denied_is_error = denied["error"].is_object() || denied["result"]["isError"] == serde_json::json!(true);
        assert!(denied_is_error, "browsing a repo the agent cannot read must be rejected, got {denied}");
    }

    /// The third MCP slice (2026-08-15): `search_commits`, the same
    /// overfetch-then-ACL-filter shape `search_api::search_commits`'s own
    /// `search_commits_route_requires_auth_and_hides_repos_the_caller_cannot_read`
    /// already proves over REST, now proven over MCP -- a hit from a repo
    /// the caller cannot read must never come back, even though tantivy
    /// itself has no concept of the org tree.
    #[tokio::test]
    async fn mcp_search_commits_tool_is_acl_filtered() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let readable_org = common::OrgId::generate();
        state
            .organizations
            .create_organization(readable_org, None, "MCP Search Org", common::OrgSlug::new(format!("mcp_search_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, readable_org, "mcp-search-agent", metadata::Role::Reader, metadata::Effect::Allow).await;
        let readable_repo_id = RepoId::generate();
        state.git_backend.create_repo(readable_repo_id).await.unwrap();
        state
            .metadata
            .create_repository(readable_repo_id, common::RepoPath::new(format!("mcp-search-readable-{}", Uuid::new_v4().simple())).unwrap(), Some(readable_org.as_uuid()), "/tmp/unused")
            .await
            .unwrap();

        let unreadable_org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(unreadable_org_id, None, "MCP Search Other Org", common::OrgSlug::new(format!("mcp_search_other_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        let unreadable_repo_id = RepoId::generate();
        state.git_backend.create_repo(unreadable_repo_id).await.unwrap();
        state
            .metadata
            .create_repository(unreadable_repo_id, common::RepoPath::new(format!("mcp-search-unreadable-{}", Uuid::new_v4().simple())).unwrap(), Some(unreadable_org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();

        // Short on purpose -- tantivy's default tokenizer drops tokens of
        // 40+ characters (same note the REST test's own fixture carries).
        let unique_term = format!("xyzzymcp{}", &Uuid::new_v4().simple().to_string()[..10]);
        state
            .search_index
            .index_commits(&[
                search::IndexedCommit {
                    repo_id: readable_repo_id,
                    sha: "a".repeat(40),
                    message: format!("{unique_term} in a repo the agent can read"),
                    author_name: "Test".to_string(),
                    author_email: "test@example.com".to_string(),
                    author_time: chrono::Utc::now(),
                },
                search::IndexedCommit {
                    repo_id: unreadable_repo_id,
                    sha: "b".repeat(40),
                    message: format!("{unique_term} in a repo the agent cannot read"),
                    author_name: "Test".to_string(),
                    author_email: "test@example.com".to_string(),
                    author_time: chrono::Utc::now(),
                },
            ])
            .unwrap();

        let agent_token = auth::pat::create_agent(&pool, "mcp-search-agent", "test agent token", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let app = build_app(state);

        let session_id = mcp_initialize(&app).await;
        let searched = mcp_call_tool(&app, &session_id, Some(&bearer), "search_commits", serde_json::json!({ "q": unique_term })).await;
        let hits = searched["result"]["structuredContent"]["hits"].as_array().unwrap_or_else(|| panic!("expected a hits array, got {searched}"));
        let repo_ids: Vec<String> = hits.iter().map(|h| h["repo_id"].as_str().unwrap().to_string()).collect();
        assert!(repo_ids.contains(&readable_repo_id.as_uuid().to_string()), "expected the readable repo's hit, got {searched}");
        assert!(!repo_ids.contains(&unreadable_repo_id.as_uuid().to_string()), "a hit from a repo the agent cannot read must never come back, got {searched}");
    }

    /// Phase 7, 7C (2026-08-16): the real point of a semantic index --
    /// two commit messages seeded with a real local embedding model
    /// (`state.embedder`, bypassing `semantic_indexer`'s own Kafka
    /// consumer the same way `mcp_search_commits_tool_is_acl_filtered`
    /// seeds `state.search_index` directly, testing the query side on
    /// its own), and a query about "login" that never says "login" or
    /// "authentication" verbatim in the matching commit's own message
    /// ranks the auth-related commit strictly above the unrelated one --
    /// real vector similarity, not keyword overlap. Also proves
    /// `Action::Read` gating: the identical tool against a repo the
    /// agent cannot read is rejected outright, not silently empty.
    #[tokio::test]
    async fn mcp_semantic_search_commits_tool_ranks_by_real_meaning_and_is_acl_gated() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "MCP Semantic Org", common::OrgSlug::new(format!("mcp_semantic_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "mcp-semantic-agent", metadata::Role::Reader, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("mcp-semantic-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();

        let unreadable_org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(unreadable_org_id, None, "MCP Semantic Other Org", common::OrgSlug::new(format!("mcp_semantic_other_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        let unreadable_repo_id = RepoId::generate();
        state.git_backend.create_repo(unreadable_repo_id).await.unwrap();
        state
            .metadata
            .create_repository(unreadable_repo_id, common::RepoPath::new(format!("mcp-semantic-unreadable-{}", Uuid::new_v4().simple())).unwrap(), Some(unreadable_org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();

        // Real embeddings, real model -- no mocking. Deliberately no
        // shared words with the real query below ("a user cannot sign
        // into their account"), so a hit here can only come from real
        // semantic similarity, never keyword overlap.
        let messages = vec![
            "fix null pointer crash when validating expired session tokens".to_string(),
            "add CSV export option to the monthly billing report".to_string(),
        ];
        let embeddings = state.embedder.embed(&messages).await.unwrap();
        state.vector_index.upsert_commit_embedding(repo_id, "auth-sha", state.embedder.model_id(), &embeddings[0]).await.unwrap();
        state.vector_index.upsert_commit_embedding(repo_id, "billing-sha", state.embedder.model_id(), &embeddings[1]).await.unwrap();

        let agent_token = auth::pat::create_agent(&pool, "mcp-semantic-agent", "test agent token", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let app = build_app(state);

        let session_id = mcp_initialize(&app).await;
        let searched = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "semantic_search_commits",
            serde_json::json!({ "repo_id": repo_id.as_uuid(), "query": "a user cannot sign into their account" }),
        )
        .await;
        let hits = searched["result"]["structuredContent"]["hits"].as_array().unwrap_or_else(|| panic!("expected a hits array, got {searched}"));
        assert_eq!(hits.len(), 2, "got {searched}");
        assert_eq!(hits[0]["sha"], serde_json::json!("auth-sha"), "the session/auth commit must rank first for a login-related query by real meaning, not keyword overlap, got {searched}");
        let first_distance = hits[0]["distance"].as_f64().unwrap();
        let second_distance = hits[1]["distance"].as_f64().unwrap();
        assert!(first_distance < second_distance, "distances must be ascending (closer first), got {searched}");

        // ACL-gated: rejected outright, not a silently empty result.
        let session_id = mcp_initialize(&app).await;
        let denied = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "semantic_search_commits",
            serde_json::json!({ "repo_id": unreadable_repo_id.as_uuid(), "query": "anything" }),
        )
        .await;
        let denied_is_error = denied["error"].is_object() || denied["result"]["isError"] == serde_json::json!(true);
        assert!(denied_is_error, "semantic search against a repo the agent cannot read must be rejected, got {denied}");
    }

    /// Phase 7, 7F (2026-08-16): `validate_proposed_change`, proven
    /// against a real Kubernetes cluster -- not a mock, the same
    /// "real infra, hard-required, `assert!` not silently skipped"
    /// discipline `crates/auth`'s own `key_rotation.rs` already applies
    /// to its Keycloak testcontainer. Needs a reachable cluster
    /// (`KUBECONFIG`/`~/.kube/config`, `kube::Client::try_default`) --
    /// panics with a clear message rather than silently skipping if
    /// none is reachable, so a green `cargo test --workspace` never
    /// means this path went untested.
    ///
    /// **A real networking wrinkle, solved for real rather than faked**:
    /// the ephemeral validation Job's own container clones over the
    /// network, from inside the cluster's own pod network -- `127.0.0.1`
    /// there is the *pod's* loopback, not this test binary's. Resolves
    /// the real node's own `InternalIP` via the Kubernetes API (the
    /// address every pod can actually reach the host at) and binds this
    /// test's own server to `0.0.0.0`, not `127.0.0.1`, so the real Job
    /// can really clone from it.
    #[tokio::test]
    async fn mcp_validate_proposed_change_tool_runs_a_real_isolated_k8s_job_that_checks_out_and_reports_pass() {
        // `kube`'s own rustls-tls path needs a process-wide default
        // `CryptoProvider` installed -- found the hard way (a real
        // panic, not assumed): nothing else in this test binary happens
        // to install one first. `ring`, matching `internal_tls.rs`/
        // `server_tls.rs`'s own already-established choice elsewhere in
        // this crate. `.ok()`: a second call (e.g. from another test in
        // the same binary) returning "already installed" is not an
        // error worth failing on.
        let _ = rustls::crypto::ring::default_provider().install_default();
        let kube_client = kube::Client::try_default().await.unwrap_or_else(|e| {
            panic!(
                "this test needs a reachable Kubernetes cluster (KUBECONFIG / ~/.kube/config): {e}\n\
                 See k8s/dev-stack/README.md for how this project's own dev cluster is stood up."
            )
        });
        let nodes: kube::Api<k8s_openapi::api::core::v1::Node> = kube::Api::all(kube_client);
        let node_list = nodes.list(&kube::api::ListParams::default()).await.expect("failed to list cluster nodes");
        let node_ip = node_list
            .items
            .first()
            .and_then(|n| n.status.as_ref())
            .and_then(|s| s.addresses.as_ref())
            .and_then(|addrs| addrs.iter().find(|a| a.type_ == "InternalIP"))
            .map(|a| a.address.clone())
            .expect("expected at least one node with a real InternalIP");

        let repo_root = tempfile::tempdir().unwrap();
        let hook_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let hook_addr = hook_listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", hook_addr.port())).await;
        let pool = state.db_pool.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "MCP Validate Org", common::OrgSlug::new(format!("mcp_validate_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "mcp-validate-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("mcp-validate-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;

        let agent_token = auth::pat::create_agent(&pool, "mcp-validate-agent", "validate agent", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);

        // Bind on 0.0.0.0, not 127.0.0.1 -- the real Job's own pod
        // reaches this test binary over the real cluster network, at
        // the node's own real IP resolved above.
        let mcp_listener = tokio::net::TcpListener::bind("0.0.0.0:0").await.unwrap();
        let mcp_port = mcp_listener.local_addr().unwrap().port();
        let mut state = state;
        state.git_clone_base_url = format!("http://{node_ip}:{mcp_port}");
        // NF-1: the allowlist defaults to empty (fail-closed) since that
        // task landed -- this test's own real image must be explicitly
        // opted in, same as a real deployment's operator would.
        state.validation_image_allowlist = vec!["docker.io/alpine/git:latest".to_string()];
        let git_backend = state.git_backend.clone();
        let app = build_app(state);
        tokio::spawn(async move {
            axum::serve(mcp_listener, app).await.unwrap();
        });

        let client = reqwest::Client::builder().danger_accept_invalid_certs(true).build().unwrap();
        let init_body = serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "0" } }
        });
        let init_resp = client
            .post(format!("http://127.0.0.1:{mcp_port}/mcp"))
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .json(&init_body)
            .send()
            .await
            .unwrap();
        let session_id = init_resp.headers().get("mcp-session-id").unwrap().to_str().unwrap().to_string();

        let call_body = serde_json::json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {
                "name": "validate_proposed_change",
                "arguments": {
                    "repo_id": repo_id.as_uuid(),
                    "ref": "main",
                    // Real, small image bundling both a shell and git --
                    // the same "clone, then run the caller's own
                    // command" flow any real toolchain image would need.
                    "image": "docker.io/alpine/git:latest",
                    "command": ["cat", "seed.txt"],
                    "timeout_seconds": 120,
                }
            }
        });
        let call_resp = client
            .post(format!("http://127.0.0.1:{mcp_port}/mcp"))
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("mcp-session-id", &session_id)
            .header("authorization", &bearer)
            .json(&call_body)
            .send()
            .await
            .unwrap();
        let body = call_resp.text().await.unwrap();
        let json_line = body.lines().filter_map(|l| l.strip_prefix("data: ")).rfind(|d| !d.is_empty()).expect("expected a real SSE data line");
        let result: serde_json::Value = serde_json::from_str(json_line).unwrap();

        let structured = &result["result"]["structuredContent"];
        assert_eq!(structured["succeeded"], serde_json::json!(true), "expected the real Job to succeed, got {result}");
        assert_eq!(structured["outcome"], serde_json::json!("completed"), "got {result}");
        let logs = structured["logs"].as_str().unwrap_or_else(|| panic!("expected real logs, got {result}"));
        assert!(logs.contains("seed"), "expected the real checked-out seed.txt's own content in the logs, got: {logs}");

        // Found live, 2026-08-16 (the user asked to actually *see* a 7F
        // run and it was invisible everywhere): unlike propose_file_change/
        // open_merge_request/record_decision, this tool already knows its
        // own real outcome synchronously -- it must record it, not leave
        // `outcome` null the way those three genuinely have to.
        let activity_body = serde_json::json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": { "name": "list_agent_activity", "arguments": { "repo_id": repo_id.as_uuid() } }
        });
        let activity_resp = client
            .post(format!("http://127.0.0.1:{mcp_port}/mcp"))
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("mcp-session-id", &session_id)
            .header("authorization", &bearer)
            .json(&activity_body)
            .send()
            .await
            .unwrap();
        let activity_text = activity_resp.text().await.unwrap();
        let activity_line = activity_text.lines().filter_map(|l| l.strip_prefix("data: ")).rfind(|d| !d.is_empty()).expect("expected a real SSE data line");
        let activity: serde_json::Value = serde_json::from_str(activity_line).unwrap();
        let entries = activity["result"]["structuredContent"]["entries"].as_array().unwrap_or_else(|| panic!("expected an entries array, got {activity}"));
        assert_eq!(entries.len(), 1, "expected exactly the one real validate_proposed_change action, got {activity}");
        assert_eq!(entries[0]["action"], serde_json::json!("validate_proposed_change"));
        let refs = git_backend.list_refs(repo_id).await.unwrap();
        let expected_sha = refs.iter().find(|r| r.name == "refs/heads/main").expect("expected a real refs/heads/main").target.to_string();
        assert_eq!(entries[0]["resource_ref"], serde_json::json!(expected_sha), "resource_ref must be the real validated sha, got {activity}");
        assert_eq!(entries[0]["outcome"], serde_json::json!("completed"), "the real outcome must be recorded immediately, not left null, got {activity}");

        // NF-6 (`tasks/new_features_plan.md`): a successful validation
        // must also post a real `mr_status_check` row -- the same one
        // `apps/server::check_runs`'s own REST route writes, so the
        // Merge Gate sees it with zero changes on its own side.
        let (status, conclusion): (String, Option<String>) =
            sqlx::query_as("SELECT status, conclusion FROM mr_status_check WHERE repo_id = $1 AND sha = $2 AND context = 'agent/validate'")
                .bind(repo_id.as_uuid())
                .bind(&expected_sha)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(status, "completed", "a successful validation must post a completed check run");
        assert_eq!(conclusion.as_deref(), Some("success"), "a successful validation must post a success conclusion");
    }

    /// NF-6's own named acceptance test (`tasks/new_features_plan.md`):
    /// a failed sandbox validation must actually block the real Merge
    /// Gate on that sha -- not just post a row nothing reads. Proves the
    /// full real chain: a real failing Job → a real `mr_status_check`
    /// row with `conclusion = failure` → a real `POST .../merge` 409,
    /// with **zero changes to `apps/server::merge_gate`
    /// itself** (`aggregate_check_state`/`evaluate` are pure functions
    /// over whatever rows already exist).
    #[tokio::test]
    async fn a_failed_sandbox_validation_blocks_the_merge_gate_on_that_sha() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let kube_client = kube::Client::try_default().await.unwrap_or_else(|e| {
            panic!(
                "this test needs a reachable Kubernetes cluster (KUBECONFIG / ~/.kube/config): {e}\n\
                 See k8s/dev-stack/README.md for how this project's own dev cluster is stood up."
            )
        });
        let nodes: kube::Api<k8s_openapi::api::core::v1::Node> = kube::Api::all(kube_client);
        let node_list = nodes.list(&kube::api::ListParams::default()).await.expect("failed to list cluster nodes");
        let node_ip = node_list
            .items
            .first()
            .and_then(|n| n.status.as_ref())
            .and_then(|s| s.addresses.as_ref())
            .and_then(|addrs| addrs.iter().find(|a| a.type_ == "InternalIP"))
            .map(|a| a.address.clone())
            .expect("expected at least one node with a real InternalIP");

        let repo_root = tempfile::tempdir().unwrap();
        let hook_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let hook_addr = hook_listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", hook_addr.port())).await;
        let pool = state.db_pool.clone();

        // Org-less repo -- `AllowedUnscoped` is real standing to read
        // *and* write here (this test predates strict mode, a later
        // task), so no explicit role binding is needed for the human
        // REST calls below either.
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("mcp-gate-{}", Uuid::new_v4().simple())).unwrap(), None, "/tmp/unused")
            .await
            .unwrap();
        let bare_repo_path = state.storage.repo_dir(repo_id);
        seed_bare_repo(&bare_repo_path).await;

        // A real, divergent `feature` branch off `main` -- the thing
        // this test will validate (and fail), then try to merge.
        let work_dir = tempfile::tempdir().unwrap();
        let dir = work_dir.path().to_str().unwrap();
        run_git(&["clone", bare_repo_path.to_str().unwrap(), dir], ".").await;
        run_git(&["config", "user.email", "test@example.com"], dir).await;
        run_git(&["config", "user.name", "Test"], dir).await;
        run_git(&["checkout", "-b", "feature"], dir).await;
        std::fs::write(work_dir.path().join("g.txt"), b"new content\n").unwrap();
        run_git(&["add", "g.txt"], dir).await;
        run_git(&["commit", "-m", "feature work"], dir).await;
        run_git(&["push", "origin", "feature"], dir).await;

        let agent_token = auth::pat::create_agent(&pool, "mcp-gate-agent", "validate agent", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let alice = authenticated_as(&pool, "alice").await;

        let mcp_listener = tokio::net::TcpListener::bind("0.0.0.0:0").await.unwrap();
        let mcp_port = mcp_listener.local_addr().unwrap().port();
        let mut state = state;
        state.git_clone_base_url = format!("http://{node_ip}:{mcp_port}");
        state.validation_image_allowlist = vec!["docker.io/alpine/git:latest".to_string()];
        let app = build_app(state);
        tokio::spawn({
            let app = app.clone();
            async move {
                axum::serve(mcp_listener, app).await.unwrap();
            }
        });

        let client = reqwest::Client::builder().danger_accept_invalid_certs(true).build().unwrap();
        let init_resp = client
            .post(format!("http://127.0.0.1:{mcp_port}/mcp"))
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .json(&serde_json::json!({
                "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "0" } }
            }))
            .send()
            .await
            .unwrap();
        let session_id = init_resp.headers().get("mcp-session-id").unwrap().to_str().unwrap().to_string();

        // A real command that fails -- `false` exits 1, so the real Job
        // container fails, `outcome = "job failed"`.
        let call_resp = client
            .post(format!("http://127.0.0.1:{mcp_port}/mcp"))
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("mcp-session-id", &session_id)
            .header("authorization", &bearer)
            .json(&serde_json::json!({
                "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": {
                    "name": "validate_proposed_change",
                    "arguments": {
                        "repo_id": repo_id.as_uuid(), "ref": "feature",
                        "image": "docker.io/alpine/git:latest", "command": ["false"], "timeout_seconds": 120,
                    }
                }
            }))
            .send()
            .await
            .unwrap();
        let body = call_resp.text().await.unwrap();
        let json_line = body.lines().filter_map(|l| l.strip_prefix("data: ")).rfind(|d| !d.is_empty()).expect("expected a real SSE data line");
        let result: serde_json::Value = serde_json::from_str(json_line).unwrap();
        let structured = &result["result"]["structuredContent"];
        assert_eq!(structured["succeeded"], serde_json::json!(false), "the real Job must fail, got {result}");
        assert_eq!(structured["outcome"], serde_json::json!("job failed"), "got {result}");

        let feature_sha = {
            let out = tokio::process::Command::new("git").args(["rev-parse", "refs/heads/feature"]).current_dir(dir).output().await.unwrap();
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        let (status, conclusion): (String, Option<String>) =
            sqlx::query_as("SELECT status, conclusion FROM mr_status_check WHERE repo_id = $1 AND sha = $2 AND context = 'agent/validate'")
                .bind(repo_id.as_uuid())
                .bind(&feature_sha)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(status, "completed");
        assert_eq!(conclusion.as_deref(), Some("failure"), "a failed validation must post a failure conclusion");

        // The real point: the Merge Gate must now refuse this MR, with
        // zero code of its own touched to make that true.
        let (status, created) = post_json_as(
            &app,
            Some(&alice),
            &format!("/repos/{repo_id}/merge-requests"),
            serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature", "target_branch": "main", "title": "Gate-blocked change" }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let mr_id = created["id"].as_str().unwrap();

        let (status, blocked) = post_empty_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/merge")).await;
        assert_eq!(status, StatusCode::CONFLICT, "a merge behind a failing required check must be refused, got {blocked}");
        let reason = blocked.as_str().unwrap_or_default();
        assert!(reason.contains("check is failing"), "the real reason must name the real failing check, got {blocked}");
    }

    /// NF-1 (`tasks/new_features_plan.md`, §1's minimum security fix):
    /// `validate_proposed_change` used to accept *any* caller-supplied
    /// `image` and run it as a real Kubernetes Job behind a bare
    /// `Action::Read` check. Needs no reachable cluster -- the allowlist
    /// is checked, and this call refused, before any Job would ever be
    /// created.
    #[tokio::test]
    async fn mcp_validate_proposed_change_tool_refuses_an_image_outside_the_allowlist() {
        let repo_root = tempfile::tempdir().unwrap();
        let hook_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let hook_addr = hook_listener.local_addr().unwrap();
        let mut state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", hook_addr.port())).await;
        let pool = state.db_pool.clone();
        // Configured, but deliberately does not contain the image this
        // test calls with -- proves a real, non-empty allowlist still
        // refuses an image it doesn't name, not just the empty default.
        state.validation_image_allowlist = vec!["docker.io/library/rust:1.83".to_string()];

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "MCP Validate Allowlist Org", common::OrgSlug::new(format!("mcp_validate_allow_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "mcp-validate-allowlist-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("mcp-validate-allow-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;

        let agent_token = auth::pat::create_agent(&pool, "mcp-validate-allowlist-agent", "test agent token", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let app = build_app(state);

        let session_id = mcp_initialize(&app).await;
        let denied = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "validate_proposed_change",
            serde_json::json!({ "repo_id": repo_id.as_uuid(), "ref": "main", "image": "docker.io/attacker/whatever:latest", "command": ["echo", "hi"] }),
        )
        .await;
        let denied_is_error = denied["error"].is_object() || denied["result"]["isError"] == serde_json::json!(true);
        assert!(denied_is_error, "an image outside the configured allowlist must be refused, got {denied}");
    }

    /// NF-1: `validate_proposed_change` was gated on `Action::Read`, the
    /// same standing a merely-reading principal already has. Bumped to
    /// `Action::Write` -- this is the acceptance test for that bump, and
    /// it must run against an **org-scoped** repository, not an org-less
    /// one, or it would pass even without the fix (`Decision::AllowedUnscoped`
    /// grants `Write` too on an org-less repo).
    #[tokio::test]
    async fn mcp_validate_proposed_change_tool_refuses_a_read_only_principal_on_an_org_scoped_repo() {
        let repo_root = tempfile::tempdir().unwrap();
        let hook_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let hook_addr = hook_listener.local_addr().unwrap();
        let mut state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", hook_addr.port())).await;
        let pool = state.db_pool.clone();
        state.validation_image_allowlist = vec!["docker.io/alpine/git:latest".to_string()];

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "MCP Validate Reader Org", common::OrgSlug::new(format!("mcp_validate_reader_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        // Reader, not Developer -- `Role::Reader` grants `Action::Read`
        // only (`auth::authz`'s own role ladder), so this binding is
        // real standing to *read* the repo, deliberately not enough to
        // run a validation job against it once this task's own fix is
        // in place.
        bind_and_invalidate(&state, org_id, "mcp-validate-reader-agent", metadata::Role::Reader, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("mcp-validate-reader-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;

        let agent_token = auth::pat::create_agent(&pool, "mcp-validate-reader-agent", "test agent token", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let app = build_app(state);

        let session_id = mcp_initialize(&app).await;
        let denied = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "validate_proposed_change",
            serde_json::json!({ "repo_id": repo_id.as_uuid(), "ref": "main", "image": "docker.io/alpine/git:latest", "command": ["echo", "hi"] }),
        )
        .await;
        let denied_is_error = denied["error"].is_object() || denied["result"]["isError"] == serde_json::json!(true);
        assert!(denied_is_error, "a Read-only principal must not be able to run a validation job on an org-scoped repo, got {denied}");
    }

    /// NF-2 (`tasks/new_features_plan.md`): `run_validation_job` used to
    /// create the `ci-jobs` namespace itself if absent -- a real
    /// bypass, found live: any `NetworkPolicy` an operator applied to it
    /// was undone the moment the namespace was deleted and silently
    /// recreated bare on the next call. This proves the fix: a missing
    /// namespace is now a loud, clear error, never a silent recreate.
    /// `#[ignore]`d: deletes and recreates the one real, shared
    /// `ci-jobs` namespace every other `validate_proposed_change` test
    /// in this file also depends on -- running it in parallel with those
    /// (a normal `cargo test --workspace` sweep) would be a real,
    /// disruptive race, not a test artifact. Run in isolation:
    /// `cargo test -p server -- --ignored --test-threads=1
    /// mcp_validate_proposed_change_tool_fails_loudly_when_the_ci_jobs_namespace_is_missing_instead_of_recreating_it`.
    #[tokio::test]
    #[ignore]
    async fn mcp_validate_proposed_change_tool_fails_loudly_when_the_ci_jobs_namespace_is_missing_instead_of_recreating_it() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let kube_client = kube::Client::try_default().await.unwrap_or_else(|e| {
            panic!("this test needs a reachable Kubernetes cluster (KUBECONFIG / ~/.kube/config): {e}")
        });
        let namespaces: kube::Api<k8s_openapi::api::core::v1::Namespace> = kube::Api::all(kube_client);
        if namespaces.get_opt("ci-jobs").await.expect("failed to check the ci-jobs namespace").is_some() {
            namespaces.delete("ci-jobs", &kube::api::DeleteParams::default()).await.expect("failed to delete the ci-jobs namespace for this test's own setup");
            // Real deletion is asynchronous -- poll until it's actually gone
            // rather than assuming the delete call's own return means it is.
            for _ in 0..60 {
                if namespaces.get_opt("ci-jobs").await.expect("failed to poll the ci-jobs namespace").is_none() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
        }

        let repo_root = tempfile::tempdir().unwrap();
        let hook_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let hook_addr = hook_listener.local_addr().unwrap();
        let mut state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", hook_addr.port())).await;
        let pool = state.db_pool.clone();
        state.validation_image_allowlist = vec!["docker.io/alpine/git:latest".to_string()];

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "MCP Validate Namespace Org", common::OrgSlug::new(format!("mcp_validate_ns_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "mcp-validate-ns-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("mcp-validate-ns-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;

        let agent_token = auth::pat::create_agent(&pool, "mcp-validate-ns-agent", "test agent token", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let app = build_app(state);

        let session_id = mcp_initialize(&app).await;
        let denied = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "validate_proposed_change",
            serde_json::json!({ "repo_id": repo_id.as_uuid(), "ref": "main", "image": "docker.io/alpine/git:latest", "command": ["echo", "hi"] }),
        )
        .await;
        let denied_is_error = denied["error"].is_object() || denied["result"]["isError"] == serde_json::json!(true);
        assert!(denied_is_error, "a missing ci-jobs namespace must be a loud error, not a silently-recovered success, got {denied}");
        let error_text = serde_json::to_string(&denied).unwrap();
        assert!(error_text.contains("ci-jobs"), "the error must name the real missing namespace, got {denied}");

        // Real cleanup, not just a courtesy -- restores the one thing
        // every *other* validate_proposed_change test in this file
        // depends on existing, the same namespace+policy manifest a real
        // operator would apply.
        let status = tokio::process::Command::new("kubectl")
            .args(["apply", "-f", concat!(env!("CARGO_MANIFEST_DIR"), "/../../k8s/ci-jobs-networkpolicy.yaml")])
            .status()
            .await
            .expect("failed to run kubectl apply for cleanup");
        assert!(status.success(), "failed to reapply k8s/ci-jobs-networkpolicy.yaml as this test's own cleanup");
    }

    /// The fourth MCP slice, and the Agent Gateway's first write-capable
    /// tool (2026-08-15, same day, "давай продолжать работу"):
    /// `propose_file_change`. Proves the whole structural safety property
    /// its own doc claims -- a real commit lands on a real, brand-new
    /// branch with the real requested content, a `Read`-only agent is
    /// rejected outright (this needs `Write`, matching real `git push`),
    /// and the identical call against a branch name that already exists
    /// (the repo's own default branch) is rejected rather than silently
    /// overwriting it.
    #[tokio::test]
    async fn mcp_propose_file_change_tool_creates_a_real_branch_and_never_overwrites_an_existing_one() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "MCP Propose Org", common::OrgSlug::new(format!("mcp_propose_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "mcp-writer-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org_id, "mcp-reader-agent", metadata::Role::Reader, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("mcp-propose-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;

        let writer_token = auth::pat::create_agent(&pool, "mcp-writer-agent", "writer", None).await.unwrap();
        let writer_bearer = format!("Bearer {}", writer_token.token);
        let reader_token = auth::pat::create_agent(&pool, "mcp-reader-agent", "reader", None).await.unwrap();
        let reader_bearer = format!("Bearer {}", reader_token.token);
        // Kept before `build_app` consumes `state` -- this test's own
        // assertions need to confirm the proposed branch is real *on
        // disk*, not just that the MCP call itself reported success, the
        // same "verify the real backend, not just the response" bar
        // every other real-content test in this file already holds to.
        let git_backend = state.git_backend.clone();
        let app = build_app(state);

        // A Read-only agent cannot even attempt this -- Action::Write is
        // required, the same standing `git push` needs.
        let session_id = mcp_initialize(&app).await;
        let denied = mcp_call_tool(
            &app,
            &session_id,
            Some(&reader_bearer),
            "propose_file_change",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "new_branch": "reader-should-not-be-able-to-do-this",
                "files": [{"path": "proposed.txt", "content": "hello"}], "message": "propose",
                "author_name": "Reader Agent", "author_email": "reader@example.com",
            }),
        )
        .await;
        let denied_is_error = denied["error"].is_object() || denied["result"]["isError"] == serde_json::json!(true);
        assert!(denied_is_error, "a Read-only agent must not be able to propose a change, got {denied}");

        // A real Write-capable agent: the branch, the commit, and the
        // file's real content must all be real afterward.
        let session_id = mcp_initialize(&app).await;
        let proposed = mcp_call_tool(
            &app,
            &session_id,
            Some(&writer_bearer),
            "propose_file_change",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "new_branch": "agent-proposal",
                "files": [{"path": "proposed.txt", "content": "hello from an agent\n"}], "message": "propose a real file change",
                "author_name": "Writer Agent", "author_email": "writer@example.com",
            }),
        )
        .await;
        let structured = &proposed["result"]["structuredContent"];
        assert_eq!(structured["branch"], serde_json::json!("agent-proposal"), "expected the requested branch name back, got {proposed}");
        let commit_sha = structured["commit"].as_str().unwrap_or_else(|| panic!("expected a commit sha, got {proposed}")).to_string();

        let refs = git_backend.list_refs(repo_id).await.unwrap();
        let branch_ref = refs.iter().find(|r| r.name == "refs/heads/agent-proposal").unwrap_or_else(|| panic!("agent-proposal branch should exist on disk, got refs: {refs:?}"));
        assert_eq!(branch_ref.target.to_string(), commit_sha, "the branch should point at the real commit propose_file_change reported");

        // The exact same branch name again: must be rejected, not
        // silently overwritten -- the whole structural point of this
        // tool never touching an existing ref.
        let session_id = mcp_initialize(&app).await;
        let overwrite_attempt = mcp_call_tool(
            &app,
            &session_id,
            Some(&writer_bearer),
            "propose_file_change",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "new_branch": "agent-proposal",
                "files": [{"path": "proposed.txt", "content": "a second, different change\n"}], "message": "try to overwrite",
                "author_name": "Writer Agent", "author_email": "writer@example.com",
            }),
        )
        .await;
        let overwrite_is_error = overwrite_attempt["error"].is_object() || overwrite_attempt["result"]["isError"] == serde_json::json!(true);
        assert!(overwrite_is_error, "proposing onto an already-existing branch name must be rejected, got {overwrite_attempt}");
    }

    /// The fifth MCP slice, same day: `open_merge_request` completes
    /// "propose a change" into "propose a change *and open the MR*,"
    /// `propose_file_change`'s own real branch as the source. Proves the
    /// real structural safety property `is_draft`'s default gives:
    /// a real MR row is created, `is_draft` is `true` by default even
    /// though nobody asked for that explicitly, and the real
    /// `MergeRequestRepository::merge` (the same one the REST merge route
    /// and the Merge Gate itself use) refuses to merge it until a real
    /// `mark_ready` call flips that flag -- not a convention this test
    /// merely trusts, a real rejection it drives.
    #[tokio::test]
    async fn mcp_open_merge_request_tool_defaults_to_an_unmergeable_draft() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "MCP MR Org", common::OrgSlug::new(format!("mcp_mr_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "mcp-mr-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("mcp-mr-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;

        let agent_token = auth::pat::create_agent(&pool, "mcp-mr-agent", "mr agent", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let merge_requests = state.merge_requests.clone();
        let app = build_app(state);

        // Step 1: propose_file_change, exactly the two-call flow this
        // tool's own doc describes.
        let session_id = mcp_initialize(&app).await;
        let proposed = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "propose_file_change",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "new_branch": "agent-mr-proposal",
                "files": [{"path": "proposed.txt", "content": "hello\n"}], "message": "propose",
                "author_name": "MR Agent", "author_email": "mr-agent@example.com",
            }),
        )
        .await;
        assert_eq!(proposed["result"]["structuredContent"]["branch"], serde_json::json!("agent-mr-proposal"), "got {proposed}");

        // Step 2: open_merge_request, no `is_draft` supplied -- must
        // default to `true`, not the REST route's own `false` default.
        let session_id = mcp_initialize(&app).await;
        let opened = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "open_merge_request",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "source_branch": "agent-mr-proposal", "target_branch": "main",
                "title": "An agent-proposed change",
            }),
        )
        .await;
        let structured = &opened["result"]["structuredContent"];
        assert_eq!(structured["is_draft"], serde_json::json!(true), "an agent-opened MR must default to draft, got {opened}");
        let mr_id = uuid::Uuid::parse_str(structured["id"].as_str().unwrap_or_else(|| panic!("expected an mr id, got {opened}"))).unwrap();

        // The real, structural proof: `merge` (the same call the REST
        // route and the Merge Gate itself use) must refuse a draft --
        // a bogus merge_commit_oid is fine here, since the DoD is that
        // this call is rejected *before* it would ever need a real one
        // (the query itself is `WHERE status = 'open' AND is_draft = false`).
        let merge_err = merge_requests.merge_into(mr_id, common::Oid::new("f".repeat(40)).unwrap()).await.unwrap_err();
        assert!(matches!(merge_err, common::Error::Conflict(_)), "a draft MR must be structurally unmergeable, got {merge_err:?}");

        // `mark_ready` genuinely flips the flag the `merge` query itself
        // checks -- proving the refusal above was really about the draft
        // flag, not some other broken thing.
        merge_requests.mark_ready(mr_id).await.unwrap();
        let after_ready = merge_requests.get(mr_id).await.unwrap();
        assert!(!after_ready.is_draft, "mark_ready should have cleared is_draft");
    }

    /// NF-19: a real MCP tool call (`open_merge_request`, over the real
    /// `/mcp` route, real PAT auth, real casbin) lands a real `outbox`
    /// row on `mcp-tool-call` -- not just the generic per-topic
    /// completeness `audit::tests::every_domain_event_topic_produces_an_audit_row`
    /// already covers, but proof `AgentGateway::record_provenance`'s own
    /// new call to `mcp_audit.publish_tool_call` actually fires from a
    /// real tool call, with the right fields.
    #[tokio::test]
    async fn a_real_mcp_tool_call_lands_a_real_outbox_row_on_mcp_tool_call() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "MCP Audit Org", common::OrgSlug::new(format!("mcp_audit_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "mcp-audit-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("mcp-audit-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;

        let agent_token = auth::pat::create_agent(&pool, "mcp-audit-agent", "audit agent", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let app = build_app(state);

        let session_id = mcp_initialize(&app).await;
        mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "propose_file_change",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "new_branch": "audit-proposal",
                "files": [{"path": "audit.txt", "content": "hello\n"}], "message": "propose",
                "author_name": "Audit Agent", "author_email": "audit-agent@example.com",
            }),
        )
        .await;

        let session_id = mcp_initialize(&app).await;
        let opened = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "open_merge_request",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "source_branch": "audit-proposal", "target_branch": "main",
                "title": "An audited agent-proposed change",
            }),
        )
        .await;
        let mr_id = opened["result"]["structuredContent"]["id"].as_str().unwrap_or_else(|| panic!("expected an mr id, got {opened}")).to_string();

        let row: (serde_json::Value,) =
            sqlx::query_as("SELECT payload FROM outbox WHERE topic = 'mcp-tool-call' AND repo_id = $1 AND event_key = $2").bind(repo_id.as_uuid()).bind(&mr_id).fetch_one(&pool).await.unwrap();
        assert_eq!(row.0["tool"], "open_merge_request");
        assert_eq!(row.0["subject"], "mcp-audit-agent");
        assert_eq!(row.0["resource_ref"], mr_id);
        assert_eq!(row.0["repo_id"], repo_id.to_string());
    }

    /// NF-20's own named test: a token scoped to one repo is denied a
    /// tool call against a different repo the underlying subject
    /// genuinely has `Owner` standing on — proven end to end over the
    /// real `/mcp` route, not just at `Authorizer::enforce`'s own unit
    /// level (`crates/auth/tests/authz_matrix.rs`'s
    /// `a_repo_scoped_token_is_denied_a_repo_its_own_subject_is_allowed`
    /// already covers that half).
    #[tokio::test]
    async fn a_repo_scoped_agent_token_is_denied_a_repo_outside_its_scope_over_mcp() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "NF20 Scope Org", common::OrgSlug::new(format!("nf20_scope_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        // Owner at the org -- real, unscoped standing on *both* repos.
        bind_and_invalidate(&state, org_id, "nf20-scoped-agent", metadata::Role::Owner, metadata::Effect::Allow).await;

        let repo_a = RepoId::generate();
        state.git_backend.create_repo(repo_a).await.unwrap();
        state.metadata.create_repository(repo_a, common::RepoPath::new(format!("nf20-a-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_a)).await;

        let repo_b = RepoId::generate();
        state.git_backend.create_repo(repo_b).await.unwrap();
        state.metadata.create_repository(repo_b, common::RepoPath::new(format!("nf20-b-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_b)).await;

        let scoped_token = auth::pat::create_agent_scoped(
            &pool,
            "nf20-scoped-agent",
            "repo-a-only",
            None,
            auth::pat::AgentScope { repo_ids: Some(vec![repo_a]), path_globs: None, tool_allowlist: None },
        )
        .await
        .unwrap();
        let bearer = format!("Bearer {}", scoped_token.token);
        let app = build_app(state);

        let session_id = mcp_initialize(&app).await;
        let allowed = mcp_call_tool(&app, &session_id, Some(&bearer), "get_repo_tree", serde_json::json!({ "repo_id": repo_a.as_uuid(), "path": "" })).await;
        let allowed_is_error = allowed["error"].is_object() || allowed["result"]["isError"] == serde_json::json!(true);
        assert!(!allowed_is_error, "the in-scope repo must still work, got {allowed}");

        let session_id = mcp_initialize(&app).await;
        let denied = mcp_call_tool(&app, &session_id, Some(&bearer), "get_repo_tree", serde_json::json!({ "repo_id": repo_b.as_uuid(), "path": "" })).await;
        let denied_is_error = denied["error"].is_object() || denied["result"]["isError"] == serde_json::json!(true);
        assert!(denied_is_error, "the out-of-scope repo must be denied even though the real subject is Owner there too, got {denied}");
    }

    /// NF-20: a token's `tool_allowlist` is checked independently of the
    /// repo/action decision — a tool absent from the allowlist is denied
    /// even against a repo the token's own `repo_ids` scope (and the
    /// underlying subject) genuinely covers.
    #[tokio::test]
    async fn a_tool_scoped_agent_token_is_denied_a_tool_outside_its_allowlist_over_mcp() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "NF20 Tool Org", common::OrgSlug::new(format!("nf20_tool_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "nf20-tool-agent", metadata::Role::Owner, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("nf20-tool-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;

        let scoped_token = auth::pat::create_agent_scoped(
            &pool,
            "nf20-tool-agent",
            "tree-only",
            None,
            auth::pat::AgentScope { repo_ids: None, path_globs: None, tool_allowlist: Some(vec!["get_repo_tree".to_string()]) },
        )
        .await
        .unwrap();
        let bearer = format!("Bearer {}", scoped_token.token);
        let app = build_app(state);

        let session_id = mcp_initialize(&app).await;
        let allowed = mcp_call_tool(&app, &session_id, Some(&bearer), "get_repo_tree", serde_json::json!({ "repo_id": repo_id.as_uuid(), "path": "" })).await;
        let allowed_is_error = allowed["error"].is_object() || allowed["result"]["isError"] == serde_json::json!(true);
        assert!(!allowed_is_error, "the allowlisted tool must still work, got {allowed}");

        let session_id = mcp_initialize(&app).await;
        let denied = mcp_call_tool(&app, &session_id, Some(&bearer), "get_file_content", serde_json::json!({ "repo_id": repo_id.as_uuid(), "path": "f.txt" })).await;
        let denied_is_error = denied["error"].is_object() || denied["result"]["isError"] == serde_json::json!(true);
        assert!(denied_is_error, "a tool absent from the allowlist must be denied even on an in-scope repo, got {denied}");
    }

    /// NF-20: `POST /pats`'s new scope fields, over real HTTP —
    /// accepted (and genuinely attenuating, over `/mcp`) for `kind:
    /// "agent"`, rejected outright for a human token rather than
    /// silently ignored.
    #[tokio::test]
    async fn post_pats_mints_a_real_scoped_agent_token_and_rejects_scope_on_a_human_one() {
        let token = fetch_test_keycloak_token().await;
        let repo_root = tempfile::tempdir().unwrap();
        let state = build_state(
            repo_root.path(),
            &repo_root.path().join(".search-index"),
            test_support::ephemeral_db_pool().await,
            EventProducer::new_without_ensuring_topic("127.0.0.1:9092").unwrap(),
            "http://127.0.0.1:0".to_string(),
            internal_tls::HookClientPaths::unused(),
            real_test_jwt_verifier().await,
            test_vault_config(),
            test_task_tracker_url(),
        )
        .await;
        let app = build_app(state);
        let bearer = format!("Bearer {token}");
        let repo_id = RepoId::generate();

        let (status, body) =
            post_json_as(&app, Some(&bearer), "/pats", serde_json::json!({ "name": "human-with-scope", "kind": "human", "repo_ids": [repo_id.as_uuid()] })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "a human token must not accept a repo scope, got {body}");

        let (status, created) = post_json_as(
            &app,
            Some(&bearer),
            "/pats",
            serde_json::json!({ "name": "scoped-agent", "kind": "agent", "repo_ids": [repo_id.as_uuid()], "tool_allowlist": ["get_repo_tree"] }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        assert!(created["token"].as_str().unwrap().starts_with("pat_"));

        // UI-16: the scope is real, not write-only -- it must be
        // readable back through `GET /pats`, the same list an "audit
        // surfacing" UI renders, not just visible once at mint time.
        let (status, listed) = get_json_as(&app, Some(&bearer), "/pats").await;
        assert_eq!(status, StatusCode::OK, "{listed}");
        let scoped = listed.as_array().unwrap().iter().find(|p| p["name"] == "scoped-agent").unwrap_or_else(|| panic!("expected the scoped-agent PAT in the list, got {listed}"));
        assert_eq!(scoped["repo_ids"], serde_json::json!([repo_id.as_uuid()]), "{scoped}");
        assert_eq!(scoped["tool_allowlist"], serde_json::json!(["get_repo_tree"]), "{scoped}");
        assert!(scoped["path_globs"].is_null(), "an axis never scoped at create time should read back as null, got {scoped}");
    }

    /// NF-20's own named REST route: `GET /agent-tools` is a real,
    /// macro-maintained enumeration, not a stub -- at least the 14 tools
    /// known to exist at the time this task was written, including one
    /// checked by name so a totally-empty-list regression can't slip by
    /// unnoticed.
    #[tokio::test]
    async fn get_agent_tools_lists_every_real_registered_tool() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let alice = authenticated_as(&state.db_pool, "nf20-tools-alice").await;
        let app = build_app(state);

        let (status, body) = get_json_as(&app, Some(&alice), "/agent-tools").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let tools = body.as_array().unwrap();
        assert!(tools.len() >= 14, "expected at least 14 registered tools, got {}: {body}", tools.len());
        assert!(tools.iter().any(|t| t["name"] == "open_merge_request"), "expected open_merge_request to be listed, got {body}");
    }

    /// NF-26's own named REST route: `GET /users` against the real dev
    /// Keycloak, through the real `platform-server` service account
    /// (`build_state`'s own dev-default `KeycloakAdminClient`) -- `demo`
    /// (`keycloak/realm-export.json`'s seed user) is real, stable content
    /// every environment that imports this realm has.
    #[tokio::test]
    async fn get_users_finds_the_real_seed_user_by_search() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let alice = authenticated_as(&state.db_pool, "nf26-users-alice").await;
        let app = build_app(state);

        let (status, body) = get_json_as(&app, Some(&alice), "/users?search=demo").await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let users = body.as_array().unwrap();
        let demo = users.iter().find(|u| u["username"] == "demo").unwrap_or_else(|| panic!("expected demo among {users:?}"));
        assert_eq!(demo["email"], "demo@platform.dev");
        assert!(demo["sub"].as_str().is_some_and(|s| !s.is_empty()), "expected a real, non-empty sub, got {demo}");
    }

    /// NF-21's own kill-switch: flipping `AppState::mcp_gateway_enabled`
    /// takes effect on the very next tool call, with no restart -- the
    /// same live `Arc<AtomicBool>` `AppState` and the one real `/mcp`
    /// route's `AgentGateway` both hold, proven by flipping it on an
    /// already-built `app` (this test never rebuilds the router).
    #[tokio::test]
    async fn the_mcp_kill_switch_takes_effect_without_a_restart() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let gateway_flag = state.mcp_gateway_enabled.clone();
        let alice_token = auth::pat::create_agent(&state.db_pool, "nf21-kill-switch-alice", "test", None).await.unwrap();
        let alice = format!("Bearer {}", alice_token.token);
        let app = build_app(state);

        let session_id = mcp_initialize(&app).await;
        let before = mcp_call_tool(&app, &session_id, Some(&alice), "list_repositories", serde_json::json!({})).await;
        let before_is_error = before["error"].is_object() || before["result"]["isError"] == serde_json::json!(true);
        assert!(!before_is_error, "the gateway should work before the kill-switch is flipped, got {before}");

        gateway_flag.store(false, std::sync::atomic::Ordering::Relaxed);
        let session_id = mcp_initialize(&app).await;
        let during = mcp_call_tool(&app, &session_id, Some(&alice), "list_repositories", serde_json::json!({})).await;
        let during_is_error = during["error"].is_object() || during["result"]["isError"] == serde_json::json!(true);
        assert!(during_is_error, "a disabled gateway must refuse the very next call, no restart, got {during}");

        gateway_flag.store(true, std::sync::atomic::Ordering::Relaxed);
        let session_id = mcp_initialize(&app).await;
        let after = mcp_call_tool(&app, &session_id, Some(&alice), "list_repositories", serde_json::json!({})).await;
        let after_is_error = after["error"].is_object() || after["result"]["isError"] == serde_json::json!(true);
        assert!(!after_is_error, "re-enabling must also take effect immediately, got {after}");
    }

    /// NF-21's own named test: a per-subject token bucket, real and
    /// enforced -- burst up to the configured capacity succeeds, the
    /// next call from the *same* subject is denied, and a different
    /// subject is entirely unaffected (its own, separate bucket).
    #[tokio::test]
    async fn the_mcp_rate_limit_is_per_subject_and_denies_past_its_burst() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let alice_token = auth::pat::create_agent(&state.db_pool, "nf21-rate-limit-alice", "test", None).await.unwrap();
        let alice = format!("Bearer {}", alice_token.token);
        let bob_token = auth::pat::create_agent(&state.db_pool, "nf21-rate-limit-bob", "test", None).await.unwrap();
        let bob = format!("Bearer {}", bob_token.token);
        let app = build_app(state);

        // 30 (the configured burst) must all succeed for alice.
        for i in 0..30 {
            let session_id = mcp_initialize(&app).await;
            let response = mcp_call_tool(&app, &session_id, Some(&alice), "list_repositories", serde_json::json!({})).await;
            let is_error = response["error"].is_object() || response["result"]["isError"] == serde_json::json!(true);
            assert!(!is_error, "call {i} of 30 should still be within alice's burst, got {response}");
        }
        // The 31st, immediately after, must be denied.
        let session_id = mcp_initialize(&app).await;
        let denied = mcp_call_tool(&app, &session_id, Some(&alice), "list_repositories", serde_json::json!({})).await;
        let denied_is_error = denied["error"].is_object() || denied["result"]["isError"] == serde_json::json!(true);
        assert!(denied_is_error, "the 31st rapid call must be denied, got {denied}");

        // A different subject has its own, untouched bucket.
        let session_id = mcp_initialize(&app).await;
        let bobs_call = mcp_call_tool(&app, &session_id, Some(&bob), "list_repositories", serde_json::json!({})).await;
        let bobs_call_is_error = bobs_call["error"].is_object() || bobs_call["result"]["isError"] == serde_json::json!(true);
        assert!(!bobs_call_is_error, "a different subject's own bucket must be unaffected by alice's, got {bobs_call}");
    }

    /// NF-22: the six new MCP tools (`get_merge_request`, `submit_review`,
    /// `list_mr_reviews`, `get_diff`, `list_comments`, `post_check_run`),
    /// proven together end to end over the real `/mcp` route -- a full
    /// real lifecycle, not six isolated unit calls.
    #[tokio::test]
    async fn nf22_tools_work_end_to_end_over_real_mcp() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let git_backend = state.git_backend.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "NF22 Org", common::OrgSlug::new(format!("nf22_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "nf22-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("nf22-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;

        let agent_token = auth::pat::create_agent(&pool, "nf22-agent", "nf22 agent", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let app = build_app(state);

        // propose_file_change + open_merge_request -- the same two-call
        // flow the NF-19/NF-20 tests already establish.
        let session_id = mcp_initialize(&app).await;
        mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "propose_file_change",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "new_branch": "nf22-feature",
                "files": [{"path": "nf22.txt", "content": "hello from nf22\n"}], "message": "propose",
                "author_name": "NF22 Agent", "author_email": "nf22-agent@example.com",
            }),
        )
        .await;
        let session_id = mcp_initialize(&app).await;
        let opened = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "open_merge_request",
            serde_json::json!({ "repo_id": repo_id.as_uuid(), "source_branch": "nf22-feature", "target_branch": "main", "title": "NF-22 change", "is_draft": false }),
        )
        .await;
        let mr_id = opened["result"]["structuredContent"]["id"].as_str().unwrap_or_else(|| panic!("expected an mr id, got {opened}")).to_string();

        // get_merge_request
        let session_id = mcp_initialize(&app).await;
        let fetched = mcp_call_tool(&app, &session_id, Some(&bearer), "get_merge_request", serde_json::json!({ "repo_id": repo_id.as_uuid(), "mr_id": mr_id })).await;
        let fetched_content = &fetched["result"]["structuredContent"];
        assert_eq!(fetched_content["title"], "NF-22 change", "{fetched}");
        assert_eq!(fetched_content["status"], "open", "{fetched}");
        assert_eq!(fetched_content["is_draft"], false, "{fetched}");

        // submit_review
        let session_id = mcp_initialize(&app).await;
        let reviewed = mcp_call_tool(&app, &session_id, Some(&bearer), "submit_review", serde_json::json!({ "repo_id": repo_id.as_uuid(), "mr_id": mr_id, "state": "approved" })).await;
        let reviewed_content = &reviewed["result"]["structuredContent"];
        assert_eq!(reviewed_content["state"], "approved", "{reviewed}");
        assert_eq!(reviewed_content["reviewer_subject"], "nf22-agent", "{reviewed}");
        // NF-41: this caller authenticated with a real agent PAT
        // (`auth::pat::create_agent` above) -- the review's own
        // `author_kind` must reflect that real token kind, not a default.
        assert_eq!(reviewed_content["author_kind"], "agent", "{reviewed}");

        // list_mr_reviews
        let session_id = mcp_initialize(&app).await;
        let listed_reviews = mcp_call_tool(&app, &session_id, Some(&bearer), "list_mr_reviews", serde_json::json!({ "repo_id": repo_id.as_uuid(), "mr_id": mr_id })).await;
        let reviews = listed_reviews["result"]["structuredContent"]["reviews"].as_array().unwrap_or_else(|| panic!("expected a reviews array, got {listed_reviews}"));
        assert_eq!(reviews.len(), 1, "{listed_reviews}");
        assert_eq!(reviews[0]["state"], "approved", "{listed_reviews}");

        // get_diff -- the real file `propose_file_change` added must show up.
        let session_id = mcp_initialize(&app).await;
        let diff = mcp_call_tool(&app, &session_id, Some(&bearer), "get_diff", serde_json::json!({ "repo_id": repo_id.as_uuid(), "mr_id": mr_id })).await;
        let files = diff["result"]["structuredContent"]["files"].as_array().unwrap_or_else(|| panic!("expected a files array, got {diff}"));
        assert!(files.iter().any(|f| f["path"] == "nf22.txt" && f["kind"] == "added"), "expected nf22.txt to show up as added, got {diff}");

        // list_comments -- empty, then seed one via the real REST route and list again.
        let refs = git_backend.list_refs(repo_id).await.unwrap();
        let main_sha = refs.iter().find(|r| r.name == "refs/heads/main").unwrap().target.to_string();
        let session_id = mcp_initialize(&app).await;
        let empty_comments = mcp_call_tool(&app, &session_id, Some(&bearer), "list_comments", serde_json::json!({ "repo_id": repo_id.as_uuid(), "sha": main_sha })).await;
        assert_eq!(empty_comments["result"]["structuredContent"]["comments"].as_array().unwrap().len(), 0, "{empty_comments}");

        let basic_auth = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", agent_token.token)));
        let (status, _) = post_json_as(&app, Some(&basic_auth), &format!("/repos/{repo_id}/commits/{main_sha}/comments"), serde_json::json!({ "body": "a real nf22 comment" })).await;
        assert_eq!(status, StatusCode::CREATED);
        let session_id = mcp_initialize(&app).await;
        let comments = mcp_call_tool(&app, &session_id, Some(&bearer), "list_comments", serde_json::json!({ "repo_id": repo_id.as_uuid(), "sha": main_sha })).await;
        let comments_array = comments["result"]["structuredContent"]["comments"].as_array().unwrap_or_else(|| panic!("expected a comments array, got {comments}"));
        assert_eq!(comments_array.len(), 1, "{comments}");
        assert_eq!(comments_array[0]["body"], "a real nf22 comment", "{comments}");

        // post_check_run -- requires Write, and rejects `completed` with
        // no conclusion, matching the REST route's own validation.
        let session_id = mcp_initialize(&app).await;
        let rejected =
            mcp_call_tool(&app, &session_id, Some(&bearer), "post_check_run", serde_json::json!({ "repo_id": repo_id.as_uuid(), "sha": main_sha, "context": "ci/nf22", "status": "completed" }))
                .await;
        let rejected_is_error = rejected["error"].is_object() || rejected["result"]["isError"] == serde_json::json!(true);
        assert!(rejected_is_error, "completed with no conclusion must be rejected, got {rejected}");

        let session_id = mcp_initialize(&app).await;
        let posted = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "post_check_run",
            serde_json::json!({ "repo_id": repo_id.as_uuid(), "sha": main_sha, "context": "ci/nf22", "status": "completed", "conclusion": "success" }),
        )
        .await;
        let posted_content = &posted["result"]["structuredContent"];
        assert_eq!(posted_content["context"], "ci/nf22", "{posted}");
        assert_eq!(posted_content["status"], "completed", "{posted}");
        assert_eq!(posted_content["conclusion"], "success", "{posted}");
    }

    /// NF-22's own named reuse requirement: `get_diff` on a **merged** MR
    /// must still show its real, original two tips -- read back off the
    /// recorded merge commit's own parents (`AgentGateway::mr_diff_tips`,
    /// mirroring `apps/server::merge_requests::resolve_mr_diff_tips`) --
    /// not a naive "diff the live branches" that would go stale (or
    /// break outright) the moment the target branch moves again after
    /// the merge.
    #[tokio::test]
    async fn get_diff_on_a_merged_mr_uses_the_real_recorded_merge_commit_tips() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "NF22 Merge Org", common::OrgSlug::new(format!("nf22_merge_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "nf22-merge-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("nf22-merge-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;

        let agent_token = auth::pat::create_agent(&pool, "nf22-merge-agent", "nf22 merge agent", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let basic_auth = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", agent_token.token)));
        let app = build_app(state);

        let session_id = mcp_initialize(&app).await;
        mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "propose_file_change",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "new_branch": "nf22-merge-feature",
                "files": [{"path": "merged.txt", "content": "merged content\n"}], "message": "propose",
                "author_name": "NF22 Merge Agent", "author_email": "nf22-merge-agent@example.com",
            }),
        )
        .await;
        let session_id = mcp_initialize(&app).await;
        let opened = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "open_merge_request",
            serde_json::json!({ "repo_id": repo_id.as_uuid(), "source_branch": "nf22-merge-feature", "target_branch": "main", "title": "NF-22 merge test", "is_draft": false }),
        )
        .await;
        let mr_id = opened["result"]["structuredContent"]["id"].as_str().unwrap_or_else(|| panic!("expected an mr id, got {opened}")).to_string();

        // A real merge, over the real REST route.
        let (status, merged) = post_empty_as(&app, Some(&basic_auth), &format!("/repos/{repo_id}/merge-requests/{mr_id}/merge")).await;
        assert_eq!(status, StatusCode::OK, "{merged}");

        // A further, unrelated push to main -- the whole point of this
        // test: get_diff must not be fooled by main having moved on.
        mcp_call_tool(
            &app,
            &mcp_initialize(&app).await,
            Some(&bearer),
            "propose_file_change",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "new_branch": "nf22-unrelated",
                "files": [{"path": "unrelated.txt", "content": "unrelated\n"}], "message": "unrelated",
                "author_name": "NF22 Merge Agent", "author_email": "nf22-merge-agent@example.com",
            }),
        )
        .await;
        let unrelated_opened = mcp_call_tool(
            &app,
            &mcp_initialize(&app).await,
            Some(&bearer),
            "open_merge_request",
            serde_json::json!({ "repo_id": repo_id.as_uuid(), "source_branch": "nf22-unrelated", "target_branch": "main", "title": "unrelated", "is_draft": false }),
        )
        .await;
        let unrelated_mr_id = unrelated_opened["result"]["structuredContent"]["id"].as_str().unwrap().to_string();
        let (status, _) = post_empty_as(&app, Some(&basic_auth), &format!("/repos/{repo_id}/merge-requests/{unrelated_mr_id}/merge")).await;
        assert_eq!(status, StatusCode::OK);

        // The original, already-merged MR's diff must still show exactly
        // `merged.txt` -- not `unrelated.txt`, and not fail outright.
        let session_id = mcp_initialize(&app).await;
        let diff = mcp_call_tool(&app, &session_id, Some(&bearer), "get_diff", serde_json::json!({ "repo_id": repo_id.as_uuid(), "mr_id": mr_id })).await;
        let files = diff["result"]["structuredContent"]["files"].as_array().unwrap_or_else(|| panic!("expected a files array, got {diff}"));
        assert_eq!(files.len(), 1, "{diff}");
        assert_eq!(files[0]["path"], "merged.txt", "{diff}");
    }

    /// NF-23's own named test: multiple files atomically in **one**
    /// `propose_file_change` call, not one call per file -- a UTF-8
    /// write, a binary write via `content_base64`, an executable-mode
    /// write, and a delete of the repo's own real seed file, all landing
    /// in a single real commit.
    #[tokio::test]
    async fn propose_file_change_commits_a_real_multi_file_batch_atomically() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let git_backend = state.git_backend.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "NF23 Org", common::OrgSlug::new(format!("nf23_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "nf23-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("nf23-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        let bare_path = state.storage.repo_dir(repo_id);
        seed_bare_repo(&bare_path).await;

        let agent_token = auth::pat::create_agent(&pool, "nf23-agent", "nf23 agent", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let app = build_app(state);

        let binary_bytes: &[u8] = &[0u8, 159, 146, 150, 255, 0, 1, 2];
        let binary_b64 = base64::engine::general_purpose::STANDARD.encode(binary_bytes);

        let session_id = mcp_initialize(&app).await;
        let proposed = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "propose_file_change",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "new_branch": "nf23-batch",
                "files": [
                    { "path": "text.txt", "content": "a real text file\n" },
                    { "path": "image.bin", "content_base64": binary_b64 },
                    { "path": "run.sh", "content": "#!/bin/sh\necho hi\n", "mode": "executable" },
                    { "path": "seed.txt", "delete": true },
                ],
                "message": "a real multi-file batch",
                "author_name": "NF23 Agent", "author_email": "nf23-agent@example.com",
            }),
        )
        .await;
        let structured = &proposed["result"]["structuredContent"];
        assert_eq!(structured["branch"], "nf23-batch", "{proposed}");
        let commit_sha = structured["commit"].as_str().unwrap_or_else(|| panic!("expected a commit sha, got {proposed}")).to_string();

        // Real proof, off the real object graph -- not just a
        // structurally-successful response.
        let refs = git_backend.list_refs(repo_id).await.unwrap();
        let branch_tip = refs.iter().find(|r| r.name == "refs/heads/nf23-batch").unwrap().target.to_string();
        assert_eq!(branch_tip, commit_sha, "the branch should really point at the returned commit");

        let ls_tree = tokio::process::Command::new("git").args(["--git-dir", ".", "ls-tree", "-r", &commit_sha]).current_dir(&bare_path).output().await.unwrap();
        let listing = String::from_utf8_lossy(&ls_tree.stdout);
        assert!(listing.contains("text.txt"), "{listing}");
        assert!(listing.contains("image.bin"), "{listing}");
        assert!(listing.contains("100755") && listing.contains("run.sh"), "run.sh should carry the executable mode: {listing}");
        assert!(!listing.contains("seed.txt"), "seed.txt should have been deleted: {listing}");

        let binary_readback = tokio::process::Command::new("git").args(["--git-dir", ".", "show", &format!("{commit_sha}:image.bin")]).current_dir(&bare_path).output().await.unwrap();
        assert_eq!(binary_readback.stdout, binary_bytes, "the binary content should round-trip exactly through content_base64");
    }

    /// NF-24's own named test: a real `.platform/verify.yaml` on the
    /// target branch, naming an image outside `validation_image_allowlist`,
    /// automatically fails the check run -- proven end to end through the
    /// real pipeline this task wires together (a real `POST .../merge-requests`
    /// publishes `merge-request-opened` through the real outbox;
    /// `verify_trigger::spawn_consumer` picks it up; it reads the real
    /// config off the real target tip; `AgentGateway::run_validation`'s
    /// own NF-1 allowlist check refuses it) -- never a fabricated Kafka
    /// message or a directly-called handler function.
    #[tokio::test]
    async fn a_disallowed_image_in_verify_yaml_automatically_fails_the_check_run() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        state.validation_image_allowlist = vec!["docker.io/alpine/git:latest".to_string()];
        let pool = state.db_pool.clone();
        let event_producer = state.event_producer.clone();
        let git_backend = state.git_backend.clone();
        let check_runs = state.check_runs.clone();
        let merge_requests = state.merge_requests.clone();
        let kafka_brokers = "127.0.0.1:9092";

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "NF24 Org", common::OrgSlug::new(format!("nf24_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "nf24-author", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("nf24-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        let bare_path = state.storage.repo_dir(repo_id);
        seed_bare_repo(&bare_path).await;

        // A second, real commit on `main` adding a real
        // `.platform/verify.yaml` naming an image outside the allowlist.
        let work = tempfile::tempdir().unwrap();
        let work_dir = work.path().to_str().unwrap();
        run_git(&["clone", bare_path.to_str().unwrap(), work_dir], "/tmp").await;
        run_git(&["config", "user.email", "test@example.com"], work_dir).await;
        run_git(&["config", "user.name", "Test"], work_dir).await;
        std::fs::create_dir_all(work.path().join(".platform")).unwrap();
        std::fs::write(work.path().join(".platform/verify.yaml"), "image: docker.io/not-on-the-allowlist:latest\ncommand: [\"echo\", \"hi\"]\n").unwrap();
        run_git(&["add", ".platform/verify.yaml"], work_dir).await;
        run_git(&["commit", "-m", "add verify.yaml"], work_dir).await;
        run_git(&["push", "origin", "main"], work_dir).await;

        // A real source branch, one commit ahead of `main`.
        run_git(&["checkout", "-b", "nf24-feature"], work_dir).await;
        std::fs::write(work.path().join("feature.txt"), b"a real proposed change\n").unwrap();
        run_git(&["add", "feature.txt"], work_dir).await;
        run_git(&["commit", "-m", "feature"], work_dir).await;
        run_git(&["push", "origin", "nf24-feature"], work_dir).await;
        let source_sha = rev_parse(work_dir, "nf24-feature").await;

        let author_bearer = authenticated_as(&pool, "nf24-author").await;
        let app = build_app(state.clone());

        // The consumer this task adds -- spawned exactly the way `main()`
        // itself wires it, sharing the same real `AgentGateway`
        // construction (so the same allowlist applies).
        verify_trigger::spawn_consumer(
            kafka_brokers,
            &format!("verify-trigger-test-{}", Uuid::new_v4().simple()),
            git_backend.clone(),
            merge_requests.clone(),
            check_runs.clone(),
            agentgw::AgentGateway::new(
                pool.clone(),
                state.authorizer.clone(),
                state.metadata.clone(),
                git_backend.clone(),
                state.search_index.clone(),
                merge_requests.clone(),
                state.mr_reviews.clone(),
                state.commit_comments.clone(),
                state.code_intel.clone(),
                state.rationale_graph.clone(),
                state.embedder.clone(),
                state.vector_index.clone(),
                state.organizations.clone(),
                state.git_clone_base_url.clone(),
                state.kata_runtime_class.clone(),
                state.task_references.clone(),
                state.task_tracker.clone(),
                state.validation_image_allowlist.clone(),
                check_runs.clone(),
                Arc::new(mcp_audit::KafkaMcpAuditPublisher::new(pool.clone())),
                state.mcp_gateway_enabled.clone(),
            ),
        );

        let (status, created) = post_json_as(
            &app,
            Some(&author_bearer),
            &format!("/repos/{repo_id}/merge-requests"),
            serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "nf24-feature", "target_branch": "main", "title": "NF-24 test", "draft": false }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");

        // The real outbox relay, drained directly (same pattern every
        // other outbox-driven test in this file uses) -- no need to wait
        // out `spawn_relay`'s own poll interval.
        outbox::drain_once(&pool, &event_producer, 100).await.unwrap();

        let sha = common::Oid::new(source_sha).unwrap();
        let deadline = tokio::time::Instant::now() + tokio::time::Duration::from_secs(20);
        let check = loop {
            let runs = check_runs.list_check_runs(repo_id, &sha).await.unwrap();
            if let Some(run) = runs.iter().find(|r| r.context == "agent/validate") {
                break run.clone();
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("verify_trigger never posted an agent/validate check run for the source tip");
            }
            tokio::time::sleep(tokio::time::Duration::from_millis(200)).await;
        };
        assert_eq!(check.status, metadata::CheckStatus::Completed);
        assert_eq!(check.conclusion, Some(metadata::CheckConclusion::Failure));
        assert!(
            check.details["error"].as_str().unwrap_or_default().contains("not on the configured validation image allowlist"),
            "expected the real allowlist-rejection message, got {:?}",
            check.details
        );
    }

    /// NF-24: a draft MR must never trigger automatic verification --
    /// even against a repo whose target branch really does carry a
    /// `.platform/verify.yaml` (if drafts weren't skipped, this exact
    /// fixture would produce a real check run, same as the sibling test
    /// above). A bounded wait, then assert absence: the real, honest
    /// trade-off any "prove nothing happened" test over an async
    /// consumer has to make.
    #[tokio::test]
    async fn a_draft_mr_never_triggers_automatic_verification() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        state.validation_image_allowlist = vec!["docker.io/alpine/git:latest".to_string()];
        let pool = state.db_pool.clone();
        let event_producer = state.event_producer.clone();
        let git_backend = state.git_backend.clone();
        let check_runs = state.check_runs.clone();
        let merge_requests = state.merge_requests.clone();
        let kafka_brokers = "127.0.0.1:9092";

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "NF24 Draft Org", common::OrgSlug::new(format!("nf24_draft_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "nf24-draft-author", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("nf24-draft-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        let bare_path = state.storage.repo_dir(repo_id);
        seed_bare_repo(&bare_path).await;

        let work = tempfile::tempdir().unwrap();
        let work_dir = work.path().to_str().unwrap();
        run_git(&["clone", bare_path.to_str().unwrap(), work_dir], "/tmp").await;
        run_git(&["config", "user.email", "test@example.com"], work_dir).await;
        run_git(&["config", "user.name", "Test"], work_dir).await;
        std::fs::create_dir_all(work.path().join(".platform")).unwrap();
        std::fs::write(work.path().join(".platform/verify.yaml"), "image: docker.io/not-on-the-allowlist:latest\ncommand: [\"echo\", \"hi\"]\n").unwrap();
        run_git(&["add", ".platform/verify.yaml"], work_dir).await;
        run_git(&["commit", "-m", "add verify.yaml"], work_dir).await;
        run_git(&["push", "origin", "main"], work_dir).await;

        run_git(&["checkout", "-b", "nf24-draft-feature"], work_dir).await;
        std::fs::write(work.path().join("feature.txt"), b"a real proposed change\n").unwrap();
        run_git(&["add", "feature.txt"], work_dir).await;
        run_git(&["commit", "-m", "feature"], work_dir).await;
        run_git(&["push", "origin", "nf24-draft-feature"], work_dir).await;
        let source_sha = rev_parse(work_dir, "nf24-draft-feature").await;

        let author_bearer = authenticated_as(&pool, "nf24-draft-author").await;
        let app = build_app(state.clone());

        verify_trigger::spawn_consumer(
            kafka_brokers,
            &format!("verify-trigger-test-{}", Uuid::new_v4().simple()),
            git_backend.clone(),
            merge_requests.clone(),
            check_runs.clone(),
            agentgw::AgentGateway::new(
                pool.clone(),
                state.authorizer.clone(),
                state.metadata.clone(),
                git_backend.clone(),
                state.search_index.clone(),
                merge_requests.clone(),
                state.mr_reviews.clone(),
                state.commit_comments.clone(),
                state.code_intel.clone(),
                state.rationale_graph.clone(),
                state.embedder.clone(),
                state.vector_index.clone(),
                state.organizations.clone(),
                state.git_clone_base_url.clone(),
                state.kata_runtime_class.clone(),
                state.task_references.clone(),
                state.task_tracker.clone(),
                state.validation_image_allowlist.clone(),
                check_runs.clone(),
                Arc::new(mcp_audit::KafkaMcpAuditPublisher::new(pool.clone())),
                state.mcp_gateway_enabled.clone(),
            ),
        );

        // `draft: true` -- the one thing this test is really about.
        let (status, created) = post_json_as(
            &app,
            Some(&author_bearer),
            &format!("/repos/{repo_id}/merge-requests"),
            serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "nf24-draft-feature", "target_branch": "main", "title": "NF-24 draft test", "draft": true }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{created}");

        outbox::drain_once(&pool, &event_producer, 100).await.unwrap();
        tokio::time::sleep(tokio::time::Duration::from_secs(3)).await;

        let sha = common::Oid::new(source_sha).unwrap();
        let runs = check_runs.list_check_runs(repo_id, &sha).await.unwrap();
        assert!(runs.iter().all(|r| r.context != "agent/validate"), "a draft MR must never trigger automatic verification, got {runs:?}");
    }

    /// 7E, first slice (2026-08-16): the Provenance & Outcome Ledger's
    /// write side (`propose_file_change`/`open_merge_request` each record
    /// one real `agent_provenance` row) and its read side
    /// (`list_agent_activity`), proven together end to end -- two real
    /// agent actions, then a real MCP call confirming both show up with
    /// the right subject/kind/action/resource, newest first, and that the
    /// same tool against a repo the caller cannot read is rejected.
    #[tokio::test]
    async fn mcp_list_agent_activity_tool_reflects_real_recorded_actions_and_stays_acl_filtered() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "MCP Provenance Org", common::OrgSlug::new(format!("mcp_prov_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "mcp-prov-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("mcp-prov-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;

        let unreadable_org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(unreadable_org_id, None, "MCP Provenance Other Org", common::OrgSlug::new(format!("mcp_prov_other_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        let unreadable_repo_id = RepoId::generate();
        state.git_backend.create_repo(unreadable_repo_id).await.unwrap();
        state
            .metadata
            .create_repository(unreadable_repo_id, common::RepoPath::new(format!("mcp-prov-unreadable-{}", Uuid::new_v4().simple())).unwrap(), Some(unreadable_org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();

        let agent_token = auth::pat::create_agent(&pool, "mcp-prov-agent", "prov agent", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let app = build_app(state);

        // Two real agent actions.
        let session_id = mcp_initialize(&app).await;
        let proposed = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "propose_file_change",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "new_branch": "agent-prov-proposal",
                "files": [{"path": "proposed.txt", "content": "hello\n"}], "message": "propose",
                "author_name": "Prov Agent", "author_email": "prov-agent@example.com",
            }),
        )
        .await;
        assert_eq!(proposed["result"]["structuredContent"]["branch"], serde_json::json!("agent-prov-proposal"), "got {proposed}");

        let session_id = mcp_initialize(&app).await;
        let opened = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "open_merge_request",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "source_branch": "agent-prov-proposal", "target_branch": "main",
                "title": "An agent-proposed change",
            }),
        )
        .await;
        let mr_id = opened["result"]["structuredContent"]["id"].as_str().unwrap_or_else(|| panic!("expected an mr id, got {opened}")).to_string();

        // The read side: both real actions must show up, newest first,
        // with the real subject/kind/resource each one actually recorded.
        let session_id = mcp_initialize(&app).await;
        let activity = mcp_call_tool(&app, &session_id, Some(&bearer), "list_agent_activity", serde_json::json!({ "repo_id": repo_id.as_uuid() })).await;
        let entries = activity["result"]["structuredContent"]["entries"].as_array().unwrap_or_else(|| panic!("expected an entries array, got {activity}"));
        assert_eq!(entries.len(), 2, "expected exactly the two real recorded actions, got {activity}");
        assert_eq!(entries[0]["action"], serde_json::json!("open_merge_request"), "newest first -- open_merge_request happened second");
        assert_eq!(entries[0]["resource_ref"], serde_json::json!(mr_id));
        assert_eq!(entries[1]["action"], serde_json::json!("propose_file_change"));
        assert_eq!(entries[1]["resource_ref"], serde_json::json!("agent-prov-proposal"));
        for entry in entries {
            assert_eq!(entry["subject"], serde_json::json!("mcp-prov-agent"), "got {activity}");
            assert_eq!(entry["token_kind"], serde_json::json!("agent"), "got {activity}");
            assert!(entry["outcome"].is_null(), "outcome tracking is real, deferred scope -- must stay unset today, got {activity}");
        }

        // ACL-filtered: the identical tool against a repo the agent
        // cannot read must be rejected, not return an empty-but-200 list
        // that could be mistaken for "no activity."
        let session_id = mcp_initialize(&app).await;
        let denied = mcp_call_tool(&app, &session_id, Some(&bearer), "list_agent_activity", serde_json::json!({ "repo_id": unreadable_repo_id.as_uuid() })).await;
        let denied_is_error = denied["error"].is_object() || denied["result"]["isError"] == serde_json::json!(true);
        assert!(denied_is_error, "listing activity for a repo the agent cannot read must be rejected, got {denied}");

        // The REST half (`agent_activity.rs`) -- the exact same rows,
        // over `GET /repos/{id}/agent-activity`, the route the web UI's
        // own Agent Activity panel actually calls. The same PAT still
        // works, but REST auth (`authn::authenticate`) expects it as
        // HTTP Basic (`git:<token>`), unlike MCP's own plain Bearer --
        // two real, independent auth paths landing on the identical
        // `auth::pat::verify` underneath, not the same wire format.
        let rest_bearer = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", agent_token.token)));
        let (status, rest_entries) = get_json_as(&app, Some(&rest_bearer), &format!("/repos/{repo_id}/agent-activity")).await;
        assert_eq!(status, StatusCode::OK);
        let rest_entries = rest_entries.as_array().unwrap();
        assert_eq!(rest_entries.len(), 2, "the REST route must reflect the same two real recorded actions, got {rest_entries:?}");
        assert_eq!(rest_entries[0]["action"], serde_json::json!("open_merge_request"), "newest first, same as the MCP tool");
        assert_eq!(rest_entries[1]["action"], serde_json::json!("propose_file_change"));

        let (status, _) = get_json_as(&app, Some(&rest_bearer), &format!("/repos/{unreadable_repo_id}/agent-activity")).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "the REST route must be ACL-gated the same way the MCP tool is");
    }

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
        mr_reviews.submit_review(uuid::Uuid::new_v4(), mr_id, "bob", metadata::ReviewState::Approved, metadata::ReviewAuthorKind::Human).await.unwrap();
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

    #[tokio::test]
    async fn list_orgs_returns_only_root_orgs_the_caller_can_read() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let readable_org = common::OrgId::generate();
        state
            .organizations
            .create_organization(readable_org, None, "Readable Org", common::OrgSlug::new(format!("readable_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, readable_org, "alice", metadata::Role::Reader, metadata::Effect::Allow).await;

        let unreadable_org = common::OrgId::generate();
        state
            .organizations
            .create_organization(unreadable_org, None, "Other Org", common::OrgSlug::new(format!("other_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();

        // A child of the readable org, even though alice can read it via
        // inheritance -- `list_orgs` is roots only, a child surfaces
        // through `GET /orgs/{id}/descendants` instead.
        let child_org = common::OrgId::generate();
        state
            .organizations
            .create_organization(child_org, Some(readable_org), "Child Org", common::OrgSlug::new(format!("child_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();

        let app = build_app(state);
        let alice = authenticated_as(&pool, "alice").await;

        // `authz_test_state` shares a real database across every test in
        // this binary (see `test_support::ephemeral_db_pool`'s own doc),
        // and tests run concurrently by default -- other tests' own root
        // orgs (including ones also bound to "alice", the standard
        // fixture subject used throughout this file) are real, expected
        // noise in this response, so assertions below check membership,
        // never an exact count.
        let (status, body) = get_json_as(&app, Some(&alice), "/orgs").await;
        assert_eq!(status, StatusCode::OK, "body: {body}");
        let orgs = body.as_array().unwrap();
        let ids: Vec<String> = orgs.iter().map(|o| o["id"].as_str().unwrap().to_string()).collect();
        assert!(ids.contains(&readable_org.as_uuid().to_string()), "alice must see the root org she can read, got {body}");
        assert!(!ids.contains(&unreadable_org.as_uuid().to_string()), "alice must not see a root org she cannot read, got {body}");
        assert!(!ids.contains(&child_org.as_uuid().to_string()), "list_orgs must only return roots, never a readable root's own child, got {body}");

        let (unauth_status, _) = get_json_as(&app, None, "/orgs").await;
        assert_eq!(unauth_status, StatusCode::UNAUTHORIZED);
    }

    /// NF-8 (`tasks/new_features_plan.md`): `GET /orgs`'s two real gaps —
    /// roots-only (a sub-org alice is only `admin` on, never a root, was
    /// otherwise undiscoverable) and `Read`-only filtering (the org
    /// dropdown a repo-creation UI needs has to filter by `admin`, since
    /// `POST /repos` requires `admin` on the chosen org). Named exactly
    /// as the plan's own acceptance test: returns a sub-org the caller
    /// can create in, and omits one they can only read.
    #[tokio::test]
    async fn listing_orgs_for_admin_returns_a_sub_org_the_caller_can_create_in_and_omits_one_they_can_only_read() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let root = common::OrgId::generate();
        state
            .organizations
            .create_organization(root, None, "Root", common::OrgSlug::new(format!("nf8_root_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        // A sub-org alice can create repos in (Maintainer -> admin) --
        // `flat=true` must surface it even though it isn't a root, and
        // `action=admin` must keep it (not just Read-filter it away).
        let admin_sub_org = common::OrgId::generate();
        state
            .organizations
            .create_organization(admin_sub_org, Some(root), "Admin Sub Org", common::OrgSlug::new(format!("nf8_adminsub_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, admin_sub_org, "alice", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        // A sub-org alice can only read -- must appear under the default
        // action=read, but be excluded once action=admin is requested,
        // exactly the 403-on-submit trap a naive dropdown would hit.
        let read_only_sub_org = common::OrgId::generate();
        state
            .organizations
            .create_organization(read_only_sub_org, Some(root), "Read Only Sub Org", common::OrgSlug::new(format!("nf8_readsub_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, read_only_sub_org, "alice", metadata::Role::Reader, metadata::Effect::Allow).await;

        let app = build_app(state);
        let alice = authenticated_as(&pool, "alice").await;

        let (status, body) = get_json_as(&app, Some(&alice), "/orgs?action=admin&flat=true").await;
        assert_eq!(status, StatusCode::OK, "body: {body}");
        let ids: Vec<String> = body.as_array().unwrap().iter().map(|o| o["id"].as_str().unwrap().to_string()).collect();
        assert!(ids.contains(&admin_sub_org.as_uuid().to_string()), "flat=true&action=admin must surface a sub-org the caller can create repos in, got {body}");
        assert!(
            !ids.contains(&read_only_sub_org.as_uuid().to_string()),
            "action=admin must omit a sub-org the caller can only read -- the exact naive-dropdown 403-on-submit trap, got {body}"
        );

        // The same call with the default action=read must include the
        // read-only sub-org too -- action really filters, it isn't
        // silently ignored.
        let (status, read_body) = get_json_as(&app, Some(&alice), "/orgs?flat=true").await;
        assert_eq!(status, StatusCode::OK);
        let read_ids: Vec<String> = read_body.as_array().unwrap().iter().map(|o| o["id"].as_str().unwrap().to_string()).collect();
        assert!(read_ids.contains(&read_only_sub_org.as_uuid().to_string()), "the default action=read must still include a merely-readable org, got {read_body}");

        let (bad_status, _) = get_json_as(&app, Some(&alice), "/orgs?action=nonsense").await;
        assert_eq!(bad_status, StatusCode::BAD_REQUEST, "an unrecognized action must be a real 400, not silently ignored or defaulted");
    }

    /// **The headline UI-1a test.** Real directory content, browsed
    /// through the real REST routes: root listing (ref omitted, so it
    /// must resolve the real default branch via `resolve_head`), a
    /// nested directory, a text blob's real content, binary detection,
    /// a 404 for a missing path, and the 401 gate.
    #[tokio::test]
    async fn get_tree_and_get_blob_return_real_repository_content() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let (repo_id, bare_repo_path) = create_test_repo(&state, &format!("browsetest-{}", Uuid::new_v4().simple())).await;

        // Real content, seeded over git's own local transport -- the
        // read side (this task's own subject) never depends on how the
        // content got there.
        let work = tempfile::tempdir().unwrap();
        let w = work.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(work.path().join("README.md"), b"# hello\n").unwrap();
        std::fs::create_dir_all(work.path().join("src")).unwrap();
        std::fs::write(work.path().join("src").join("main.rs"), b"fn main() {}\n").unwrap();
        std::fs::write(work.path().join("logo.bin"), [0u8, 1, 2, 3]).unwrap();
        std::fs::write(work.path().join("pic.png"), [0x89, 0x50, 0x4e, 0x47]).unwrap();
        // A real bug, found live against a user-reported repo: an
        // uncompressed, ASCII-only PDF has no NUL byte and decodes as
        // valid UTF-8, so the old NUL-byte/UTF-8-validity heuristic alone
        // called it text -- the preview registry never saw it, and the
        // browser rendered raw PDF syntax as plain text.
        std::fs::write(work.path().join("notes.pdf"), b"%PDF-1.4\n1 0 obj<< >>endobj\n%%EOF\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "c1"], w).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "main"], w).await;

        let app = build_app(state);
        let alice = authenticated_as(&pool, "alice").await;

        // Root tree, `ref` omitted entirely -- must resolve the real
        // default branch, not error or return an empty list.
        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tree")).await;
        assert_eq!(status, StatusCode::OK, "body: {body}");
        let names: Vec<String> = body.as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap().to_string()).collect();
        assert!(names.contains(&"README.md".to_string()) && names.contains(&"src".to_string()) && names.contains(&"logo.bin".to_string()), "got {names:?}");

        // A nested directory, explicit ref=main.
        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tree?ref=main&path=src")).await;
        assert_eq!(status, StatusCode::OK);
        let entries = body.as_array().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["name"], "main.rs");
        assert_eq!(entries[0]["is_dir"], false);

        // A text blob's real content.
        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/blob?ref=main&path=README.md")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["content"], "# hello\n");
        assert_eq!(body["is_binary"], false);
        assert_eq!(body["size"], 8);

        // A binary blob: no content field, is_binary true.
        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/blob?ref=main&path=logo.bin")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["is_binary"], true);
        assert!(body.get("content").is_none(), "a binary blob must not ship a content field, got {body}");

        // A real, NUL-free, valid-UTF-8 PDF -- content-sniffing alone
        // would call this text; the extension must force `is_binary`.
        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/blob?ref=main&path=notes.pdf")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["is_binary"], true, "an uncompressed, ASCII-only .pdf must still classify as binary, got {body}");
        assert!(body.get("content").is_none(), "a binary blob must not ship a content field, got {body}");

        // A path that doesn't exist -> 404, not an error.
        let (status, _) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/blob?ref=main&path=nope.txt")).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Unauthenticated -> 401.
        let (status, _) = get_json_as(&app, None, &format!("/repos/{repo_id}/tree")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // UI-20: `/blob/raw` returns byte-exact content with a real,
        // extension-derived `Content-Type` -- the primitive the frontend's
        // image/PDF/Office preview registry (and a plain download link)
        // both build on.
        let (status, content_type, bytes) = get_raw_as(&app, Some(&alice), &format!("/repos/{repo_id}/blob/raw?ref=main&path=README.md")).await;
        assert_eq!(status, StatusCode::OK);
        // `.md` isn't in this route's curated preview mime table (it's
        // served by the JSON `/blob` route's own syntax-highlighted path
        // instead) -- the honest generic fallback, not a guess.
        assert_eq!(content_type.as_deref(), Some("application/octet-stream"));
        assert_eq!(bytes, b"# hello\n", "raw bytes must round-trip exactly, never base64 or otherwise transformed");

        let (status, content_type, _) = get_raw_as(&app, Some(&alice), &format!("/repos/{repo_id}/blob/raw?ref=main&path=logo.bin")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(content_type.as_deref(), Some("application/octet-stream"));

        let (status, content_type, bytes) = get_raw_as(&app, Some(&alice), &format!("/repos/{repo_id}/blob/raw?ref=main&path=pic.png")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(content_type.as_deref(), Some("image/png"), "a real, extension-derived Content-Type -- what the frontend's <img> preview relies on");
        assert_eq!(bytes, vec![0x89, 0x50, 0x4e, 0x47]);

        // Unauthenticated -> 401, exactly the same gate as `/blob`.
        let (status, _, _) = get_raw_as(&app, None, &format!("/repos/{repo_id}/blob/raw?ref=main&path=README.md")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "blob/raw must be Action::Read-gated exactly like blob");
    }

    /// NF-36: an org-scoped repository's browse routes stay 401 for an
    /// anonymous caller while `private` (the default), and start
    /// succeeding the instant it's flipped `public` through the real
    /// `PATCH /repos/{id}` route -- no restart, no cache staleness,
    /// mirroring `flipping_a_repository_to_private_denies_the_very_next_read`'s
    /// own synchronous-invalidation proof at the `crates/auth` layer, now
    /// proven through the real REST routes an anonymous caller actually
    /// hits.
    #[tokio::test]
    async fn anonymous_browse_of_tree_and_blob_is_rejected_for_a_private_repo_and_succeeds_once_it_is_made_public() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let (org_id, bare_repo_path, repo_address) = create_test_repo_in_new_org(&state).await;
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Owner, metadata::Effect::Allow).await;
        seed_bare_repo(&bare_repo_path).await;
        let repo_id = state.metadata.resolve_org_qualified_path(&repo_address).await.unwrap();

        let app = build_app(state.clone());
        let alice = authenticated_as(&pool, "alice").await;

        // Still `private` (the column's own default) -- anonymous is 401.
        let (status, _) = get_json_as(&app, None, &format!("/repos/{repo_id}/tree?ref=main")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "a private repo's tree must stay closed to an anonymous caller");
        let (status, _) = get_json_as(&app, None, &format!("/repos/{repo_id}/blob?ref=main&path=seed.txt")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "a private repo's blob must stay closed to an anonymous caller");

        // Real `PATCH /repos/{id}`, as an org owner -- the real, only way
        // an operator actually flips this in production.
        let (status, _) = patch_json_as(&app, Some(&alice), &format!("/repos/{repo_id}"), serde_json::json!({ "visibility": "public" })).await;
        assert_eq!(status, StatusCode::OK, "an org owner must be able to set visibility to public");

        // The very next anonymous request succeeds -- no restart, no
        // cache staleness.
        let (status, body) = get_json_as(&app, None, &format!("/repos/{repo_id}/tree?ref=main")).await;
        assert_eq!(status, StatusCode::OK, "a public repo's tree must be readable anonymously, got {body}");
        let names: Vec<String> = body.as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap().to_string()).collect();
        assert!(names.contains(&"seed.txt".to_string()), "got {names:?}");

        let (status, body) = get_json_as(&app, None, &format!("/repos/{repo_id}/blob?ref=main&path=seed.txt")).await;
        assert_eq!(status, StatusCode::OK, "a public repo's blob must be readable anonymously, got {body}");
        assert_eq!(body["content"], "seed\n");

        // Write still requires real authentication and standing --
        // `public` is a read-visibility switch, nothing more. Proven at
        // the route an anonymous caller could otherwise reach: setting
        // visibility itself (Admin) must still be refused anonymously.
        let (status, _) = patch_json_as(&app, None, &format!("/repos/{repo_id}"), serde_json::json!({ "visibility": "private" })).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "an anonymous caller must never be able to change visibility, even on a public repo");
    }

    /// A real bug, found 2026-08-14 via the actual UI hitting it against a
    /// real repo created (via `POST /repos`) but never pushed to: with
    /// `ref` omitted, `resolve_ref` fell back to `resolve_head`, which
    /// reported `Some("main")` for a repo whose `main` branch didn't
    /// actually exist yet (gix's own `Head::referent_name()` names an
    /// unborn HEAD's *target*, not just a real branch's) -- so the route
    /// went on to search for a `"main"` ref that could never be found and
    /// failed with a confusing `400: "main" is not a known ref or a valid
    /// oid` instead of a clean 404. Fixed in `crates/git`'s own
    /// `resolve_head` (now checks `Head::is_unborn()`); this is the
    /// HTTP-level proof the fix actually closes the loop end to end.
    #[tokio::test]
    async fn get_tree_on_a_freshly_created_repo_with_no_commits_returns_a_clean_404_not_a_400() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let (repo_id, _bare_repo_path) = create_test_repo(&state, &format!("emptytest-{}", Uuid::new_v4().simple())).await;

        let app = build_app(state);
        let alice = authenticated_as(&pool, "alice").await;

        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tree")).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "an empty repo's tree (ref omitted) must 404 cleanly, not 400 -- body: {body}");

        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/commits")).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "same fix, same route shape, for commit history -- body: {body}");
    }

    #[tokio::test]
    async fn get_commits_paginates_a_real_history_newest_first() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let (repo_id, bare_repo_path) = create_test_repo(&state, &format!("historytest-{}", Uuid::new_v4().simple())).await;

        let work = tempfile::tempdir().unwrap();
        let w = work.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        for i in 0..5 {
            std::fs::write(work.path().join("f.txt"), format!("v{i}\n")).unwrap();
            run_git(&["add", "f.txt"], w).await;
            run_git(&["commit", "-m", &format!("commit {i}")], w).await;
            run_git(&["push", bare_repo_path.to_str().unwrap(), "main"], w).await;
        }

        let app = build_app(state);
        let alice = authenticated_as(&pool, "alice").await;

        // Page one, ref omitted (must resolve the real default branch),
        // limit smaller than total history.
        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/commits?limit=3")).await;
        assert_eq!(status, StatusCode::OK, "body: {body}");
        let commits = body["commits"].as_array().unwrap();
        assert_eq!(commits.len(), 3);
        let messages: Vec<&str> = commits.iter().map(|c| c["message"].as_str().unwrap().trim()).collect();
        assert_eq!(messages, vec!["commit 4", "commit 3", "commit 2"], "must be newest-first");
        let next_cursor = body["next_cursor"].as_str().expect("a 5-commit history paged at 3 must have a next_cursor");

        // Page two, resuming from the cursor -- no gap, no overlap.
        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/commits?cursor={next_cursor}&limit=3")).await;
        assert_eq!(status, StatusCode::OK, "body: {body}");
        let commits = body["commits"].as_array().unwrap();
        let messages: Vec<&str> = commits.iter().map(|c| c["message"].as_str().unwrap().trim()).collect();
        assert_eq!(messages, vec!["commit 1", "commit 0"]);
        assert!(body["next_cursor"].is_null(), "the walk reached a root commit -- there is no further page");

        // Unauthenticated -> 401.
        let (status, _) = get_json_as(&app, None, &format!("/repos/{repo_id}/commits")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    /// UI-2d: a single commit's own real diff, over the same `diff_tree`
    /// primitive UI-4a's `/merge-requests/{mr_id}/diff` already uses,
    /// exposed for a single sha instead of a two-tip range this time.
    #[tokio::test]
    async fn get_commit_diff_returns_the_real_change_against_the_first_parent() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let (repo_id, bare_repo_path) = create_test_repo(&state, &format!("commitdifftest-{}", Uuid::new_v4().simple())).await;

        let work = tempfile::tempdir().unwrap();
        let w = work.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(work.path().join("f.txt"), "one\ntwo\nthree\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "root"], w).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "main"], w).await;
        let root_sha = String::from_utf8(tokio::process::Command::new("git").args(["rev-parse", "main"]).current_dir(w).output().await.unwrap().stdout)
            .unwrap()
            .trim()
            .to_string();

        std::fs::write(work.path().join("f.txt"), "one\nTWO CHANGED\nthree\n").unwrap();
        std::fs::write(work.path().join("new.txt"), "brand new\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "second commit\n\nA real multi-line body, not just the subject."], w).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "main"], w).await;
        let second_sha = String::from_utf8(tokio::process::Command::new("git").args(["rev-parse", "main"]).current_dir(w).output().await.unwrap().stdout)
            .unwrap()
            .trim()
            .to_string();

        let app = build_app(state);
        let alice = authenticated_as(&pool, "alice").await;

        let (status, diff) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/commits/{second_sha}/diff")).await;
        assert_eq!(status, StatusCode::OK, "{diff}");
        assert_eq!(diff["oid"], second_sha);
        assert_eq!(diff["parent_oid"], root_sha);
        let files = diff["files"].as_array().unwrap();
        let paths: Vec<&str> = files.iter().map(|f| f["path"].as_str().unwrap()).collect();
        assert_eq!(paths.len(), 2, "exactly f.txt (modified) and new.txt (added): {paths:?}");
        assert!(paths.contains(&"f.txt"));
        assert!(paths.contains(&"new.txt"));
        // "Наброски" idea #3: the full commit message, body included --
        // previously this response carried only the diff, never the
        // message at all.
        assert_eq!(
            diff["commit"]["message"], "second commit\n\nA real multi-line body, not just the subject.\n",
            "the diff response must carry the commit's own full message, not just its subject: {diff}"
        );

        // A root commit has no parent -- a real, named limitation, not a
        // silently wrong diff.
        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/commits/{root_sha}/diff")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

        // Unauthenticated -> 401.
        let (status, _) = get_json_as(&app, None, &format!("/repos/{repo_id}/commits/{second_sha}/diff")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn get_refs_lists_real_branches_and_tags() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let (repo_id, bare_repo_path) = create_test_repo(&state, &format!("refstest-{}", Uuid::new_v4().simple())).await;

        let work = tempfile::tempdir().unwrap();
        let w = work.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(work.path().join("f.txt"), b"hi\n").unwrap();
        run_git(&["add", "f.txt"], w).await;
        run_git(&["commit", "-m", "c1"], w).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "main"], w).await;
        run_git(&["tag", "v1.0.0"], w).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "v1.0.0"], w).await;

        let app = build_app(state);
        let alice = authenticated_as(&pool, "alice").await;

        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/refs")).await;
        assert_eq!(status, StatusCode::OK, "body: {body}");
        let names: Vec<String> = body.as_array().unwrap().iter().map(|r| r["name"].as_str().unwrap().to_string()).collect();
        assert!(names.contains(&"refs/heads/main".to_string()), "got {names:?}");
        assert!(names.contains(&"refs/tags/v1.0.0".to_string()), "got {names:?}");

        // Unauthenticated -> 401.
        let (status, _) = get_json_as(&app, None, &format!("/repos/{repo_id}/refs")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn get_blame_attributes_real_lines_to_the_real_commits_that_introduced_them() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let (repo_id, bare_repo_path) = create_test_repo(&state, &format!("blametest-{}", Uuid::new_v4().simple())).await;

        let work = tempfile::tempdir().unwrap();
        let w = work.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(work.path().join("f.txt"), b"one\n").unwrap();
        run_git(&["add", "f.txt"], w).await;
        run_git(&["commit", "-m", "first line"], w).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "main"], w).await;
        std::fs::write(work.path().join("f.txt"), b"one\ntwo\n").unwrap();
        run_git(&["add", "f.txt"], w).await;
        run_git(&["commit", "-m", "second line"], w).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "main"], w).await;

        let app = build_app(state);
        let alice = authenticated_as(&pool, "alice").await;

        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/blame?ref=main&path=f.txt")).await;
        assert_eq!(status, StatusCode::OK, "body: {body}");
        let lines = body.as_array().unwrap();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["content"], "one");
        assert_eq!(lines[0]["summary"], "first line");
        assert_eq!(lines[1]["content"], "two");
        assert_eq!(lines[1]["summary"], "second line");
        assert_ne!(lines[0]["oid"], lines[1]["oid"], "the two lines were introduced by two different real commits");

        // A path that doesn't exist -> 404, not an error.
        let (status, _) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/blame?ref=main&path=nope.txt")).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        // Unauthenticated -> 401.
        let (status, _) = get_json_as(&app, None, &format!("/repos/{repo_id}/blame?path=f.txt")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    /// Backlog item 8: releases, tags, and artifact attachment
    /// (`releases.rs`). Real git tags, real Postgres `release`/
    /// `release_asset` rows, and — for the asset tests — a real presigned
    /// PUT/GET round trip against the real dev MinIO `build_state` already
    /// wires every test in this file up to (see `blob_store`'s own doc at
    /// its construction site).
    mod release_lifecycle {
        use super::*;

        fn unique(prefix: &str) -> String {
            format!("{prefix}-{}", Uuid::new_v4().simple())
        }

        /// Initializes a *new* bare-repo-backed branch with one commit and
        /// pushes it -- the same shape `merge_request_lifecycle`'s own
        /// helper of the same name uses, duplicated locally since that
        /// one is private to its own module.
        async fn init_branch_with_commit(disk_path: &std::path::Path, branch: &str, file_name: &str, content: &[u8]) -> String {
            let work_dir = tempfile::tempdir().unwrap();
            let dir = work_dir.path().to_str().unwrap();
            run_git(&["init", &format!("--initial-branch={branch}")], dir).await;
            run_git(&["config", "user.email", "test@example.com"], dir).await;
            run_git(&["config", "user.name", "Test"], dir).await;
            std::fs::write(work_dir.path().join(file_name), content).unwrap();
            run_git(&["add", file_name], dir).await;
            run_git(&["commit", "-m", "init"], dir).await;
            run_git(&["push", disk_path.to_str().unwrap(), branch], dir).await;
            let output = tokio::process::Command::new("git").args(["rev-parse", branch]).current_dir(dir).output().await.unwrap();
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        }

        #[tokio::test]
        async fn create_tag_makes_a_real_ref_and_rejects_a_duplicate_name() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("tag-repo")).await;
            let tip = init_branch_with_commit(&disk_path, "main", "f.txt", b"one\n").await;
            let app = build_app(state);

            let (status, created) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tags"), serde_json::json!({ "name": "v1.0.0", "from": "main" })).await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            assert_eq!(created["name"], "refs/tags/v1.0.0");
            assert_eq!(created["target"], tip);

            let (status, body) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tags"), serde_json::json!({ "name": "v1.0.0", "from": "main" })).await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}");
        }

        #[tokio::test]
        async fn create_release_creates_the_tag_when_missing_and_freezes_the_target_commit() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("rel-repo")).await;
            let tip = init_branch_with_commit(&disk_path, "main", "f.txt", b"one\n").await;
            let app = build_app(state.clone());

            let (status, created) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/releases"),
                serde_json::json!({ "tag_name": "v1.0.0", "target": "main", "title": "First release", "body": "Notes", "prerelease": true }),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            assert_eq!(created["tag_name"], "v1.0.0");
            assert_eq!(created["target_commit"], tip);
            assert_eq!(created["title"], "First release");
            assert_eq!(created["draft"], false);
            assert_eq!(created["prerelease"], true);

            // The tag is a real ref now, independent of the release row.
            let refs = state.git_backend.list_refs(repo_id).await.unwrap();
            assert!(refs.iter().any(|r| r.name == "refs/tags/v1.0.0" && r.target.to_string() == tip));
        }

        #[tokio::test]
        async fn create_release_for_an_already_existing_tag_reuses_its_target_and_ignores_the_target_field() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("rel-repo")).await;
            let tip = init_branch_with_commit(&disk_path, "main", "f.txt", b"one\n").await;
            let app = build_app(state);

            let (status, _) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tags"), serde_json::json!({ "name": "v1.0.0", "from": "main" })).await;
            assert_eq!(status, StatusCode::CREATED);

            // `target` names a nonexistent branch -- proves it's genuinely
            // ignored once the tag already exists, not just coincidentally
            // resolving to the same commit.
            let (status, created) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/releases"),
                serde_json::json!({ "tag_name": "v1.0.0", "target": "does-not-exist", "title": "Existing tag release" }),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{created}");
            assert_eq!(created["target_commit"], tip);
        }

        #[tokio::test]
        async fn create_release_rejects_a_duplicate_tag_and_empty_title() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("rel-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"one\n").await;
            let app = build_app(state);

            let (status, _) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases"), serde_json::json!({ "tag_name": "v1.0.0", "target": "main", "title": "First" })).await;
            assert_eq!(status, StatusCode::CREATED);

            let (status, body) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases"), serde_json::json!({ "tag_name": "v1.0.0", "target": "main", "title": "Second" })).await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}");

            let (status, body) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases"), serde_json::json!({ "tag_name": "v2.0.0", "target": "main", "title": "" })).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        }

        #[tokio::test]
        async fn list_and_get_release_round_trip_including_its_assets() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("rel-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"one\n").await;
            let app = build_app(state);

            let (_, r1) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases"), serde_json::json!({ "tag_name": "v1.0.0", "target": "main", "title": "First" })).await;
            let (_, r2) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases"), serde_json::json!({ "tag_name": "v2.0.0", "target": "main", "title": "Second" })).await;
            let r2_id = r2["id"].as_str().unwrap();

            let (status, list) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases")).await;
            assert_eq!(status, StatusCode::OK);
            let releases = list.as_array().unwrap();
            assert_eq!(releases.len(), 2);
            assert_eq!(releases[0]["id"], r2["id"], "newest first");
            assert_eq!(releases[1]["id"], r1["id"]);

            let (status, detail) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases/{r2_id}")).await;
            assert_eq!(status, StatusCode::OK, "{detail}");
            assert_eq!(detail["tag_name"], "v2.0.0");
            assert_eq!(detail["assets"].as_array().unwrap().len(), 0);

            let (status, _) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases/{}", Uuid::new_v4())).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
        }

        #[tokio::test]
        async fn patch_release_only_touches_the_field_given_and_leaves_tag_and_target_fixed() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("rel-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"one\n").await;
            let app = build_app(state);

            let (_, created) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/releases"),
                serde_json::json!({ "tag_name": "v1.0.0", "target": "main", "title": "Draft release", "draft": true }),
            )
            .await;
            let release_id = created["id"].as_str().unwrap();

            let (status, updated) = patch_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases/{release_id}"), serde_json::json!({ "draft": false })).await;
            assert_eq!(status, StatusCode::OK, "{updated}");
            assert_eq!(updated["draft"], false);
            assert_eq!(updated["title"], "Draft release", "title should be unchanged when not given");
            assert_eq!(updated["tag_name"], "v1.0.0");
            assert_eq!(updated["target_commit"], created["target_commit"]);
        }

        #[tokio::test]
        async fn delete_release_removes_the_row_but_leaves_the_git_tag_ref_intact() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("rel-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"one\n").await;
            let app = build_app(state.clone());

            let (_, created) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases"), serde_json::json!({ "tag_name": "v1.0.0", "target": "main", "title": "First" })).await;
            let release_id = created["id"].as_str().unwrap();

            let (status, body) = delete_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases/{release_id}")).await;
            assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

            let (status, _) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases/{release_id}")).await;
            assert_eq!(status, StatusCode::NOT_FOUND);

            let refs = state.git_backend.list_refs(repo_id).await.unwrap();
            assert!(refs.iter().any(|r| r.name == "refs/tags/v1.0.0"), "deleting the release must never delete the real git tag");
        }

        /// The core artifact-attachment proof: a real presigned PUT
        /// against the real dev MinIO, a real `verify` that independently
        /// re-`stat`s the object, and a real presigned-GET redirect for
        /// download -- end to end, no mocks, matching `lfs.rs`'s own
        /// established discipline.
        #[tokio::test]
        async fn asset_upload_verify_and_download_round_trip_over_real_http_and_blob_store() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("rel-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"one\n").await;
            let app = build_app(state);

            let (_, created) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases"), serde_json::json!({ "tag_name": "v1.0.0", "target": "main", "title": "First" })).await;
            let release_id = created["id"].as_str().unwrap();

            let content: Vec<u8> = (0..4096u32).map(|i| (i % 251) as u8).collect();
            let (status, asset) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/releases/{release_id}/assets"),
                serde_json::json!({ "name": "binary.bin", "content_type": "application/octet-stream", "size_bytes": content.len() }),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{asset}");
            assert_eq!(asset["uploaded"], false);
            let asset_id = asset["id"].as_str().unwrap();
            let upload_url = asset["upload_url"].as_str().unwrap();

            let put_resp = reqwest::Client::new().put(upload_url).body(content.clone()).send().await.unwrap();
            assert!(put_resp.status().is_success(), "real presigned PUT to MinIO failed: {}", put_resp.status());

            let (status, verified) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases/{release_id}/assets/{asset_id}/verify"), serde_json::json!({})).await;
            assert_eq!(status, StatusCode::OK, "{verified}");
            assert_eq!(verified["status"], "verified");
            assert_eq!(verified["size_bytes"], content.len());
            assert_eq!(verified["uploaded"], true);

            // Idempotent -- verifying again just re-confirms it.
            let (status, verified_again) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases/{release_id}/assets/{asset_id}/verify"), serde_json::json!({})).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(verified_again["status"], "verified");

            let download_req = Request::builder()
                .method("GET")
                .uri(format!("/repos/{repo_id}/releases/{release_id}/assets/{asset_id}/download"))
                .header("Authorization", &alice)
                .body(Body::empty())
                .unwrap();
            let download_resp = app.clone().oneshot(download_req).await.unwrap();
            assert_eq!(download_resp.status(), StatusCode::TEMPORARY_REDIRECT);
            let location = download_resp.headers().get("location").unwrap().to_str().unwrap().to_string();

            let fetched = reqwest::Client::new().get(&location).send().await.unwrap();
            assert!(fetched.status().is_success(), "real presigned GET from MinIO failed: {}", fetched.status());
            let fetched_bytes = fetched.bytes().await.unwrap();
            assert_eq!(fetched_bytes.as_ref(), content.as_slice(), "downloaded bytes must match what was uploaded");
        }

        #[tokio::test]
        async fn verify_asset_reports_a_size_mismatch_for_a_truncated_upload() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("rel-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"one\n").await;
            let app = build_app(state);

            let (_, created) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases"), serde_json::json!({ "tag_name": "v1.0.0", "target": "main", "title": "First" })).await;
            let release_id = created["id"].as_str().unwrap();

            let (_, asset) = post_json_as(
                &app,
                Some(&alice),
                &format!("/repos/{repo_id}/releases/{release_id}/assets"),
                serde_json::json!({ "name": "binary.bin", "size_bytes": 4096 }),
            )
            .await;
            let asset_id = asset["id"].as_str().unwrap();
            let upload_url = asset["upload_url"].as_str().unwrap();

            // Uploads fewer bytes than claimed.
            let put_resp = reqwest::Client::new().put(upload_url).body(vec![0u8; 100]).send().await.unwrap();
            assert!(put_resp.status().is_success());

            let (status, verified) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases/{release_id}/assets/{asset_id}/verify"), serde_json::json!({})).await;
            assert_eq!(status, StatusCode::OK, "{verified}");
            assert_eq!(verified["status"], "size_mismatch");
            assert_eq!(verified["expected"], 4096);
            assert_eq!(verified["actual"], 100);
        }

        #[tokio::test]
        async fn verify_asset_reports_not_found_before_anything_is_uploaded() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("rel-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"one\n").await;
            let app = build_app(state);

            let (_, created) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases"), serde_json::json!({ "tag_name": "v1.0.0", "target": "main", "title": "First" })).await;
            let release_id = created["id"].as_str().unwrap();
            let (_, asset) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases/{release_id}/assets"), serde_json::json!({ "name": "binary.bin", "size_bytes": 4096 })).await;
            let asset_id = asset["id"].as_str().unwrap();

            let (status, verified) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases/{release_id}/assets/{asset_id}/verify"), serde_json::json!({})).await;
            assert_eq!(status, StatusCode::OK, "{verified}");
            assert_eq!(verified["status"], "not_found");

            // Never uploaded -- download must 404, not redirect to a
            // presigned URL for an object that was never confirmed real.
            let (status, _) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases/{release_id}/assets/{asset_id}/download")).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
        }

        #[tokio::test]
        async fn duplicate_asset_name_on_the_same_release_is_rejected() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("rel-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"one\n").await;
            let app = build_app(state);

            let (_, created) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases"), serde_json::json!({ "tag_name": "v1.0.0", "target": "main", "title": "First" })).await;
            let release_id = created["id"].as_str().unwrap();

            let (status, _) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases/{release_id}/assets"), serde_json::json!({ "name": "binary.bin", "size_bytes": 1 })).await;
            assert_eq!(status, StatusCode::CREATED);

            let (status, body) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases/{release_id}/assets"), serde_json::json!({ "name": "binary.bin", "size_bytes": 2 })).await;
            assert_eq!(status, StatusCode::CONFLICT, "{body}");
        }

        #[tokio::test]
        async fn delete_asset_removes_the_row_and_the_real_underlying_object() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_id, disk_path) = create_test_repo(&state, &unique("rel-repo")).await;
            init_branch_with_commit(&disk_path, "main", "f.txt", b"one\n").await;
            let blob_store = state.blob_store.clone();
            let app = build_app(state);

            let (_, created) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases"), serde_json::json!({ "tag_name": "v1.0.0", "target": "main", "title": "First" })).await;
            let release_id = created["id"].as_str().unwrap();
            let (_, asset) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases/{release_id}/assets"), serde_json::json!({ "name": "binary.bin", "size_bytes": 3 })).await;
            let asset_id = asset["id"].as_str().unwrap();
            let upload_url = asset["upload_url"].as_str().unwrap();
            reqwest::Client::new().put(upload_url).body(vec![1u8, 2, 3]).send().await.unwrap();
            post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases/{release_id}/assets/{asset_id}/verify"), serde_json::json!({})).await;

            let key = format!("releases/{repo_id}/{release_id}/{asset_id}");
            assert!(blob_store.stat(&key).await.is_ok(), "sanity: the real object must exist before deletion");

            let (status, body) = delete_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases/{release_id}/assets/{asset_id}")).await;
            assert_eq!(status, StatusCode::NO_CONTENT, "{body}");

            assert!(blob_store.stat(&key).await.is_err(), "the real object must be gone from the blob store after deletion");
            let (status, _) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/releases/{release_id}")).await;
            assert_eq!(status, StatusCode::OK, "the release itself must still exist");
        }

        /// A release/asset from one repo must never be reachable through
        /// another repo's own URL, mirroring `merge_requests::get_owned`'s
        /// own scoping discipline.
        #[tokio::test]
        async fn a_release_is_not_reachable_through_a_different_repos_url() {
            let repo_root = tempfile::tempdir().unwrap();
            let state = test_state_real_db(repo_root.path()).await;
            let alice = authenticated_as(&state.db_pool, "alice").await;
            let (repo_a, disk_a) = create_test_repo(&state, &unique("rel-repo-a")).await;
            let (repo_b, disk_b) = create_test_repo(&state, &unique("rel-repo-b")).await;
            init_branch_with_commit(&disk_a, "main", "f.txt", b"one\n").await;
            init_branch_with_commit(&disk_b, "main", "f.txt", b"one\n").await;
            let app = build_app(state);

            let (_, created) =
                post_json_as(&app, Some(&alice), &format!("/repos/{repo_a}/releases"), serde_json::json!({ "tag_name": "v1.0.0", "target": "main", "title": "First" })).await;
            let release_id = created["id"].as_str().unwrap();

            let (status, _) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_b}/releases/{release_id}")).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
        }
    }
}
