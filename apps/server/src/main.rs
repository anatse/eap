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

mod availability;
mod agent_tasks;
mod anchor_remap;
mod agent_tools;
mod architecture_api;
mod mvp_acceptance;
mod architecture_conformance;
mod architecture_conformance_scheduler;
mod architecture_conformance_trigger;
mod spec_traceability;
mod spec_traceability_trigger;
mod architecture_dialect_adapter;
mod architecture_edit;
mod architecture_import;
mod impact_analysis;
mod audit;
mod authn;
mod backfill_status;
mod backup;
mod branch_protection;
mod default_reviewers;
mod branches;
mod browse;
mod commit_comments;
mod conversations;
mod model_catalog;
mod model_catalog_import;
mod model_verify;
mod agent_catalog;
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
mod agent_runs;
mod managed_job_intents;
mod agent_checkpoints;
mod external_operations;
mod jenkins_adapter;
mod deployment_secrets;
mod agent_run_feedback;
mod agent_run_path_policy;
mod agent_run_action_budget;
mod rework_limit;
mod history;
mod hooks;
mod indexer;
mod internal_tls;
mod lease;
mod lfs;
mod mcp_audit;
mod merge_requests;
mod mirror_scheduler;
mod push_mirror_indexer;
mod mirrors;
mod orgs;
mod outbox;
mod agent_run_grant_retention;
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
mod change_view;
mod search_api;
mod search_indexer;
mod semantic_indexer;
mod semantic_file_indexer;
mod semantic_mr_indexer;
mod semantic_spec_indexer;
mod semantic_architecture_indexer;
mod semantic_decision_indexer;
mod verify_trigger;
mod verification_lease;
mod rework;
mod dev_verification;
mod secrets_audit;
mod server_tls;
mod ssh_keys;
mod spec_api;
mod proposal_adoption;
mod spec_import;
mod ssh_server;
mod state;
mod system_repositories;
mod task_references;
mod users;
mod webhooks;

use auth::{KeycloakJwtVerifier, PlatformIdentityProvider};
use axum::{
    routing::{get, post, put},
    Router,
};
use config::{AppConfig, IntelligenceBackfillMode};
use events::EventProducer;
use git::GitBinaryBackend;
use metadata::{
    AgentRunFeedbackRepository, AgentRunRepository, AgentTaskRepository, BranchProtectionRepository, CheckpointRepository, CheckRunRepository, CommitCommentRepository, CommitIndexRepository, ContextPackRepository, ConversationRepository, HttpTaskTrackerConnector,
    ExternalOperationRepository, MergeRequestRepository, MetadataRepository, MirrorRepository, MrReviewRepository, OrganizationRepository,
    PostgresAgentRunFeedbackRepository, PostgresAgentRunRepository, PostgresAgentTaskRepository, PostgresBranchProtectionRepository, PostgresCheckpointRepository, PostgresCheckRunRepository, PostgresCommitCommentRepository, PostgresContextPackRepository, PostgresExternalOperationRepository,
    PostgresCommitIndexRepository, PostgresConversationRepository, PostgresMergeRequestRepository, PostgresMetadataRepository, PostgresMirrorRepository,
    MrRequestedReviewerRepository, PostgresMrRequestedReviewerRepository, PostgresMrReviewRepository, PostgresOrganizationRepository, PostgresReleaseRepository, PostgresRepoDefaultReviewerRepository, PostgresRepoStarRepository,
    PostgresRoleBindingRepository, PostgresSystemRepositoryRepository, PostgresTaskReferenceRepository, ReleaseRepository, RepoDefaultReviewerRepository, RepoStarRepository,
    RoleBindingRepository, SystemRepositoryRepository, TaskReferenceRepository, TaskTrackerConnector,
};
use state::AppState;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use storage::{ForkAwareRepositoryStorage, LocalFilesystemRepositoryStorage, QuorumRepositoryStorage};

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
/// at a time. The semantic indexer adds its own controls for a different
/// high-water-mark source: ONNX Runtime thread count and dynamic embedding
/// batch size are explicit deployment settings, because they affect the
/// model's allocator footprint independently of code-search indexing.
#[global_allocator]
static GLOBAL: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

/// Phase 7, 7C: the real ONNX embedding model, loaded exactly once per
/// process regardless of how many times [`build_state`] runs — see that
/// function's own comment for why a naive "construct fresh every call"
/// first cut caused real, intermittent test failures under `cargo
/// test`'s real parallelism.
///
/// The configured bundle path is passed explicitly so the process's
/// singleton cannot silently fall back to a repository-specific or
/// Hugging Face cache. The model files must already be present locally;
/// the loader fails closed when the bundle is incomplete.
/// The bundle a state built without configuration loads on its first `embed`. A running server
/// has already loaded the configured bundle by then (`main` initialises the shared embedder from
/// `APP_EMBEDDING_MODEL_DIR` before serving), so this path only decides where tests look: the
/// workspace's own `data/embedding-model`, whatever directory `cargo test` runs them in.
#[cfg(test)]
fn unconfigured_embedding_model_dir() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../data/embedding-model"))
}

#[cfg(not(test))]
fn unconfigured_embedding_model_dir() -> PathBuf {
    PathBuf::from("./data/embedding-model")
}

fn shared_embedder_with_options(model_dir: &Path, intra_threads: usize, batch_size: usize) -> Arc<dyn intelligence::Embedder> {
    static EMBEDDER: OnceLock<Arc<dyn intelligence::Embedder>> = OnceLock::new();
    EMBEDDER
        .get_or_init(|| {
            Arc::new(intelligence::FastEmbedEmbedder::new_with_options(model_dir.to_path_buf(), intra_threads, batch_size).expect("failed to load the offline embedding model bundle"))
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
struct LazyEmbedder {
    model_dir: PathBuf,
    intra_threads: usize,
    batch_size: usize,
}

#[async_trait::async_trait]
impl intelligence::Embedder for LazyEmbedder {
    async fn embed(&self, texts: &[String]) -> common::Result<Vec<Vec<f32>>> {
        shared_embedder_with_options(&self.model_dir, self.intra_threads, self.batch_size).embed(texts).await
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
    let system_repositories: Arc<dyn SystemRepositoryRepository> =
        Arc::new(PostgresSystemRepositoryRepository::new(db_pool.clone()));
    let branch_protection: Arc<dyn BranchProtectionRepository> =
        Arc::new(PostgresBranchProtectionRepository::new(db_pool.clone()));
    let working_agreement: Arc<dyn metadata::WorkingAgreementDeclarationRepository> =
        Arc::new(metadata::PostgresWorkingAgreementDeclarationRepository::new(db_pool.clone()));
    let agent_run_path_policy: Arc<dyn metadata::AgentRunPathPolicyRepository> =
        Arc::new(metadata::PostgresAgentRunPathPolicyRepository::new(db_pool.clone()));
    let agent_run_action_budgets: Arc<dyn metadata::AgentRunActionBudgetRepository> =
        Arc::new(metadata::PostgresAgentRunActionBudgetRepository::new(db_pool.clone()));
    let repo_stars: Arc<dyn RepoStarRepository> = Arc::new(PostgresRepoStarRepository::new(db_pool.clone()));
    let repo_default_reviewers: Arc<dyn RepoDefaultReviewerRepository> = Arc::new(PostgresRepoDefaultReviewerRepository::new(db_pool.clone()));
    let mr_requested_reviewers: Arc<dyn MrRequestedReviewerRepository> = Arc::new(PostgresMrRequestedReviewerRepository::new(db_pool.clone()));
    let mirrors: Arc<dyn MirrorRepository> = Arc::new(PostgresMirrorRepository::new(db_pool.clone()));
    let merge_requests: Arc<dyn MergeRequestRepository> = Arc::new(PostgresMergeRequestRepository::new(db_pool.clone()));
    let mr_reviews: Arc<dyn MrReviewRepository> = Arc::new(PostgresMrReviewRepository::new(db_pool.clone()));
    let releases: Arc<dyn ReleaseRepository> = Arc::new(PostgresReleaseRepository::new(db_pool.clone()));
    let agent_tasks: Arc<dyn AgentTaskRepository> = Arc::new(PostgresAgentTaskRepository::new(db_pool.clone()));
    let agent_runs: Arc<dyn AgentRunRepository> = Arc::new(PostgresAgentRunRepository::new(db_pool.clone()));
    let conversations: Arc<dyn ConversationRepository> = Arc::new(PostgresConversationRepository::new(db_pool.clone()));
    let model_catalog: Arc<dyn metadata::ModelCatalogRepository> = Arc::new(metadata::PostgresModelCatalogRepository::new(db_pool.clone()));
    let agent_run_feedback: Arc<dyn AgentRunFeedbackRepository> = Arc::new(PostgresAgentRunFeedbackRepository::new(db_pool.clone()));
    let context_packs: Arc<dyn ContextPackRepository> = Arc::new(PostgresContextPackRepository::new(db_pool.clone()));
    let checkpoints: Arc<dyn CheckpointRepository> = Arc::new(PostgresCheckpointRepository::new(db_pool.clone()));
    let external_operations: Arc<dyn ExternalOperationRepository> = Arc::new(PostgresExternalOperationRepository::new(db_pool.clone()));
    let commit_index: Arc<dyn CommitIndexRepository> = Arc::new(PostgresCommitIndexRepository::new(db_pool.clone()));
    let check_runs: Arc<dyn CheckRunRepository> = Arc::new(rework::ReworkOnFailure::new(Arc::new(PostgresCheckRunRepository::new(db_pool.clone())), db_pool.clone(), agent_tasks.clone()));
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
    let embedder: Arc<dyn intelligence::Embedder> = Arc::new(LazyEmbedder { model_dir: unconfigured_embedding_model_dir(), intra_threads: 1, batch_size: 1 });
    let vector_index = Arc::new(intelligence::PgVectorIndex::new(db_pool.clone()));
    let architecture = Arc::new(architecture::ArchitectureStore::new(db_pool.clone()));
    let spec = Arc::new(spec::SpecStore::new(db_pool.clone()));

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
        system_repositories,
        branch_protection,
        working_agreement,
        agent_run_path_policy,
        agent_run_action_budgets,
        repo_stars,
        repo_default_reviewers,
        mr_requested_reviewers,
        mirrors,
        merge_requests,
        mr_reviews,
        releases,
        agent_tasks,
        agent_runs,
        conversations,
        model_catalog,
        agent_run_feedback,
        context_packs,
        checkpoints,
        external_operations,
        commit_index,
        check_runs,
        commit_comments,
        task_references,
        task_tracker,
        mcp_gateway_enabled: Arc::new(std::sync::atomic::AtomicBool::new(true)),
        mcp_rate_limit_config: agentgw::RateLimitConfig::default(),
        agent_run_budget_config: agentgw::AgentRunBudgetConfig::default(),
        agent_run_path_policy_config: agentgw::AgentRunPathPolicyConfig::default(),
        validation_job_runner: None,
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
        backfills: Arc::new(backfill_status::BackfillRegistry::new()),
        availability: Arc::new(availability::AvailabilityMetrics::default()),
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
        spec,
        // Real defaults, matching `config::AppConfig::default()` -- see
        // this function's own doc for why it's these two, not threaded
        // through as parameters.
        git_clone_base_url: "http://127.0.0.1:8080".to_string(),
        kata_runtime_class: None,
        validation_image_allowlist: Vec::new(),
        mcp_allowed_hosts: vec!["localhost".to_string(), "127.0.0.1".to_string(), "::1".to_string()],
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
///
/// Backlog item 6 (`tasks/impove_05_09.md`): `panic`/`unwrap_used` are
/// crate-wide `deny`s (`Cargo.toml`'s own `[lints.clippy]`) aimed at
/// request-handling code, where a panic is a live incident. This
/// function, `main`, `async_main`, and `audit::spawn_consumer_with_offset_reset`
/// are the one real exception this codebase has always relied on: boot-
/// time misconfiguration (`main`'s own doc comments on each site explain
/// exactly what's unrecoverable and why) should fail loudly before the
/// process ever starts serving a single request, not limp along with a
/// half-built `AppState`. Explicitly allowed here rather than silently
/// exempted — see `authn.rs`'s own `#[allow(clippy::result_large_err)]`
/// doc for this codebase's general policy on when a deny gets a
/// documented, scoped override instead of a real refactor.
#[allow(clippy::panic, clippy::unwrap_used)]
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

/// See `blob_store_config_from`'s own doc for why boot-time
/// `panic`/`unwrap_used` are allowed here (backlog item 6,
/// `tasks/impove_05_09.md`) rather than silenced project-wide.
#[allow(clippy::panic, clippy::unwrap_used)]
fn main() {
    let cfg = AppConfig::load().expect("failed to load config");
    // Backlog item 6 (`tasks/impove_05_09.md`): `AppConfig::validate`
    // (the outbox timing range checks) existed but was never actually
    // called anywhere -- a real gap only clippy's own dead-code lint
    // surfaced, once this file's test module could finally compile far
    // enough to be checked (see this module's own doc for why it
    // couldn't before). A bad `APP_OUTBOX_*` value should fail loudly
    // here, same as every other startup precondition in this function,
    // not silently misbehave once the relay actually starts running.
    if let Err(error) = cfg.validate() {
        panic!("invalid configuration: {error}");
    }
    let worker_threads = cfg.tokio_worker_threads.max(1);
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(worker_threads)
        .enable_all()
        .build()
        .expect("failed to build Tokio runtime")
        .block_on(async_main(cfg));
}

/// See `blob_store_config_from`'s own doc for why boot-time
/// `panic`/`unwrap_used` are allowed here (backlog item 6,
/// `tasks/impove_05_09.md`) rather than silenced project-wide.
#[allow(clippy::panic, clippy::unwrap_used)]
async fn async_main(cfg: AppConfig) {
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
        KeycloakJwtVerifier::fetch_with_persistence(
            &cfg.keycloak_jwks_url,
            &cfg.keycloak_expected_audience,
            Path::new(&cfg.keycloak_jwks_state_path),
            cfg.keycloak_jwks_state_integrity_key.as_bytes(),
        )
        .await
        .unwrap_or_else(|e| panic!("failed to initialize JWKS verifier: {e}")),
    );
    // P1-2: periodic refresh, independent of the reactive per-request
    // refresh `verify_token` triggers on an unknown kid — see
    // `KeycloakJwtVerifier::spawn_periodic_refresh`'s doc. Runs for the
    // life of the process; not awaited, matching the outbox relay below.
    keycloak.spawn_periodic_refresh(std::time::Duration::from_secs(5 * 60));
    // P1-3: the composite facade — verify_token (Keycloak) + authenticate
    // (Postgres-backed PAT) behind one IdentityProvider, see
    // PlatformIdentityProvider's doc.
    let identity_provider = Arc::new(PlatformIdentityProvider::new(keycloak.clone(), db_pool.clone()));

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
    state.availability.mark_identity_state_stale(keycloak.started_on_persisted_state());

    // REQ-AVAIL-003: an explicit multi-root profile opts into local
    // repository copies with synchronous pre-receive quorum acknowledgement.
    // The empty setting deliberately preserves the existing shared-FS mode
    // for small deployments.
    let replica_roots: Vec<PathBuf> = cfg
        .git_replica_roots
        .split(',')
        .map(str::trim)
        .filter(|root| !root.is_empty())
        .map(PathBuf::from)
        .collect();
    if !replica_roots.is_empty() {
        let storage = QuorumRepositoryStorage::new(replica_roots.clone(), cfg.git_replica_quorum)
            .unwrap_or_else(|error| panic!("invalid git repository replication configuration: {error}"));
        let backend_storage = QuorumRepositoryStorage::new(replica_roots, cfg.git_replica_quorum)
            .unwrap_or_else(|error| panic!("invalid git repository replication configuration: {error}"));
        tracing::info!(
            roots = cfg.git_replica_roots.as_str(),
            quorum = cfg.git_replica_quorum,
            "git repository quorum replication enabled"
        );
        state.storage = Arc::new(ForkAwareRepositoryStorage::new(storage));
        state.git_backend = Arc::new(GitBinaryBackend::new(ForkAwareRepositoryStorage::new(backend_storage)));
    }
    state.git_clone_base_url = cfg.git_clone_base_url.clone();
    state.kata_runtime_class = cfg.kata_runtime_class.clone();
    // NF-1 (`tasks/new_features_plan.md`): comma-separated, matching
    // `region_role`'s own free-text-parsed-once convention; empty
    // segments dropped so a trailing comma or stray whitespace doesn't
    // become a real (and confusing) empty-string "allowed image".
    state.validation_image_allowlist =
        cfg.validation_image_allowlist.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect();
    // Same parsed-once-comma-separated shape as validation_image_allowlist
    // above -- see config::AppConfig::mcp_allowed_hosts's own doc for why
    // this exists. An explicitly empty setting parses to an empty Vec,
    // which rmcp's own host_is_allowed treats as "allow any host" (its
    // documented, deliberate escape hatch), not as "keep the default".
    state.mcp_allowed_hosts = cfg.mcp_allowed_hosts.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect();
    state.mcp_rate_limit_config = agentgw::RateLimitConfig::new(cfg.mcp_rate_limit_burst, cfg.mcp_rate_limit_refill_per_sec)
        .unwrap_or_else(|error| panic!("invalid MCP rate-limit configuration: {error}"));
    state.agent_run_budget_config = agentgw::AgentRunBudgetConfig::new(
        cfg.agent_run_budget_low_actions,
        cfg.agent_run_budget_medium_actions,
        cfg.agent_run_budget_high_actions,
    )
    .unwrap_or_else(|error| panic!("invalid Agent Run action-budget configuration: {error}"));
    state.agent_run_path_policy_config = agentgw::AgentRunPathPolicyConfig::new(
        cfg.agent_run_allowed_path_globs.split(',').map(str::trim).map(str::to_string).collect(),
    )
    .unwrap_or_else(|error| panic!("invalid Agent Run allowed-path configuration: {error}"));
    // The state builder is shared by a large test fixture set and keeps a
    // conservative lazy default. Production boot replaces only this cheap
    // wrapper before any consumer can call `embed()`, applying the
    // operator-selected ONNX thread cap.
    state.embedder = Arc::new(LazyEmbedder { model_dir: PathBuf::from(&cfg.embedding_model_dir), intra_threads: cfg.embedding_intra_threads, batch_size: cfg.embedding_batch_size });
    // User-reported: production nodes typically have no internet access,
    // so the offline embedding model bundle's availability has to be
    // verified -- and the model itself warmed -- at startup, not
    // discovered lazily on whatever request happens to be first to call
    // `embed()`. Left purely lazy, a missing/incomplete bundle
    // (`APP_EMBEDDING_MODEL_DIR`) would boot successfully and only
    // surface hours later as an unrelated-looking backfill/search
    // failure, with no direct signal back to "the bundle was never
    // mounted." This reuses the exact same process-singleton
    // `shared_embedder_with_options` `LazyEmbedder` itself calls lazily
    // (`OnceLock`, loaded at most once regardless) -- forcing that one
    // load to happen now, before the server starts accepting traffic,
    // rather than on the first real caller. The failure mode is
    // unchanged: `shared_embedder_with_options`'s own
    // `.expect("failed to load the offline embedding model bundle")` is
    // already loud and process-fatal, matching this file's own
    // established "fail closed on a genuinely misconfigured node"
    // precedent (`region_role` above). Gated on `intelligence_enabled`
    // so a deployment that has switched the intelligence layer off still
    // never loads the ~200MB model at all, exactly as `LazyEmbedder`'s
    // own doc already promises.
    if cfg.intelligence_enabled {
        shared_embedder_with_options(&PathBuf::from(&cfg.embedding_model_dir), cfg.embedding_intra_threads, cfg.embedding_batch_size);
    }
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
    outbox::spawn_relay(state.db_pool.clone(), state.event_producer.clone(), config::OutboxTimingConfig {
        min_idle_interval_ms: cfg.outbox_min_idle_interval_ms,
        max_idle_interval_ms: cfg.outbox_max_idle_interval_ms,
        max_delivery_delay_ms: cfg.outbox_max_delivery_delay_ms,
    });
    // Durable state reconciliation repairs a process crash between persisting
    // an MR merge and adopting its approved proposal into the managed queue.
    proposal_adoption::spawn(state.clone());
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
    // Phase 9, 9a-5: OpenSpec reimport on push -- its own consumer (own
    // `group.id`, own DLQ topic), reusing `architecture_import`'s own
    // trigger shape; see `spec_import`'s own module doc.
    spec_import::spawn_consumer(
        &cfg.kafka_brokers,
        spec_import::SpecImportDeps {
            git_backend: state.git_backend.clone(),
            system_repositories: state.system_repositories.clone(),
            store: (*state.spec).clone(),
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
    // Phase 9f: structural specification coverage and traceability. This
    // publishes a normal check run consumed by the existing Merge Gate; the
    // check is advisory by default and keeps its factual findings visible.
    spec_traceability_trigger::spawn_consumer(
        &cfg.kafka_brokers,
        state.db_pool.clone(),
        spec_traceability::TraceabilityDeps {
            db_pool: state.db_pool.clone(),
            git_backend: state.git_backend.clone(),
            check_runs: state.check_runs.clone(),
            branch_protection: state.branch_protection.clone(),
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
    agent_run_grant_retention::spawn_scheduler(state.db_pool.clone(), std::time::Duration::from_secs(900));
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
        std::time::Duration::from_secs(cfg.mirror_scheduler_interval_secs),
        std::time::Duration::from_secs(cfg.mirror_failure_backoff_base_secs),
        std::time::Duration::from_secs(cfg.mirror_failure_backoff_max_secs),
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
    let backfill_concurrency = cfg.index_backfill_concurrency.max(1);
    let backfill_gate = Arc::new(tokio::sync::Semaphore::new(backfill_concurrency));
    // Task 2.2 / `REQ-OPS-007`: the gate's real permit count, mirrored into
    // the registry that `GET /cluster/backfills` reads, so the endpoint can
    // report observed concurrency against the configured limit rather than
    // leaving an operator to look it up in the deployment's env.
    state.backfills.set_concurrency_limit(backfill_concurrency);
    backfill_status::spawn_index_backfill(
        backfill_gate.clone(),
        state.backfills.clone(),
        "code-search",
        // Per-file on a cold index; the `is_empty()` bail-out that makes it
        // O(1) on a warm one shows up at runtime as a total of zero
        // repositories, not as a different cost class -- see
        // `backfill_status`'s own module doc.
        backfill_status::CostClass::PerFile,
        |progress| {
            code_search_indexer::backfill_all_repositories(
                state.metadata.clone(),
                state.git_backend.clone(),
                state.file_content_index.clone(),
                state.code_search_batch_bytes,
                progress,
            )
        },
    );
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
        tracing::info!(mode = ?cfg.intelligence_backfill_mode, "semantic index backfill mode selected");
        semantic_indexer::spawn_consumer(&cfg.kafka_brokers, state.git_backend.clone(), state.embedder.clone(), state.vector_index.clone());
        semantic_file_indexer::spawn_consumer(&cfg.kafka_brokers, state.git_backend.clone(), state.embedder.clone(), state.vector_index.clone());
        if !matches!(cfg.intelligence_backfill_mode, IntelligenceBackfillMode::Off) {
            backfill_status::spawn_index_backfill(
                backfill_gate.clone(),
                state.backfills.clone(),
                "semantic-file",
                // The one sweep `design.md` §6.1 found dominates a restart.
                backfill_status::CostClass::PerFile,
                |progress| {
                    semantic_file_indexer::backfill_all_repositories(
                        state.metadata.clone(),
                        state.git_backend.clone(),
                        state.embedder.clone(),
                        state.vector_index.clone(),
                        progress,
                    )
                },
            );
        }
        semantic_mr_indexer::spawn_consumer(
            &cfg.kafka_brokers,
            state.git_backend.clone(),
            state.merge_requests.clone(),
            state.embedder.clone(),
            state.vector_index.clone(),
        );
        if !matches!(cfg.intelligence_backfill_mode, IntelligenceBackfillMode::Off) {
            backfill_status::spawn_index_backfill(
                backfill_gate.clone(),
                state.backfills.clone(),
                "semantic-merge-request",
                backfill_status::CostClass::PerRepositoryQuery,
                |progress| {
                    semantic_mr_indexer::backfill_all_merge_requests(
                        state.metadata.clone(),
                        state.merge_requests.clone(),
                        state.git_backend.clone(),
                        state.embedder.clone(),
                        state.vector_index.clone(),
                        progress,
                    )
                },
            );
        }
        semantic_spec_indexer::spawn_consumer(&cfg.kafka_brokers, state.db_pool.clone(), state.git_backend.clone(), state.embedder.clone(), state.vector_index.clone());
        if !matches!(cfg.intelligence_backfill_mode, IntelligenceBackfillMode::Off) {
            backfill_status::spawn_index_backfill(
                backfill_gate.clone(),
                state.backfills.clone(),
                "semantic-specification",
                backfill_status::CostClass::PerRepositoryQuery,
                |progress| {
                    semantic_spec_indexer::backfill_all_repositories(
                        state.metadata.clone(),
                        state.db_pool.clone(),
                        state.embedder.clone(),
                        state.vector_index.clone(),
                        progress,
                    )
                },
            );
        }
        semantic_architecture_indexer::spawn_consumer(
            &cfg.kafka_brokers,
            state.db_pool.clone(),
            state.git_backend.clone(),
            state.embedder.clone(),
            state.vector_index.clone(),
        );
        if !matches!(cfg.intelligence_backfill_mode, IntelligenceBackfillMode::Off) {
            backfill_status::spawn_index_backfill(
                backfill_gate.clone(),
                state.backfills.clone(),
                "semantic-architecture",
                backfill_status::CostClass::PerRepositoryQuery,
                |progress| {
                    semantic_architecture_indexer::backfill_all_repositories(
                        state.metadata.clone(),
                        state.db_pool.clone(),
                        state.embedder.clone(),
                        state.vector_index.clone(),
                        progress,
                    )
                },
            );
            backfill_status::spawn_index_backfill(
                backfill_gate,
                state.backfills.clone(),
                "semantic-decision",
                // `backfill_all` reads `decision_record` whole and never
                // iterates repositories (`design.md` §6.1), so it has no
                // repository total to report in any phase.
                backfill_status::CostClass::Constant,
                |_progress| {
                    semantic_decision_indexer::backfill_all(
                        state.db_pool.clone(),
                        state.embedder.clone(),
                        state.vector_index.clone(),
                    )
                },
            );
        } else {
            tracing::info!(mode = "off", "semantic index backfills disabled (APP_INTELLIGENCE_BACKFILL_MODE=off)");
        }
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
            state.spec.clone(),
            Arc::new(agentgw::ImpactAnalysis::new(state.authorizer.clone(), state.metadata.clone(), state.architecture.clone(), state.git_backend.clone())),
            state.git_backend.clone(),
            state.search_index.clone(),
            state.merge_requests.clone(),
            state.branch_protection.clone(),
            state.mr_reviews.clone(),
            state.commit_comments.clone(),
            state.code_intel.clone(),
            state.rationale_graph.clone(),
            state.embedder.clone(),
            state.vector_index.clone(),
            state.organizations.clone(),
            state.role_bindings.clone(),
            state.system_repositories.clone(),
            state.git_clone_base_url.clone(),
            state.kata_runtime_class.clone(),
            state.task_references.clone(),
            state.task_tracker.clone(),
            state.keycloak.clone(),
            state.validation_image_allowlist.clone(),
            state.check_runs.clone(),
            state.agent_tasks.clone(),
            state.agent_runs.clone(),
            state.context_packs.clone(),
            state.checkpoints.clone(),
            state.blob_store.clone(),
            Arc::new(mcp_audit::KafkaMcpAuditPublisher::new(state.db_pool.clone())),
            state.mcp_gateway_enabled.clone(),
        )
        .with_rate_limit_config(state.mcp_rate_limit_config)
        .with_agent_run_budget_config(state.agent_run_budget_config)
        .with_agent_run_path_policy_config(state.agent_run_path_policy_config.clone()),
    );
    // Pilot Track PT-5: persist corrective reviews and failed checks against
    // the originating Agent Run, then move an active run to waiting_feedback.
    // The shared group makes this one logical consumer in a multi-node setup.
    agent_run_feedback::spawn_consumer(
        &cfg.kafka_brokers,
        "agent-run-feedback",
        state.db_pool.clone(),
        state.git_backend.clone(),
        state.merge_requests.clone(),
        state.agent_runs.clone(),
        state.agent_run_feedback.clone(),
    );

    // A Dev verification that had to wait runs when its lease is promoted; this also expires the leases of
    // holders that are gone, so a queue does not wait on a deadline nobody enforces.
    let dev_verification_state = state.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(15));
        loop {
            tick.tick().await;
            dev_verification::sweep(&dev_verification_state).await;
        }
    });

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
    let availability_metrics = state.availability.clone();
    let primary_base_url = state.primary_base_url.clone();
    let region_forwarding_client = reqwest::Client::new();
    Router::new()
        .route("/healthz", get(healthz))
        .route("/metrics", get(availability::metrics))
        // UI-1a: repo listing + content browse (`repos::list_repos`, `browse.rs`).
        .route("/repos", get(repos::list_repos).post(repos::create_repo))
        // NF-33: import via mirror-then-detach (`repos::import_repo`) --
        // a real static route, not `/repos/{id}`-shaped, so it needs its
        // own registration rather than fitting under an existing one.
        .route("/repos/import", post(repos::import_repo))
        // NF-9/NF-9b: visibility + archive state (`repos::patch_repo`).
        // NF-37: real deletion, refuse-rather-than-corrupt (`repos::delete_repo`).
        .route("/repos/{id}", get(repos::get_repo).patch(repos::patch_repo).delete(repos::delete_repo))
        .route("/repos/{id}/fork", post(repos::fork_repo))
        .route("/repos/{id}/tree", get(browse::get_tree))
        .route("/repos/{id}/blob", get(browse::get_blob))
        .route("/repos/{id}/blob/raw", get(browse::get_blob_raw))
        // UI-2a: commit history, ref listing, blame (`history.rs`).
        .route("/repos/{id}/commits", get(history::get_commits))
        .route("/repos/{id}/refs", get(history::get_refs))
        .route("/repos/{id}/blame", get(history::get_blame))
        // Backlog item 10 (tasks/impove_05_09.md): branch/commit network graph.
        .route("/repos/{id}/commit-graph", get(history::get_commit_graph))
        // UI-2d: a single commit's own real diff (`history::get_commit_diff`).
        .route("/repos/{id}/commits/{sha}/diff", get(history::get_commit_diff))
        // P1-7: branch protection admin API (`branch_protection.rs`).
        .route(
            "/repos/{id}/branch-protection",
            get(branch_protection::list_rules).post(branch_protection::create_rule),
        )
        .route("/repos/{id}/branch-protection/{rule_id}", axum::routing::delete(branch_protection::delete_rule))
        // `repo-scoped-agent-path-policy` task 1.3 (REQ-AEP-002): the
        // repo-level override of the Agent Run path-glob sandbox
        // (`agent_run_path_policy.rs`), mirroring `branch_protection`'s own
        // read/write/clear shape above.
        .route(
            "/repos/{id}/agent-run-path-policy",
            get(agent_run_path_policy::get_effective_policy)
                .put(agent_run_path_policy::set_repo_policy)
                .delete(agent_run_path_policy::clear_repo_policy),
        )
        .route(
            "/repos/{id}/rework-limit",
            get(rework_limit::get_limit).put(rework_limit::set_limit).delete(rework_limit::clear_limit),
        )
        .route(
            "/repos/{id}/agent-run-action-budget",
            get(agent_run_action_budget::get_repo_overrides)
                .put(agent_run_action_budget::set_repo_overrides)
                .delete(agent_run_action_budget::clear_repo_overrides),
        )
        // Backlog item 3: repo-scoped default-reviewer list
        // (`default_reviewers.rs`).
        .route(
            "/repos/{id}/default-reviewers",
            get(default_reviewers::list_default_reviewers).post(default_reviewers::add_default_reviewer),
        )
        .route("/repos/{id}/default-reviewers/{subject}", axum::routing::delete(default_reviewers::remove_default_reviewer))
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
        // Backlog item 9: the agent task queue (`agent_tasks.rs`) -- the
        // human/UI-facing mirror of `crates/agentgw`'s own
        // list_open_tasks/claim_task/release_task/complete_task/create_task
        // MCP tools, same `state.agent_tasks` trait object either way.
        .route("/repos/{id}/tasks", get(agent_tasks::list_tasks).post(agent_tasks::create_task))
        .route(
            "/repos/{id}/tasks/{task_id}",
            get(agent_tasks::get_task).patch(agent_tasks::patch_task).delete(agent_tasks::delete_task),
        )
        .route("/repos/{id}/tasks/{task_id}/claim", post(agent_tasks::claim_task))
        .route("/repos/{id}/tasks/{task_id}/release", post(agent_tasks::release_task))
        .route("/repos/{id}/tasks/{task_id}/complete", post(agent_tasks::complete_task))
        .route("/repos/{id}/tasks/{task_id}/cancel", post(agent_tasks::cancel_task))
        .route("/repos/{id}/tasks/{task_id}/reopen", post(agent_tasks::reopen_task))
        // `agent-task-orchestration` task 1.3 (REQ-AEP-004): the
        // dependency graph's REST surface, cross-repository by design.
        .route(
            "/repos/{id}/tasks/{task_id}/dependencies",
            get(agent_tasks::list_task_blockers).post(agent_tasks::add_task_dependency),
        )
        .route(
            "/repos/{id}/tasks/{task_id}/dependencies/{blocking_task_id}",
            axum::routing::delete(agent_tasks::remove_task_dependency),
        )
        .route("/repos/{id}/tasks/{task_id}/blocked", get(agent_tasks::list_task_blocked))
        .route("/repos/{id}/tasks/{task_id}/attempts", get(agent_tasks::list_task_attempts))
        .route("/repos/{id}/agent-runs", get(agent_runs::list_agent_runs).post(agent_runs::create_agent_run))
        .route("/repos/{id}/agent-runs/{run_id}/model-requests/admit", post(agent_runs::admit_deployment_model_request))
        .route("/agent-catalog", get(agent_catalog::get))
        .route("/orgs/{id}/model-catalog", get(model_catalog::list).post(model_catalog::create))
        .route("/orgs/{id}/model-catalog/import", post(model_catalog_import::import))
        .route("/orgs/{id}/model-catalog-secrets", get(model_catalog::list_secrets))
        .route("/orgs/{id}/model-catalog-secrets/{name}", put(model_catalog::put_secret).delete(model_catalog::delete_secret))
        .route("/model-catalog/{id}", get(model_catalog::get).put(model_catalog::new_version))
        .route("/model-catalog/{id}/budget", get(model_catalog::budget))
        .route("/model-catalog/{id}/history", get(model_catalog::history))
        .route("/model-catalog/{id}/verify", post(model_catalog::verify))
        .route("/model-catalog/{id}/verify-propose", post(model_catalog::verify_propose))
        .route("/model-catalog/{id}/propose-admission", get(model_catalog::propose_admission))
        .route("/model-catalog/{id}/verify-coding", post(model_catalog::verify_coding))
        .route("/model-catalog/{id}/coding-admission", get(model_catalog::coding_admission))
        .route("/repos/{id}/agent-runs/{run_id}/model-credential", post(model_catalog::model_credential))
        .route("/model-catalog/{id}/verification", get(model_catalog::verification))
        .route("/repos/{id}/conversations", get(conversations::list_sessions).post(conversations::create_session))
        .route("/repos/{id}/changes/{change_id}/view", get(change_view::get_change_view))
        .route("/repos/{id}/changes/{change_id}/acceptance", post(mvp_acceptance::accept_change))
        .route("/repos/{id}/conversations/{session_id}", get(conversations::get_session).patch(conversations::rename_session).delete(conversations::delete_session))
        .route(
            "/repos/{id}/conversations/{session_id}/events",
            get(conversations::list_events).post(conversations::append_event),
        )
        .route("/repos/{id}/conversations/{session_id}/stream", get(conversations::stream_events))
        .route("/repos/{id}/conversations/{session_id}/actions", post(conversations::submit_action))
        .route("/repos/{id}/conversations/{session_id}/explore", post(conversations::ask_explorer))
        .route("/repos/{id}/conversations/{session_id}/proposal-request", post(conversations::request_proposal))
        .route("/repos/{id}/conversations/{session_id}/questions", get(conversations::list_questions))
        .route("/repos/{id}/conversations/{session_id}/proposal", post(conversations::create_proposal))
        .route("/repos/{id}/managed-job-intents", post(managed_job_intents::reserve))
        .route("/repos/{id}/tasks/{task_id}/dispatch-evaluation", post(managed_job_intents::record_dispatch_evaluation).get(managed_job_intents::get_dispatch_evaluation))
        .route("/repos/{id}/managed-job-intents/{intent_id}", post(managed_job_intents::update))
        .route("/repos/{id}/managed-job-intents/{intent_id}/lease", post(managed_job_intents::acquire_lease))
        .route("/repos/{id}/managed-job-intents/{intent_id}/retry", post(managed_job_intents::reserve_retry))
        .route("/repos/{id}/managed-job-retries/{retry_id}", post(managed_job_intents::update_retry))
        .route("/managed-job-intents/due", get(managed_job_intents::list_due))
        .route("/managed-job-retries/due", get(managed_job_intents::list_due_retries))
        // `repo-scoped-agent-path-policy` task 1.4 (REQ-AEP-003): the
        // repo-wide approvals inbox, registered before `{run_id}` below so
        // the literal `policy-evaluations` segment is never captured as one.
        .route("/repos/{id}/agent-runs/policy-evaluations/pending", get(agent_runs::list_pending_agent_run_policy_evaluations))
        .route("/repos/{id}/agent-runs/{run_id}", get(agent_runs::get_agent_run))
        .route("/repos/{id}/agent-runs/{run_id}/context-pack", get(agent_runs::get_agent_run_context_pack))
        .route("/repos/{id}/agent-runs/{run_id}/checkpoints", get(agent_checkpoints::list_checkpoints).post(agent_checkpoints::create_checkpoint))
        .route("/repos/{id}/agent-runs/{run_id}/checkpoints/{checkpoint_id}", get(agent_checkpoints::get_checkpoint))
        .route("/repos/{id}/agent-runs/{run_id}/checkpoints/{checkpoint_id}/resume", post(agent_checkpoints::resume_checkpoint))
        .route("/repos/{id}/agent-runs/{run_id}/checkpoints/{checkpoint_id}/request-recovery", post(agent_checkpoints::request_recovery))
        // agent-work-continuity tasks 2.5/2.6 (REQ-AWC-005/006): external-operation journal + bounded reconciliation.
        .route("/repos/{id}/deployment-secret-refs", get(deployment_secrets::list).post(deployment_secrets::upsert))
        .route("/repos/{id}/external-operations", post(external_operations::record_intent))
        .route("/repos/{id}/external-operations/{operation_id}", get(external_operations::get_operation))
        .route("/repos/{id}/external-operations/{operation_id}/submitted", post(external_operations::mark_submitted))
        .route("/repos/{id}/external-operations/{operation_id}/callback", post(external_operations::callback))
        .route("/repos/{id}/external-operations/{operation_id}/wait", post(external_operations::wait))
        .route("/repos/{id}/external-operations/{operation_id}/reconcile-result", post(external_operations::reconcile_result))
        .route("/repos/{id}/external-operations/{operation_id}/cancel", post(external_operations::cancel))
        // Deliberately not repo-scoped -- see this module's own doc for why (same shape /cluster/nodes already uses).
        .route("/external-operations/due", get(external_operations::list_due))
        .route("/repos/{id}/verification-leases", get(verification_lease::list_leases).post(verification_lease::request_lease))
        .route("/repos/{id}/verification-leases/{lease_id}/release", post(verification_lease::release_lease))
            .route("/repos/{id}/execution-plans/{plan_id}/dev-verifications", post(dev_verification::start))
            .route("/repos/{id}/execution-plans/{plan_id}/dev-verifications/{operation_id}", get(dev_verification::status))
        .route("/repos/{id}/agent-runs/{run_id}/feedback", get(agent_runs::get_agent_run_feedback))
        .route("/repos/{id}/agent-runs/{run_id}/policy-evaluations", get(agent_runs::get_agent_run_policy_evaluations))
        .route("/repos/{id}/agent-runs/{run_id}/policy-approvals", post(agent_runs::approve_agent_run_policy))
        .route("/repos/{id}/agent-runs/{run_id}/transition", post(agent_runs::transition_agent_run))
        .route("/repos/{id}/agent-runs/{run_id}/advisor-consultations", post(agent_runs::take_advisor_consultation_handler))
        .route("/repos/{id}/agent-runs/{run_id}/events", post(agent_runs::record_run_event))
        .route("/repos/{id}/agent-runs/{run_id}/usage", post(agent_runs::record_deployment_usage))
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
        .route("/pats/agent-run-retention", get(pats::get_agent_run_retention).put(pats::set_agent_run_retention))
        .route("/pats/{id}", axum::routing::delete(pats::revoke_pat))
        // P3-6: SSH public-key self-service (`ssh_keys.rs`).
        .route("/ssh-keys", get(ssh_keys::list_ssh_keys).post(ssh_keys::register_ssh_key))
        .route("/ssh-keys/{id}", axum::routing::delete(ssh_keys::revoke_ssh_key))
        // UI-3a: org-tree discovery entry point (`orgs::list_orgs`).
        .route("/orgs", get(orgs::list_orgs).post(orgs::create_org))
        .route("/orgs/{id}", get(orgs::get_org).patch(orgs::patch_org).delete(orgs::delete_org))
        .route("/orgs/{id}/descendants", get(orgs::list_descendants))
        .route("/orgs/{id}/ancestors", get(orgs::list_ancestors))
        .route("/orgs/{id}/move", post(orgs::move_org))
        // P1-5: how authorization is administered (`role_bindings.rs`).
        .route(
            "/orgs/{id}/role-bindings",
            get(role_bindings::list_bindings).post(role_bindings::create_binding),
        )
        .route("/orgs/{id}/role-bindings/{binding_id}", axum::routing::delete(role_bindings::delete_binding))
        // Phase 9, 9a-1: a System's explicit engineering composition
        // (`system_repositories.rs`) -- deliberately its own route, not
        // `/repos?org_id=` (see that module's own doc for why the two
        // must never be confused).
        .route(
            "/orgs/{id}/system-repositories",
            get(system_repositories::list_system_repositories).post(system_repositories::add_system_repository),
        )
        .route("/orgs/{id}/system-repositories/{repo_id}", axum::routing::delete(system_repositories::remove_system_repository))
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
        // Phase 9g: factual architecture-binding and .gitmodules impact read.
        .route("/repos/{id}/impact", get(impact_analysis::get_impact))
        // Phase 8, 8b: web-editor write path, proposing a new architecture.yaml through a real MR.
        .route("/repos/{id}/architecture/edits", post(architecture_edit::propose_architecture_edit))
        // Real user feedback: environments[].sources[] editable from within the architecture page too.
        .route("/repos/{id}/architecture/sources/edit", post(architecture_edit::propose_source_edit))
        // Phase 9, 9a-5: the stored OpenSpec projection -- health plus the capability/finding list.
        .route("/repos/{id}/spec", get(spec_api::get_spec))
        // add-working-agreement-tool 1.5: this repository's own working
        // agreement (openspec/config.yaml), same source as the
        // get_working_agreement MCP tool.
        .route("/repos/{id}/working-agreement", get(spec_api::get_working_agreement))
        // add-working-agreement-tool 1.11: replace this repository's own
        // platform-side working-agreement declaration (the channel for a
        // repo without openspec/config.yaml).
        .route("/repos/{id}/working-agreement/declaration", put(spec_api::put_repo_working_agreement_declaration))
        .route("/orgs/{id}/working-agreement/declaration", put(spec_api::put_org_working_agreement_declaration))
        // Phase 9 UX: expose whether the asynchronous projection is still
        // catching up with the repository's default branch.
        .route("/repos/{id}/spec/status", get(spec_api::get_spec_status))
        // One capability, with its requirements and their scenarios in position order.
        .route("/repos/{id}/spec/capabilities/{key}", get(spec_api::get_spec_capability))
        // One requirement by its stable or provisional id, with its owning capability.
        .route("/repos/{id}/spec/requirements/{requirement_key}", get(spec_api::get_spec_requirement))
        // Phase 9, 9b-1b: System-level OpenSpec changes. The change
        // projection is read by System/slug because an archived directory's
        // date prefix is metadata, not identity.
        .route("/systems/{id}/spec/changes", get(spec_api::get_spec_changes))
        .route("/systems/{id}/spec/changes/{slug}", get(spec_api::get_spec_change))
        .route("/systems/{id}/spec/changes/{slug}/tasks", get(spec_api::get_spec_change_tasks))
        .route("/systems/{id}/spec/changes/{slug}/snapshot", post(spec_api::create_spec_change_snapshot))
        .route("/systems/{id}/spec/changes/{slug}/repositories/{repo_id}/adopt", post(spec_api::adopt_spec_change))
        // Backlog item 6 (tasks/impove_05_09.md): task 1.7's own
        // `merge_change_set` was fully implemented and documented in
        // openapi.yaml (`mergeChangeSet`) but never actually registered
        // as a route -- a real gap only clippy's dead-code lint surfaced,
        // once this crate's own compile chain could finally reach this
        // far (see `main.rs`'s own test-module doc for why it couldn't
        // before).
        .route("/systems/{id}/spec/changes/{slug}/workspaces/{workspace_id}/merge", post(spec_api::merge_change_set))
        // Phase 9, 9a-6: platform-allocated, immutable requirement ids (D4/D5).
        .route("/systems/{id}/spec/requirement-ids", post(spec_api::allocate_requirement_ids))
        // P1-13: paginated audit-event query API (`audit.rs`).
        .route("/audit-events", get(audit::list_audit_events))
        // NF-20: real MCP tool enumeration over plain REST (`agent_tools.rs`).
        .route("/agent-tools", get(agent_tools::list_agent_tools))
        // NF-26: real Keycloak user lookup, for UI-17's user picker.
        .route("/users", get(users::list_users))
        .route("/pat-identities", get(users::list_pat_identities))
        .route("/me", get(users::get_me))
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
        .route("/repos/{id}/merge-requests/{mr_id}/reopen", post(merge_requests::reopen_merge_request))
        .route("/repos/{id}/merge-requests/{mr_id}/mark-ready", post(merge_requests::mark_ready))
        .route("/repos/{id}/merge-requests/{mr_id}/rerun-verification", post(merge_requests::rerun_verification))
        .route("/repos/{id}/merge-requests/{mr_id}/merge", post(merge_requests::merge_merge_request))
        // P2-5: reviews + CODEOWNERS routing (`merge_requests.rs`).
        .route(
            "/repos/{id}/merge-requests/{mr_id}/reviews",
            get(merge_requests::list_reviews).post(merge_requests::submit_review),
        )
        .route("/repos/{id}/merge-requests/{mr_id}/codeowners", get(merge_requests::get_codeowners_for_mr))
        // Backlog item 4: requested reviewers, distinct from the actual
        // reviews above (`merge_requests.rs`'s own module section doc).
        .route(
            "/repos/{id}/merge-requests/{mr_id}/requested-reviewers",
            get(merge_requests::list_requested_reviewers).post(merge_requests::add_requested_reviewer),
        )
        .route(
            "/repos/{id}/merge-requests/{mr_id}/requested-reviewers/{subject}",
            axum::routing::delete(merge_requests::remove_requested_reviewer),
        )
        // UI-4a: real diff content for an MR (`merge_requests::get_mr_diff`).
        .route("/repos/{id}/merge-requests/{mr_id}/diff", get(merge_requests::get_mr_diff))
        // UI-4d: the actual commit range an MR would add (`merge_requests::get_mr_commits`).
        .route("/repos/{id}/merge-requests/{mr_id}/commits", get(merge_requests::get_mr_commits))
        // UI-4f: every comment across the MR's own commit range, not just the current tip
        // (`merge_requests::get_mr_comments`), plus (task 4.1) posting a comment on the MR itself.
        .route(
            "/repos/{id}/merge-requests/{mr_id}/comments",
            get(merge_requests::get_mr_comments).post(merge_requests::create_mr_comment),
        )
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
        // `review-work-items` task 2.2: one discussion's own next page of
        // replies, by its root comment's id -- shared by both the
        // commit-anchored and MR-anchored comment shapes, since a reply
        // tree looks up its root by comment id, not by sha or mr_id.
        .route("/repos/{id}/comments/{comment_id}/replies", get(commit_comments::list_replies))
        .route("/repos/{id}/comments/{comment_id}/review-task/transition", post(commit_comments::transition_review_task))
        .route("/repos/{id}/comments/{comment_id}/review-task/history", get(commit_comments::list_review_task_history))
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
        // Task 2.2 / `REQ-OPS-007`: this node's aggregate startup-backfill
        // state. Registered next to `/cluster/nodes` because that is this
        // codebase's one existing operator-facing diagnostic namespace --
        // but unlike its neighbour it answers for the process that served
        // the request, not the cluster; see `backfill_status`'s module doc.
        .route("/cluster/backfills", get(backfill_status::get_backfill_status))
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
                state.spec.clone(),
                Arc::new(agentgw::ImpactAnalysis::new(state.authorizer.clone(), state.metadata.clone(), state.architecture.clone(), state.git_backend.clone())),
                state.git_backend.clone(),
                state.search_index.clone(),
                state.merge_requests.clone(),
                state.branch_protection.clone(),
                state.mr_reviews.clone(),
                state.commit_comments.clone(),
                state.code_intel.clone(),
                state.rationale_graph.clone(),
                state.embedder.clone(),
                state.vector_index.clone(),
                state.organizations.clone(),
                state.role_bindings.clone(),
                state.system_repositories.clone(),
                state.git_clone_base_url.clone(),
                state.kata_runtime_class.clone(),
                state.task_references.clone(),
                state.task_tracker.clone(),
                state.keycloak.clone(),
                state.validation_image_allowlist.clone(),
                state.check_runs.clone(),
                state.agent_tasks.clone(),
                state.agent_runs.clone(),
                state.context_packs.clone(),
                state.checkpoints.clone(),
                state.blob_store.clone(),
                Arc::new(mcp_audit::KafkaMcpAuditPublisher::new(state.db_pool.clone())),
                state.mcp_gateway_enabled.clone(),
            )
            .with_rate_limit_config(state.mcp_rate_limit_config)
            .with_agent_run_budget_config(state.agent_run_budget_config)
            .with_agent_run_path_policy_config(state.agent_run_path_policy_config.clone())
            .with_validation_job_runner_if(state.validation_job_runner.clone()),
                state.mcp_allowed_hosts.clone(),
            ),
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
        .layer(axum::middleware::from_fn_with_state(availability_metrics, availability::observe_request))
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
/// See `blob_store_config_from`'s own doc for why boot-time
/// `panic`/`unwrap_used` are allowed here (backlog item 6,
/// `tasks/impove_05_09.md`) rather than silenced project-wide.
#[allow(clippy::panic, clippy::unwrap_used)]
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

// Backlog item 6 (tasks/impove_05_09.md): every other module's own test
// block in this crate (~35 of them) already carries this exact allow with
// a comment pointing back *here* for the explanation -- this project's
// test setup panics loudly on its own precondition failures by design
// (a fixture that can't create its own tempdir, a response the test
// itself just asserted was `StatusCode::OK` failing to parse as the JSON
// shape it expects, ...); that is the *correct* behavior for a test, not
// a live incident `[lints.clippy]`'s crate-wide `deny` was written to
// catch in real request-handling code. This module -- the one every
// other one's comment names -- never actually had the allow applied to
// itself, which nothing could catch: `cargo clippy -p server` failing
// early enough to reach this file's own ~20k lines of test code required
// its dependencies (`agentgw`, `intelligence`) to compile clean first,
// which they didn't until backlog items 6 and 10's own fixes landed
// (`tasks/impove_05_09.md`) -- so this gap was invisible behind two
// upstream compile failures for as long as they existed.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use base64::Engine as _;
    use common::RepoId;
    use std::time::Duration;
    use tower::ServiceExt;
    use uuid::Uuid;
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
        )
        .await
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
    async fn relax_agent_write_trace_for_tests(pool: &sqlx::PgPool) {
        use metadata::AgentWriteTracePolicyRepository as _;
        metadata::PostgresAgentWriteTracePolicyRepository::new(pool.clone())
            .set_deployment(false, Some("test-harness"))
            .await
            .expect("failed to seed the test-harness agent-write trace policy");
    }

    #[tokio::test]
    async fn repeated_initial_task_dispatch_publication_is_deduplicated() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let repo_name = format!("initial-task-dispatch-{}", Uuid::new_v4());
        let (repo_id, _) = create_test_repo(&state, &repo_name).await;
        let task = state
            .agent_tasks
            .create(
                Uuid::new_v4(),
                repo_id,
                "initial dispatch",
                "exercise the durable first-dispatch event",
                metadata::AgentTaskPriority::Normal,
                "alice",
                None,
                None,
                &[],
            )
            .await
            .unwrap();

        agent_tasks::publish_task_status_changed(&state, &task, "created").await;
        agent_tasks::publish_task_status_changed(&state, &task, "created").await;

        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM outbox WHERE repo_id = $1 AND topic = $2 AND event_key = $3 AND payload->>'old_status' = 'created' AND payload->>'new_status' = 'open'",
        )
        .bind(repo_id.as_uuid())
        .bind(events::TASK_STATUS_CHANGED_TOPIC)
        .bind(task.id.to_string())
        .fetch_one(&state.db_pool)
        .await
        .unwrap();
        assert_eq!(count, 1, "reconciliation must leave one durable initial dispatch event");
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

    async fn put_json_as(app: &Router, auth: Option<&str>, uri: &str, body: serde_json::Value) -> (StatusCode, serde_json::Value) {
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

    async fn rev_parse(cwd: &str, rev: &str) -> String {
        let output = tokio::process::Command::new("git")
            .args(["rev-parse", rev])
            .current_dir(cwd)
            .output()
            .await
            .unwrap();
        String::from_utf8_lossy(&output.stdout).trim().to_string()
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
        RouteSpec { method: "GET", path: "/repos/{id}", body: None },
        RouteSpec { method: "PATCH", path: "/repos/{id}", body: Some(r#"{"visibility":"internal"}"#) },
        RouteSpec { method: "DELETE", path: "/repos/{id}", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/tree", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/blob", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/blob/raw", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/commits", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/commits/{sha}/diff", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/refs", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/blame", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/commit-graph", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/fork", body: Some(r#"{"path":"x"}"#) },
        RouteSpec { method: "POST", path: "/pats", body: Some(r#"{"name":"x"}"#) },
        RouteSpec { method: "GET", path: "/pats", body: None },
        RouteSpec { method: "GET", path: "/pats/agent-run-retention", body: None },
        RouteSpec { method: "PUT", path: "/pats/agent-run-retention", body: Some(r#"{"retention_days":14}"#) },
        RouteSpec { method: "DELETE", path: "/pats/{id}", body: None },
        RouteSpec { method: "GET", path: "/ssh-keys", body: None },
        RouteSpec { method: "POST", path: "/ssh-keys", body: Some(r#"{"name":"x","public_key_openssh":"ssh-ed25519 AAAA x"}"#) },
        RouteSpec { method: "DELETE", path: "/ssh-keys/{id}", body: None },
        RouteSpec { method: "GET", path: "/orgs", body: None },
        RouteSpec { method: "GET", path: "/agent-catalog", body: None },
        RouteSpec { method: "GET", path: "/orgs/{id}/model-catalog-secrets", body: None },
        RouteSpec { method: "GET", path: "/orgs/{id}/model-catalog", body: None },
        RouteSpec { method: "POST", path: "/orgs/{id}/model-catalog", body: Some(r#"{"kind":"provider","slug":"x","body":{}}"#) },
        RouteSpec { method: "GET", path: "/model-catalog/{id}", body: None },
        RouteSpec { method: "GET", path: "/model-catalog/{id}/budget", body: None },
        RouteSpec { method: "PUT", path: "/model-catalog/{id}", body: Some(r#"{"expected_version":1,"body":{}}"#) },
        RouteSpec { method: "GET", path: "/model-catalog/{id}/history", body: None },
        RouteSpec { method: "POST", path: "/orgs", body: Some(r#"{"name":"x","slug":"x"}"#) },
        RouteSpec { method: "GET", path: "/orgs/{id}", body: None },
        RouteSpec { method: "PATCH", path: "/orgs/{id}", body: Some(r#"{"slug":"x"}"#) },
        RouteSpec { method: "DELETE", path: "/orgs/{id}", body: None },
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
        RouteSpec { method: "GET", path: "/orgs/{id}/system-repositories", body: None },
        RouteSpec {
            method: "POST",
            path: "/orgs/{id}/system-repositories",
            body: Some(r#"{"repo_id":"00000000-0000-0000-0000-000000000000","role":"IMPLEMENTATION"}"#),
        },
        RouteSpec { method: "DELETE", path: "/orgs/{id}/system-repositories/{repo_id}", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/role-bindings", body: None },
        RouteSpec {
            method: "POST",
            path: "/repos/{id}/role-bindings",
            body: Some(r#"{"subject":"x","role":"reader"}"#),
        },
        RouteSpec { method: "DELETE", path: "/repos/{id}/role-bindings/{binding_id}", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/permissions", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/architecture", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/impact", body: None },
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
        RouteSpec { method: "GET", path: "/repos/{id}/spec", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/working-agreement", body: None },
        RouteSpec { method: "PUT", path: "/repos/{id}/working-agreement/declaration", body: Some("{}") },
        RouteSpec { method: "PUT", path: "/orgs/{id}/working-agreement/declaration", body: Some("{}") },
        RouteSpec { method: "GET", path: "/repos/{id}/spec/status", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/spec/capabilities/{key}", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/spec/requirements/{requirement_key}", body: None },
        RouteSpec { method: "GET", path: "/systems/{id}/spec/changes", body: None },
        RouteSpec { method: "GET", path: "/systems/{id}/spec/changes/{slug}", body: None },
        RouteSpec { method: "GET", path: "/systems/{id}/spec/changes/{slug}/tasks", body: None },
        RouteSpec { method: "POST", path: "/systems/{id}/spec/changes/{slug}/snapshot", body: Some("{}") },
        RouteSpec { method: "POST", path: "/systems/{id}/spec/changes/{slug}/repositories/{repo_id}/adopt", body: None },
        RouteSpec { method: "POST", path: "/systems/{id}/spec/changes/{slug}/workspaces/{workspace_id}/merge", body: Some("{}") },
        RouteSpec { method: "POST", path: "/systems/{id}/spec/requirement-ids", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/branch-protection", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/branch-protection", body: Some(r#"{"pattern":"main"}"#) },
        RouteSpec { method: "DELETE", path: "/repos/{id}/branch-protection/{rule_id}", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/agent-run-path-policy", body: None },
        RouteSpec { method: "PUT", path: "/repos/{id}/agent-run-path-policy", body: Some(r#"{"allowed_path_globs":["**/src/**"]}"#) },
        RouteSpec { method: "DELETE", path: "/repos/{id}/agent-run-path-policy", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/agent-run-action-budget", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/rework-limit", body: None },
        RouteSpec { method: "PUT", path: "/repos/{id}/rework-limit", body: Some(r#"{"max_consecutive":3}"#) },
        RouteSpec { method: "DELETE", path: "/repos/{id}/rework-limit", body: None },
        RouteSpec { method: "PUT", path: "/repos/{id}/agent-run-action-budget", body: Some(r#"{"low_actions":null,"medium_actions":null,"high_actions":null}"#) },
        RouteSpec { method: "DELETE", path: "/repos/{id}/agent-run-action-budget", body: None },
        RouteSpec { method: "GET", path: "/orgs/{id}/branch-protection-defaults", body: None },
        RouteSpec { method: "POST", path: "/orgs/{id}/branch-protection-defaults", body: Some(r#"{"pattern":"main"}"#) },
        RouteSpec { method: "DELETE", path: "/orgs/{id}/branch-protection-defaults/{rule_id}", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/default-reviewers", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/default-reviewers", body: Some(r#"{"subject":"alice"}"#) },
        RouteSpec { method: "DELETE", path: "/repos/{id}/default-reviewers/{subject}", body: None },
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
        RouteSpec { method: "GET", path: "/repos/{id}/tasks", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/tasks", body: Some(r#"{"title":"x"}"#) },
        RouteSpec { method: "GET", path: "/repos/{id}/tasks/{task_id}", body: None },
        RouteSpec { method: "PATCH", path: "/repos/{id}/tasks/{task_id}", body: Some(r#"{"title":"x"}"#) },
        RouteSpec { method: "DELETE", path: "/repos/{id}/tasks/{task_id}", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/tasks/{task_id}/claim", body: Some("{}") },
        RouteSpec { method: "POST", path: "/repos/{id}/tasks/{task_id}/release", body: Some("{}") },
        RouteSpec { method: "POST", path: "/repos/{id}/tasks/{task_id}/complete", body: Some("{}") },
        RouteSpec { method: "POST", path: "/repos/{id}/tasks/{task_id}/cancel", body: Some("{}") },
        RouteSpec { method: "GET", path: "/repos/{id}/tasks/{task_id}/dependencies", body: None },
        RouteSpec {
            method: "POST",
            path: "/repos/{id}/tasks/{task_id}/dependencies",
            body: Some(r#"{"blocking_task_id":"00000000-0000-0000-0000-000000000000"}"#),
        },
        RouteSpec { method: "DELETE", path: "/repos/{id}/tasks/{task_id}/dependencies/{blocking_task_id}", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/tasks/{task_id}/blocked", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/mirrors", body: Some(r#"{"remote_url":"https://example.invalid/x.git"}"#) },
        RouteSpec { method: "GET", path: "/repos/{id}/mirrors", body: None },
        RouteSpec { method: "DELETE", path: "/repos/{id}/mirrors/{mirror_id}", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/import/gitlab-metadata", body: Some(r#"{"gitlab_base_url":"https://gitlab.example","project_path":"group/project"}"#) },
        RouteSpec { method: "GET", path: "/repos/{id}/agent-activity", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/agent-runs", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/agent-runs", body: Some(r#"{"harness":"codex"}"#) },
        RouteSpec { method: "POST", path: "/repos/{id}/managed-job-intents", body: Some(r#"{"dedup_key":"managed:repo:task","task_id":"00000000-0000-0000-0000-000000000000","profile_id":"worker","profile_version":1}"#) },
        RouteSpec { method: "POST", path: "/repos/{id}/tasks/{task_id}/dispatch-evaluation", body: Some(r#"{"dedup_key":"managed:repo:task","state":"waiting","explanation":{"excluded_candidates":[]}}"#) },
        RouteSpec { method: "GET", path: "/repos/{id}/tasks/{task_id}/dispatch-evaluation", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/managed-job-intents/{intent_id}", body: Some(r#"{"state":"run_created","lease_owner":"00000000-0000-0000-0000-000000000000","expected_state":"pending","expected_run_id":null}"#) },
        RouteSpec { method: "POST", path: "/repos/{id}/managed-job-intents/{intent_id}/lease", body: Some(r#"{"lease_owner":"00000000-0000-0000-0000-000000000000"}"#) },
        RouteSpec { method: "GET", path: "/managed-job-intents/due", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/agent-runs/{run_id}", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/agent-runs/{run_id}/model-requests/admit", body: Some(r#"{"request_key":"explore:turn-1","origin":"explore","estimated_input_tokens":20}"#) },
        RouteSpec { method: "GET", path: "/repos/{id}/agent-runs/{run_id}/context-pack", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/agent-runs/policy-evaluations/pending", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/agent-runs/{run_id}/policy-evaluations", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/agent-runs/{run_id}/policy-approvals", body: Some(r#"{"policy_evaluation_id":"00000000-0000-0000-0000-000000000000"}"#) },
        RouteSpec { method: "POST", path: "/repos/{id}/agent-runs/{run_id}/transition", body: Some(r#"{"status":"running"}"#) },
        RouteSpec { method: "POST", path: "/repos/{id}/agent-runs/{run_id}/advisor-consultations", body: Some(r#"{"purpose":"plan"}"#) },
        RouteSpec { method: "POST", path: "/repos/{id}/agent-runs/{run_id}/events", body: Some(r#"{"event":"started","data":{}}"#) },
        RouteSpec { method: "GET", path: "/audit-events", body: None },
        RouteSpec { method: "GET", path: "/agent-tools", body: None },
        RouteSpec { method: "GET", path: "/users", body: None },
        RouteSpec { method: "GET", path: "/pat-identities", body: None },
        RouteSpec { method: "GET", path: "/me", body: None },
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
        RouteSpec { method: "POST", path: "/repos/{id}/merge-requests/{mr_id}/reopen", body: Some("{}") },
        RouteSpec { method: "POST", path: "/repos/{id}/merge-requests/{mr_id}/mark-ready", body: Some("{}") },
        RouteSpec { method: "POST", path: "/repos/{id}/merge-requests/{mr_id}/merge", body: Some("{}") },
        RouteSpec { method: "GET", path: "/repos/{id}/merge-requests/{mr_id}/reviews", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/merge-requests/{mr_id}/reviews", body: Some(r#"{"state":"approved"}"#) },
        RouteSpec { method: "GET", path: "/repos/{id}/merge-requests/{mr_id}/codeowners", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/merge-requests/{mr_id}/requested-reviewers", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/merge-requests/{mr_id}/requested-reviewers", body: Some(r#"{"subject":"alice"}"#) },
        RouteSpec { method: "DELETE", path: "/repos/{id}/merge-requests/{mr_id}/requested-reviewers/{subject}", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/merge-requests/{mr_id}/diff", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/merge-requests/{mr_id}/commits", body: None },
        RouteSpec { method: "GET", path: "/repos/{id}/merge-requests/{mr_id}/comments", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/merge-requests/{mr_id}/comments", body: Some(r#"{"body":"x"}"#) },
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
        RouteSpec { method: "GET", path: "/repos/{id}/comments/{comment_id}/replies", body: None },
        RouteSpec { method: "POST", path: "/repos/{id}/comments/{comment_id}/review-task/transition", body: Some(r#"{"state":"addressed"}"#) },
        RouteSpec { method: "GET", path: "/repos/{id}/comments/{comment_id}/review-task/history", body: None },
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
        // Task 2.2: added to this sweep (and to openapi.yaml) with the
        // route itself, rather than leaving the gap `/cluster/nodes` above
        // had to be retrofitted for.
        RouteSpec { method: "GET", path: "/cluster/backfills", body: None },
        RouteSpec { method: "GET", path: "/search/commits", body: None },
        RouteSpec { method: "GET", path: "/search/code", body: None },
        // agent-work-continuity tasks 2.5/2.6 (REQ-AWC-005/006).
        RouteSpec {
            method: "POST",
            path: "/repos/{id}/external-operations",
            body: Some(r#"{"operation_id":"x","dedup_key":"x","scope":"x","permission":"x","params_digest":"x"}"#),
        },
        RouteSpec { method: "GET", path: "/repos/{id}/external-operations/{operation_id}", body: None },
        RouteSpec {
            method: "POST",
            path: "/repos/{id}/external-operations/{operation_id}/submitted",
            body: Some(r#"{"external_job_id":"x","provenance":"x"}"#),
        },
        RouteSpec {
            method: "POST",
            path: "/repos/{id}/external-operations/{operation_id}/wait",
            body: Some(r#"{"run_id":"00000000-0000-0000-0000-000000000000","checkpoint_id":"00000000-0000-0000-0000-000000000000"}"#),
        },
        RouteSpec {
            method: "POST",
            path: "/repos/{id}/external-operations/{operation_id}/reconcile-result",
            body: Some(r#"{"result":"not_found"}"#),
        },
        RouteSpec { method: "POST", path: "/repos/{id}/external-operations/{operation_id}/cancel", body: Some("{}") },
        // Deliberately not repo-scoped -- see `external_operations.rs`'s own doc for why.
        RouteSpec { method: "GET", path: "/external-operations/due", body: None },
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
            .replace("{repo_id}", &id.to_string())
            .replace("{release_id}", &id.to_string())
            .replace("{asset_id}", &id.to_string())
            .replace("{task_id}", &id.to_string())
            .replace("{blocking_task_id}", &id.to_string())
            .replace("{run_id}", &id.to_string())
            .replace("{workspace_id}", &id.to_string())
            .replace("{comment_id}", &id.to_string())
            .replace("{intent_id}", &id.to_string())
            // `external_operations`'s own id is caller-chosen text, not a
            // Uuid path segment -- same reasoning as `{sha}`/`{name}`
            // below, a placeholder value is fine since this sweep never
            // reaches the handler body.
            .replace("{operation_id}", &id.simple().to_string())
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
    }    /// A root org plus a repository inside it, returning the org id, the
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

    /// Found live 2026-09-17 (unrelated to the change that surfaced it):
    /// `repos::create_repo`'s own authorization `if let Some(org_id) =
    /// req.org_id && let Err(e) = enforce(...) {...} else if
    /// is_strict_org_scoping() {...}` chain had no branch at all for "an
    /// org_id was supplied and the caller *was* authorized for it" -- that
    /// case fell into the `else if`, which unconditionally rejected with
    /// "org_id is required," discarding a valid, authorized org_id as if
    /// it had never been sent. Invisible to every other test in this
    /// suite because none of them run under strict org scoping (the
    /// authorizer defaults to non-strict, matching `CasbinAuthorizer::new`;
    /// only `AppConfig`'s own production default is strict -- see NF-12).
    /// No prior test exercised `POST /repos` under strict scoping at all.
    #[tokio::test]
    async fn create_repo_with_a_valid_authorized_org_id_succeeds_under_strict_org_scoping() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        state.authorizer.set_strict_org_scoping(true);
        let pool = state.db_pool.clone();
        let app = build_app(state.clone());

        let suffix = Uuid::new_v4().simple().to_string();
        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "Acme", common::OrgSlug::new(format!("acme_{suffix}")).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Owner, metadata::Effect::Allow).await;
        let auth = authenticated_as(&pool, "alice").await;

        let (status, body) = post_json_as(
            &app,
            Some(&auth),
            "/repos",
            serde_json::json!({ "path": format!("repo-{suffix}"), "org_id": org_id.as_uuid() }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "a valid, authorized org_id must not be treated as absent: {body:?}");
        assert_eq!(body["org_id"], serde_json::json!(org_id.as_uuid()));
    }

    /// [`create_repo_with_a_valid_authorized_org_id_succeeds_under_strict_org_scoping`]'s
    /// own negative complement: an *unauthorized* org_id must still be
    /// refused (not silently treated as "absent" either).
    #[tokio::test]
    async fn create_repo_with_an_unauthorized_org_id_is_forbidden_under_strict_org_scoping() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        state.authorizer.set_strict_org_scoping(true);
        let pool = state.db_pool.clone();
        let app = build_app(state.clone());

        let suffix = Uuid::new_v4().simple().to_string();
        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "Acme", common::OrgSlug::new(format!("acme_{suffix}")).unwrap())
            .await
            .unwrap();
        let auth = authenticated_as(&pool, "mallory").await;

        let (status, _body) = post_json_as(
            &app,
            Some(&auth),
            "/repos",
            serde_json::json!({ "path": format!("repo-{suffix}"), "org_id": org_id.as_uuid() }),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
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
            .arg("-c")
            .arg("credential.helper=")
            .arg("-c")
            .arg("core.askPass=")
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
            .env_remove("GIT_ASKPASS")
            .env_remove("SSH_ASKPASS")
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

    #[tokio::test]
    async fn repo_agent_run_action_budget_rest_api_inherits_replaces_and_clears_with_read_admin_gates() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let owner = authenticated_as(&pool, "budget-owner").await;
        let reader = authenticated_as(&pool, "budget-reader").await;
        let app = build_app(state);
        let suffix = Uuid::new_v4().simple().to_string();

        let (_, org) = post_json_as(
            &app,
            Some(&owner),
            "/orgs",
            serde_json::json!({"name":"Budget Org", "slug":format!("budget_{suffix}")}),
        )
        .await;
        assert_eq!(org["id"].as_str().is_some(), true, "{org}");
        let (_, repo) = post_json_as(
            &app,
            Some(&owner),
            "/repos",
            serde_json::json!({"path":format!("budget-{suffix}"), "org_id":org["id"]}),
        )
        .await;
        assert_eq!(repo["id"].as_str().is_some(), true, "{repo}");
        let uri = format!("/repos/{}/agent-run-action-budget", repo["id"].as_str().unwrap());

        let (status, inherited) = get_json_as(&app, Some(&owner), &uri).await;
        assert_eq!(status, StatusCode::OK, "{inherited}");
        assert_eq!(inherited["low_actions"], serde_json::Value::Null);
        assert_eq!(inherited["effective_low_actions"], 100);
        assert_eq!(inherited["effective_medium_actions"], 50);
        assert_eq!(inherited["effective_high_actions"], 10);
        assert_eq!(inherited["low_source"], "deployment");

        let (status, configured) = put_json_as(
            &app,
            Some(&owner),
            &uri,
            serde_json::json!({"low_actions":0,"medium_actions":7,"high_actions":null}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{configured}");
        assert_eq!(configured["low_actions"], 0);
        assert_eq!(configured["effective_low_actions"], 0);
        assert_eq!(configured["effective_medium_actions"], 7);
        assert_eq!(configured["effective_high_actions"], 10);
        assert_eq!(configured["low_source"], "repository");
        assert_eq!(configured["high_source"], "deployment");

        let (status, invalid) = put_json_as(
            &app,
            Some(&owner),
            &uri,
            serde_json::json!({"low_actions":-1,"medium_actions":null,"high_actions":null}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
        let (_, unchanged) = get_json_as(&app, Some(&owner), &uri).await;
        assert_eq!(unchanged["low_actions"], 0, "invalid replacement must not alter stored policy");

        let (_, binding) = post_json_as(
            &app,
            Some(&owner),
            &format!("/repos/{}/role-bindings", repo["id"].as_str().unwrap()),
            serde_json::json!({"subject":"budget-reader", "role":"reader"}),
        )
        .await;
        assert!(binding["id"].as_str().is_some(), "{binding}");
        let (status, _) = get_json_as(&app, Some(&reader), &uri).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = put_json_as(&app, Some(&reader), &uri, serde_json::json!({"low_actions":2})).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = delete_as(&app, Some(&reader), &uri).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        let (status, _) = delete_as(&app, Some(&owner), &uri).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (_, cleared) = get_json_as(&app, Some(&owner), &uri).await;
        assert_eq!(cleared["low_actions"], serde_json::Value::Null);
        assert_eq!(cleared["effective_low_actions"], 100);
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

    /// `agent-call-observability`: MCP tool calls are recorded as real,
    /// ACL-scoped provenance rows, readable back through the same tool.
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

    /// `agent-call-observability` REQ-AOBS-001: a read-only MCP tool call
    /// is now recorded the same way a write action already was, both when
    /// it succeeds and when it's refused -- proven against `list_agent_runs`
    /// (a plain, `Action::Read` tool untouched by this feature's own
    /// `list_agent_activity` exclusion, so this test's own two calls don't
    /// inflate the very log they're checking). Asserted directly against
    /// `agent_provenance`, not through `list_agent_activity` itself, for
    /// the same reason.
    #[tokio::test]
    async fn read_only_mcp_tool_calls_are_recorded_on_success_and_on_denial() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "Read Obs Org", common::OrgSlug::new(format!("read_obs_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "read-obs-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("read-obs-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;

        let unreadable_org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(unreadable_org_id, None, "Read Obs Other Org", common::OrgSlug::new(format!("read_obs_other_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        let unreadable_repo_id = RepoId::generate();
        state.git_backend.create_repo(unreadable_repo_id).await.unwrap();
        state
            .metadata
            .create_repository(unreadable_repo_id, common::RepoPath::new(format!("read-obs-unreadable-{}", Uuid::new_v4().simple())).unwrap(), Some(unreadable_org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();

        let agent_token = auth::pat::create_agent(&pool, "read-obs-agent", "read obs agent", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let app = build_app(state);

        let session_id = mcp_initialize(&app).await;
        let listed = mcp_call_tool(&app, &session_id, Some(&bearer), "list_agent_runs", serde_json::json!({ "repo_id": repo_id.as_uuid() })).await;
        assert!(listed["result"]["structuredContent"].is_object(), "list_agent_runs should succeed for a readable repo: {listed}");

        let session_id = mcp_initialize(&app).await;
        let denied = mcp_call_tool(&app, &session_id, Some(&bearer), "list_agent_runs", serde_json::json!({ "repo_id": unreadable_repo_id.as_uuid() })).await;
        let denied_is_error = denied["error"].is_object() || denied["result"]["isError"] == serde_json::json!(true);
        assert!(denied_is_error, "list_agent_runs against an unreadable repo must be rejected, got {denied}");

        let success_row: (String, Option<String>) =
            sqlx::query_as("SELECT action, outcome FROM agent_provenance WHERE repo_id = $1 AND action = 'list_agent_runs'")
                .bind(repo_id.as_uuid())
                .fetch_one(&pool)
                .await
                .unwrap_or_else(|e| panic!("the successful list_agent_runs call must be recorded: {e}"));
        assert_eq!(success_row.0, "list_agent_runs");
        assert!(success_row.1.is_none(), "a successful call must record no outcome, matching every existing write-tool call site's own convention, got {:?}", success_row.1);

        let denied_row: (String, Option<String>) =
            sqlx::query_as("SELECT action, outcome FROM agent_provenance WHERE repo_id = $1 AND action = 'list_agent_runs'")
                .bind(unreadable_repo_id.as_uuid())
                .fetch_one(&pool)
                .await
                .unwrap_or_else(|e| panic!("the denied list_agent_runs call must be recorded too: {e}"));
        assert_eq!(denied_row.0, "list_agent_runs");
        assert!(denied_row.1.as_deref().is_some_and(|o| o.starts_with("error: ")), "a denied call must record an error outcome, got {:?}", denied_row.1);
    }

    /// `agent-call-observability` REQ-AOBS-002: found live while verifying
    /// task 1.3 -- the first cut of task 1.1 recorded a read-only call's
    /// `agent_provenance` row with `agent_run_id` always `None`, so it
    /// could never show up in that specific run's own timeline
    /// (`agent_run_timeline`'s query filters `WHERE agent_run_id = $1`),
    /// only in the repo-wide `list_agent_activity` view -- silently
    /// falling short of this requirement's own "a run's timeline shows
    /// both classes of action" scenario. Fixed by reading the run-scoped
    /// child grant's own bound run id (`claims.agent_scope.agent_run_id`,
    /// already set on every grant `create_agent_run` mints) into
    /// `ProvenanceMeta.agent_run_id` -- no new tool parameter needed, the
    /// data was already there. This proves the fix, not just the fact
    /// that a row gets written at all (already covered above).
    #[tokio::test]
    async fn a_read_only_call_through_a_run_scoped_grant_appears_in_that_runs_own_timeline() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "Read Run Obs Org", common::OrgSlug::new(format!("read_run_obs_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "read-run-obs-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("read-run-obs-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;

        let agent_token = auth::pat::create_agent(&pool, "read-run-obs-agent", "read run obs agent", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let app = build_app(state);

        let session_id = mcp_initialize(&app).await;
        let created = mcp_call_tool(&app, &session_id, Some(&bearer), "create_agent_run", serde_json::json!({ "repo_id": repo_id.as_uuid(), "harness": "read-run-obs-test" })).await;
        let run_id = Uuid::parse_str(created["result"]["structuredContent"]["id"].as_str().expect("create_agent_run failed")).unwrap();
        let grant_bearer = format!("Bearer {}", created["result"]["structuredContent"]["grant_token"].as_str().unwrap());

        let session_id = mcp_initialize(&app).await;
        let capabilities = mcp_call_tool(&app, &session_id, Some(&grant_bearer), "list_capabilities", serde_json::json!({ "repo_id": repo_id.as_uuid() })).await;
        assert!(capabilities["result"]["structuredContent"].is_object() || capabilities["error"].is_object(), "got {capabilities}");

        let session_id = mcp_initialize(&app).await;
        let run = mcp_call_tool(&app, &session_id, Some(&bearer), "get_agent_run", serde_json::json!({ "repo_id": repo_id.as_uuid(), "run_id": run_id })).await;
        let timeline = run["result"]["structuredContent"]["timeline"].as_array().unwrap_or_else(|| panic!("expected a timeline array, got {run}"));
        assert!(
            timeline.iter().any(|entry| entry["action"] == serde_json::json!("list_capabilities")),
            "the run-scoped list_capabilities call must appear in this exact run's own timeline, got {timeline:?}"
        );
    }

    /// `agent-run-usage-reporting` (REQ-AOBS-003): a harness reports its
    /// own usage on `transition_agent_run` (both MCP and REST), the
    /// values persist, and a later transition that omits them does not
    /// erase what an earlier one reported -- the same `COALESCE`
    /// contract `crates/metadata/src/agent_run.rs`'s own unit tests
    /// already prove at the repository layer, proven here end to end
    /// through the real MCP and REST surfaces a harness actually calls.
    #[tokio::test]
    async fn transition_agent_run_records_self_reported_usage_over_mcp_and_rest_without_erasure() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "Usage Report Org", common::OrgSlug::new(format!("usage_report_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "usage-report-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("usage-report-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;

        let agent_token = auth::pat::create_agent(&pool, "usage-report-agent", "usage report agent", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let app = build_app(state);

        let session_id = mcp_initialize(&app).await;
        let created = mcp_call_tool(&app, &session_id, Some(&bearer), "create_agent_run", serde_json::json!({ "repo_id": repo_id.as_uuid(), "harness": "usage-report-test" })).await;
        let run_id = Uuid::parse_str(created["result"]["structuredContent"]["id"].as_str().expect("create_agent_run failed")).unwrap();
        let grant_bearer = format!("Bearer {}", created["result"]["structuredContent"]["grant_token"].as_str().unwrap());

        // Transition to `running`, self-reporting usage in the same call.
        let session_id = mcp_initialize(&app).await;
        let running = mcp_call_tool(
            &app,
            &session_id,
            Some(&grant_bearer),
            "transition_agent_run",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "run_id": run_id, "status": "running",
                "input_tokens": 1000, "output_tokens": 250, "reported_cost_micros": 4200, "usage_source": "claude-code-cli",
            }),
        )
        .await;
        assert_eq!(running["result"]["structuredContent"]["input_tokens"], serde_json::json!(1000), "got {running}");
        assert_eq!(running["result"]["structuredContent"]["output_tokens"], serde_json::json!(250));
        assert_eq!(running["result"]["structuredContent"]["reported_cost_micros"], serde_json::json!(4200));
        assert_eq!(running["result"]["structuredContent"]["usage_source"], serde_json::json!("claude-code-cli"));

        // A later transition that reports no usage must not erase it.
        let session_id = mcp_initialize(&app).await;
        let waiting = mcp_call_tool(
            &app,
            &session_id,
            Some(&grant_bearer),
            "transition_agent_run",
            serde_json::json!({ "repo_id": repo_id.as_uuid(), "run_id": run_id, "status": "waiting_feedback" }),
        )
        .await;
        assert_eq!(waiting["result"]["structuredContent"]["input_tokens"], serde_json::json!(1000), "a usage-less transition must not erase the earlier reported value, got {waiting}");
        assert_eq!(waiting["result"]["structuredContent"]["usage_source"], serde_json::json!("claude-code-cli"));

        // The REST route mirrors the same contract -- resume, then report
        // fresh usage on the terminal transition through REST this time.
        let rest_bearer = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", agent_token.token)));
        let (status, resumed) = post_json_as(&app, Some(&rest_bearer), &format!("/repos/{repo_id}/agent-runs/{run_id}/transition"), serde_json::json!({ "status": "running" })).await;
        assert_eq!(status, StatusCode::OK, "{resumed}");
        assert_eq!(resumed["input_tokens"], serde_json::json!(1000), "resuming with no usage fields over REST must not erase the earlier MCP-reported value either, got {resumed}");

        let (status, completed) = post_json_as(
            &app,
            Some(&rest_bearer),
            &format!("/repos/{repo_id}/agent-runs/{run_id}/transition"),
            serde_json::json!({ "status": "completed", "input_tokens": 5000, "output_tokens": 1200, "usage_source": "claude-code-cli" }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{completed}");
        assert_eq!(completed["input_tokens"], serde_json::json!(5000), "REST's own usage report must overwrite the earlier MCP-reported value when actually provided, got {completed}");
        assert_eq!(completed["output_tokens"], serde_json::json!(1200));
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
        let app = build_app(state);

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

    /// A repository whose default branch `main` is protected (with a required check),
    /// plus `extra_rules` (patterns protected against direct pushes), and an agent that
    /// opens one Agent Run. Returns the app, the run's own grant bearer, its id and the
    /// repository; the run's risk class is the `create_agent_run` answer's.
    async fn protected_repo_with_a_run(extra_rules: &[&str]) -> (Router, String, Uuid, RepoId, serde_json::Value, tempfile::TempDir) {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        let suffix = Uuid::new_v4().simple().to_string();
        state.organizations.create_organization(org_id, None, "Action Protection Org", common::OrgSlug::new(format!("action_protection_{suffix}")).unwrap()).await.unwrap();
        let subject = format!("action-protection-agent-{suffix}");
        bind_and_invalidate(&state, org_id, &subject, metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("action-protection-{suffix}")).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;
        state.branch_protection.create_rule(Uuid::new_v4(), repo_id, "main", true, true, 0, 0, &["ci".to_string()], &[]).await.unwrap();
        for pattern in extra_rules {
            state.branch_protection.create_rule(Uuid::new_v4(), repo_id, pattern, true, true, 0, 0, &[], &[]).await.unwrap();
        }
        let agent_token = auth::pat::create_agent(&pool, &subject, "action protection agent", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let app = build_app(state);
        let session_id = mcp_initialize(&app).await;
        let created = mcp_call_tool(&app, &session_id, Some(&bearer), "create_agent_run", serde_json::json!({ "repo_id": repo_id.as_uuid(), "harness": "action-protection-test" })).await;
        let run = created["result"]["structuredContent"].clone();
        assert!(run["id"].is_string(), "the run must be created: {created}");
        let grant = format!("Bearer {}", run["grant_token"].as_str().unwrap());
        let run_id = Uuid::parse_str(run["id"].as_str().unwrap()).unwrap();
        (app, grant, run_id, repo_id, run, repo_root)
    }

    fn is_refusal(answer: &serde_json::Value) -> bool {
        answer["error"].is_object() || answer["result"]["isError"] == serde_json::json!(true)
    }

    fn refusal_text(answer: &serde_json::Value) -> String {
        answer["error"]["message"].as_str().map(str::to_owned).unwrap_or_else(|| answer.to_string())
    }

    async fn propose_in_run(app: &Router, grant: &str, repo_id: RepoId, run_id: Uuid, branch: &str, path: &str) -> serde_json::Value {
        let session_id = mcp_initialize(app).await;
        mcp_call_tool(
            app,
            &session_id,
            Some(grant),
            "propose_file_change",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "agent_run_id": run_id, "new_branch": branch, "files": [{"path": path, "content": "x\n"}],
                "message": "change", "author_name": "Agent", "author_email": "agent@example.com",
            }),
        )
        .await
    }

    /// `agent-run-action-scoped-protection` REQ-AEP-010: a protected default branch used
    /// to make every run HIGH, so every write and every draft MR waited for a human even
    /// though the run only ever writes a new branch. The run is MEDIUM (the branch's
    /// required check still counts), and a write to a new branch that no rule covers, and
    /// the draft MR for it, go through.
    #[tokio::test]
    async fn a_run_in_a_repository_with_only_the_default_branch_protected_is_not_high_and_its_new_branch_and_draft_mr_need_no_human() {
        let (app, grant, run_id, repo_id, run, _guard) = protected_repo_with_a_run(&[]).await;
        assert_eq!(run["risk_class"], "MEDIUM", "{run}");
        let proposed = propose_in_run(&app, &grant, repo_id, run_id, "agent/free", "app/src/lib.rs").await;
        assert!(proposed["result"]["structuredContent"]["commit"].is_string(), "a write to a new unprotected branch must not wait for a human: {proposed}");
        let session_id = mcp_initialize(&app).await;
        let opened = mcp_call_tool(
            &app,
            &session_id,
            Some(&grant),
            "open_merge_request",
            serde_json::json!({ "repo_id": repo_id.as_uuid(), "agent_run_id": run_id, "source_branch": "agent/free", "title": "draft" }),
        )
        .await;
        assert!(opened["result"]["structuredContent"]["id"].is_string(), "a draft MR must not wait for a human: {opened}");
        assert_eq!(opened["result"]["structuredContent"]["is_draft"], true, "{opened}");
    }

    /// The other half of REQ-AEP-010: a branch a rule covers is still a human decision,
    /// and a name that merely looks like an agent branch does not get around the rule.
    #[tokio::test]
    async fn a_write_to_a_branch_that_a_protection_rule_covers_still_needs_a_human_whatever_its_name() {
        let (app, grant, run_id, repo_id, _run, _guard) = protected_repo_with_a_run(&["release/*", "agent/locked-*"]).await;
        for branch in ["release/v2", "agent/locked-1"] {
            let refused = propose_in_run(&app, &grant, repo_id, run_id, branch, "app/src/lib.rs").await;
            assert!(is_refusal(&refused), "{branch} is covered by a rule and must be held for a human: {refused}");
            let text = refusal_text(&refused);
            assert!(text.contains("human_gate") || text.contains("human approval") || text.contains("escalate"), "{branch}: {text}");
        }
    }

    /// REQ-AEP-011: lowering the class gives the run no more authority. A path outside
    /// the allowlist is still refused, and marking a merge request ready is not an
    /// action a MEDIUM run has.
    #[tokio::test]
    async fn a_run_that_needs_no_human_still_cannot_write_outside_the_allowlist_or_mark_a_merge_request_ready() {
        let (app, grant, run_id, repo_id, _run, _guard) = protected_repo_with_a_run(&[]).await;
        let outside = propose_in_run(&app, &grant, repo_id, run_id, "agent/outside", "docs/notes.md").await;
        assert!(is_refusal(&outside), "a path outside the allowlist must be refused: {outside}");
        assert!(refusal_text(&outside).contains("outside the run risk policy") || refusal_text(&outside).contains("not allowed"), "{}", refusal_text(&outside));

        let proposed = propose_in_run(&app, &grant, repo_id, run_id, "agent/ready", "app/src/lib.rs").await;
        assert!(proposed["result"]["structuredContent"]["commit"].is_string(), "{proposed}");
        let session_id = mcp_initialize(&app).await;
        let opened = mcp_call_tool(&app, &session_id, Some(&grant), "open_merge_request", serde_json::json!({ "repo_id": repo_id.as_uuid(), "agent_run_id": run_id, "source_branch": "agent/ready", "title": "draft" })).await;
        let mr_id = opened["result"]["structuredContent"]["id"].as_str().expect("the draft MR must open").to_owned();
        let session_id2 = mcp_initialize(&app).await;
        let ready = mcp_call_tool(&app, &session_id2, Some(&grant), "mark_ready", serde_json::json!({ "repo_id": repo_id.as_uuid(), "mr_id": mr_id, "agent_run_id": run_id })).await;
        assert!(is_refusal(&ready), "a run must not mark a merge request ready: {ready}");
        let _ = session_id;
    }

    /// `agent-authored-proposal` (REQ-AAP-001/002/004/006/007): a conversation whose
    /// exact intent/spec version a person approved, in a repository that is a System's
    /// spec repository with three requirement ids allocated through the platform, and
    /// an agent run that may submit a proposal for it.
    struct ProposalFixture {
        app: Router,
        grant: String,
        agent_bearer: String,
        run_id: Uuid,
        repo_id: RepoId,
        session_id: Uuid,
        ids: Vec<String>,
        pool: sqlx::PgPool,
        git_backend: std::sync::Arc<dyn git::GitBackend>,
        state: AppState,
        subject: String,
        _guard: tempfile::TempDir,
    }

    async fn proposal_fixture(approve: bool) -> ProposalFixture {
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
            conversations.approve_version(session.id, "intent-v1", "spec-v1", "intent-v1", "spec-v1", "human-reviewer", "approval-1", None, &serde_json::json!({}), &[]).await.unwrap();
        }
        let sid = mcp_initialize(&app).await;
        let created = mcp_call_tool(&app, &sid, Some(&bearer), "create_agent_run", serde_json::json!({ "repo_id": repo_id.as_uuid(), "harness": "propose-test" })).await;
        let run = created["result"]["structuredContent"].clone();
        let grant = format!("Bearer {}", run["grant_token"].as_str().unwrap_or_else(|| panic!("run must be created: {created}")));
        ProposalFixture { state: kept_state, subject: subject.clone(), app, grant, agent_bearer: bearer.clone(), run_id: Uuid::parse_str(run["id"].as_str().unwrap()).unwrap(), repo_id, session_id: session.id, ids, pool, git_backend, _guard: repo_root }
    }

    fn a_real_proposal(ids: &[String]) -> serde_json::Value {
        let spec = format!("## ADDED Requirements\n\n### Requirement: Модель видна под ответом\n<!-- id: {} -->\nСтраница разговора MUST показывать модель, которой дан ответ.\nИсточник: message:1, file:seed.txt\n\n#### Scenario: Ответ с моделью\n- **WHEN** explorer ответил\n- **THEN** под ответом видна модель\n", ids[0]);
        let tasks = format!("## 1. Реализация\n\n- [ ] 1.1 Показать модель под ответом explorer'а на странице разговора (Sonnet; {}; доказательство: живой прогон показывает модель ответа; ловушка: страница берёт модель из настроек, а не из запуска)\n", ids[0]);
        serde_json::json!({ "slug": "show-model", "title": "Показывать модель ответа", "intent": "# Модель ответа\n\nЧеловек просит видеть модель под ответом.\n", "proposal": "# Почему\nНе видно, какая модель ответила.\n", "design": "# Дизайн\nСобытие ответа несёт модель запуска.\n", "tasks": tasks, "specs": [{ "capability": "model-display", "content": spec }] })
    }

    async fn submit(fixture: &ProposalFixture, client_event_id: &str, mut proposal: serde_json::Value) -> serde_json::Value {
        proposal["repo_id"] = serde_json::json!(fixture.repo_id.as_uuid());
        proposal["session_id"] = serde_json::json!(fixture.session_id);
        proposal["agent_run_id"] = serde_json::json!(fixture.run_id);
        proposal["client_event_id"] = serde_json::json!(client_event_id);
        let session_id = mcp_initialize(&fixture.app).await;
        mcp_call_tool(&fixture.app, &session_id, Some(&fixture.grant), "submit_proposal", proposal).await
    }

    async fn proposal_merge_requests(fixture: &ProposalFixture) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM merge_request WHERE source_branch LIKE $1").bind(format!("agent/proposal/{}/%", fixture.session_id)).fetch_one(&fixture.pool).await.unwrap()
    }

    fn output(answer: &serde_json::Value) -> serde_json::Value {
        assert!(answer["result"]["structuredContent"].is_object(), "the tool answered no structured result: {answer}");
        answer["result"]["structuredContent"].clone()
    }

    /// The run a proposal request dispatches: it carries the request's own task, claimed by the
    /// agent, as the controller's run would. `request_proposal_input` parks exactly that task.
    async fn with_a_run_carrying_the_proposal_request(fixture: ProposalFixture) -> ProposalFixture {
        let operations = fixture.state.spec.ensure_operations_change(fixture.repo_id).await.unwrap();
        let (task, _link, _) = metadata::conversation::request_proposal(&fixture.pool, fixture.state.conversations.as_ref(), fixture.state.agent_tasks.as_ref(), fixture.repo_id, fixture.session_id, "ask-1", &fixture.subject, "Write the proposal", operations.id).await.unwrap();
        let sid = mcp_initialize(&fixture.app).await;
        let claimed = mcp_call_tool(&fixture.app, &sid, Some(&fixture.agent_bearer), "claim_task", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "task_id": task.id })).await;
        assert!(claimed["result"]["structuredContent"].is_object(), "{claimed}");
        let made = mcp_call_tool(&fixture.app, &sid, Some(&fixture.agent_bearer), "create_agent_run", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "harness": "propose-test", "agent_task_id": task.id, "repository_change_id": operations.id })).await;
        let run = &made["result"]["structuredContent"];
        let grant = format!("Bearer {}", run["grant_token"].as_str().unwrap_or_else(|| panic!("run must be created: {made}")));
        let run_id = Uuid::parse_str(run["id"].as_str().unwrap()).unwrap();
        ProposalFixture { grant, run_id, ..fixture }
    }

    async fn call_as_run(fixture: &ProposalFixture, tool: &str, arguments: serde_json::Value) -> serde_json::Value {
        let session_id = mcp_initialize(&fixture.app).await;
        mcp_call_tool(&fixture.app, &session_id, Some(&fixture.grant), tool, arguments).await
    }

    async fn the_run_reads_seed_txt(fixture: &ProposalFixture) {
        let read = call_as_run(fixture, "get_file_content", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "path": "seed.txt" })).await;
        assert!(read["result"]["structuredContent"].is_object(), "{read}");
    }

    async fn run_sources(fixture: &ProposalFixture) -> Vec<(String, String)> {
        sqlx::query_as("SELECT kind, reference FROM agent_run_source WHERE agent_run_id = $1 ORDER BY kind, reference").bind(fixture.run_id).fetch_all(&fixture.pool).await.unwrap()
    }

    #[tokio::test]
    async fn a_requirement_a_run_reads_is_written_down_as_a_source_of_that_run() {
        let fixture = proposal_fixture(true).await;
        let (system_id,): (Uuid,) = sqlx::query_as("SELECT system_id FROM system_repository WHERE repo_id = $1 LIMIT 1").bind(fixture.repo_id.as_uuid()).fetch_one(&fixture.pool).await.unwrap();
        let capability = spec::Capability {
            id: "old".to_string(),
            title: None,
            purpose: None,
            requirements: vec![spec::Requirement { id: spec::RequirementId::Stable("REQ-OLD-004".to_string()), name: "Old rule".to_string(), text: "The platform MUST keep the old rule.".to_string(), scenarios: vec![] }],
            findings: vec![],
        };
        spec::SpecStore::new(fixture.pool.clone()).replace_specs(fixture.repo_id, Some(system_id), spec::SpecScope::System, "sha1", &[capability]).await.unwrap();
        let read = call_as_run(&fixture, "get_requirement", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "requirement_key": "REQ-OLD-004" })).await;
        assert!(read["result"]["structuredContent"].is_object(), "{read}");
        assert_eq!(run_sources(&fixture).await, vec![("requirement".to_string(), "REQ-OLD-004".to_string())]);
    }

    /// REQ-AAP-005: what a run may cite is what the platform saw its read tools return.
    #[tokio::test]
    async fn what_a_runs_read_tools_return_is_written_down_by_the_platform_and_only_for_that_run() {
        let fixture = proposal_fixture(true).await;
        assert_eq!(run_sources(&fixture).await, vec![]);
        let read = call_as_run(&fixture, "get_file_content", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "path": "seed.txt" })).await;
        assert!(read["result"]["structuredContent"].is_object(), "{read}");
        assert_eq!(run_sources(&fixture).await, vec![("file".to_string(), "seed.txt".to_string())]);
        // A path that does not exist returned nothing, so nothing was seen.
        let missing = call_as_run(&fixture, "get_file_content", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "path": "no/such/file.rs" })).await;
        assert!(missing["error"].is_object() || missing["result"]["isError"] == serde_json::json!(true), "{missing}");
        assert_eq!(run_sources(&fixture).await.len(), 1, "a failed read is not a source");
        // The same read with the agent's own unscoped token belongs to no run.
        let session_id = mcp_initialize(&fixture.app).await;
        let unscoped = mcp_call_tool(&fixture.app, &session_id, Some(&fixture.agent_bearer), "get_file_content", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "path": "seed.txt" })).await;
        assert!(unscoped["result"]["structuredContent"].is_object(), "{unscoped}");
        let (total,): (i64,) = sqlx::query_as("SELECT count(*) FROM agent_run_source s JOIN agent_run r ON r.id = s.agent_run_id WHERE r.repo_id = $1").bind(fixture.repo_id.as_uuid()).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!(total, 1, "an unscoped read is nobody's source: only the run's own read is on record for this repository");
    }

    #[tokio::test]
    async fn a_valid_proposal_becomes_one_branch_and_one_draft_merge_request_marked_as_written_by_the_agent() {
        let fixture = proposal_fixture(true).await;
        the_run_reads_seed_txt(&fixture).await;
        let first = output(&submit(&fixture, "proposal-1", a_real_proposal(&fixture.ids)).await);
        assert_eq!(first["outcome"], "created", "{first}");
        let branch = first["branch"].as_str().unwrap().to_owned();
        assert_eq!(branch, format!("agent/proposal/{}/show-model", fixture.session_id));
        assert!(fixture.git_backend.list_refs(fixture.repo_id).await.unwrap().iter().any(|r| r.name == format!("refs/heads/{branch}")));
        assert_eq!(proposal_merge_requests(&fixture).await, 1);
        let (draft,): (bool,) = sqlx::query_as("SELECT is_draft FROM merge_request WHERE id = $1").bind(Uuid::parse_str(first["merge_request_id"].as_str().unwrap()).unwrap()).fetch_one(&fixture.pool).await.unwrap();
        assert!(draft, "the proposal MR is a draft a person must promote");
        let (authored,): (Option<String>,) = sqlx::query_as("SELECT payload->>'authored' FROM conversation_event WHERE session_id = $1 AND client_event_id = 'proposal-1'").bind(fixture.session_id).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!(authored.as_deref(), Some("agent-authored"));

        let again = output(&submit(&fixture, "proposal-1", a_real_proposal(&fixture.ids)).await);
        assert_eq!(again["outcome"], "created");
        assert_eq!(again["merge_request_id"], first["merge_request_id"], "a retry returns the proposal already made");
        assert_eq!(proposal_merge_requests(&fixture).await, 1, "and creates no second one");
    }

    #[tokio::test]
    async fn an_invalid_proposal_is_returned_once_for_repair_and_the_repaired_one_becomes_the_merge_request() {
        let fixture = proposal_fixture(true).await;
        the_run_reads_seed_txt(&fixture).await;
        let mut bad = a_real_proposal(&fixture.ids);
        bad["specs"][0]["content"] = serde_json::json!(bad["specs"][0]["content"].as_str().unwrap().replace(&fixture.ids[0], "REQ-TST-777"));
        bad["tasks"] = serde_json::json!(bad["tasks"].as_str().unwrap().replace(&fixture.ids[0], "REQ-TST-777"));
        let first = output(&submit(&fixture, "attempt-1", bad).await);
        assert_eq!(first["outcome"], "repair", "{first}");
        assert!(first["problems"].as_array().unwrap().iter().any(|p| p["code"] == "requirement_id_not_issued" && p["subject"] == "REQ-TST-777"), "{first}");
        assert_eq!(proposal_merge_requests(&fixture).await, 0, "nothing is offered to a person yet");

        let second = output(&submit(&fixture, "attempt-2", a_real_proposal(&fixture.ids)).await);
        assert_eq!(second["outcome"], "created", "{second}");
        assert_eq!(proposal_merge_requests(&fixture).await, 1);
    }

    #[tokio::test]
    async fn a_second_invalid_proposal_ends_the_run_as_proposal_invalid_with_no_merge_request_and_no_template() {
        let fixture = proposal_fixture(true).await;
        let mut template = a_real_proposal(&fixture.ids);
        template["tasks"] = serde_json::json!("## 1. Работа\n\n- [ ] Реализовать вертикальный срез GOAL-001\n");
        let first = output(&submit(&fixture, "attempt-1", template.clone()).await);
        assert_eq!(first["outcome"], "repair", "{first}");
        let second = output(&submit(&fixture, "attempt-2", template.clone()).await);
        assert_eq!(second["outcome"], "proposal_invalid", "{second}");
        assert_eq!(proposal_merge_requests(&fixture).await, 0, "no proposal exists");
        assert!(!fixture.git_backend.list_refs(fixture.repo_id).await.unwrap().iter().any(|r| r.name.contains("agent/proposal/")), "and no branch");
        let (status, outcome): (String, Option<String>) = sqlx::query_as("SELECT status, outcome FROM agent_run WHERE id = $1").bind(fixture.run_id).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!((status.as_str(), outcome.as_deref()), ("failed", Some("proposal_invalid")));
        let (invalid_events,): (i64,) = sqlx::query_as("SELECT count(*) FROM conversation_event WHERE session_id = $1 AND payload->>'action' = 'proposal_invalid'").bind(fixture.session_id).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!(invalid_events, 1, "the reason is in the conversation");
        let third = submit(&fixture, "attempt-3", a_real_proposal(&fixture.ids)).await;
        assert!(third["error"].is_object() || third["result"]["isError"] == serde_json::json!(true), "a run that ended writes no more: {third}");
        assert_eq!(proposal_merge_requests(&fixture).await, 0);
    }

    /// REQ-AAP-005 and the trap of task 2.3: the file exists in the repository, but this run
    /// never opened it, so it is not a source.
    #[tokio::test]
    async fn a_source_the_run_never_saw_or_a_message_that_does_not_exist_is_sent_back_for_repair() {
        let fixture = proposal_fixture(true).await;
        let unread = output(&submit(&fixture, "attempt-1", a_real_proposal(&fixture.ids)).await);
        assert_eq!(unread["outcome"], "repair", "{unread}");
        assert!(unread["problems"].as_array().unwrap().iter().any(|p| p["code"] == "source_not_seen" && p["detail"].as_str().unwrap().contains("seed.txt")), "{unread}");
        assert_eq!(proposal_merge_requests(&fixture).await, 0);

        the_run_reads_seed_txt(&fixture).await;
        let mut invented = a_real_proposal(&fixture.ids);
        invented["specs"][0]["content"] = serde_json::json!(invented["specs"][0]["content"].as_str().unwrap().replace("message:1", "message:99"));
        let wrong_message = output(&submit(&fixture, "attempt-2", invented).await);
        assert!(wrong_message["problems"].as_array().unwrap().iter().any(|p| p["code"] == "source_unknown_message"), "{wrong_message}");
        assert_eq!(wrong_message["outcome"], "proposal_invalid", "the second failed check ends the run: {wrong_message}");
    }

    #[tokio::test]
    async fn a_requirement_that_cites_nothing_is_sent_back_and_the_cited_proposal_then_becomes_the_merge_request() {
        let fixture = proposal_fixture(true).await;
        the_run_reads_seed_txt(&fixture).await;
        let mut bare = a_real_proposal(&fixture.ids);
        bare["specs"][0]["content"] = serde_json::json!(bare["specs"][0]["content"].as_str().unwrap().replace("Источник: message:1, file:seed.txt\n", ""));
        let first = output(&submit(&fixture, "attempt-1", bare).await);
        assert_eq!(first["outcome"], "repair", "{first}");
        assert!(first["problems"].as_array().unwrap().iter().any(|p| p["code"] == "requirement_without_source"), "{first}");
        let second = output(&submit(&fixture, "attempt-2", a_real_proposal(&fixture.ids)).await);
        assert_eq!(second["outcome"], "created", "{second}");
    }

    /// REQ-AAP-005: when the conversation does not say enough, the agent asks; it does not
    /// invent scope, and no merge request exists until a person has answered.
    #[tokio::test]
    async fn an_agent_that_lacks_what_it_needs_asks_in_the_conversation_and_writes_no_proposal() -> Result<(), Box<dyn std::error::Error>> {
        let fixture = with_a_run_carrying_the_proposal_request(proposal_fixture(true).await).await;
        let asked = call_as_run(&fixture, "request_proposal_input", serde_json::json!({
            "repo_id": fixture.repo_id.as_uuid(), "session_id": fixture.session_id, "agent_run_id": fixture.run_id, "client_event_id": "input-1",
            "questions": ["Для каких ответов нужно показывать модель: только новых или и сохранённых?", "Где показывать: под ответом или в шапке?"],
        })).await;
        let asked = output(&asked);
        assert_eq!(asked["run_outcome"], "needs_input", "{asked}");
        let (questions,): (serde_json::Value,) = sqlx::query_as("SELECT payload->'questions' FROM conversation_event WHERE session_id = $1 AND client_event_id = 'input-1' AND kind = 'request'").bind(fixture.session_id).fetch_one(&fixture.pool).await?;
        let questions = questions.as_array().ok_or_else(|| std::io::Error::other("request questions must be a JSON array"))?;
        assert_eq!(questions.len(), 2, "the questions are in the conversation, typed as a request");
        let (status, outcome): (String, Option<String>) = sqlx::query_as("SELECT status, outcome FROM agent_run WHERE id = $1").bind(fixture.run_id).fetch_one(&fixture.pool).await?;
        assert_eq!((status.as_str(), outcome.as_deref()), ("completed", Some("needs_input")));
        let (task_status, claimed_by): (String, Option<String>) = sqlx::query_as(
            "SELECT task.status, task.claimed_by FROM agent_task task JOIN agent_run run ON run.agent_task_id = task.id WHERE run.id = $1",
        ).bind(fixture.run_id).fetch_one(&fixture.pool).await?;
        assert_eq!((task_status.as_str(), claimed_by.as_deref()), ("blocked", None), "a request for human input must release the task claim");
        assert_eq!(proposal_merge_requests(&fixture).await, 0);

        // A retry returns the request already made, and the run that asked writes no proposal.
        let again = call_as_run(&fixture, "request_proposal_input", serde_json::json!({
            "repo_id": fixture.repo_id.as_uuid(), "session_id": fixture.session_id, "agent_run_id": fixture.run_id, "client_event_id": "input-1", "questions": ["x"],
        })).await;
        assert_eq!(output(&again)["event_id"], asked["event_id"]);
        the_run_reads_seed_txt(&fixture).await;
        let refused = submit(&fixture, "proposal-1", a_real_proposal(&fixture.ids)).await;
        assert!(refused["error"].is_object() || refused["result"]["isError"] == serde_json::json!(true), "{refused}");
        assert_eq!(proposal_merge_requests(&fixture).await, 0);
        Ok(())
    }

    #[tokio::test]
    async fn a_request_for_input_needs_real_questions() {
        let fixture = proposal_fixture(true).await;
        for questions in [serde_json::json!([]), serde_json::json!(["  "]), serde_json::json!(["a", "b", "c", "d", "e", "f"])] {
            let refused = call_as_run(&fixture, "request_proposal_input", serde_json::json!({
                "repo_id": fixture.repo_id.as_uuid(), "session_id": fixture.session_id, "agent_run_id": fixture.run_id, "client_event_id": "input-x", "questions": questions,
            })).await;
            assert!(refused["error"].is_object() || refused["result"]["isError"] == serde_json::json!(true), "{questions}: {refused}");
        }
        let (status,): (String,) = sqlx::query_as("SELECT status FROM agent_run WHERE id = $1").bind(fixture.run_id).fetch_one(&fixture.pool).await.unwrap();
        assert_ne!(status, "completed", "a refused request does not end the run");
    }

    /// `agent-authored-proposal` REQ-AAP-010: a person asks for a proposal; the platform records
    /// the request and its task (tag `propose`) and tells the controller once. No approval comes
    /// first: the person approves what the agent wrote, not the request for it.
    #[tokio::test]
    async fn asking_for_a_proposal_creates_one_linked_propose_task_once_and_needs_no_prior_approval() {
        let unapproved = proposal_fixture(false).await;
        let operations = unapproved.state.spec.ensure_operations_change(unapproved.repo_id).await.unwrap();
        let (_, _, created) = metadata::conversation::request_proposal(&unapproved.pool, unapproved.state.conversations.as_ref(), unapproved.state.agent_tasks.as_ref(), unapproved.repo_id, unapproved.session_id, "ask-1", &unapproved.subject, "Write the proposal", operations.id).await.expect("a session nobody approved can be asked");
        assert!(created);

        let fixture = proposal_fixture(true).await;
        let operations = fixture.state.spec.ensure_operations_change(fixture.repo_id).await.unwrap();
        let ask = |instruction: &'static str| {
            let f = &fixture;
            let operations = operations.id;
            async move { metadata::conversation::request_proposal(&f.pool, f.state.conversations.as_ref(), f.state.agent_tasks.as_ref(), f.repo_id, f.session_id, "ask-1", &f.subject, instruction, operations).await }
        };
        let (task, link, created) = ask("Write the proposal").await.unwrap();
        assert!(created);
        assert_eq!(task.skill_tags, vec!["propose".to_string()], "the controller dispatches on this tag");
        assert_eq!((link.session_id, link.agent_task_id), (fixture.session_id, task.id));
        let dispatches = || async { sqlx::query_scalar::<_, i64>("SELECT count(*) FROM outbox WHERE topic = 'task-status-changed' AND event_key = $1").bind(task.id.to_string()).fetch_one(&fixture.pool).await.unwrap() };
        assert_eq!(dispatches().await, 1, "the controller is told once");

        let (again, _, created_again) = ask("Write the proposal").await.unwrap();
        assert_eq!((again.id, created_again), (task.id, false), "a retry finds the same task");
        assert_eq!(dispatches().await, 1, "and tells nobody again");
        assert!(matches!(ask("Something else entirely").await, Err(common::Error::Conflict(_))), "the same key for another instruction is refused");

        let found = metadata::conversation::proposal_request_for_task(&fixture.pool, task.id).await.unwrap().expect("the task carries the request");
        assert_eq!(found.session_id, fixture.session_id);
        assert!(metadata::conversation::proposal_request_for_task(&fixture.pool, Uuid::new_v4()).await.unwrap().is_none());
    }

    /// REQ-AAP-001/010: the agent has its own identity, not the person's. What lets its run write
    /// into a conversation it does not own is the request the person made: the run's own task
    /// carries it. A run whose task carries no such request is refused.
    #[tokio::test]
    async fn a_run_writes_into_a_conversation_it_does_not_own_only_through_the_request_its_task_carries() {
        let fixture = proposal_fixture(true).await;
        let owner = "human-owner";
        let session = fixture.state.conversations.create_session(metadata::NewConversationSession { repo_id: fixture.repo_id, subject: owner.to_string(), title: None, mode: metadata::ConversationMode::Intent, intent_sha: Some("intent-v1".to_string()), spec_sha: Some("spec-v1".to_string()) }).await.unwrap();
        fixture.state.conversations.append_event(metadata::NewConversationEvent { session_id: session.id, client_event_id: "message-1".to_string(), kind: "message".to_string(), actor_subject: owner.to_string(), payload: serde_json::json!({ "text": "Show the model" }) }).await.unwrap();
        fixture.state.conversations.approve_version(session.id, "intent-v1", "spec-v1", "intent-v1", "spec-v1", "human-reviewer", "approval-o", None, &serde_json::json!({}), &[]).await.unwrap();
        let operations = fixture.state.spec.ensure_operations_change(fixture.repo_id).await.unwrap();

        // The agent's run for an unrelated task may not write into the person's conversation.
        let mut proposal = a_real_proposal(&fixture.ids);
        proposal["repo_id"] = serde_json::json!(fixture.repo_id.as_uuid());
        proposal["session_id"] = serde_json::json!(session.id);
        proposal["agent_run_id"] = serde_json::json!(fixture.run_id);
        proposal["client_event_id"] = serde_json::json!("stranger");
        let stranger = call_as_run(&fixture, "submit_proposal", proposal.clone()).await;
        assert!(stranger["error"].is_object() || stranger["result"]["isError"] == serde_json::json!(true), "{stranger}");

        // The person asks; the platform makes one task and links it.
        let (task, _link, created) = metadata::conversation::request_proposal(&fixture.pool, fixture.state.conversations.as_ref(), fixture.state.agent_tasks.as_ref(), fixture.repo_id, session.id, "ask-1", owner, "Write the proposal", operations.id).await.unwrap();
        assert!(created);
        let sid = mcp_initialize(&fixture.app).await;
        let created_run = mcp_call_tool(&fixture.app, &sid, Some(&fixture.agent_bearer), "create_agent_run", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "harness": "propose-test", "agent_task_id": task.id, "repository_change_id": operations.id })).await;
        let run = created_run["result"]["structuredContent"].clone();
        let linked_grant = format!("Bearer {}", run["grant_token"].as_str().unwrap_or_else(|| panic!("the linked run must be created: {created_run}")));
        let linked_run_id = run["id"].as_str().unwrap().to_owned();
        let call = |tool: &'static str, arguments: serde_json::Value| {
            let app = fixture.app.clone();
            let grant = linked_grant.clone();
            async move {
                let sid = mcp_initialize(&app).await;
                mcp_call_tool(&app, &sid, Some(&grant), tool, arguments).await
            }
        };
        // Now that a request and its run exist, the unrelated run is still a stranger.
        proposal["client_event_id"] = serde_json::json!("stranger-again");
        let stranger_again = call_as_run(&fixture, "submit_proposal", proposal.clone()).await;
        assert!(stranger_again["error"].is_object() || stranger_again["result"]["isError"] == serde_json::json!(true), "{stranger_again}");
        let read = call("get_file_content", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "path": "seed.txt" })).await;
        assert!(read["result"]["structuredContent"].is_object(), "{read}");
        proposal["agent_run_id"] = serde_json::json!(linked_run_id);
        proposal["client_event_id"] = serde_json::json!("proposal-1");
        proposal["repository_change_id"] = serde_json::json!(operations.id);
        proposal["agent_task_id"] = serde_json::json!(task.id);
        let written = output(&call("submit_proposal", proposal).await);
        assert_eq!(written["outcome"], "created", "the run carrying the request writes the proposal: {written}");
        let (author,): (String,) = sqlx::query_as("SELECT author_subject FROM merge_request WHERE id = $1").bind(Uuid::parse_str(written["merge_request_id"].as_str().unwrap()).unwrap()).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!(author, fixture.subject, "the merge request is the agent's, in the person's conversation");
    }

    /// REQ-AAP-001: the grant of the run that carries out a proposal request cannot write git,
    /// whichever way the run was made; an ordinary run keeps what it had.
    #[tokio::test]
    async fn the_grant_of_a_proposal_run_cannot_write_git_and_can_take_ids_from_the_platform_by_repository() {
        let fixture = proposal_fixture(true).await;
        let operations = fixture.state.spec.ensure_operations_change(fixture.repo_id).await.unwrap();
        let (task, _link, _) = metadata::conversation::request_proposal(&fixture.pool, fixture.state.conversations.as_ref(), fixture.state.agent_tasks.as_ref(), fixture.repo_id, fixture.session_id, "ask-1", &fixture.subject, "Write the proposal", operations.id).await.unwrap();
        let profile_slug = format!("grant-test-{}", Uuid::new_v4().simple());
        let profile_entity_id = Uuid::new_v4();
        let profile_org_id: Uuid = sqlx::query_scalar("SELECT org_id FROM repository WHERE id = $1")
            .bind(fixture.repo_id.as_uuid())
            .fetch_one(&fixture.pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO catalog_entity (id, org_id, kind, slug, current_version, created_by) VALUES ($1, $2, 'profile', $3, 1, $4)")
            .bind(profile_entity_id)
            .bind(profile_org_id)
            .bind(&profile_slug)
            .bind(&fixture.subject)
            .execute(&fixture.pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO catalog_entity_version (entity_id, version, body, changed_by) VALUES ($1, 1, $2, $3)")
            .bind(profile_entity_id)
            .bind(serde_json::json!({"allowed_tools": ["allocate_requirement_ids", "list_conversation_events"]}))
            .bind(&fixture.subject)
            .execute(&fixture.pool)
            .await
            .unwrap();
        let write_git = |repo: RepoId| serde_json::json!({ "repo_id": repo.as_uuid(), "new_branch": "agent/x", "files": [{"path": "src/x.rs", "content": "x\n"}], "message": "m", "author_name": "a", "author_email": "a@example.com" });

        // Over MCP.
        let sid = mcp_initialize(&fixture.app).await;
        let made = mcp_call_tool(&fixture.app, &sid, Some(&fixture.agent_bearer), "create_agent_run", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "harness": "propose-test", "agent_task_id": task.id, "repository_change_id": operations.id, "profile_id": profile_slug.clone(), "profile_version": 1 })).await;
        let mcp_run = &made["result"]["structuredContent"];
        let mcp_run_id = Uuid::parse_str(mcp_run["id"].as_str().unwrap()).unwrap();
        let mcp_grant_id = Uuid::parse_str(mcp_run["grant_id"].as_str().unwrap()).unwrap();
        let linked_mcp_grant: Option<Uuid> = sqlx::query_scalar("SELECT agent_run_id FROM personal_access_token WHERE id = $1")
            .bind(mcp_grant_id)
            .fetch_one(&fixture.pool)
            .await
            .unwrap();
        assert_eq!(linked_mcp_grant, Some(mcp_run_id), "MCP's child grant is permanently linked to its run");
        let grant = format!("Bearer {}", made["result"]["structuredContent"]["grant_token"].as_str().unwrap_or_else(|| panic!("{made}")));
        let sid = mcp_initialize(&fixture.app).await;
        let refused = mcp_call_tool(&fixture.app, &sid, Some(&grant), "propose_file_change", write_git(fixture.repo_id)).await;
        assert!(refused["error"]["message"].as_str().is_some_and(|m| m.contains("tool allowlist")), "{refused}");
        let profile_narrowed = mcp_call_tool(&fixture.app, &sid, Some(&grant), "get_file_content", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "path": "seed.txt" })).await;
        assert!(profile_narrowed["error"]["message"].as_str().is_some_and(|m| m.contains("tool allowlist")), "the exact profile version narrows the proposal-task scope: {profile_narrowed}");
        let sid = mcp_initialize(&fixture.app).await;
        let ids = mcp_call_tool(&fixture.app, &sid, Some(&grant), "allocate_requirement_ids", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "prefix": "TST", "count": 2 })).await;
        assert_eq!(output(&ids)["ids"].as_array().unwrap().len(), 2, "{ids}");
        let sid = mcp_initialize(&fixture.app).await;
        let neither = mcp_call_tool(&fixture.app, &sid, Some(&grant), "allocate_requirement_ids", serde_json::json!({ "prefix": "TST" })).await;
        assert!(neither["error"].is_object() || neither["result"]["isError"] == serde_json::json!(true), "{neither}");
        let sid = mcp_initialize(&fixture.app).await;
        let events = mcp_call_tool(&fixture.app, &sid, Some(&grant), "list_conversation_events", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "session_id": fixture.session_id })).await;
        assert!(events["result"].is_object() && events["error"].is_null(), "the run can read the conversation it writes for: {events}");

        // Over REST, the way the controller makes runs.
        let human = authenticated_as(&fixture.pool, &fixture.subject).await;
        let (status, run) = post_json_as(&fixture.app, Some(&human), &format!("/repos/{}/agent-runs", fixture.repo_id), serde_json::json!({ "harness": "managed", "agent_task_id": task.id, "repository_change_id": operations.id, "profile_id": profile_slug, "profile_version": 1 })).await;
        assert_eq!(status, StatusCode::CREATED, "{run}");
        let rest_run_id = Uuid::parse_str(run["id"].as_str().unwrap()).unwrap();
        let rest_grant_id = Uuid::parse_str(run["grant_id"].as_str().unwrap()).unwrap();
        let linked_rest_grant: Option<Uuid> = sqlx::query_scalar("SELECT agent_run_id FROM personal_access_token WHERE id = $1")
            .bind(rest_grant_id)
            .fetch_one(&fixture.pool)
            .await
            .unwrap();
        assert_eq!(linked_rest_grant, Some(rest_run_id), "REST's child grant is permanently linked to its run");
        let rest_grant = format!("Bearer {}", run["grant_token"].as_str().unwrap_or_else(|| panic!("{run}")));
        let sid = mcp_initialize(&fixture.app).await;
        let refused = mcp_call_tool(&fixture.app, &sid, Some(&rest_grant), "propose_file_change", write_git(fixture.repo_id)).await;
        assert!(refused["error"]["message"].as_str().is_some_and(|m| m.contains("tool allowlist")), "{refused}");
        let profile_narrowed = mcp_call_tool(&fixture.app, &sid, Some(&rest_grant), "get_file_content", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "path": "seed.txt" })).await;
        assert!(profile_narrowed["error"]["message"].as_str().is_some_and(|m| m.contains("tool allowlist")), "REST must apply the same exact-profile tool restriction: {profile_narrowed}");

        // The run of a task that is not a proposal keeps its ordinary scope.
        let sid = mcp_initialize(&fixture.app).await;
        let other = mcp_call_tool(&fixture.app, &sid, Some(&fixture.grant), "propose_file_change", write_git(fixture.repo_id)).await;
        assert!(!other["error"]["message"].as_str().is_some_and(|m| m.contains("tool allowlist")), "an ordinary run may still call it: {other}");
    }

    /// A conversation owned by a person, approved, with one message; the person's request for a
    /// proposal; and the run of the agent that carries it out, with its own grant.
    struct LinkedRun {
        session_id: Uuid,
        grant: String,
        run_id: String,
        task_id: Uuid,
        operations_id: Uuid,
    }

    async fn a_linked_proposal_run(fixture: &ProposalFixture) -> LinkedRun {
        let owner = "human-owner";
        let session = fixture.state.conversations.create_session(metadata::NewConversationSession { repo_id: fixture.repo_id, subject: owner.to_string(), title: None, mode: metadata::ConversationMode::Intent, intent_sha: Some("intent-v1".to_string()), spec_sha: Some("spec-v1".to_string()) }).await.unwrap();
        fixture.state.conversations.append_event(metadata::NewConversationEvent { session_id: session.id, client_event_id: "message-1".to_string(), kind: "message".to_string(), actor_subject: owner.to_string(), payload: serde_json::json!({ "text": "Show the model under an answer" }) }).await.unwrap();
        fixture.state.conversations.approve_version(session.id, "intent-v1", "spec-v1", "intent-v1", "spec-v1", "human-reviewer", "approval-o", None, &serde_json::json!({}), &[]).await.unwrap();
        let operations = fixture.state.spec.ensure_operations_change(fixture.repo_id).await.unwrap();
        let (task, _, _) = metadata::conversation::request_proposal(&fixture.pool, fixture.state.conversations.as_ref(), fixture.state.agent_tasks.as_ref(), fixture.repo_id, session.id, "ask-1", owner, "Write the proposal for the model display", operations.id).await.unwrap();
        let sid = mcp_initialize(&fixture.app).await;
        let made = mcp_call_tool(&fixture.app, &sid, Some(&fixture.agent_bearer), "create_agent_run", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "harness": "propose-test", "agent_task_id": task.id, "repository_change_id": operations.id })).await;
        let run = made["result"]["structuredContent"].clone();
        LinkedRun { session_id: session.id, grant: format!("Bearer {}", run["grant_token"].as_str().unwrap_or_else(|| panic!("{made}"))), run_id: run["id"].as_str().unwrap().to_owned(), task_id: task.id, operations_id: operations.id }
    }

    async fn call_with(fixture: &ProposalFixture, grant: &str, tool: &str, arguments: serde_json::Value) -> serde_json::Value {
        let sid = mcp_initialize(&fixture.app).await;
        mcp_call_tool(&fixture.app, &sid, Some(grant), tool, arguments).await
    }

    /// REQ-AAP-010: the run finds its conversation through its own task, and the person watching
    /// the conversation sees it begin.
    #[tokio::test]
    async fn a_proposal_run_gets_its_conversation_from_its_own_task_and_the_conversation_shows_it_began() {
        let fixture = proposal_fixture(true).await;
        let linked = a_linked_proposal_run(&fixture).await;
        let asked = call_with(&fixture, &linked.grant, "get_proposal_context", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "agent_run_id": linked.run_id })).await;
        let context = output(&asked);
        assert_eq!(context["session_id"], serde_json::json!(linked.session_id));
        assert_eq!(context["instruction"], "Write the proposal for the model display");
        assert_eq!((context["intent_sha"].as_str(), context["spec_sha"].as_str()), (Some("intent-v1"), Some("spec-v1")));
        let messages = context["messages"].as_array().unwrap();
        assert!(messages.iter().any(|m| m["text"] == "Show the model under an answer" && m["sequence"] == 1), "the message and the number to cite: {context}");
        let again = call_with(&fixture, &linked.grant, "get_proposal_context", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "agent_run_id": linked.run_id })).await;
        assert!(again["result"]["structuredContent"].is_object());
        let (started,): (i64,) = sqlx::query_as("SELECT count(*) FROM conversation_event WHERE session_id = $1 AND payload->>'action' = 'proposal_started'").bind(linked.session_id).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!(started, 1, "the conversation shows the start once");

        // A run whose task is tagged propose but carries no proposal request (so its grant reaches the tool) gets nothing.
        let ordinary = fixture.state.agent_tasks.create(Uuid::new_v4(), fixture.repo_id, "A propose-tagged task with no request", "Do something", metadata::AgentTaskPriority::Normal, "human-owner", None, Some(linked.operations_id), &["propose".to_string()]).await.unwrap();
        let sid = mcp_initialize(&fixture.app).await;
        let made = mcp_call_tool(&fixture.app, &sid, Some(&fixture.agent_bearer), "create_agent_run", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "harness": "ordinary", "agent_task_id": ordinary.id, "repository_change_id": linked.operations_id })).await;
        let other_grant = format!("Bearer {}", made["result"]["structuredContent"]["grant_token"].as_str().unwrap_or_else(|| panic!("{made}")));
        let other_run = made["result"]["structuredContent"]["id"].as_str().unwrap().to_owned();
        let stranger = call_with(&fixture, &other_grant, "get_proposal_context", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "agent_run_id": other_run })).await;
        assert!(stranger["error"].is_object() || stranger["result"]["isError"] == serde_json::json!(true), "{stranger}");
    }

    /// REQ-AAP-010: the created proposal says which sources the run had, in the conversation.
    #[tokio::test]
    async fn the_created_proposal_event_lists_the_sources_the_run_had() {
        let fixture = proposal_fixture(true).await;
        let linked = a_linked_proposal_run(&fixture).await;
        let read = call_with(&fixture, &linked.grant, "get_file_content", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "path": "seed.txt" })).await;
        assert!(read["result"]["structuredContent"].is_object(), "{read}");
        let mut proposal = a_real_proposal(&fixture.ids);
        proposal["repo_id"] = serde_json::json!(fixture.repo_id.as_uuid());
        proposal["session_id"] = serde_json::json!(linked.session_id);
        proposal["agent_run_id"] = serde_json::json!(linked.run_id);
        proposal["client_event_id"] = serde_json::json!("proposal-1");
        proposal["repository_change_id"] = serde_json::json!(linked.operations_id);
        proposal["agent_task_id"] = serde_json::json!(linked.task_id);
        let created = output(&call_with(&fixture, &linked.grant, "submit_proposal", proposal).await);
        assert_eq!(created["outcome"], "created", "{created}");
        let (sources,): (serde_json::Value,) = sqlx::query_as("SELECT payload->'sources' FROM conversation_event WHERE session_id = $1 AND client_event_id = 'proposal-1'").bind(linked.session_id).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!(sources, serde_json::json!(["file:seed.txt"]));
    }

    #[tokio::test]
    async fn a_proposal_is_asked_for_through_rest_and_mcp_as_one_and_the_same_request() {
        let fixture = proposal_fixture(true).await;
        let sid = mcp_initialize(&fixture.app).await;
        let over_mcp = mcp_call_tool(&fixture.app, &sid, Some(&fixture.agent_bearer), "request_proposal", serde_json::json!({ "repo_id": fixture.repo_id.as_uuid(), "session_id": fixture.session_id, "client_event_id": "ask-1", "instruction": "Write the proposal" })).await;
        let over_mcp = output(&over_mcp);
        assert_eq!(over_mcp["created"], true, "{over_mcp}");
        let human = authenticated_as(&fixture.pool, &fixture.subject).await;
        let (status, over_rest) = post_json_as(&fixture.app, Some(&human), &format!("/repos/{}/conversations/{}/proposal-request", fixture.repo_id, fixture.session_id), serde_json::json!({ "client_event_id": "ask-1", "instruction": "Write the proposal" })).await;
        assert_eq!(status, StatusCode::OK, "{over_rest}");
        assert_eq!(over_rest["task_id"], over_mcp["task_id"], "one request, one task, whichever way it was asked");
        let (tasks,): (i64,) = sqlx::query_as("SELECT count(*) FROM conversation_proposal_request WHERE session_id = $1").bind(fixture.session_id).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!(tasks, 1);
    }

    /// A conversation is an exploration or an intent, chosen when it is created and never changed, and it
    /// has a name a person can set. The two used to share one page: answers of an explorer were read as
    /// results of the proposal, and every conversation stayed untitled.
    #[tokio::test]
    async fn a_conversation_has_a_kind_chosen_at_creation_and_a_name_its_owner_can_set() {
        let fixture = proposal_fixture(false).await;
        let human = authenticated_as(&fixture.pool, &fixture.subject).await;
        let repo = fixture.repo_id;
        let create = |body: serde_json::Value| {
            let (app, human) = (fixture.app.clone(), human.clone());
            async move { post_json_as(&app, Some(&human), &format!("/repos/{repo}/conversations"), body).await }
        };
        let (status, plain) = create(serde_json::json!({})).await;
        assert_eq!((status, plain["mode"].as_str()), (StatusCode::OK, Some("explore")), "the default is an exploration: {plain}");
        let (_, named) = create(serde_json::json!({"title": "Show the model", "mode": "intent"})).await;
        assert_eq!((named["mode"].as_str(), named["title"].as_str()), (Some("intent"), Some("Show the model")));
        let (status, _) = create(serde_json::json!({"mode": "brainstorm"})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "an unknown kind is refused");

        // Naming: the owner may; blank clears; too long is refused; another person may not.
        let uri = format!("/repos/{repo}/conversations/{}", plain["id"].as_str().unwrap());
        let (status, renamed) = patch_json_as(&fixture.app, Some(&human), &uri, serde_json::json!({"title": "  Where is the catalog  "})).await;
        assert_eq!((status, renamed["title"].as_str(), renamed["mode"].as_str()), (StatusCode::OK, Some("Where is the catalog"), Some("explore")), "{renamed}");
        let (_, cleared) = patch_json_as(&fixture.app, Some(&human), &uri, serde_json::json!({"title": "   "})).await;
        assert!(cleared["title"].is_null(), "{cleared}");
        let (status, _) = patch_json_as(&fixture.app, Some(&human), &uri, serde_json::json!({"title": "x".repeat(121)})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let other = format!("other-{}", Uuid::new_v4().simple());
        bind_and_invalidate(&fixture.state, common::OrgId::new(sqlx::query_scalar::<_, Uuid>("SELECT org_id FROM repository WHERE id = $1").bind(repo.as_uuid()).fetch_one(&fixture.pool).await.unwrap()), &other, metadata::Role::Developer, metadata::Effect::Allow).await;
        let stranger = authenticated_as(&fixture.pool, &other).await;
        let (status, _) = patch_json_as(&fixture.app, Some(&stranger), &uri, serde_json::json!({"title": "mine now"})).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // The kind decides what the conversation may do.
        let ask_explorer = |session: &str| {
            let (app, human) = (fixture.app.clone(), human.clone());
            let uri = format!("/repos/{repo}/conversations/{session}/explore");
            async move { post_json_as(&app, Some(&human), &uri, serde_json::json!({"client_event_id": "q-1", "question": "Where is the catalog?"})).await }
        };
        let ask_proposal = |session: &str| {
            let (app, human) = (fixture.app.clone(), human.clone());
            let uri = format!("/repos/{repo}/conversations/{session}/proposal-request");
            async move { post_json_as(&app, Some(&human), &uri, serde_json::json!({"client_event_id": "p-1", "instruction": "Write the proposal"})).await }
        };
        let (explore_id, intent_id) = (plain["id"].as_str().unwrap().to_owned(), named["id"].as_str().unwrap().to_owned());
        let (status, body) = ask_explorer(&intent_id).await;
        assert_eq!(status, StatusCode::CONFLICT, "an intent conversation asks no explorer: {body}");
        let (status, body) = ask_proposal(&explore_id).await;
        assert_eq!(status, StatusCode::CONFLICT, "an exploration writes no proposal: {body}");
        let (status, body) = ask_proposal(&intent_id).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let (status, body) = ask_explorer(&explore_id).await;
        assert!(status.is_success(), "an exploration asks its explorer: {status} {body}");
    }

    /// A person may delete their conversations. Not while an agent works on one, and not one whose version
    /// a person approved (that record outlives the dialogue); what it had queued is cancelled.
    #[tokio::test]
    async fn a_conversation_can_be_deleted_by_its_owner_unless_an_agent_works_on_it_or_a_version_was_approved() {
        let fixture = proposal_fixture(false).await;
        let human = authenticated_as(&fixture.pool, &fixture.subject).await;
        let repo = fixture.repo_id;
        let uri = format!("/repos/{repo}/conversations/{}", fixture.session_id);
        let delete_with = |app: Router, auth: String, uri: String| {
            async move {
                let response = app.oneshot(Request::builder().method("DELETE").uri(uri).header("authorization", auth).body(Body::empty()).unwrap()).await.unwrap();
                let status = response.status();
                let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
                (status, String::from_utf8_lossy(&bytes).into_owned())
            }
        };
        let delete = |auth: String, uri: String| delete_with(fixture.app.clone(), auth, uri);
        // The conversation asked for a proposal: one task is queued for it.
        let (status, asked) = post_json_as(&fixture.app, Some(&human), &format!("{uri}/proposal-request"), serde_json::json!({"client_event_id": "ask-1", "instruction": "Write the proposal"})).await;
        assert_eq!(status, StatusCode::CREATED, "{asked}");
        let task_id: Uuid = asked["task_id"].as_str().unwrap().parse().unwrap();

        // Not another person's.
        let other = format!("other-{}", Uuid::new_v4().simple());
        let org: Uuid = sqlx::query_scalar("SELECT org_id FROM repository WHERE id = $1").bind(repo.as_uuid()).fetch_one(&fixture.pool).await.unwrap();
        bind_and_invalidate(&fixture.state, common::OrgId::new(org), &other, metadata::Role::Developer, metadata::Effect::Allow).await;
        let stranger = authenticated_as(&fixture.pool, &other).await;
        assert_eq!(delete(stranger, uri.clone()).await.0, StatusCode::FORBIDDEN);

        // Not while an agent works on it: a run linked to the queued task is still going.
        sqlx::query("UPDATE agent_run SET agent_task_id = $2, status = 'running' WHERE id = $1").bind(fixture.run_id).bind(task_id).execute(&fixture.pool).await.unwrap();
        let (status, body) = delete(human.clone(), uri.clone()).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert!(body.contains("still working"), "{body}");

        // Once the agent is done it may be deleted, and what it had queued is cancelled.
        sqlx::query("UPDATE agent_run SET status = 'failed' WHERE id = $1").bind(fixture.run_id).execute(&fixture.pool).await.unwrap();
        let (status, body) = delete(human.clone(), uri.clone()).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        let (gone,): (i64,) = sqlx::query_as("SELECT count(*) FROM conversation_session WHERE id = $1").bind(fixture.session_id).fetch_one(&fixture.pool).await.unwrap();
        let (events,): (i64,) = sqlx::query_as("SELECT count(*) FROM conversation_event WHERE session_id = $1").bind(fixture.session_id).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!((gone, events), (0, 0), "the conversation and its events are gone");
        let (task_status,): (String,) = sqlx::query_as("SELECT status FROM agent_task WHERE id = $1").bind(task_id).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!(task_status, "cancelled", "no agent starts on a conversation that is gone");
        assert_eq!(delete(human, uri).await.0, StatusCode::NOT_FOUND);

        // A version a person approved is a record that stays.
        let approved = proposal_fixture(true).await;
        let approver = authenticated_as(&approved.pool, &approved.subject).await;
        let (status, body) = delete_with(approved.app.clone(), approver, format!("/repos/{}/conversations/{}", approved.repo_id, approved.session_id)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert!(body.contains("approved"), "{body}");
        let (kept,): (i64,) = sqlx::query_as("SELECT count(*) FROM conversation_session WHERE id = $1").bind(approved.session_id).fetch_one(&approved.pool).await.unwrap();
        assert_eq!(kept, 1);
    }

    /// Conversations that already worked as intents (a version was named) become intents when the kind
    /// is introduced; the rest stay explorations. The statement under test is the one in the migration file.
    #[tokio::test]
    async fn the_migration_makes_the_conversations_that_already_worked_as_intents_intents() {
        let fixture = proposal_fixture(false).await;
        let sql = include_str!("../../../db/changelogs/0146-conversation-mode.sql");
        let start = sql.find("UPDATE conversation_session").expect("the migration backfills the kind");
        let statement = &sql[start..start + sql[start..].find(';').unwrap()];
        let (with_version, without): (Uuid, Uuid) = (Uuid::new_v4(), Uuid::new_v4());
        for (id, intent) in [(with_version, Some("intent-v1")), (without, None)] {
            sqlx::query("INSERT INTO conversation_session (id, repo_id, subject, mode, intent_sha, spec_sha) VALUES ($1, $2, 'legacy', 'explore', $3, $3)").bind(id).bind(fixture.repo_id.as_uuid()).bind(intent).execute(&fixture.pool).await.unwrap();
        }
        sqlx::query(statement).execute(&fixture.pool).await.unwrap();
        let mode = |id: Uuid| { let pool = fixture.pool.clone(); async move { sqlx::query_scalar::<_, String>("SELECT mode FROM conversation_session WHERE id = $1").bind(id).fetch_one(&pool).await.unwrap() } };
        assert_eq!(mode(with_version).await, "intent");
        assert_eq!(mode(without).await, "explore");
    }

    /// A proposal run that ends without a proposal says so in the conversation it wrote for; a run that
    /// belongs to no conversation writes nothing anywhere. (Live stand 2026-09-25: "the agent started",
    /// then silence.)
    #[tokio::test]
    async fn a_proposal_run_that_fails_says_so_in_its_conversation() {
        let fixture = proposal_fixture(false).await;
        let human = authenticated_as(&fixture.pool, &fixture.subject).await;
        let (status, asked) = post_json_as(&fixture.app, Some(&human), &format!("/repos/{}/conversations/{}/proposal-request", fixture.repo_id, fixture.session_id), serde_json::json!({"client_event_id": "ask-1", "instruction": "Write the proposal"})).await;
        assert_eq!(status, StatusCode::CREATED, "{asked}");
        let task_id: Uuid = asked["task_id"].as_str().unwrap().parse().unwrap();
        sqlx::query("UPDATE agent_run SET agent_task_id = $2 WHERE id = $1").bind(fixture.run_id).bind(task_id).execute(&fixture.pool).await.unwrap();
        let ended = call_as_run(&fixture, "transition_agent_run", serde_json::json!({"repo_id": fixture.repo_id.as_uuid(), "run_id": fixture.run_id, "status": "failed", "summary": "the model wrote no proposal; its last words: I will think", "outcome": "no_proposal"})).await;
        assert!(output(&ended).is_object(), "{ended}");
        let task_status: String = sqlx::query_scalar("SELECT status FROM agent_task WHERE id = $1")
            .bind(task_id)
            .fetch_one(&fixture.pool)
            .await
            .unwrap();
        assert_eq!(task_status, "cancelled", "a failed proposal attempt must not keep its conversation busy");
        let (retry_status, retry) = post_json_as(
            &fixture.app,
            Some(&human),
            &format!("/repos/{}/conversations/{}/proposal-request", fixture.repo_id, fixture.session_id),
            serde_json::json!({"client_event_id": "ask-2", "instruction": "Try again"}),
        ).await;
        assert_eq!(retry_status, StatusCode::CREATED, "{retry}");
        let events = fixture.state.conversations.list_events(fixture.session_id, 0, 100).await.unwrap();
        let failed: Vec<_> = events.iter().filter(|e| e.payload["action"] == "proposal_failed").collect();
        assert_eq!(failed.len(), 1, "{events:?}");
        assert_eq!((failed[0].payload["outcome"].as_str(), failed[0].kind.as_str()), (Some("no_proposal"), "provenance"));
        assert!(failed[0].payload["summary"].as_str().unwrap().contains("last words"), "the reason is in the event");

        // A run that asked for nothing in a conversation tells no conversation anything.
        let other = proposal_fixture(false).await;
        let ended = call_as_run(&other, "transition_agent_run", serde_json::json!({"repo_id": other.repo_id.as_uuid(), "run_id": other.run_id, "status": "failed", "summary": "x", "outcome": "boom"})).await;
        assert!(output(&ended).is_object(), "{ended}");
        let events = other.state.conversations.list_events(other.session_id, 0, 100).await.unwrap();
        assert!(events.iter().all(|e| e.payload["action"] != "proposal_failed"), "{events:?}");
    }

    /// agent-coding-iteration REQ-ACI-011: a failed attempt reports why, as one class from the fixed list
    /// plus data, in the same call that ends the run (its grant is revoked by that call, so there is no
    /// later one). A report the platform would refuse must not end the run either.
    #[tokio::test]
    async fn a_failed_transition_carries_the_typed_failure_of_the_attempt() {
        let fixture = proposal_fixture(false).await;
        let transition = |extra: serde_json::Value| {
            let mut arguments = serde_json::json!({"repo_id": fixture.repo_id.as_uuid(), "run_id": fixture.run_id});
            arguments.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            let fixture = &fixture;
            async move { call_as_run(fixture, "transition_agent_run", arguments).await }
        };
        let refused = |reply: &serde_json::Value| reply["error"].is_object() || reply["result"]["isError"] == serde_json::json!(true);
        let status = || sqlx::query_scalar::<_, String>("SELECT status FROM agent_run WHERE id = $1").bind(fixture.run_id).fetch_one(&fixture.pool);

        let unknown = transition(serde_json::json!({"status": "failed", "outcome": "failed", "failure": {"class": "the_model_was_sad", "data": {}}})).await;
        assert!(refused(&unknown), "{unknown}");
        let wrong_status = transition(serde_json::json!({"status": "running", "failure": {"class": "no_edit", "data": {}}})).await;
        assert!(refused(&wrong_status), "a failure belongs to a failed run: {wrong_status}");
        assert_ne!(status().await.unwrap(), "failed", "a refused report must not end the run");

        let ok = transition(serde_json::json!({"status": "failed", "outcome": "failed", "summary": "check failed", "failure": {"class": "compile_error", "data": {"stage": "verify", "output": "error[E0308]"}}})).await;
        assert!(output(&ok).is_object(), "{ok}");
        assert_eq!(status().await.unwrap(), "failed");
        let (class, data): (String, serde_json::Value) = sqlx::query_as("SELECT class, data FROM agent_run_failure WHERE run_id = $1").bind(fixture.run_id).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!((class.as_str(), data["output"].as_str()), ("compile_error", Some("error[E0308]")));
    }

    /// Live stand 2026-09-26: the proposal an agent wrote was approved and merged, and adoption answered
    /// "proposal queue is blocked: change has no repository scope": the change came without `scope.yaml`.
    /// A proposal, whoever wrote it, names the repository it is implemented in, and the file is one the
    /// platform's own reader understands.
    #[tokio::test]
    async fn a_proposal_names_the_repository_it_is_implemented_in_in_a_scope_file_the_platform_can_read() {
        let fixture = proposal_fixture(false).await;
        the_run_reads_seed_txt(&fixture).await;
        let created = output(&submit(&fixture, "proposal-1", a_real_proposal(&fixture.ids)).await);
        assert_eq!(created["outcome"], "created", "{created}");
        let commit = common::Oid::new(created["commit"].as_str().unwrap().to_owned()).unwrap();
        let scope = fixture.git_backend.read_blob_at_path(fixture.repo_id, commit, "openspec/changes/show-model/scope.yaml").await.unwrap().expect("the proposal carries scope.yaml");
        let repositories = crate::spec_import::scope_repository_ids("show-model", &String::from_utf8(scope).unwrap()).expect("the platform reads its own scope file");
        assert_eq!(repositories, vec![fixture.repo_id.as_uuid()]);
    }

    /// A person can take a task out of the queue; a run cannot. (Live stand 2026-09-26: after a controller
    /// restart every open task without a tag was dispatched to a coding agent, and the only way to empty
    /// the queue was one click per task.)
    #[tokio::test]
    async fn a_person_can_cancel_a_queued_task_and_an_agent_run_cannot() {
        let fixture = proposal_fixture(false).await;
        // A person's own token (not an agent's): the MCP surface takes it as a bearer.
        let human = format!("Bearer {}", auth::pat::create(&fixture.pool, &fixture.subject, "a person over MCP", None).await.unwrap().token);
        let sid = mcp_initialize(&fixture.app).await;
        let created = mcp_call_tool(&fixture.app, &sid, Some(&fixture.agent_bearer), "create_task", serde_json::json!({"repo_id": fixture.repo_id.as_uuid(), "title": "stale task"})).await;
        let task_id = output(&created)["id"].as_str().unwrap_or_else(|| panic!("{created}")).to_owned();
        let args = serde_json::json!({"repo_id": fixture.repo_id.as_uuid(), "task_id": task_id});

        let refused = mcp_call_tool(&fixture.app, &sid, Some(&fixture.agent_bearer), "cancel_task", args.clone()).await;
        assert!(refused["error"]["message"].as_str().unwrap_or_default().contains("only a person"), "{refused}");
        let (status,): (String,) = sqlx::query_as("SELECT status FROM agent_task WHERE id = $1").bind(task_id.parse::<Uuid>().unwrap()).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!(status, "open", "an agent's refused call changed nothing");

        let sid = mcp_initialize(&fixture.app).await;
        let cancelled = mcp_call_tool(&fixture.app, &sid, Some(&human), "cancel_task", args.clone()).await;
        assert_eq!(output(&cancelled)["status"], "cancelled", "{cancelled}");
        let (status,): (String,) = sqlx::query_as("SELECT status FROM agent_task WHERE id = $1").bind(task_id.parse::<Uuid>().unwrap()).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!(status, "cancelled");

        let again = mcp_call_tool(&fixture.app, &sid, Some(&human), "cancel_task", args).await;
        assert!(again["error"].is_object() || again["result"]["isError"] == serde_json::json!(true), "a cancelled task cannot be cancelled again: {again}");
    }

    /// `agent-coding-iteration` REQ-ACI-017 (ACI27): a chain that stops because the task is too large
    /// takes the task out of dispatch as `blocked` for decomposition, shows the request its run wrote
    /// on the change page with that run, and only a person -- not an agent token -- returns it to the
    /// queue. A bare `needs_decomposition` without the refused plan's class is refused.
    #[tokio::test]
    async fn a_chain_stopped_for_decomposition_blocks_its_task_until_a_person_reopens_it() {
        let fixture = proposal_fixture(false).await;
        let repo = fixture.repo_id.as_uuid();
        let call = |bearer: String, tool: &'static str, args: serde_json::Value| {
            let app = fixture.app.clone();
            async move {
                let session = mcp_initialize(&app).await;
                mcp_call_tool(&app, &session, Some(&bearer), tool, args).await
            }
        };
        let agent = fixture.agent_bearer.clone();
        let operations = call(agent.clone(), "ensure_operations_change", serde_json::json!({"repo_id": repo})).await;
        let change_id = output(&operations)["repository_change_id"].as_str().unwrap().to_owned();
        let created = call(agent.clone(), "create_task", serde_json::json!({"repo_id": repo, "title": "rewrite everything", "repository_change_id": change_id})).await;
        let task_id: Uuid = output(&created)["id"].as_str().unwrap().parse().unwrap();
        output(&call(agent.clone(), "claim_task", serde_json::json!({"repo_id": repo, "task_id": task_id})).await);
        let run = output(&call(agent.clone(), "create_agent_run", serde_json::json!({"repo_id": repo, "harness": "aci-test", "repository_change_id": change_id, "agent_task_id": task_id})).await);
        let grant = format!("Bearer {}", run["grant_token"].as_str().unwrap());
        let run_id = run["id"].as_str().unwrap().to_owned();
        output(&call(grant.clone(), "transition_agent_run", serde_json::json!({"repo_id": repo, "run_id": run_id, "status": "running"})).await);

        // Neither an unrelated class nor `plan_invalid` lets the run stop its own chain: two refused
        // plans are the platform's call when it reserves the next attempt (task 4.6).
        for class in ["no_edit", "plan_invalid"] {
            let bare = call(grant.clone(), "transition_agent_run", serde_json::json!({"repo_id": repo, "run_id": run_id, "status": "failed", "summary": "x", "outcome": "needs_decomposition", "failure": {"class": class, "data": {}}})).await;
            assert!(bare["error"].is_object() || bare["result"]["isError"] == serde_json::json!(true), "{class}: {bare}");
        }
        let task_status = || sqlx::query_as::<_, (String, Option<String>, Option<String>)>("SELECT status, blocked_reason, claimed_by FROM agent_task WHERE id = $1").bind(task_id).fetch_one(&fixture.pool);
        assert_eq!(task_status().await.unwrap().0, "in_progress", "a refused report changes nothing");

        let request = "Задача слишком велика для одной попытки: план назвал 9 мест правки. Разбейте задачу.";
        let stopped = call(grant, "transition_agent_run", serde_json::json!({"repo_id": repo, "run_id": run_id, "status": "failed", "summary": request, "outcome": "needs_decomposition", "failure": {"class": "task_too_large", "data": {"places": 9, "max": 8}}})).await;
        assert_eq!(output(&stopped)["status"], "failed", "{stopped}");
        assert_eq!(task_status().await.unwrap(), ("blocked".to_owned(), Some("decomposition".to_owned()), None), "the stopped task leaves dispatch and its claim is cleared");

        // REST takes a PAT as git-style Basic credentials.
        let basic = |token: &str| format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{token}")));
        let human = basic(&auth::pat::create(&fixture.pool, &fixture.subject, "a person", None).await.unwrap().token);
        let agent_rest = basic(agent.strip_prefix("Bearer ").unwrap());
        let (status, view) = get_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/changes/{change_id}/view")).await;
        assert_eq!(status, StatusCode::OK, "{view}");
        let blocker = view["blockers"].as_array().unwrap().iter().find(|b| b["kind"] == "task" && b["id"] == serde_json::json!(task_id.to_string())).unwrap_or_else(|| panic!("the stopped task must be a blocker: {view}"));
        assert_eq!((blocker["reason"].as_str(), blocker["run_id"].as_str()), (Some(request), Some(run_id.as_str())), "{blocker}");

        let reopen = format!("/repos/{repo}/tasks/{task_id}/reopen");
        let (status, body) = post_json_as(&fixture.app, Some(&agent_rest), &reopen, serde_json::json!({})).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "an agent token must not undo the stop: {body}");
        assert_eq!(task_status().await.unwrap().0, "blocked");
        let (status, body) = post_json_as(&fixture.app, Some(&human), &reopen, serde_json::json!({})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!((body["status"].as_str(), body.get("blocked_reason")), (Some("open"), None), "{body}");
    }

    /// Task 5.1: the milestones of an attempt are recorded by the run itself on a fixed list, in order and up to a
    /// cap, never for a run that is over, and the chain view shows them under the attempt that recorded them.
    #[tokio::test]
    async fn the_milestones_a_run_records_show_under_its_attempt_in_order_and_within_the_list_and_the_cap() {
        let fixture = proposal_fixture(false).await;
        let repo = fixture.repo_id.as_uuid();
        let call = |bearer: String, tool: &'static str, args: serde_json::Value| {
            let app = fixture.app.clone();
            async move {
                let session = mcp_initialize(&app).await;
                mcp_call_tool(&app, &session, Some(&bearer), tool, args).await
            }
        };
        let agent = fixture.agent_bearer.clone();
        let change_id = output(&call(agent.clone(), "ensure_operations_change", serde_json::json!({"repo_id": repo})).await)["repository_change_id"].as_str().unwrap().to_owned();
        let task_id: Uuid = output(&call(agent.clone(), "create_task", serde_json::json!({"repo_id": repo, "title": "staged", "repository_change_id": change_id})).await)["id"].as_str().unwrap().parse().unwrap();
        output(&call(agent.clone(), "claim_task", serde_json::json!({"repo_id": repo, "task_id": task_id})).await);
        let run = output(&call(agent.clone(), "create_agent_run", serde_json::json!({"repo_id": repo, "harness": "stage-test", "repository_change_id": change_id, "agent_task_id": task_id})).await);
        let run_id = run["id"].as_str().unwrap().to_owned();
        let basic = |token: &str| format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{token}")));
        let grant = basic(run["grant_token"].as_str().unwrap());
        let human = basic(&auth::pat::create(&fixture.pool, &fixture.subject, "a person", None).await.unwrap().token);
        let events = format!("/repos/{repo}/agent-runs/{run_id}/events");
        let record = |event: &'static str, data: serde_json::Value| {
            let (app, grant, events) = (fixture.app.clone(), grant.clone(), events.clone());
            async move { post_json_as(&app, Some(&grant), &events, serde_json::json!({"event": event, "data": data})).await }
        };

        let (status, body) = record("plan_accepted", serde_json::json!({"places": 3})).await;
        assert_eq!((status, &body["recorded"]), (StatusCode::OK, &serde_json::json!(true)), "{body}");
        let (status, _) = record("skill_variant", serde_json::json!({"stage": "edit", "variant": "edit-compiler"})).await;
        assert_eq!(status, StatusCode::OK);
        let (status, body) = record("tool_started", serde_json::json!({})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "an event off the list is refused: {body}");
        let (status, _) = record("plan_accepted", serde_json::json!({"blob": "x".repeat(9_000)})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "an oversized event is refused");

        let attempts = || async {
            let (status, view) = get_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}/tasks/{task_id}/attempts")).await;
            assert_eq!(status, StatusCode::OK, "{view}");
            view["chains"][0][0]["events"].clone()
        };
        let shown = attempts().await;
        let names: Vec<&str> = shown.as_array().unwrap().iter().map(|e| e["event"].as_str().unwrap()).collect();
        assert_eq!(names, ["plan_accepted", "skill_variant"], "{shown}");
        assert_eq!((shown[0]["seq"].as_i64(), shown[0]["data"]["places"].as_i64()), (Some(1), Some(3)));

        // The cap: the rest are refused, said so, and what was kept stays.
        sqlx::query("INSERT INTO agent_run_event (run_id, seq, event, data) SELECT $1, n, 'stage_skipped', '{}'::jsonb FROM generate_series(3, 199) AS n")
            .bind(Uuid::parse_str(&run_id).unwrap()).execute(&fixture.pool).await.unwrap();
        let (_, last) = record("stage_skipped", serde_json::json!({"stage": "plan"})).await;
        assert_eq!(last["recorded"], true, "the 200th milestone is the last one kept: {last}");
        let (_, over) = record("stage_skipped", serde_json::json!({})).await;
        assert_eq!(over["recorded"], false, "the 201st milestone is not kept: {over}");
        assert_eq!(attempts().await.as_array().unwrap().len(), 200);

        // A run that is over records nothing.
        sqlx::query("UPDATE agent_run SET status = 'completed' WHERE id = $1").bind(Uuid::parse_str(&run_id).unwrap()).execute(&fixture.pool).await.unwrap();
        let (status, _) = record("finished", serde_json::json!({})).await;
        assert_eq!(status, StatusCode::CONFLICT);
    }

    /// A managed worker clones the branch the repository's HEAD names: `GET /repos/{id}` says which, and the list does not
    /// (it would cost a read per repository).
    #[tokio::test]
    async fn a_repository_reports_the_branch_its_head_names_and_the_list_does_not() {
        let fixture = proposal_fixture(false).await;
        let repo = fixture.repo_id.as_uuid();
        let basic = |token: &str| format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{token}")));
        let human = basic(&auth::pat::create(&fixture.pool, &fixture.subject, "a person", None).await.unwrap().token);

        let (status, repository) = get_json_as(&fixture.app, Some(&human), &format!("/repos/{repo}")).await;

        assert_eq!(status, StatusCode::OK, "{repository}");
        let head = fixture.git_backend.resolve_head(fixture.repo_id).await.unwrap().expect("the seeded repository has a HEAD");
        assert_eq!(repository["default_branch"], head, "{repository}");
        assert!(repository["path"].as_str().is_some_and(|path| !path.is_empty()));
        let (_, listed) = get_json_as(&fixture.app, Some(&human), "/repos").await;
        assert!(listed.as_array().into_iter().flatten().all(|r| r.get("default_branch").is_none()), "the list does not read each HEAD");
    }

    /// The address a worker clones is the one git resolves: the organization path comes first, nested organizations
    /// included. `path` alone is the repository's name and gets "repository not found" (live stand 2026-10-01).
    #[tokio::test]
    async fn a_repository_reports_the_address_git_resolves_with_its_organization() {
        let fixture = proposal_fixture(false).await;
        let basic = |token: &str| format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{token}")));
        let human = basic(&auth::pat::create(&fixture.pool, &fixture.subject, "a person", None).await.unwrap().token);
        let root = fixture.state.metadata.get_repository(fixture.repo_id).await.unwrap().org_id.expect("the fixture repository is in an organization");
        let suffix = Uuid::new_v4().simple().to_string();
        let child = common::OrgId::generate();
        let child_org = fixture.state.organizations.create_organization(child, Some(common::OrgId::new(root)), "Nested", common::OrgSlug::new(format!("nested_{suffix}")).unwrap()).await.unwrap();
        let nested = create_repo_in_org(&fixture.state, child, &format!("svc-{suffix}")).await;
        let nested_address = format!("{}/svc-{suffix}", child_org.path.replace('.', "/"));
        assert_eq!(nested_address.matches('/').count(), 2, "the fixture really is two organizations deep: {nested_address}");

        let (status, repository) = get_json_as(&fixture.app, Some(&human), &format!("/repos/{}", nested.as_uuid())).await;

        assert_eq!(status, StatusCode::OK, "{repository}");
        assert_eq!(repository["clone_path"], nested_address.as_str(), "{repository}");
        assert_eq!(fixture.state.metadata.resolve_org_qualified_path(repository["clone_path"].as_str().unwrap()).await.unwrap(), nested, "the reported address is one git resolves");
        assert_ne!(repository["clone_path"], repository["path"], "the repository's own name is not its address");
        let (_, listed) = get_json_as(&fixture.app, Some(&human), "/repos").await;
        assert!(listed.as_array().into_iter().flatten().all(|r| r.get("clone_path").is_none()), "the list does not compute each address");
    }

    /// A task a chain stopped for clarification (`unclear_task`) returns to the queue only by a person:
    /// the route accepts it with human credentials and refuses an agent token. Before, only a task blocked
    /// for decomposition could be reopened, and an adopted task with no conversation behind it could only be
    /// cancelled (live stand 2026-10-01, task 8.7).
    #[tokio::test]
    async fn a_task_stopped_for_clarification_is_reopened_by_a_person_and_not_by_an_agent() {
        let fixture = proposal_fixture(false).await;
        let repo = fixture.repo_id.as_uuid();
        let call = |bearer: String, tool: &'static str, args: serde_json::Value| {
            let app = fixture.app.clone();
            async move {
                let session = mcp_initialize(&app).await;
                mcp_call_tool(&app, &session, Some(&bearer), tool, args).await
            }
        };
        let agent = fixture.agent_bearer.clone();
        let change_id = output(&call(agent.clone(), "ensure_operations_change", serde_json::json!({"repo_id": repo})).await)["repository_change_id"].as_str().unwrap().to_owned();
        let created = call(agent.clone(), "create_task", serde_json::json!({"repo_id": repo, "title": "unclear", "repository_change_id": change_id})).await;
        let task_id: Uuid = output(&created)["id"].as_str().unwrap().parse().unwrap();
        output(&call(agent.clone(), "claim_task", serde_json::json!({"repo_id": repo, "task_id": task_id})).await);
        fixture.state.agent_tasks.block_for_clarification(task_id).await.unwrap();
        let task_status = || sqlx::query_as::<_, (String, Option<String>)>("SELECT status, blocked_reason FROM agent_task WHERE id = $1").bind(task_id).fetch_one(&fixture.pool);
        assert_eq!(task_status().await.unwrap(), ("blocked".to_owned(), Some("clarification".to_owned())));

        let basic = |token: &str| format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{token}")));
        let human = basic(&auth::pat::create(&fixture.pool, &fixture.subject, "a person", None).await.unwrap().token);
        let agent_rest = basic(agent.strip_prefix("Bearer ").unwrap());
        let reopen = format!("/repos/{repo}/tasks/{task_id}/reopen");
        let (status, body) = post_json_as(&fixture.app, Some(&agent_rest), &reopen, serde_json::json!({})).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "an agent token must not undo the stop: {body}");
        assert_eq!(task_status().await.unwrap().0, "blocked");
        let (status, body) = post_json_as(&fixture.app, Some(&human), &reopen, serde_json::json!({})).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(task_status().await.unwrap(), ("open".to_owned(), None), "{body}");
        // A task that is not blocked is not reopened: the route is not a way to reset any task.
        let (status, body) = post_json_as(&fixture.app, Some(&human), &reopen, serde_json::json!({})).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
    }

    /// The person approves what the agent wrote, and exactly that: the session names the version the
    /// proposal put forward, unapproved; approving it is a separate human act; an edited proposal
    /// is another version and the old approval no longer matches it.
    #[tokio::test]
    async fn a_proposal_puts_forward_a_version_that_is_unapproved_until_a_person_approves_exactly_it() {
        let fixture = proposal_fixture(false).await;
        the_run_reads_seed_txt(&fixture).await;
        let created = submit(&fixture, "proposal-1", a_real_proposal(&fixture.ids)).await;
        assert_eq!(output(&created)["outcome"], "created", "{created}");
        assert_eq!(proposal_merge_requests(&fixture).await, 1);

        let session = fixture.state.conversations.get_session(fixture.session_id).await.unwrap();
        let (intent, spec) = (session.intent_sha.clone().unwrap(), session.spec_sha.clone().unwrap());
        assert_ne!(intent, "intent-v1", "the session now names the agent's version");
        assert!(!fixture.state.conversations.has_version_approval(fixture.session_id, &intent, &spec).await.unwrap(), "nobody approved it yet");
        // What adoption will look for is the provenance pair, and it is the session's.
        let events = fixture.state.conversations.list_events(fixture.session_id, 0, 500).await.unwrap();
        let provenance = events.iter().find(|e| e.payload["action"] == "proposal_created").unwrap();
        assert_eq!((provenance.payload["intent_sha"].as_str(), provenance.payload["spec_sha"].as_str()), (Some(intent.as_str()), Some(spec.as_str())));

        fixture.state.conversations.approve_version(fixture.session_id, &intent, &spec, &intent, &spec, "human-reviewer", "approval-agent-1", None, &serde_json::json!({}), &[]).await.unwrap();
        assert!(fixture.state.conversations.has_version_approval(fixture.session_id, &intent, &spec).await.unwrap());

        // A different proposal is a different version: the approval given does not carry over.
        let mut edited = a_real_proposal(&fixture.ids);
        edited["intent"] = serde_json::json!("# Another intent\n");
        edited["slug"] = serde_json::json!("show-model-again");
        let again = submit(&fixture, "proposal-2", edited).await;
        assert_eq!(output(&again)["outcome"], "created", "{again}");
        let after = fixture.state.conversations.get_session(fixture.session_id).await.unwrap();
        assert_ne!(after.intent_sha.as_deref(), Some(intent.as_str()));
        assert!(!fixture.state.conversations.has_version_approval(fixture.session_id, after.intent_sha.as_deref().unwrap(), after.spec_sha.as_deref().unwrap()).await.unwrap());
    }

    /// REQ-AAP-007: the template path is still there for a person, and says what it is.
    #[tokio::test]
    async fn the_template_path_marks_its_result_as_a_skeleton() {
        let fixture = proposal_fixture(true).await;
        let human = authenticated_as(&fixture.pool, &sqlx::query_scalar::<_, String>("SELECT subject FROM conversation_session WHERE id = $1").bind(fixture.session_id).fetch_one(&fixture.pool).await.unwrap()).await;
        let (status, response) = post_json_as(
            &fixture.app,
            Some(&human),
            &format!("/repos/{}/conversations/{}/proposal", fixture.repo_id, fixture.session_id),
            serde_json::json!({ "client_event_id": "skeleton-1", "slug": "skeleton-change", "title": "Skeleton" }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{response}");
        let (authored,): (Option<String>,) = sqlx::query_as("SELECT payload->>'authored' FROM conversation_event WHERE session_id = $1 AND client_event_id = 'skeleton-1'").bind(fixture.session_id).fetch_one(&fixture.pool).await.unwrap();
        assert_eq!(authored.as_deref(), Some("skeleton"));
    }

    /// `mvp-ai-programming-path` task 3.1's own restart claim ("restart
    /// browser/server не теряет сессию") demands a *second* `AppState` built
    /// fresh from the same durable pool -- a second `authz_test_state` call
    /// would open a brand-new ephemeral database and prove nothing. This is
    /// that second boot: same `db_pool`, a fresh `Authorizer` cache and a
    /// fresh in-memory everything else, exactly what a real process restart
    /// gives you.
    async fn authz_test_state_reusing_pool(repo_root: &std::path::Path, search_index_dir: &std::path::Path, callback_base_url: String, pool: sqlx::PgPool) -> AppState {
        build_state(
            repo_root,
            search_index_dir,
            pool.clone(),
            EventProducer::new("127.0.0.1:9092").await.expect("failed to construct event producer"),
            callback_base_url,
            internal_tls::HookClientPaths::unused(),
            Arc::new(PlatformIdentityProvider::new(Arc::new(KeycloakJwtVerifier::empty_for_test()), pool)),
            test_vault_config(),
            test_task_tracker_url(),
        )
        .await
    }

    /// `mvp-ai-programming-path` task 3.1, доказательство #1: a conversation
    /// session and its events are read back from a **second, independently
    /// built `AppState` sharing only the durable pool** -- not the same
    /// in-process `Arc<dyn ConversationRepository>`, which would prove
    /// nothing about durability. Postgres is the only thing carrying the
    /// data across this "restart".
    #[tokio::test]
    async fn conversation_session_and_events_survive_a_simulated_server_restart() {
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
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Developer, metadata::Effect::Allow).await;
        let alice = authenticated_as(&pool, "alice").await;

        let app = build_app(state);
        let (status, session) = post_json_as(&app, Some(&alice), &format!("/repos/{}/conversations", repo_id.as_uuid()), serde_json::json!({ "title": "before restart" })).await;
        assert_eq!(status, StatusCode::OK, "got {session}");
        let session_id = session["id"].as_str().unwrap();

        let (status, event) = post_json_as(
            &app,
            Some(&alice),
            &format!("/repos/{}/conversations/{session_id}/events", repo_id.as_uuid()),
            serde_json::json!({ "client_event_id": "msg-1", "kind": "message", "payload": {"text": "hello before restart"} }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "got {event}");

        // The "restart": a second AppState, built the same way `main()`
        // would on process start, sharing nothing with the first except
        // the durable pool.
        // A separate on-disk search index -- restarting a real process
        // closes the first `IndexWriter`'s lock before opening a new one;
        // here both `AppState`s stay alive at once, so a shared index
        // directory would deadlock on tantivy's own lockfile for a reason
        // that has nothing to do with what this test is proving.
        let search_index_root = tempfile::tempdir().unwrap();
        let state2 = authz_test_state_reusing_pool(repo_root.path(), &search_index_root.path().join(".search-index"), format!("http://127.0.0.1:{}", addr.port()), pool.clone()).await;
        let app2 = build_app(state2);

        let (status, events) = get_json_as(&app2, Some(&alice), &format!("/repos/{}/conversations/{session_id}/events", repo_id.as_uuid())).await;
        assert_eq!(status, StatusCode::OK, "got {events}");
        let events = events.as_array().unwrap();
        assert_eq!(events.len(), 1, "the event written before the restart must still be there, got {events:?}");
        assert_eq!(events[0]["client_event_id"], "msg-1");
        assert_eq!(events[0]["payload"]["text"], "hello before restart");
    }

    /// `mvp-ai-programming-path` task 3.1, доказательство #2: "duplicate
    /// client id не дублирует сообщение" -- a retried append (the real
    /// scenario, a client that never saw its own 201 and retries) returns
    /// the *original* event, not a second sequence, and a client_event_id
    /// reused for a genuinely different event is a real conflict, not a
    /// silent overwrite.
    #[tokio::test]
    async fn duplicate_client_event_id_does_not_duplicate_the_conversation_event() {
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
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Developer, metadata::Effect::Allow).await;
        let alice = authenticated_as(&pool, "alice").await;
        let app = build_app(state);

        let (_, session) = post_json_as(&app, Some(&alice), &format!("/repos/{}/conversations", repo_id.as_uuid()), serde_json::json!({})).await;
        let session_id = session["id"].as_str().unwrap();
        let events_uri = format!("/repos/{}/conversations/{session_id}/events", repo_id.as_uuid());

        let (status, first) = post_json_as(&app, Some(&alice), &events_uri, serde_json::json!({ "client_event_id": "retry-me", "kind": "message", "payload": {"text": "hi"} })).await;
        assert_eq!(status, StatusCode::CREATED, "got {first}");

        // The exact retry a client that timed out on its own 201 would send.
        let (status, retried) = post_json_as(&app, Some(&alice), &events_uri, serde_json::json!({ "client_event_id": "retry-me", "kind": "message", "payload": {"text": "hi"} })).await;
        assert_eq!(status, StatusCode::OK, "a retried client_event_id must not be a new 201, got {retried}");
        assert_eq!(retried["id"], first["id"], "a retried append must return the original event, not a new one");
        assert_eq!(retried["sequence"], first["sequence"]);

        let (status, list) = get_json_as(&app, Some(&alice), &events_uri).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(list.as_array().unwrap().len(), 1, "a duplicate client_event_id must never produce a second event, got {list}");

        // Reusing the same client_event_id for a genuinely different event
        // is a real conflict, not a second silent write.
        let (status, conflict) = post_json_as(&app, Some(&alice), &events_uri, serde_json::json!({ "client_event_id": "retry-me", "kind": "message", "payload": {"text": "a different message"} })).await;
        assert_eq!(status, StatusCode::CONFLICT, "reusing client_event_id for a different event must conflict, got {conflict}");
    }

    /// `mvp-ai-programming-path` task 3.1, доказательство #3: "ACL скрытого
    /// репозитория проверен" -- reading a conversation is gated by the same
    /// repository ACL as everything else, not merely by holding a valid
    /// credential, and a session id cannot be read through a *different*
    /// repository's own conversations path even by its own owner.
    #[tokio::test]
    async fn conversation_events_are_gated_by_the_real_repository_acl() {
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
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Developer, metadata::Effect::Allow).await;
        // bob holds a real, valid credential but no binding anywhere near
        // this repository's org -- a plain "logged in", not "authorized".
        let alice = authenticated_as(&pool, "alice").await;
        let bob = authenticated_as(&pool, "bob").await;

        // A second, unrelated repository -- to prove a session can't be
        // read through the wrong repository's own conversations path.
        let other_org_id = common::OrgId::generate();
        state.organizations.create_organization(other_org_id, None, "Other", common::OrgSlug::new(format!("other_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        bind_and_invalidate(&state, other_org_id, "alice", metadata::Role::Developer, metadata::Effect::Allow).await;
        let other_repo_id = create_repo_in_org(&state, other_org_id, &format!("other-{}", Uuid::new_v4().simple())).await;

        let app = build_app(state);
        let (_, session) = post_json_as(&app, Some(&alice), &format!("/repos/{}/conversations", repo_id.as_uuid()), serde_json::json!({})).await;
        let session_id = session["id"].as_str().unwrap();
        let events_uri = format!("/repos/{}/conversations/{session_id}/events", repo_id.as_uuid());
        let (status, _) = post_json_as(&app, Some(&alice), &events_uri, serde_json::json!({ "client_event_id": "e1", "kind": "message", "payload": {} })).await;
        assert_eq!(status, StatusCode::CREATED);

        let (status, forbidden) = get_json_as(&app, Some(&bob), &events_uri).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "a credential with no ACL on this repository must not read its conversation, got {forbidden}");

        // Same session id, same owner, wrong repository in the path.
        let wrong_repo_uri = format!("/repos/{}/conversations/{session_id}/events", other_repo_id.as_uuid());
        let (status, not_found) = get_json_as(&app, Some(&alice), &wrong_repo_uri).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "a session must not resolve through a different repository's own path, got {not_found}");
    }

    /// `mvp-ai-programming-path` task 3.2's own version/subject gate: a
    /// typed conversation action (clarification/approval/risk_approval/
    /// acceptance) only lands for the exact `intent_sha`/`spec_sha` pair the
    /// session was opened on, and only from the session's own subject --
    /// the task's named ловушка is a stale approval silently carrying
    /// forward onto an edited proposal.
    #[tokio::test]
    async fn conversation_actions_require_the_exact_session_version_and_subject() {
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
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Developer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org_id, "carol", metadata::Role::Developer, metadata::Effect::Allow).await;
        let alice = authenticated_as(&pool, "alice").await;
        let carol = authenticated_as(&pool, "carol").await;
        let app = build_app(state);

        let (_, session) = post_json_as(&app, Some(&alice), &format!("/repos/{}/conversations", repo_id.as_uuid()), serde_json::json!({ "intent_sha": "intent-v1", "spec_sha": "spec-v1" })).await;
        let session_id = session["id"].as_str().unwrap();
        let actions_uri = format!("/repos/{}/conversations/{session_id}/actions", repo_id.as_uuid());

        // A stale approval -- the intent moved on to v2, this one still
        // names v1.
        let (status, stale) = post_json_as(&app, Some(&alice), &actions_uri, serde_json::json!({ "client_event_id": "a1", "action": "approval", "intent_sha": "intent-v1", "spec_sha": "spec-v2" })).await;
        assert_eq!(status, StatusCode::CONFLICT, "an action naming a stale spec_sha must be refused, got {stale}");

        // Another repository member, not this session's own subject.
        let (status, wrong_subject) = post_json_as(&app, Some(&carol), &actions_uri, serde_json::json!({ "client_event_id": "a2", "action": "approval", "intent_sha": "intent-v1", "spec_sha": "spec-v1" })).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "an action from a subject other than the session's own owner must be refused, got {wrong_subject}");

        // The exact pair, from the session's own subject: a real,
        // ordinary "одобряю" is just a message, but a typed action needs
        // the gate to actually land.
        let (status, ok) = post_json_as(&app, Some(&alice), &actions_uri, serde_json::json!({ "client_event_id": "a3", "action": "approval", "intent_sha": "intent-v1", "spec_sha": "spec-v1" })).await;
        assert_eq!(status, StatusCode::CREATED, "the exact matching version from the session owner must land, got {ok}");
        assert_eq!(ok["payload"]["action"], "approval");
        let approvals: (i64,) = sqlx::query_as("SELECT count(*) FROM conversation_version_approval WHERE session_id = $1 AND intent_sha = 'intent-v1' AND spec_sha = 'spec-v1'")
            .bind(Uuid::parse_str(session_id).unwrap())
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(approvals.0, 1, "initial typed approval must be durable evidence, not only an event");
    }

    /// The UI's own "your conversations" list (`GET /repos/{id}/
    /// conversations`): newest-first, scoped to the caller's own
    /// sessions -- a durable store nobody can navigate back into isn't
    /// durable in any way that matters to the human using it.
    #[tokio::test]
    async fn conversation_sessions_are_listed_newest_first_and_scoped_to_the_caller() {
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
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Developer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org_id, "carol", metadata::Role::Developer, metadata::Effect::Allow).await;
        let alice = authenticated_as(&pool, "alice").await;
        let carol = authenticated_as(&pool, "carol").await;
        let app = build_app(state);

        let (_, first) = post_json_as(&app, Some(&alice), &format!("/repos/{}/conversations", repo_id.as_uuid()), serde_json::json!({ "title": "first" })).await;
        let (_, second) = post_json_as(&app, Some(&alice), &format!("/repos/{}/conversations", repo_id.as_uuid()), serde_json::json!({ "title": "second" })).await;
        let (_, _carols_own) = post_json_as(&app, Some(&carol), &format!("/repos/{}/conversations", repo_id.as_uuid()), serde_json::json!({ "title": "carol's own" })).await;

        let (status, list) = get_json_as(&app, Some(&alice), &format!("/repos/{}/conversations", repo_id.as_uuid())).await;
        assert_eq!(status, StatusCode::OK, "got {list}");
        let ids: Vec<&str> = list.as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap()).collect();
        assert_eq!(ids, vec![second["id"].as_str().unwrap(), first["id"].as_str().unwrap()], "must be newest-first and scoped to alice's own sessions, got {list}");
    }


    /// `mvp-ai-programming-path` task 3.2's named ловушка: "UI-кнопка скрыта,
    /// но свободный текст или прямой REST обходят gate". The typed-action
    /// gate (`submit_action`: exact `intent_sha`/`spec_sha`, session owner
    /// only) is worthless if the plain event endpoint will store the same
    /// `{"action": "approval", ...}` payload under `kind: "request"` with no
    /// such check -- so a stale-version approval, or one from a subject that
    /// isn't the session's owner, could be written directly. A plain
    /// «одобряю» typed as a message must stay exactly that: a message.
    #[tokio::test]
    async fn typed_actions_cannot_be_forged_through_the_plain_event_endpoint() {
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
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Developer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org_id, "carol", metadata::Role::Developer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org_id, "conversation-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let alice = authenticated_as(&pool, "alice").await;
        let carol = authenticated_as(&pool, "carol").await;
        let agent_token = auth::pat::create_agent(&pool, "conversation-agent", "conversation agent", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        let app = build_app(state);

        let (_, session) = post_json_as(&app, Some(&alice), &format!("/repos/{}/conversations", repo_id.as_uuid()), serde_json::json!({ "intent_sha": "intent-v1", "spec_sha": "spec-v1" })).await;
        let session_id = session["id"].as_str().unwrap();
        let events_uri = format!("/repos/{}/conversations/{session_id}/events", repo_id.as_uuid());

        // Another member forging the exact, correct-looking approval into
        // alice's session.
        let (status, forged) = post_json_as(&app, Some(&carol), &events_uri, serde_json::json!({ "client_event_id": "f1", "kind": "request", "payload": {"action": "approval", "intent_sha": "intent-v1", "spec_sha": "spec-v1"} })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "a typed action written through the plain event endpoint must be refused, got {forged}");

        // Even the session's own owner, naming a stale version, cannot
        // sidestep the version check by using the plain endpoint.
        let (status, stale) = post_json_as(&app, Some(&alice), &events_uri, serde_json::json!({ "client_event_id": "f2", "kind": "request", "payload": {"action": "risk_approval", "intent_sha": "intent-v0", "spec_sha": "spec-v0"} })).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "got {stale}");

        // Free text saying "одобряю" is just a message.
        let (status, message) = post_json_as(&app, Some(&alice), &events_uri, serde_json::json!({ "client_event_id": "m1", "kind": "message", "payload": {"text": "одобряю"} })).await;
        assert_eq!(status, StatusCode::CREATED, "got {message}");
        assert_eq!(message["kind"], "message");

        // The same forgery through MCP's own append tool.
        let mcp_session = mcp_initialize(&app).await;
        let mcp_forged = mcp_call_tool(&app, &mcp_session, Some(&bearer), "append_conversation_event", serde_json::json!({
            "repo_id": repo_id.as_uuid(), "session_id": session_id, "client_event_id": "f3", "kind": "request",
            "payload": {"action": "acceptance", "intent_sha": "intent-v1", "spec_sha": "spec-v1"},
        })).await;
        let mcp_refused = mcp_forged["error"].is_object() || mcp_forged["result"]["isError"] == serde_json::json!(true);
        assert!(mcp_refused, "the MCP append tool must refuse a typed action too, got {mcp_forged}");

        // Only forged/refused writes so far: the log holds exactly the one
        // real message.
        let (_, list) = get_json_as(&app, Some(&alice), &events_uri).await;
        let kinds: Vec<&str> = list.as_array().unwrap().iter().map(|e| e["kind"].as_str().unwrap()).collect();
        assert_eq!(kinds, vec!["message"], "no forged action may reach the event log, got {list}");

        // MCP clients can double-encode the structured payload as a JSON
        // string. The server must normalize it before the event is persisted.
        let encoded_payload = serde_json::json!({ "text": "please update intent.md" }).to_string();
        let appended = mcp_call_tool(&app, &mcp_session, Some(&bearer), "append_conversation_event", serde_json::json!({
            "repo_id": repo_id.as_uuid(), "session_id": session_id, "client_event_id": "mcp-encoded", "kind": "message",
            "payload": encoded_payload,
        })).await;
        assert!(appended["error"].is_null(), "encoded JSON payload should be accepted: {appended}");
        let (_, after_mcp) = get_json_as(&app, Some(&alice), &events_uri).await;
        let stored = after_mcp.as_array().unwrap().iter().find(|event| event["client_event_id"] == "mcp-encoded").unwrap();
        assert_eq!(stored["payload"], serde_json::json!({ "text": "please update intent.md" }));

        // The real gate still lands.
        let (status, ok) = post_json_as(&app, Some(&alice), &format!("/repos/{}/conversations/{session_id}/actions", repo_id.as_uuid()), serde_json::json!({ "client_event_id": "a1", "action": "approval", "intent_sha": "intent-v1", "spec_sha": "spec-v1" })).await;
        assert_eq!(status, StatusCode::CREATED, "got {ok}");
    }

    /// `mvp-ai-programming-path` task 3.2's "обрыв потока восстанавливает
    /// историю": a browser `EventSource` that loses its connection
    /// reconnects with a `Last-Event-ID` header (the last SSE `id:` it saw,
    /// which `sse_event` sets to the event's own sequence), not with an
    /// `after_sequence` query the browser cannot know to add. The stream
    /// must resume *after* that id -- neither replaying what the client has
    /// nor skipping what it missed.
    #[tokio::test]
    async fn conversation_stream_resumes_after_last_event_id() {
        use futures::StreamExt;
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
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Developer, metadata::Effect::Allow).await;
        let alice = authenticated_as(&pool, "alice").await;
        let app = build_app(state);

        let (_, session) = post_json_as(&app, Some(&alice), &format!("/repos/{}/conversations", repo_id.as_uuid()), serde_json::json!({})).await;
        let session_id = session["id"].as_str().unwrap();
        let events_uri = format!("/repos/{}/conversations/{session_id}/events", repo_id.as_uuid());
        for n in 1..=3 {
            let (status, _) = post_json_as(&app, Some(&alice), &events_uri, serde_json::json!({ "client_event_id": format!("e{n}"), "kind": "message", "payload": {"text": format!("message {n}")} })).await;
            assert_eq!(status, StatusCode::CREATED);
        }

        // The reconnect: the client last saw sequence 1.
        let request = Request::builder()
            .uri(format!("/repos/{}/conversations/{session_id}/stream", repo_id.as_uuid()))
            .header("authorization", &alice)
            .header("last-event-id", "1")
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let mut stream = response.into_body().into_data_stream();
        let mut seen = String::new();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while !(seen.contains("message 2") && seen.contains("message 3")) {
            let chunk = tokio::time::timeout_at(deadline, stream.next()).await.expect("the resumed stream must deliver the missed events within 5s").expect("stream ended early").unwrap();
            seen.push_str(&String::from_utf8_lossy(&chunk));
        }
        assert!(!seen.contains("message 1"), "an event the client already had must not be replayed, got {seen}");
    }

    /// `GET /repos/{id}/conversations/{session_id}`: what the chat page
    /// reads to learn the exact version its typed-action buttons must
    /// name. Gated like every other read of the session.
    #[tokio::test]
    async fn a_single_conversation_session_is_readable_with_its_version_and_gated_by_acl() {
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
        let alice = authenticated_as(&pool, "alice").await;
        let bob = authenticated_as(&pool, "bob").await;
        let app = build_app(state);

        let (_, session) = post_json_as(&app, Some(&alice), &format!("/repos/{}/conversations", repo_id.as_uuid()), serde_json::json!({ "intent_sha": "intent-v1", "spec_sha": "spec-v1" })).await;
        let session_id = session["id"].as_str().unwrap();

        let (status, got) = get_json_as(&app, Some(&alice), &format!("/repos/{}/conversations/{session_id}", repo_id.as_uuid())).await;
        assert_eq!(status, StatusCode::OK, "got {got}");
        assert_eq!(got["intent_sha"], "intent-v1");
        assert_eq!(got["spec_sha"], "spec-v1");

        let (status, forbidden) = get_json_as(&app, Some(&bob), &format!("/repos/{}/conversations/{session_id}", repo_id.as_uuid())).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "got {forbidden}");

        let (status, wrong_repo) = get_json_as(&app, Some(&alice), &format!("/repos/{}/conversations/{session_id}", other_repo_id.as_uuid())).await;
        assert!(status == StatusCode::NOT_FOUND || status == StatusCode::FORBIDDEN, "a session must not resolve through another repository's path, got {status} {wrong_repo}");
    }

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
    struct BagOfWordsEmbedder {
        calls: std::sync::atomic::AtomicUsize,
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
        let app = build_app(state);

        // Two conversations: only the one that asked may receive the answer.
        let (_, asking) = post_json_as(&app, Some(&alice), &format!("/repos/{}/conversations", repo_id.as_uuid()), serde_json::json!({})).await;
        let (_, bystander) = post_json_as(&app, Some(&alice), &format!("/repos/{}/conversations", repo_id.as_uuid()), serde_json::json!({})).await;
        let asking_id = asking["id"].as_str().unwrap();
        let bystander_id = bystander["id"].as_str().unwrap();
        let (status, asked) = post_json_as(&app, Some(&alice), &format!("/repos/{}/conversations/{asking_id}/explore", repo_id.as_uuid()), serde_json::json!({ "client_event_id": "q1", "question": "Where is ConversationRepository defined?" })).await;
        assert_eq!(status, StatusCode::CREATED, "got {asked}");
        let task_id: Uuid = asked["task_id"].as_str().unwrap().parse().unwrap();
        let (change_id,): (Uuid,) = sqlx::query_as("SELECT repository_change_id FROM agent_task WHERE id = $1").bind(task_id).fetch_one(&pool).await.unwrap();

        // The run that answers, and a second run that answers nothing.
        let session = mcp_initialize(&app).await;
        let created = mcp_call_tool(&app, &session, Some(&agent), "create_agent_run", serde_json::json!({ "repo_id": repo_id.as_uuid(), "harness": "explore-test", "agent_task_id": task_id, "repository_change_id": change_id })).await;
        let run_id = Uuid::parse_str(created["result"]["structuredContent"]["id"].as_str().unwrap_or_else(|| panic!("create_agent_run failed: {created}"))).unwrap();
        let grant = format!("Bearer {}", created["result"]["structuredContent"]["grant_token"].as_str().unwrap());
        let session = mcp_initialize(&app).await;
        let stray = mcp_call_tool(&app, &session, Some(&agent), "create_agent_run", serde_json::json!({ "repo_id": repo_id.as_uuid(), "harness": "explore-test-stray" })).await;
        let stray_run_id = Uuid::parse_str(stray["result"]["structuredContent"]["id"].as_str().unwrap()).unwrap();
        let stray_grant = format!("Bearer {}", stray["result"]["structuredContent"]["grant_token"].as_str().unwrap());

        let publish = |run: Uuid| serde_json::json!({
            "repo_id": repo_id.as_uuid(),
            "agent_run_id": run,
            "answer": "It is defined in crates/metadata/src/conversation.rs.",
            "grounded": true,
            "sources": [{"tool": "semantic_search_files", "kind": "file", "reference": "crates/metadata/src/conversation.rs", "revision": "abc123"}],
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
        assert_eq!(events[2]["payload"]["sources"][0]["reference"], "crates/metadata/src/conversation.rs");
        assert_eq!(events[2]["payload"]["grounded"], true);
        assert_eq!(events[3]["payload"]["text"], "It is defined in crates/metadata/src/conversation.rs.");
        assert_eq!(events[3]["payload"]["role"], "agent");
        assert_eq!(events[3]["payload"]["agent_run_id"], run_id.to_string());

        // The other conversation got nothing.
        let (_, other) = get_json_as(&app, Some(&alice), &format!("/repos/{}/conversations/{bystander_id}/events", repo_id.as_uuid())).await;
        assert_eq!(other.as_array().unwrap().len(), 0, "a conversation that asked nothing must receive nothing, got {other}");

        // A retried publish is a no-op.
        let session = mcp_initialize(&app).await;
        let again = mcp_call_tool(&app, &session, Some(&grant), "publish_explore_result", publish(run_id)).await;
        assert!(again["result"]["structuredContent"].is_object(), "a retry must succeed, got {again}");
        let (_, events) = get_json_as(&app, Some(&alice), &events_uri).await;
        assert_eq!(events.as_array().unwrap().len(), 4, "a retried publish must not duplicate anything, got {events}");

        // A run that is not answering a conversation question cannot write into one.
        let session = mcp_initialize(&app).await;
        let refused = mcp_call_tool(&app, &session, Some(&stray_grant), "publish_explore_result", publish(stray_run_id)).await;
        assert!(refused["error"].is_object() || refused["result"]["isError"] == serde_json::json!(true), "a run with no linked question must be refused, got {refused}");
        // ...and a run cannot publish as some other run.
        let session = mcp_initialize(&app).await;
        let impersonating = mcp_call_tool(&app, &session, Some(&stray_grant), "publish_explore_result", publish(run_id)).await;
        assert!(impersonating["error"].is_object() || impersonating["result"]["isError"] == serde_json::json!(true), "a run must not publish under another run's id, got {impersonating}");
        let (_, events) = get_json_as(&app, Some(&alice), &events_uri).await;
        assert_eq!(events.as_array().unwrap().len(), 4, "refused publishes must write nothing, got {events}");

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

    /// `model-provider-admin` (REQ-MPA-001/002): the administrator REST over
    /// the versioned catalog -- role-gated, versioned, and audited, including
    /// the attempts that were refused.
    #[tokio::test]
    async fn model_catalog_rest_is_admin_only_versioned_and_audited() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let (org_a, org_b) = (common::OrgId::generate(), common::OrgId::generate());
        for (org, name) in [(org_a, "Catalog A"), (org_b, "Catalog B")] {
            state.organizations.create_organization(org, None, name, common::OrgSlug::new(format!("catalog_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        }
        bind_and_invalidate(&state, org_a, "admin-a", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org_a, "dev-a", metadata::Role::Developer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org_b, "admin-b", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let admin = authenticated_as(&pool, "admin-a").await;
        let developer = authenticated_as(&pool, "dev-a").await;
        let other_admin = authenticated_as(&pool, "admin-b").await;
        let app = build_app(state);
        let list_uri = format!("/orgs/{}/model-catalog", org_a.as_uuid());
        let provider = |url: &str| serde_json::json!({"display_name": "Local Ollama", "kind": "openai-compatible", "base_url": url, "secret_ref": {"store": "kubernetes", "name": "model-credentials", "version": 1}, "external": false, "enabled": true});

        // A developer cannot create; the refusal is on record, with who asked.
        let (status, _) = post_json_as(&app, Some(&developer), &list_uri, serde_json::json!({"kind": "provider", "slug": "ollama", "body": provider("http://a/v1")})).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = get_json_as(&app, Some(&developer), &list_uri).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "even reading the catalog is an administrator's");

        // An administrator can.
        let (status, created) = post_json_as(&app, Some(&admin), &list_uri, serde_json::json!({"kind": "provider", "slug": "ollama", "body": provider("http://a/v1")})).await;
        assert_eq!(status, StatusCode::CREATED, "got {created}");
        assert_eq!((created["version"].as_i64(), created["created_by"].as_str()), (Some(1), Some("admin-a")));
        let id = created["id"].as_str().unwrap().to_owned();
        let entity_uri = format!("/model-catalog/{id}");

        // An edit is a new version; a stale edit is a conflict, not an overwrite.
        let (status, edited) = put_json_as(&app, Some(&admin), &entity_uri, serde_json::json!({"expected_version": 1, "body": provider("http://b/v1")})).await;
        assert_eq!(status, StatusCode::OK, "got {edited}");
        assert_eq!(edited["version"], 2);
        let (status, _) = put_json_as(&app, Some(&admin), &entity_uri, serde_json::json!({"expected_version": 1, "body": provider("http://c/v1")})).await;
        assert_eq!(status, StatusCode::CONFLICT);
        let (_, history) = get_json_as(&app, Some(&admin), &format!("{entity_uri}/history")).await;
        let history = history.as_array().unwrap();
        assert_eq!(history.iter().map(|v| v["version"].as_i64().unwrap()).collect::<Vec<_>>(), vec![2, 1]);
        assert_eq!(history[1]["body"]["base_url"], "http://a/v1", "the first version is unchanged");

        // Another organization's administrator, and a developer, cannot reach it by id.
        for who in [&other_admin, &developer] {
            let (status, _) = get_json_as(&app, Some(who), &entity_uri).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
            let (status, _) = put_json_as(&app, Some(who), &entity_uri, serde_json::json!({"expected_version": 2, "body": provider("http://evil/v1")})).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
        }
        assert_eq!(get_json_as(&app, Some(&admin), &entity_uri).await.1["body"]["base_url"], "http://b/v1", "a refused edit changed nothing");

        // A key pasted into the body is refused and never echoed back.
        let secret = "sk-live-do-not-echo-0123456789";
        let (status, refused) = post_json_as(&app, Some(&admin), &list_uri, serde_json::json!({"kind": "provider", "slug": "leaky", "body": {"display_name": "x", "kind": "openai-compatible", "base_url": "http://x", "secret_ref": {"store": "kubernetes", "name": "n"}, "external": true, "enabled": true, "api_key": secret}})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "got {refused}");
        assert!(!refused.to_string().contains(secret), "the response must not echo the value: {refused}");

        // The audit trail: who did what, and the refusals; and no body, so no secret.
        let rows: Vec<(serde_json::Value,)> = sqlx::query_as("SELECT payload FROM outbox WHERE topic = $1 AND repo_id = $2 ORDER BY created_at, id")
            .bind(events::MODEL_CATALOG_CHANGED_TOPIC)
            .bind(org_a.as_uuid())
            .fetch_all(&pool)
            .await
            .unwrap();
        let trail: Vec<(String, String)> = rows.iter().map(|(p,)| (p["action"].as_str().unwrap().to_owned(), p["actor"].as_str().unwrap().to_owned())).collect();
        assert_eq!(trail.first(), Some(&("denied".to_owned(), "dev-a".to_owned())), "{trail:?}");
        assert!(trail.contains(&("created".to_owned(), "admin-a".to_owned())), "{trail:?}");
        assert!(trail.contains(&("versioned".to_owned(), "admin-a".to_owned())), "{trail:?}");
        assert!(trail.iter().filter(|(a, _)| a == "denied").count() >= 4, "every refused attempt is on record: {trail:?}");
        assert!(!serde_json::to_string(&rows).unwrap().contains(secret));
        let versioned = rows.iter().map(|(p,)| p).find(|p| p["action"] == "versioned").unwrap();
        assert_eq!((versioned["kind"].as_str(), versioned["slug"].as_str(), versioned["version"].as_i64()), (Some("provider"), Some("ollama"), Some(2)));
    }

    /// `model-provider-admin` (REQ-MPA-004, design.md §5): `GET /agent-catalog`
    /// serves the catalog as the controller's own `DispatchCatalog`. Proven the
    /// only way that matters: the response goes into the real `from_json`, and
    /// the parsed catalog is asked to dispatch a real explore task.
    #[tokio::test]
    async fn agent_catalog_is_a_dispatch_catalog_the_controller_can_parse_and_dispatch_from() {
        use agent_controller_core::{DispatchCatalog, DispatchRequest, IsolationClass, ProfileRole, TaskRequirements};
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let (org_a, org_b) = (common::OrgId::generate(), common::OrgId::generate());
        for (org, name) in [(org_a, "Catalog Feed A"), (org_b, "Catalog Feed B")] {
            state.organizations.create_organization(org, None, name, common::OrgSlug::new(format!("feed_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        }
        bind_and_invalidate(&state, org_a, "controller-a", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org_a, "dev-a", metadata::Role::Developer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org_b, "controller-b", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let controller = authenticated_as(&pool, "controller-a").await;
        let developer = authenticated_as(&pool, "dev-a").await;
        let controller_b = authenticated_as(&pool, "controller-b").await;
        let app = build_app(state);
        let uri_a = format!("/orgs/{}/model-catalog", org_a.as_uuid());
        let uri_b = format!("/orgs/{}/model-catalog", org_b.as_uuid());

        // Slugs are global, and other tests in this binary use similar names.
        let s = Uuid::new_v4().simple().to_string()[..6].to_owned();
        let (profile_slug, provider_slug, deployment_slug, runtime_slug) = (format!("explore-worker-{s}"), format!("local-ollama-{s}"), format!("qwen-explorer-{s}"), format!("explore-{s}"));
        let make = |kind: &'static str, slug: &str, body: serde_json::Value| (kind, slug.to_owned(), body);
        let entities = [
            make("profile", &profile_slug, serde_json::json!({"display_name": "Explore worker", "purpose": "Answer questions from the repository", "ready": true, "capabilities": ["explore", "read-only", "mvp"], "isolation": "standard", "image_digest": "registry/worker@sha256:abc", "service_account": "managed-agent-worker", "cpu_limit": "1", "memory_limit": "4Gi", "deadline_seconds": 900})),
            make("provider", &provider_slug, serde_json::json!({"display_name": "Local Ollama", "kind": "openai-compatible", "base_url": "http://qwen-ollama:11434/v1", "secret_ref": {"store": "kubernetes", "name": "agent-worker-model-credentials", "version": 1}, "external": false, "enabled": true})),
            make("deployment", &deployment_slug, serde_json::json!({"provider": provider_slug, "model_id": "qwen2.5-coder:1.5b-instruct", "compatibility_profile": "ollama-json-content-v1", "skills": {"max_chars": 4000, "form": "json-call", "notes": "For requirements use the requirement search."}, "history": {"max_chars": 6000}, "capabilities": ["tool_calling"], "max_concurrency": 1, "enabled": true})),
            make("runtime", &runtime_slug, serde_json::json!({"profile_id": profile_slug, "profile_version": 1, "role": "explore", "deployment": deployment_slug, "priority": 100, "max_concurrency": 1, "allowed_networks": ["platform-api", "model-endpoint"], "enabled": true})),
        ];
        let mut deployment_id = String::new();
        for (kind, slug, body) in &entities {
            let (status, created) = post_json_as(&app, Some(&controller), &uri_a, serde_json::json!({"kind": kind, "slug": slug, "body": body, "accept_unverified": true})).await;
            assert_eq!(status, StatusCode::CREATED, "{kind} {slug}: {created}");
            if *kind == "deployment" {
                deployment_id = created["id"].as_str().unwrap().to_owned();
            }
        }
        // Organization B publishes something the first controller must never see.
        let (status, _) = post_json_as(&app, Some(&controller_b), &uri_b, serde_json::json!({"kind": "provider", "slug": format!("b-private-{s}"), "body": entities[1].2.clone()})).await;
        assert_eq!(status, StatusCode::CREATED);

        let fetch = |auth: String, etag: Option<String>| {
            let app = app.clone();
            async move {
                let mut request = Request::builder().uri("/agent-catalog").header("authorization", auth);
                if let Some(etag) = etag {
                    request = request.header("if-none-match", etag);
                }
                let response = app.oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
                let status = response.status();
                let etag = response.headers().get("etag").map(|v| v.to_str().unwrap().to_owned());
                let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
                (status, etag, bytes)
            }
        };

        // 1. The controller's own parser accepts it, and it can dispatch from it.
        let (status, etag, bytes) = fetch(controller.clone(), None).await;
        assert_eq!(status, StatusCode::OK);
        let etag = etag.expect("an ETag");
        let document: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let keys: Vec<&str> = document.as_object().unwrap().keys().map(String::as_str).collect();
        assert!(keys.iter().all(|k| ["profiles", "deployments", "runtimes", "assignments", "processes"].contains(k)), "the body must hold nothing DispatchCatalog denies, got {keys:?}");
        let catalog = DispatchCatalog::from_json(&bytes).expect("the controller's own parser must accept the feed");
        let request = || DispatchRequest {
            repo_id: "repo".into(),
            organization_id: None,
            role: ProfileRole::Explore,
            requirements: TaskRequirements { required_capabilities: vec!["explore".into()], optional_capabilities: vec![], minimum_isolation: IsolationClass::Standard },
            in_flight: std::collections::BTreeMap::new(),
        };
        let selection = catalog.dispatch(&request()).expect("an explore task must be dispatchable from the feed");
        assert_eq!(selection.deployment.model_id, "qwen2.5-coder:1.5b-instruct");
        assert_eq!(selection.deployment.base_url, "http://qwen-ollama:11434/v1", "the URL comes from the provider");
        assert_eq!((selection.deployment.credential_ref.store.as_str(), selection.deployment.credential_ref.name.as_str()), ("kubernetes", "agent-worker-model-credentials"));
        assert_eq!(selection.deployment.skills.as_ref().map(|s| s.max_chars), Some(4000), "the skills profile travels with the deployment version");
        assert_eq!(selection.deployment.skills.as_ref().and_then(|s| s.notes.as_deref()), Some("For requirements use the requirement search."), "and so do its notes, through the real REST, the catalog and the feed");
        assert_eq!(selection.deployment.history.as_ref().map(|h| h.max_chars), Some(6000), "the history profile travels with the deployment version too");
        assert_eq!((selection.deployment.version, selection.runtime.deployment_version), (1, 1));
        assert!(catalog.deployments.iter().all(|d| !d.id.starts_with("b-private")) && catalog.deployments.len() == 1, "another organization's entities are not in this feed");

        // 2. Nothing changed: not modified. A caller with another scope has another validator.
        let (status, _, _) = fetch(controller.clone(), Some(etag.clone())).await;
        assert_eq!(status, StatusCode::NOT_MODIFIED);
        let (_, other_etag, _) = fetch(controller_b.clone(), None).await;
        assert_ne!(other_etag, Some(etag.clone()), "a different scope must not share a validator");
        // A write in an organization this caller cannot see does not change its validator.
        let (status, _) = post_json_as(&app, Some(&controller_b), &uri_b, serde_json::json!({"kind": "provider", "slug": format!("b-second-{s}"), "body": entities[1].2.clone()})).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(fetch(controller.clone(), Some(etag.clone())).await.0, StatusCode::NOT_MODIFIED, "an unrelated write must not invalidate this poll");

        // 3. An edit through the REST is a new version, seen by the next poll.
        let mut edited = entities[2].2.clone();
        edited["model_id"] = serde_json::json!("qwen2.5-coder:7b-instruct");
        let (status, _) = put_json_as(&app, Some(&controller), &format!("/model-catalog/{deployment_id}"), serde_json::json!({"expected_version": 1, "body": edited, "accept_unverified": true})).await;
        assert_eq!(status, StatusCode::OK);
        let (status, new_etag, bytes) = fetch(controller.clone(), Some(etag.clone())).await;
        assert_eq!(status, StatusCode::OK, "the old validator must no longer match");
        assert_ne!(new_etag, Some(etag));
        let selection = DispatchCatalog::from_json(&bytes).unwrap().dispatch(&request()).unwrap();
        assert_eq!(selection.deployment.model_id, "qwen2.5-coder:7b-instruct");
        assert_eq!((selection.deployment.version, selection.runtime.deployment_version), (2, 2), "new tasks pin the new version");

        // 4. A disabled deployment is not ready, so it is not selected.
        let mut disabled = edited.clone();
        disabled["enabled"] = serde_json::json!(false);
        put_json_as(&app, Some(&controller), &format!("/model-catalog/{deployment_id}"), serde_json::json!({"expected_version": 2, "body": disabled})).await;
        let (_, _, bytes) = fetch(controller.clone(), None).await;
        let catalog = DispatchCatalog::from_json(&bytes).unwrap();
        assert!(!catalog.deployments[0].ready);
        assert!(catalog.dispatch(&request()).is_err(), "a disabled deployment must not be dispatched to");

        // 5. Someone who administers nothing sees an empty catalog, not someone else's.
        let (status, _, bytes) = fetch(developer, None).await;
        assert_eq!(status, StatusCode::OK);
        let catalog = DispatchCatalog::from_json(&bytes).unwrap();
        assert!(catalog.profiles.is_empty() && catalog.deployments.is_empty() && catalog.runtimes.is_empty());
    }

    /// `model-provider-admin` (REQ-MPA-003): a provider key is entered once and
    /// is only ever a name and a version afterwards -- not in any response, not
    /// in the audit trail -- while it really is in the SecretStore, rotates
    /// without leaving the old value behind, and is gone once revoked.
    #[tokio::test]
    async fn a_provider_key_is_entered_once_and_never_read_back() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let store = state.secret_store.clone();
        let org = common::OrgId::generate();
        state.organizations.create_organization(org, None, "Key Org", common::OrgSlug::new(format!("keys_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        bind_and_invalidate(&state, org, "admin-k", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org, "dev-k", metadata::Role::Developer, metadata::Effect::Allow).await;
        let admin = authenticated_as(&pool, "admin-k").await;
        let developer = authenticated_as(&pool, "dev-k").await;
        let app = build_app(state);
        let key_uri = format!("/orgs/{}/model-catalog-secrets/openai-key", org.as_uuid());
        let catalog_uri = format!("/orgs/{}/model-catalog", org.as_uuid());
        let (first, second) = ("sk-first-secret-value-0001", "sk-second-secret-value-0002");
        let resolve = |secret_id: Uuid| {
            let store = store.clone();
            async move { store.resolve(common::SecretId::new(secret_id)).await.map(|v| String::from_utf8(v.as_bytes().to_vec()).unwrap()) }
        };
        let stored_id = || {
            let pool = pool.clone();
            let org = org.as_uuid();
            async move { sqlx::query_as::<_, (Uuid,)>("SELECT secret_id FROM catalog_secret WHERE org_id = $1 AND name = 'openai-key'").bind(org).fetch_optional(&pool).await.unwrap().map(|r| r.0) }
        };

        // Only an administrator may enter a key.
        let (status, _) = put_json_as(&app, Some(&developer), &key_uri, serde_json::json!({"value": first})).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(stored_id().await.is_none(), "a refused request stores nothing");

        // Entering it: the answer is a name and a version, never the value.
        let (status, entered) = put_json_as(&app, Some(&admin), &key_uri, serde_json::json!({"value": first})).await;
        assert_eq!(status, StatusCode::OK, "got {entered}");
        assert_eq!((entered["name"].as_str(), entered["version"].as_i64()), (Some("openai-key"), Some(1)));
        assert!(!entered.to_string().contains(first));
        let first_id = stored_id().await.expect("registered");
        assert_eq!(resolve(first_id).await.unwrap(), first, "the key really is in the SecretStore");

        // A provider can point at it; one that points at a key nobody entered is refused.
        let provider = |secret: &str| serde_json::json!({"display_name": "OpenAI", "kind": "openai-compatible", "base_url": "https://api.example.com/v1", "secret_ref": {"store": "platform", "name": secret, "version": 1}, "external": true, "enabled": true});
        let (status, refused) = post_json_as(&app, Some(&admin), &catalog_uri, serde_json::json!({"kind": "provider", "slug": "openai", "body": provider("typo-key")})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "got {refused}");
        let (status, created) = post_json_as(&app, Some(&admin), &catalog_uri, serde_json::json!({"kind": "provider", "slug": "openai", "body": provider("openai-key")})).await;
        assert_eq!(status, StatusCode::CREATED, "got {created}");

        // Nothing that reads the catalog returns the value.
        let entity_uri = format!("/model-catalog/{}", created["id"].as_str().unwrap());
        let (_, listed) = get_json_as(&app, Some(&admin), &format!("/orgs/{}/model-catalog-secrets", org.as_uuid())).await;
        let (_, entity) = get_json_as(&app, Some(&admin), &entity_uri).await;
        let (_, history) = get_json_as(&app, Some(&admin), &format!("{entity_uri}/history")).await;
        for (label, body) in [("secret list", &listed), ("entity", &entity), ("history", &history), ("create response", &created)] {
            assert!(!body.to_string().contains(first), "{label} must not contain the key: {body}");
        }
        assert_eq!(listed.as_array().unwrap().len(), 1);

        // Rotation: a higher version, the new value in the store, the old one gone.
        let (status, rotated) = put_json_as(&app, Some(&admin), &key_uri, serde_json::json!({"value": second})).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(rotated["version"], 2);
        let second_id = stored_id().await.unwrap();
        assert_ne!(first_id, second_id);
        assert_eq!(resolve(second_id).await.unwrap(), second);
        assert!(resolve(first_id).await.is_err(), "the rotated-out value must not remain in the store");

        // Revocation: the key can no longer be resolved.
        let (status, _) = delete_as(&app, Some(&developer), &key_uri).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _) = delete_as(&app, Some(&admin), &key_uri).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert!(stored_id().await.is_none());
        assert!(resolve(second_id).await.is_err(), "a revoked key must not be resolvable");

        // The audit trail: who set, rotated, revoked -- and no value anywhere in it.
        let rows: Vec<(serde_json::Value,)> = sqlx::query_as("SELECT payload FROM outbox WHERE topic = $1 AND repo_id = $2 ORDER BY created_at, id")
            .bind(events::MODEL_CATALOG_CHANGED_TOPIC)
            .bind(org.as_uuid())
            .fetch_all(&pool)
            .await
            .unwrap();
        let trail: Vec<(String, String)> = rows.iter().filter(|(p,)| p["kind"] == "secret").map(|(p,)| (p["action"].as_str().unwrap().to_owned(), p["actor"].as_str().unwrap().to_owned())).collect();
        assert_eq!(trail.iter().map(|(a, _)| a.as_str()).collect::<Vec<_>>(), vec!["secret_set", "secret_rotated", "secret_revoked"], "{trail:?}");
        assert!(trail.iter().all(|(_, actor)| actor == "admin-k"));
        let everything = serde_json::to_string(&rows).unwrap();
        assert!(!everything.contains(first) && !everything.contains(second), "the audit trail must not hold a key");
    }

    /// `model-provider-admin` task 1.3: the catalog `scripts/run-agent-controller-k8s.sh`
    /// generates is loaded into the platform in one call, and what the controller
    /// then reads back is the same catalog -- compared with the controller's own
    /// `PartialEq`, not by eye. Re-running the load changes nothing.
    #[tokio::test]
    async fn importing_the_stand_catalog_round_trips_through_the_feed_and_is_idempotent() {
        use agent_controller_core::DispatchCatalog;
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let (org, other) = (common::OrgId::generate(), common::OrgId::generate());
        for (o, name) in [(org, "Import Org"), (other, "Import Other")] {
            state.organizations.create_organization(o, None, name, common::OrgSlug::new(format!("imp_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        }
        bind_and_invalidate(&state, org, "importer", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org, "dev-i", metadata::Role::Developer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, other, "other-i", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let admin = authenticated_as(&pool, "importer").await;
        let developer = authenticated_as(&pool, "dev-i").await;
        let other_admin = authenticated_as(&pool, "other-i").await;
        let app = build_app(state);
        let import_uri = format!("/orgs/{}/model-catalog/import", org.as_uuid());

        // The shape scripts/run-agent-controller-k8s.sh writes into the ConfigMap.
        let stand = serde_json::json!({
            "profiles": [
                {"id": "openai-compatible-coding-worker", "version": 1, "ready": true, "capabilities": ["mvp", "managed-agent-execution"], "allowed_tools": [], "isolation": "standard", "image_digest": "localhost/registry/worker@sha256:aaa", "service_account": "managed-agent-worker", "cpu_limit": "2", "memory_limit": "8Gi", "deadline_seconds": 1800},
                {"id": "openai-compatible-explore-worker", "version": 1, "ready": true, "capabilities": ["explore", "managed-agent-execution", "mvp", "read-only"], "allowed_tools": [], "isolation": "standard", "image_digest": "localhost/registry/worker@sha256:aaa", "service_account": "managed-agent-worker", "cpu_limit": "1", "memory_limit": "4Gi", "deadline_seconds": 900}
            ],
            "deployments": [
                {"id": "qwen-coder", "version": 1, "provider": "openai-compatible", "model_id": "qwen2.5-coder:1.5b-instruct", "base_url": "http://qwen-ollama.platform-dev.svc:11434/v1", "compatibility_profile": "ollama-json-content-v1", "credential_ref": {"store": "kubernetes", "name": "agent-worker-model-credentials", "version": 1}, "capabilities": ["tool_calling", "streaming"], "ready": true, "max_concurrency": 1},
                {"id": "qwen-explorer", "version": 1, "provider": "openai-compatible", "model_id": "qwen2.5-coder:1.5b-instruct", "base_url": "http://qwen-ollama.platform-dev.svc:11434/v1", "compatibility_profile": "ollama-json-content-v1", "credential_ref": {"store": "kubernetes", "name": "agent-worker-model-credentials", "version": 1}, "skills": {"max_chars": 4000, "form": "json-call"}, "history": {"max_chars": 6000}, "capabilities": ["tool_calling", "streaming"], "ready": true, "max_concurrency": 1}
            ],
            "runtimes": [
                {"profile_id": "openai-compatible-coding-worker", "profile_version": 1, "role": "coding", "deployment_id": "qwen-coder", "deployment_version": 1, "priority": 100, "max_concurrency": 1, "allowed_networks": ["platform-api", "model-endpoint"]},
                {"profile_id": "openai-compatible-explore-worker", "profile_version": 1, "role": "explore", "deployment_id": "qwen-explorer", "deployment_version": 1, "priority": 100, "max_concurrency": 1, "allowed_networks": ["platform-api", "model-endpoint"]}
            ],
            "assignments": []
        });
        let post_raw = |auth: String, uri: String, body: String| {
            let app = app.clone();
            async move {
                let request = Request::builder().method("POST").uri(uri).header("authorization", auth).header("content-type", "application/json").body(Body::from(body)).unwrap();
                let response = app.oneshot(request).await.unwrap();
                let status = response.status();
                let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
                (status, serde_json::from_slice::<serde_json::Value>(&bytes).unwrap_or_else(|_| serde_json::Value::String(String::from_utf8_lossy(&bytes).into_owned())))
            }
        };
        let feed = |auth: String, etag: Option<String>| {
            let app = app.clone();
            async move {
                let mut request = Request::builder().uri("/agent-catalog").header("authorization", auth);
                if let Some(etag) = etag {
                    request = request.header("if-none-match", etag);
                }
                let response = app.oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
                let status = response.status();
                let etag = response.headers().get("etag").map(|v| v.to_str().unwrap().to_owned());
                let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
                (status, etag, bytes)
            }
        };

        // Refused: a developer, a document the controller itself would reject, and one that would lose data.
        assert_eq!(post_raw(developer.clone(), import_uri.clone(), stand.to_string()).await.0, StatusCode::FORBIDDEN);
        let mut extra = stand.clone();
        extra["revision"] = serde_json::json!(7);
        let (status, body) = post_raw(admin.clone(), import_uri.clone(), extra.to_string()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        let mut with_assignment = stand.clone();
        with_assignment["assignments"] = serde_json::json!([{"profile_id": "openai-compatible-coding-worker", "profile_version": 1, "scope": {"kind": "organization", "organization_id": "o"}, "effect": "allow"}]);
        let (status, body) = post_raw(admin.clone(), import_uri.clone(), with_assignment.to_string()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(feed(admin.clone(), None).await.2.len() > 0, true);
        assert!(DispatchCatalog::from_json(&feed(admin.clone(), None).await.2).unwrap().deployments.is_empty(), "a refused import writes nothing");

        // The load.
        let (status, summary) = post_raw(admin.clone(), import_uri.clone(), stand.to_string()).await;
        assert_eq!(status, StatusCode::OK, "{summary}");
        assert_eq!(summary["created"].as_array().unwrap().len(), 7, "1 provider + 2 profiles + 2 deployments + 2 runtimes: {summary}");
        assert!(summary["updated"].as_array().unwrap().is_empty() && summary["unchanged"].as_array().unwrap().is_empty());

        // agent-coding-iteration REQ-ACI-024: this test is about the import
        // round trip, not about the coding admission fixture itself (that
        // has its own tests, `model_verify::tests`), so admission is set up
        // directly rather than through the real probe.
        {
            let (deployment_id, deployment_body): (Uuid, serde_json::Value) =
                sqlx::query_as("SELECT e.id, v.body FROM catalog_entity e JOIN catalog_entity_version v ON v.entity_id = e.id AND v.version = e.current_version WHERE e.org_id = $1 AND e.kind = 'deployment' AND e.slug = $2")
                    .bind(org.as_uuid()).bind("qwen-coder").fetch_one(&pool).await.unwrap();
            let provider_slug: String = deployment_body["provider"].as_str().unwrap().to_owned();
            let provider_body: serde_json::Value =
                sqlx::query_scalar("SELECT v.body FROM catalog_entity e JOIN catalog_entity_version v ON v.entity_id = e.id AND v.version = e.current_version WHERE e.org_id = $1 AND e.kind = 'provider' AND e.slug = $2")
                    .bind(org.as_uuid()).bind(&provider_slug).fetch_one(&pool).await.unwrap();
            let hash = model_catalog::verification_hash(&deployment_body, &provider_body);
            sqlx::query("INSERT INTO catalog_role_admission (entity_id, config_hash, role, ok, problems, checked_by, required, passed, status) VALUES ($1, $2, 'coding', true, '[]', 'test', 1, 1, 'admitted')")
                .bind(deployment_id).bind(&hash).execute(&pool).await.unwrap();
        }

        // What the controller reads back is the same catalog.
        let (_, etag, bytes) = feed(admin.clone(), None).await;
        let original = DispatchCatalog::from_json(stand.to_string().as_bytes()).unwrap();
        let mut back = DispatchCatalog::from_json(&bytes).unwrap();
        let mut want = original.clone();
        for c in [&mut want, &mut back] {
            c.profiles.sort_by(|a, b| a.id.cmp(&b.id));
            c.deployments.sort_by(|a, b| a.id.cmp(&b.id));
            c.runtimes.sort_by(|a, b| a.profile_id.cmp(&b.profile_id));
        }
        assert_eq!(back.profiles, want.profiles);
        assert_eq!(back.deployments, want.deployments, "deployments (URL, credential, skills, provider kind) must survive the round trip");
        assert_eq!(back.runtimes, want.runtimes);
        assert_eq!(back.assignments, want.assignments);

        // Idempotent: the same load again changes nothing, and the controller's validator does not move.
        let (status, again) = post_raw(admin.clone(), import_uri.clone(), stand.to_string()).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(again["unchanged"].as_array().unwrap().len(), 7, "{again}");
        assert!(again["created"].as_array().unwrap().is_empty() && again["updated"].as_array().unwrap().is_empty());
        assert_eq!(feed(admin.clone(), etag.clone()).await.0, StatusCode::NOT_MODIFIED);

        // An import never overwrites what the platform already holds: a deployment
        // that differs from the file (an administrator edited it since) is reported
        // as diverged, not applied. Re-running it once wiped a model change and a
        // history budget that had been set on the models page.
        let mut changed = stand.clone();
        changed["deployments"][1]["model_id"] = serde_json::json!("qwen2.5-coder:7b-instruct");
        let (status, drift) = post_raw(admin.clone(), import_uri.clone(), changed.to_string()).await;
        assert_eq!(status, StatusCode::OK, "{drift}");
        assert!(drift["updated"].as_array().unwrap().is_empty(), "a differing deployment must not be overwritten: {drift}");
        assert_eq!(drift["diverged"], serde_json::json!(["deployment/qwen-explorer"]), "{drift}");
        assert_eq!(feed(admin.clone(), etag.clone()).await.0, StatusCode::NOT_MODIFIED, "nothing the controller reads may have changed");

        // The one legitimate update: a worker image rollout changes only the
        // profile's image digest. The profile becomes a new version, and the runtime
        // that named the old one follows it in the feed.
        let mut rollout = stand.clone();
        rollout["profiles"][1]["image_digest"] = serde_json::json!("localhost/registry/worker@sha256:bbb");
        let (_, rolled) = post_raw(admin.clone(), import_uri.clone(), rollout.to_string()).await;
        assert_eq!(rolled["updated"], serde_json::json!(["profile/openai-compatible-explore-worker"]), "{rolled}");
        assert!(rolled["diverged"].as_array().unwrap().is_empty(), "{rolled}");
        let (status, new_etag, bytes) = feed(admin.clone(), etag).await;
        assert_eq!(status, StatusCode::OK);
        assert_ne!(new_etag, None);
        let catalog = DispatchCatalog::from_json(&bytes).unwrap();
        let explore = catalog.profiles.iter().find(|p| p.id == "openai-compatible-explore-worker").unwrap();
        assert_eq!((explore.image_digest.as_str(), explore.version), ("localhost/registry/worker@sha256:bbb", 2));
        let explorer = catalog.deployments.iter().find(|d| d.id == "qwen-explorer").unwrap();
        assert_eq!((explorer.model_id.as_str(), explorer.version), ("qwen2.5-coder:1.5b-instruct", 1), "the deployment stays exactly as the platform holds it");
        let runtime = catalog.runtimes.iter().find(|r| r.profile_id == "openai-compatible-explore-worker").unwrap();
        assert_eq!(runtime.profile_version, 2, "the runtime must follow the profile to its new version");

        // A profile that differs in anything but the image is diverged, not overwritten.
        let mut edited = rollout.clone();
        edited["profiles"][1]["capabilities"] = serde_json::json!(["explore"]);
        let (_, edited_summary) = post_raw(admin.clone(), import_uri.clone(), edited.to_string()).await;
        assert_eq!(edited_summary["diverged"], serde_json::json!(["profile/openai-compatible-explore-worker"]), "{edited_summary}");
        assert!(edited_summary["updated"].as_array().unwrap().is_empty(), "{edited_summary}");

        // Another organization cannot import over these entities.
        let (status, body) = post_raw(other_admin, format!("/orgs/{}/model-catalog/import", other.as_uuid()), stand.to_string()).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
    }

    /// `model-provider-admin` task 5.1 (REQ-MPA-005): a deployment is enabled only
    /// after its configuration has passed a real probe (list, stream, call a
    /// tool); a model that merely chats does not pass; editing the model resets
    /// the check; and accepting the risk is a recorded decision.
    #[tokio::test]
    async fn a_deployment_is_enabled_only_after_it_passes_verification_or_the_risk_is_accepted_on_record() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::Arc;
        // A model server that can be told to behave (call the tool) or only chat.
        let can_call = Arc::new(AtomicBool::new(false));
        let hits = Arc::new(AtomicUsize::new(0));
        let chat_hits = Arc::new(AtomicUsize::new(0));
        let model_app = {
            let (can_call, hits) = (can_call.clone(), hits.clone());
            let (hits_models, hits_chat, chat_count) = (hits.clone(), hits, chat_hits.clone());
            Router::new()
                .route("/v1/models", axum::routing::get(move || { let h = hits_models.clone(); async move { h.fetch_add(1, Ordering::SeqCst); axum::Json(serde_json::json!({"data": [{"id": "qwen-a"}, {"id": "qwen-b"}]})) } }))
                .route("/v1/chat/completions", axum::routing::post(move || {
                    let (call, h, chat_count) = (can_call.clone(), hits_chat.clone(), chat_count.clone());
                    async move {
                        h.fetch_add(1, Ordering::SeqCst);
                        chat_count.fetch_add(1, Ordering::SeqCst);
                        let reports_usage = call.load(Ordering::SeqCst);
                        let delta = if reports_usage { serde_json::json!({"tool_calls": [{"index": 0, "id": "call-1", "function": {"name": "echo", "arguments": "{\"text\":\"ping\"}"}}]}) } else { serde_json::json!({"content": "Sure! ping"}) };
                        let mut payload = serde_json::json!({"choices": [{"delta": delta}]});
                        if reports_usage { payload["usage"] = serde_json::json!({"prompt_tokens":1,"completion_tokens":2}); }
                        ([("content-type", "text/event-stream")], format!("data: {}\n\ndata: [DONE]\n\n", payload))
                    }
                }))
        };
        let model_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let model_url = format!("http://127.0.0.1:{}/v1", model_listener.local_addr().unwrap().port());
        tokio::spawn(async move { axum::serve(model_listener, model_app).await.unwrap() });

        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org = common::OrgId::generate();
        state.organizations.create_organization(org, None, "Verify Org", common::OrgSlug::new(format!("verify_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        bind_and_invalidate(&state, org, "admin-v", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org, "dev-v", metadata::Role::Developer, metadata::Effect::Allow).await;
        let admin = authenticated_as(&pool, "admin-v").await;
        let developer = authenticated_as(&pool, "dev-v").await;
        let app = build_app(state);
        let uri = format!("/orgs/{}/model-catalog", org.as_uuid());
        let provider = serde_json::json!({"display_name": "Mock", "kind": "openai-compatible", "base_url": model_url, "secret_ref": {"store": "kubernetes", "name": "k"}, "external": false, "enabled": true});
        let deployment = |model: &str, enabled: bool| serde_json::json!({"provider": "verify-provider", "model_id": model, "compatibility_profile": "openai-chat-completions-v1", "capabilities": ["tool_calling"], "max_concurrency": 1, "enabled": enabled});

        let (status, _) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "provider", "slug": "verify-provider", "body": provider})).await;
        assert_eq!(status, StatusCode::CREATED);
        // A new deployment cannot be created already enabled: nothing has checked it.
        let (status, refused) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "deployment", "slug": "verify-dep", "body": deployment("qwen-a", true)})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
        let (status, created) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "deployment", "slug": "verify-dep", "body": deployment("qwen-a", false)})).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let id = created["id"].as_str().unwrap().to_owned();
        let entity_uri = format!("/model-catalog/{id}");
        let verify_uri = format!("{entity_uri}/verify");
        let enable = |version: i64, model: &str, accept: bool| serde_json::json!({"expected_version": version, "body": deployment(model, true), "accept_unverified": accept, "reason": "the stand is a test bench"});

        // Enabling without a check is refused.
        let (status, _) = put_json_as(&app, Some(&admin), &entity_uri, enable(1, "qwen-a", false)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        // A developer cannot make the server call out, and no call is made.
        let before = hits.load(Ordering::SeqCst);
        let (status, _) = post_json_as(&app, Some(&developer), &verify_uri, serde_json::json!({})).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(hits.load(Ordering::SeqCst), before, "a refused request must not reach the provider");

        // A model that only chats: listed and streaming, but it does not call the tool.
        let (status, result) = post_json_as(&app, Some(&admin), &verify_uri, serde_json::json!({})).await;
        assert_eq!(status, StatusCode::OK, "{result}");
        assert_eq!(result["ok"], false, "{result}");
        let tool = result["checks"].as_array().unwrap().iter().find(|c| c["name"] == "tool_call").unwrap();
        assert_eq!(tool["ok"], false, "{tool}");
        let unknown_diagnostics: i64 = sqlx::query_scalar("SELECT count(*) FROM deployment_diagnostic_usage_event WHERE deployment_catalog_entity_id = $1 AND request_state = 'unknown'")
            .bind(Uuid::parse_str(&id).unwrap()).fetch_one(&pool).await.unwrap();
        assert_eq!(unknown_diagnostics, 1, "verification without complete provider usage leaves a durable unknown event, even when quota is disabled");
        let (status, _) = put_json_as(&app, Some(&admin), &entity_uri, enable(1, "qwen-a", false)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "a failed check does not allow enabling");

        // The model now calls the tool: verified, and enabling works.
        can_call.store(true, Ordering::SeqCst);
        let (_, result) = post_json_as(&app, Some(&admin), &verify_uri, serde_json::json!({})).await;
        assert_eq!(result["ok"], true, "{result}");
        let (status, enabled) = put_json_as(&app, Some(&admin), &entity_uri, enable(1, "qwen-a", false)).await;
        assert_eq!(status, StatusCode::OK, "{enabled}");
        assert_eq!(enabled["version"], 2);
        let (_, standing) = get_json_as(&app, Some(&admin), &format!("{entity_uri}/verification")).await;
        assert_eq!(standing["ok"], true);

        // Disabling is always allowed, and enabling again needs no new check: the configuration is what was verified.
        let (status, disabled) = put_json_as(&app, Some(&admin), &entity_uri, serde_json::json!({"expected_version": 2, "body": deployment("qwen-a", false)})).await;
        assert_eq!(status, StatusCode::OK, "{disabled}");
        let (status, _) = put_json_as(&app, Some(&admin), &entity_uri, enable(3, "qwen-a", false)).await;
        assert_eq!(status, StatusCode::OK);

        // Editing the model resets the check: the old result no longer applies.
        let (status, _) = put_json_as(&app, Some(&admin), &entity_uri, enable(4, "qwen-b", false)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "a new model needs a new verification");
        let (status, retargeted) = put_json_as(&app, Some(&admin), &entity_uri, serde_json::json!({"expected_version": 4, "body": deployment("qwen-b", false)})).await;
        assert_eq!(status, StatusCode::OK, "{retargeted}");
        let (_, standing) = get_json_as(&app, Some(&admin), &format!("{entity_uri}/verification")).await;
        assert!(standing.is_null(), "no verification stands for the new model: {standing}");

        // Accepting the risk is allowed, recorded, and visible.
        let (status, accepted) = put_json_as(&app, Some(&admin), &entity_uri, enable(5, "qwen-b", true)).await;
        assert_eq!(status, StatusCode::OK, "{accepted}");
        let (_, standing) = get_json_as(&app, Some(&admin), &format!("{entity_uri}/verification")).await;
        assert_eq!((standing["accepted_by"].as_str(), standing["accepted_reason"].as_str()), (Some("admin-v"), Some("the stand is a test bench")));

        let mut budget_body = deployment("qwen-a", false);
        budget_body["token_limit"] = serde_json::json!(1000);
        budget_body["token_window_seconds"] = serde_json::json!(3600);
        budget_body["max_output_tokens"] = serde_json::json!(20);
        let (status, budget_deployment) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind":"deployment","slug":"verify-budget","body":budget_body.clone()})).await;
        assert_eq!(status, StatusCode::CREATED, "{budget_deployment}");
        let budget_id = budget_deployment["id"].as_str().unwrap();
        let budget_uri = format!("/model-catalog/{budget_id}/verify");
        let (status, budget_verified) = post_json_as(&app, Some(&admin), &budget_uri, serde_json::json!({})).await;
        assert_eq!(status, StatusCode::OK, "{budget_verified}");
        assert_eq!(budget_verified["usage_confirmed"], true, "the scripted endpoint reports complete factual usage");
        assert_eq!((budget_verified["input_tokens"].as_i64(), budget_verified["output_tokens"].as_i64()), (Some(1), Some(2)));
        let known_diagnostics: i64 = sqlx::query_scalar("SELECT count(*) FROM deployment_diagnostic_usage_event WHERE deployment_catalog_entity_id = $1 AND request_state = 'known'")
            .bind(Uuid::parse_str(budget_id).unwrap()).fetch_one(&pool).await.unwrap();
        assert_eq!(known_diagnostics, 1, "a diagnostic call is finalized in its deployment ledger");
        let chat_calls_before_denial = chat_hits.load(Ordering::SeqCst);
        budget_body["token_limit"] = serde_json::json!(1);
        let (status, lowered) = put_json_as(&app, Some(&admin), &format!("/model-catalog/{budget_id}"), serde_json::json!({"expected_version":1,"body":budget_body})).await;
        assert_eq!(status, StatusCode::OK, "{lowered}");
        let (status, denied) = post_json_as(&app, Some(&admin), &budget_uri, serde_json::json!({})).await;
        assert_eq!(status, StatusCode::OK, "the verification result reports an admission denial: {denied}");
        assert!(denied["checks"].as_array().unwrap().iter().any(|check| check["name"] == "token_budget" && check["ok"] == false), "{denied}");
        assert_eq!(chat_hits.load(Ordering::SeqCst), chat_calls_before_denial, "an exhausted diagnostic budget denies before the billable chat request");
        budget_body["enabled"] = serde_json::json!(true);
        let (status, blocked_enable) = put_json_as(&app, Some(&admin), &format!("/model-catalog/{budget_id}"), serde_json::json!({"expected_version":2,"body":budget_body,"accept_unverified":true,"reason":"test"})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "risk acceptance cannot bypass required quota usage verification: {blocked_enable}");

        // The trail: the failed and the passing check, the override.
        let rows: Vec<(serde_json::Value,)> = sqlx::query_as("SELECT payload FROM outbox WHERE topic = $1 AND repo_id = $2 ORDER BY created_at, id").bind(events::MODEL_CATALOG_CHANGED_TOPIC).bind(org.as_uuid()).fetch_all(&pool).await.unwrap();
        let actions: Vec<&str> = rows.iter().filter_map(|(p,)| p["action"].as_str()).collect();
        for wanted in ["verification_failed", "verified", "verification_overridden"] {
            assert!(actions.contains(&wanted), "{wanted} missing from {actions:?}");
        }
    }

    /// Migrations 0142 and 0143 reached master as the text of a git error ("fatal: path ...
    /// exists on disk, but not in 'HEAD'"), and the server stopped at start. What the
    /// dispatch code reads and writes must exist in a database built from the changelog.
    #[tokio::test]
    async fn the_dispatch_explanation_migrations_build_what_the_controller_endpoints_use() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:1".into()).await;
        let column: Option<(String,)> = sqlx::query_as("SELECT data_type FROM information_schema.columns WHERE table_name = 'managed_job_intent' AND column_name = 'selection_explanation'").fetch_optional(&state.db_pool).await.unwrap();
        assert_eq!(column.map(|c| c.0).as_deref(), Some("jsonb"), "managed_job_intent.selection_explanation");
        let columns: Vec<(String,)> = sqlx::query_as("SELECT column_name FROM information_schema.columns WHERE table_name = 'managed_dispatch_evaluation' ORDER BY column_name").fetch_all(&state.db_pool).await.unwrap();
        let names: Vec<&str> = columns.iter().map(|c| c.0.as_str()).collect();
        assert_eq!(names, ["created_at", "dedup_key", "explanation", "repo_id", "state", "task_id", "updated_at"], "managed_dispatch_evaluation");
        // The upsert the endpoint runs conflicts on (repo_id, task_id, dedup_key): that key must be unique.
        let unique: (i64,) = sqlx::query_as("SELECT count(*) FROM pg_indexes WHERE tablename = 'managed_dispatch_evaluation' AND indexdef ILIKE '%UNIQUE%(repo_id, task_id, dedup_key)%'").fetch_one(&state.db_pool).await.unwrap();
        assert_eq!(unique.0, 1, "the primary key must be (repo_id, task_id, dedup_key)");
    }

    /// `agent-authored-proposal` task 3.2 (REQ-AAP-008): a deployment is admitted to
    /// the `propose` role by writing a valid proposal for the fixture conversation,
    /// not by answering `GET /models`. The admission stands for one configuration,
    /// and the feed carries a `propose` runtime only while it stands.
    #[tokio::test]
    async fn a_deployment_is_admitted_to_propose_by_its_own_proposal_and_the_feed_follows() {
        use agent_controller_core::{DispatchCatalog, ProfileRole};
        use axum::response::IntoResponse;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::Arc;
        let writes = Arc::new(AtomicBool::new(false));
        let rate_limited = Arc::new(AtomicBool::new(false));
        let chats = Arc::new(AtomicUsize::new(0));
        let bodies: Arc<std::sync::Mutex<Vec<serde_json::Value>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
        let model_app = {
            let (writes, rate_limited, chats, bodies) = (writes.clone(), rate_limited.clone(), chats.clone(), bodies.clone());
            Router::new()
                .route("/v1/models", axum::routing::get(|| async { axum::Json(serde_json::json!({"data": [{"id": "qwen-a"}, {"id": "qwen-b"}]})) }))
                .route("/v1/chat/completions", axum::routing::post(move |axum::Json(request): axum::Json<serde_json::Value>| {
                    let (writes, rate_limited, chats, bodies) = (writes.clone(), rate_limited.clone(), chats.clone(), bodies.clone());
                    async move {
                        chats.fetch_add(1, Ordering::SeqCst);
                        bodies.lock().unwrap().push(request);
                        if rate_limited.load(Ordering::SeqCst) {
                            return (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "0")], "rate limited").into_response();
                        }
                        let body = if writes.load(Ordering::SeqCst) { crate::model_verify::tests::native_call(&crate::model_verify::tests::valid_arguments()) } else { format!("data: {}\n\ndata: [DONE]\n\n", serde_json::json!({"choices": [{"delta": {"content": "Sure, here is a plan."}}]})) };
                        ([("content-type", "text/event-stream")], body).into_response()
                    }
                }))
        };
        let model_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let model_url = format!("http://127.0.0.1:{}/v1", model_listener.local_addr().unwrap().port());
        tokio::spawn(async move { axum::serve(model_listener, model_app).await.unwrap() });

        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port())).await;
        let pool = state.db_pool.clone();
        let org = common::OrgId::generate();
        state.organizations.create_organization(org, None, "Admit Org", common::OrgSlug::new(format!("adm_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        bind_and_invalidate(&state, org, "admin-p", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org, "dev-p", metadata::Role::Developer, metadata::Effect::Allow).await;
        let admin = authenticated_as(&pool, "admin-p").await;
        let developer = authenticated_as(&pool, "dev-p").await;
        let app = build_app(state);
        let uri = format!("/orgs/{}/model-catalog", org.as_uuid());
        let s = Uuid::new_v4().simple().to_string();
        let deployment = |model: &str| serde_json::json!({"provider": "adm-provider", "model_id": model, "compatibility_profile": "openai-chat-completions-v1", "capabilities": [], "max_concurrency": 1, "enabled": false, "skills": {"max_chars": 4000, "form": "native", "notes": "NOTE-FROM-THE-DEPLOYMENT-SETTINGS"}});
        let make = |kind: &'static str, slug: String, body: serde_json::Value| {
            let (app, admin, uri) = (app.clone(), admin.clone(), uri.clone());
            async move {
                let (status, created) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": kind, "slug": slug, "body": body})).await;
                assert_eq!(status, StatusCode::CREATED, "{kind} {slug}: {created}");
                created
            }
        };
        make("provider", "adm-provider".into(), serde_json::json!({"display_name": "Mock", "kind": "openai-compatible", "base_url": model_url, "secret_ref": {"store": "kubernetes", "name": "k"}, "external": false, "enabled": true})).await;
        make("profile", format!("prop-p-{s}"), serde_json::json!({"display_name": "Propose worker", "purpose": "Write OpenSpec proposals", "ready": true, "capabilities": ["propose"], "isolation": "standard", "image_digest": "registry/w@sha256:abc", "service_account": "w", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60})).await;
        let created = make("deployment", "adm-dep".into(), deployment("qwen-a")).await;
        let entity_uri = format!("/model-catalog/{}", created["id"].as_str().unwrap());
        make("runtime", format!("rt-p-{s}"), serde_json::json!({"profile_id": format!("prop-p-{s}"), "profile_version": 1, "role": "propose", "deployment": "adm-dep", "priority": 100, "max_concurrency": 1, "allowed_networks": [], "enabled": true})).await;
        let admit_uri = format!("{entity_uri}/verify-propose");
        let standing_uri = format!("{entity_uri}/propose-admission");

        let feed = || {
            let (app, admin) = (app.clone(), admin.clone());
            async move {
                let response = app.oneshot(Request::builder().uri("/agent-catalog").header("authorization", admin).body(Body::empty()).unwrap()).await.unwrap();
                let etag = response.headers().get("etag").unwrap().to_str().unwrap().to_owned();
                let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
                (DispatchCatalog::from_json(&bytes).unwrap(), etag)
            }
        };
        let propose_runtimes = |catalog: &DispatchCatalog| catalog.runtimes.iter().filter(|r| r.role == ProfileRole::Propose).count();

        // Not checked yet: no propose runtime in the feed, and none of another role in its place.
        let (catalog, etag_before) = feed().await;
        assert_eq!((propose_runtimes(&catalog), catalog.runtimes.len()), (0, 0));

        // A developer cannot make the server call the model.
        let (status, _) = post_json_as(&app, Some(&developer), &admit_uri, serde_json::json!({})).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(chats.load(Ordering::SeqCst), 0, "a refused request must not reach the model");

        // A model that answers and chats, but writes no proposal, is not admitted; its words are shown.
        let (status, refused) = post_json_as(&app, Some(&admin), &admit_uri, serde_json::json!({})).await;
        assert_eq!(status, StatusCode::OK, "{refused}");
        assert_eq!(refused["admitted"], false, "{refused}");
        assert_eq!((refused["passed"].as_u64(), refused["required"].as_u64()), (Some(0), Some(3)), "{refused}");
        assert_eq!(chats.load(Ordering::SeqCst), 2, "the first prose answer gets one production nudge before the failed attempt ends");
        // How the model is coached is the deployment's own setting: its notes reach the check.
        let system = bodies.lock().unwrap()[0]["messages"][0]["content"].as_str().unwrap().to_owned();
        assert!(system.contains("NOTE-FROM-THE-DEPLOYMENT-SETTINGS"), "{system}");
        assert!(refused["diagnostic"]["response_text"].as_str().is_some_and(|text| text.contains("here is a plan")), "the POST response should show the bounded model transcript: {refused}");
        let (_, refused_standing) = get_json_as(&app, Some(&admin), &standing_uri).await;
        assert!(refused_standing.get("diagnostic").is_none(), "the GET standing admission must not return transient model output: {refused_standing}");
        assert!(!refused_standing.to_string().contains("here is a plan"), "model output must not be persisted in admission history: {refused_standing}");
        assert_eq!(feed().await.0.runtimes.len(), 0, "a failed check admits nothing");

        // A model that writes a valid proposal is admitted, and the feed carries the runtime under a new tag.
        writes.store(true, Ordering::SeqCst);
        let (_, admitted) = post_json_as(&app, Some(&admin), &admit_uri, serde_json::json!({})).await;
        assert_eq!(admitted["admitted"], true, "{admitted}");
        assert_eq!((admitted["passed"].as_u64(), admitted["required"].as_u64()), (Some(3), Some(3)), "all three checks must pass: {admitted}");
        // The number of checks is a request setting, bounded.
        let (_, once) = post_json_as(&app, Some(&admin), &admit_uri, serde_json::json!({"attempts": 1})).await;
        assert_eq!((once["passed"].as_u64(), once["required"].as_u64()), (Some(1), Some(1)), "{once}");
        let (_, capped) = post_json_as(&app, Some(&admin), &admit_uri, serde_json::json!({"attempts": 99})).await;
        assert_eq!(capped["required"].as_u64(), Some(5), "{capped}");
        let (_, admitted) = post_json_as(&app, Some(&admin), &admit_uri, serde_json::json!({})).await;
        assert_eq!(admitted["required"].as_u64(), Some(3), "the default is three: {admitted}");
        let (_, standing) = get_json_as(&app, Some(&admin), &standing_uri).await;
        assert_eq!((standing["admitted"].as_bool(), standing["passed"].as_u64(), standing["required"].as_u64()), (Some(true), Some(3), Some(3)), "{standing}");
        let (catalog, etag_after) = feed().await;
        assert_eq!(propose_runtimes(&catalog), 1);
        assert_ne!(etag_before, etag_after, "an admission changes what is served, so it changes the tag");

        // A transient provider outage cannot revoke a standing admission.
        rate_limited.store(true, Ordering::SeqCst);
        let chats_before_outage = chats.load(Ordering::SeqCst);
        let (_, unavailable) = post_json_as(&app, Some(&admin), &admit_uri, serde_json::json!({"attempts": 1})).await;
        assert_eq!(chats.load(Ordering::SeqCst) - chats_before_outage, 3, "a transient response is retried at most twice");
        assert_eq!(unavailable["status"], "temporarily_unavailable", "{unavailable}");
        assert_eq!(unavailable["admitted"], true, "the prior admission remains active: {unavailable}");
        let (_, standing) = get_json_as(&app, Some(&admin), &standing_uri).await;
        assert_eq!((standing["status"].as_str(), standing["admitted"].as_bool()), (Some("temporarily_unavailable"), Some(true)), "{standing}");
        assert_eq!(propose_runtimes(&feed().await.0), 1, "provider trouble cannot remove an admitted runtime");
        rate_limited.store(false, Ordering::SeqCst);

        // Editing the deployment withdraws the admission: the old result was for another configuration.
        let (status, edited) = put_json_as(&app, Some(&admin), &entity_uri, serde_json::json!({"expected_version": 1, "body": deployment("qwen-b")})).await;
        assert_eq!(status, StatusCode::OK, "{edited}");
        let (_, standing) = get_json_as(&app, Some(&admin), &standing_uri).await;
        assert!(standing.is_null(), "no admission stands for the edited deployment: {standing}");
        assert_eq!(feed().await.0.runtimes.len(), 0);
    }

    /// `model-provider-admin` task 4.2 (REQ-MPA-006): who may use a worker profile.
    /// An assignment reaches only what its organization owns, the feed carries it
    /// in the controller's own type, and the controller's own dispatch honours it:
    /// the first assignment closes the catalog to everything unassigned, and a
    /// deny beats an allow.
    #[tokio::test]
    async fn assignments_are_scoped_to_the_organization_and_the_controller_dispatch_honours_them() {
        use agent_controller_core::{DispatchCatalog, DispatchRequest, IsolationClass, ProfileRole, TaskRequirements};
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let (org, other) = (common::OrgId::generate(), common::OrgId::generate());
        for (o, name) in [(org, "Assign Org"), (other, "Assign Other")] {
            state.organizations.create_organization(o, None, name, common::OrgSlug::new(format!("asg_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        }
        bind_and_invalidate(&state, org, "assigner", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org, "dev-a", metadata::Role::Developer, metadata::Effect::Allow).await;
        let admin = authenticated_as(&pool, "assigner").await;
        let developer = authenticated_as(&pool, "dev-a").await;
        let (repo_mine, repo_theirs) = (RepoId::generate(), RepoId::generate());
        for (repo, owner) in [(repo_mine, org), (repo_theirs, other)] {
            state.git_backend.create_repo(repo).await.unwrap();
            state.metadata.create_repository(repo, common::RepoPath::new(format!("asg-{}", Uuid::new_v4().simple())).unwrap(), Some(owner.as_uuid()), "/tmp/unused").await.unwrap();
        }
        let app = build_app(state);
        let uri = format!("/orgs/{}/model-catalog", org.as_uuid());
        let s = Uuid::new_v4().simple().to_string()[..6].to_owned();
        let (explore_profile, coding_profile) = (format!("explore-p-{s}"), format!("coding-p-{s}"));
        let profile = |cap: &str| serde_json::json!({"display_name": format!("{cap} worker"), "purpose": format!("Run {cap} tasks"), "ready": true, "capabilities": [cap], "isolation": "standard", "image_digest": "registry/w@sha256:abc", "service_account": "w", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60});
        let provider_slug = format!("prov-{s}");
        let make = |kind: &'static str, slug: String, body: serde_json::Value| {
            let (app, admin, uri) = (app.clone(), admin.clone(), uri.clone());
            async move {
                let (status, created) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": kind, "slug": slug, "body": body, "accept_unverified": true})).await;
                assert_eq!(status, StatusCode::CREATED, "{kind} {slug}: {created}");
            }
        };
        make("profile", explore_profile.clone(), profile("explore")).await;
        make("profile", coding_profile.clone(), profile("coding")).await;
        make("provider", provider_slug.clone(), serde_json::json!({"display_name": "p", "kind": "openai-compatible", "base_url": "http://127.0.0.1:1/v1", "secret_ref": {"store": "kubernetes", "name": "k"}, "external": false, "enabled": true})).await;
        make("deployment", format!("dep-{s}"), serde_json::json!({"provider": provider_slug, "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "capabilities": [], "max_concurrency": 1, "enabled": true})).await;
        for (slug, profile_id, role) in [(format!("rt-e-{s}"), &explore_profile, "explore"), (format!("rt-c-{s}"), &coding_profile, "coding")] {
            make("runtime", slug, serde_json::json!({"profile_id": profile_id, "profile_version": 1, "role": role, "deployment": format!("dep-{s}"), "priority": 100, "max_concurrency": 1, "allowed_networks": [], "enabled": true})).await;
        }
        // agent-coding-iteration REQ-ACI-024: this test is about assignment
        // scoping, not about the coding admission fixture itself (that has
        // its own tests, `model_verify::tests`), so the deployment's
        // admission is set up directly rather than through the real probe.
        {
            let (deployment_id, deployment_body): (Uuid, serde_json::Value) =
                sqlx::query_as("SELECT e.id, v.body FROM catalog_entity e JOIN catalog_entity_version v ON v.entity_id = e.id AND v.version = e.current_version WHERE e.org_id = $1 AND e.kind = 'deployment' AND e.slug = $2")
                    .bind(org.as_uuid()).bind(format!("dep-{s}")).fetch_one(&pool).await.unwrap();
            let provider_body: serde_json::Value =
                sqlx::query_scalar("SELECT v.body FROM catalog_entity e JOIN catalog_entity_version v ON v.entity_id = e.id AND v.version = e.current_version WHERE e.org_id = $1 AND e.kind = 'provider' AND e.slug = $2")
                    .bind(org.as_uuid()).bind(&provider_slug).fetch_one(&pool).await.unwrap();
            let hash = model_catalog::verification_hash(&deployment_body, &provider_body);
            sqlx::query("INSERT INTO catalog_role_admission (entity_id, config_hash, role, ok, problems, checked_by, required, passed, status) VALUES ($1, $2, 'coding', true, '[]', 'test', 1, 1, 'admitted')")
                .bind(deployment_id).bind(&hash).execute(&pool).await.unwrap();
        }

        let feed = || {
            let (app, admin) = (app.clone(), admin.clone());
            async move {
                let response = app.oneshot(Request::builder().uri("/agent-catalog").header("authorization", admin).body(Body::empty()).unwrap()).await.unwrap();
                let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
                DispatchCatalog::from_json(&bytes).unwrap()
            }
        };
        let dispatch = |catalog: &DispatchCatalog, role: ProfileRole, cap: &str, repo: RepoId| {
            catalog.dispatch(&DispatchRequest {
                repo_id: repo.as_uuid().to_string(),
                organization_id: Some(org.as_uuid().to_string()),
                role,
                requirements: TaskRequirements { required_capabilities: vec![cap.into()], optional_capabilities: vec![], minimum_isolation: IsolationClass::Standard },
                in_flight: std::collections::BTreeMap::new(),
            })
        };
        let assignment = |profile_id: &str, scope_kind: &str, scope_id: Uuid, effect: &str| serde_json::json!({"profile_id": profile_id, "profile_version": 1, "scope": {"kind": scope_kind, "id": scope_id.to_string()}, "effect": effect, "enabled": true});

        // No assignments: the catalog is open (development mode).
        let catalog = feed().await;
        assert!(catalog.assignments.is_empty());
        assert!(dispatch(&catalog, ProfileRole::Explore, "explore", repo_mine).is_ok());
        assert!(dispatch(&catalog, ProfileRole::Coding, "coding", repo_mine).is_ok());

        // Refused: reaching outside the organization, a stale profile version, nonsense, a non-administrator.
        for (label, body) in [
            ("a repository of another organization", assignment(&explore_profile, "repository", repo_theirs.as_uuid(), "allow")),
            ("another organization", assignment(&explore_profile, "organization", other.as_uuid(), "allow")),
            ("a profile that does not exist", assignment("no-such-profile", "organization", org.as_uuid(), "allow")),
            ("a bad effect", assignment(&explore_profile, "organization", org.as_uuid(), "maybe")),
        ] {
            let (status, refused) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "assignment", "slug": "", "body": body})).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{label}: {refused}");
        }
        let mut stale = assignment(&explore_profile, "organization", org.as_uuid(), "allow");
        stale["profile_version"] = serde_json::json!(7);
        assert_eq!(post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "assignment", "slug": "", "body": stale})).await.0, StatusCode::BAD_REQUEST, "an assignment names the profile's current version");
        assert_eq!(post_json_as(&app, Some(&developer), &uri, serde_json::json!({"kind": "assignment", "slug": "", "body": assignment(&explore_profile, "organization", org.as_uuid(), "allow")})).await.0, StatusCode::FORBIDDEN);
        assert!(feed().await.assignments.is_empty(), "refused requests wrote nothing");

        // Allow the explore profile for one repository.
        let (status, allow) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "assignment", "slug": "", "body": assignment(&explore_profile, "repository", repo_mine.as_uuid(), "allow")})).await;
        assert_eq!(status, StatusCode::CREATED, "{allow}");
        assert!(allow["slug"].as_str().unwrap().starts_with(&explore_profile), "an assignment is named by what it says: {allow}");
        let catalog = feed().await;
        assert_eq!(catalog.assignments.len(), 1);
        assert!(dispatch(&catalog, ProfileRole::Explore, "explore", repo_mine).is_ok(), "the assigned profile is dispatched for its repository");
        assert!(dispatch(&catalog, ProfileRole::Coding, "coding", repo_mine).is_err(), "the first assignment closes the catalog: an unassigned profile is no longer dispatched");

        // A deny for the whole organization beats the repository's allow.
        let (status, deny) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "assignment", "slug": "", "body": assignment(&explore_profile, "organization", org.as_uuid(), "deny")})).await;
        assert_eq!(status, StatusCode::CREATED, "{deny}");
        assert!(dispatch(&feed().await, ProfileRole::Explore, "explore", repo_mine).is_err(), "a deny wins");

        // Disabling the deny lifts it; disabling the allow empties the list, and the catalog is open again.
        let deny_id = deny["id"].as_str().unwrap();
        let mut off = assignment(&explore_profile, "organization", org.as_uuid(), "deny");
        off["enabled"] = serde_json::json!(false);
        let (status, _) = put_json_as(&app, Some(&admin), &format!("/model-catalog/{deny_id}"), serde_json::json!({"expected_version": 1, "body": off})).await;
        assert_eq!(status, StatusCode::OK);
        assert!(dispatch(&feed().await, ProfileRole::Explore, "explore", repo_mine).is_ok());
    }

    /// `model-provider-admin` task 2.2 (REQ-MPA-003, REQ-APA-006): the plaintext of
    /// a provider key leaves the SecretStore only for a live run of a repository
    /// of the deployment's own organization, only to an administrator of it, and
    /// every resolution is on record -- with the run, never with the value.
    #[tokio::test]
    async fn deployment_usage_rest_is_authenticated_idempotent_and_run_scoped() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Usage Org", common::OrgSlug::new(format!("usage_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        bind_and_invalidate(&state, org_id, "usage-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org_id, "other-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = create_repo_in_org(&state, org_id, &format!("usage-{}", Uuid::new_v4().simple())).await;
        let deployment_id = Uuid::new_v4();
        sqlx::query("INSERT INTO catalog_entity (id, org_id, kind, slug, current_version, created_by) VALUES ($1, $2, 'deployment', $3, 1, 'test')")
            .bind(deployment_id).bind(org_id.as_uuid()).bind(format!("usage-{}", deployment_id.simple())).execute(&pool).await.unwrap();
        let run_id = Uuid::new_v4();
        state.agent_runs.create(metadata::NewAgentRun {
            id: run_id, repo_id, system_id: None, spec_change_id: None, agent_task_id: None,
            repository_change_id: None, parent_run_id: None, subject: "usage-agent".into(),
            token_kind: "agent".into(), harness: "codex".into(), provider: Some("openai-compatible".into()),
            model_id: Some("test-model".into()), profile_id: None, profile_version: None,
            deployment_id: Some(format!("usage-{}", deployment_id.simple())),
            deployment_catalog_entity_id: Some(deployment_id), deployment_version: Some(1),
            model_secret_store: Some("platform".into()), model_secret_name: Some("key".into()), model_secret_version: Some(1),
        }).await.unwrap();
        let app = build_app(state);
        let owner = authenticated_as(&pool, "usage-agent").await;
        let mcp_pat = auth::pat::create(&pool, "usage-agent", "usage MCP test", None).await.unwrap();
        let owner_mcp = format!("Bearer {}", mcp_pat.token);
        let other = authenticated_as(&pool, "other-agent").await;
        let path = format!("/repos/{}/agent-runs/{run_id}/usage", repo_id.as_uuid());
        let body = serde_json::json!({"request_key":"req-1", "origin":"propose", "input_tokens":0, "output_tokens":15});
        let (status, first) = post_json_as(&app, Some(&owner), &path, body.clone()).await;
        assert_eq!(status, StatusCode::CREATED, "owner reports a managed model request: {first}");
        assert_eq!(first["deployment_catalog_entity_id"], deployment_id.to_string());
        assert_eq!(first["is_unknown"], false, "known zero input is valid usage");
        let (status, repeated) = post_json_as(&app, Some(&owner), &path, body).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(repeated["id"], first["id"]);
        assert_eq!(repeated["created"], false);
        let (status, _) = post_json_as(&app, Some(&owner), &path, serde_json::json!({"request_key":"req-1", "origin":"propose", "input_tokens":1, "output_tokens":15})).await;
        assert_eq!(status, StatusCode::CONFLICT);
        let (status, _) = post_json_as(&app, Some(&owner), &path, serde_json::json!({"request_key":"req-2", "origin":"propose", "input_tokens":12})).await;
        assert_eq!(status, StatusCode::CREATED);
        let partial_unknown: bool = sqlx::query_scalar("SELECT is_unknown FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 AND request_key = 'req-2'")
            .bind(deployment_id).fetch_one(&pool).await.unwrap();
        assert!(partial_unknown, "partial usage is retained as unknown, not zero");
        let session_id = mcp_initialize(&app).await;
        let mcp_report = mcp_call_tool(&app, &session_id, Some(&owner_mcp), "record_agent_run_usage", serde_json::json!({
            "repo_id": repo_id.as_uuid(), "run_id": run_id, "request_key": "req-3", "origin": "coding_edit",
            "input_tokens": 2, "output_tokens": 3
        })).await;
        assert!(mcp_report["result"]["structuredContent"].is_object(), "MCP usage tool reports a durable ledger event: {mcp_report}");
        assert_eq!(mcp_report["result"]["structuredContent"]["created"], true);
        let (status, _) = post_json_as(&app, Some(&other), &path, serde_json::json!({"request_key":"req-4", "origin":"propose", "input_tokens":1, "output_tokens":1})).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "another subject cannot report against this run");
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1")
            .bind(deployment_id).fetch_one(&pool).await.unwrap();
        assert_eq!(rows, 3, "same-key retries and refusals do not create additional ledger events");
    }

    /// model-deployment-token-budget task 2.1 (REQ-AOBS-005): a model request
    /// must have a durable admission before its caller can send it to the model.
    #[tokio::test]
    async fn managed_model_request_admission_is_durable_and_idempotent()
    -> Result<(), Box<dyn std::error::Error>> {
        let repo_root = tempfile::tempdir()?;
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(
                org_id,
                None,
                "Admission Org",
                common::OrgSlug::new(format!("admission_{}", Uuid::new_v4().simple()))?,
            )
            .await?;
        bind_and_invalidate(
            &state,
            org_id,
            "admission-agent",
            metadata::Role::Developer,
            metadata::Effect::Allow,
        )
        .await;
        bind_and_invalidate(
            &state,
            org_id,
            "admission-agent-two",
            metadata::Role::Developer,
            metadata::Effect::Allow,
        )
        .await;
        let repo_id = create_repo_in_org(
            &state,
            org_id,
            &format!("admission-{}", Uuid::new_v4().simple()),
        )
        .await;
        let second_repo_id = create_repo_in_org(
            &state,
            org_id,
            &format!("admission-{}", Uuid::new_v4().simple()),
        )
        .await;
        state.model_catalog.create(
            org_id.as_uuid(), metadata::CatalogKind::Provider, "admission-provider",
            &serde_json::json!({
                "display_name":"Admission test", "kind":"openai-compatible", "base_url":"http://model.test/v1",
                "secret_ref":{"store":"platform", "name":"admission-key"}, "external":false, "enabled":true
            }),
            "test-admin",
        ).await?;
        let deployment = state.model_catalog.create(
            org_id.as_uuid(), metadata::CatalogKind::Deployment, "admission-model",
            &serde_json::json!({
                "provider":"admission-provider", "model_id":"test-model", "compatibility_profile":"openai-chat-completions-v1",
                "capabilities":[], "max_concurrency":1, "enabled":true,
                "token_limit":140, "token_window_seconds":3600, "max_output_tokens":60
            }),
            "test-admin",
        ).await?;
        let make_run = |id, repo_id, subject: &str| metadata::NewAgentRun {
            id,
            repo_id,
            system_id: None,
            spec_change_id: None,
            agent_task_id: None,
            repository_change_id: None,
            parent_run_id: None,
            subject: subject.into(),
            token_kind: "agent".into(),
            harness: "test".into(),
            provider: Some("admission-provider".into()),
            model_id: Some("test-model".into()),
            profile_id: None,
            profile_version: None,
            deployment_id: Some("admission-model".into()),
            deployment_catalog_entity_id: Some(deployment.id),
            deployment_version: Some(1),
            model_secret_store: Some("platform".into()),
            model_secret_name: Some("admission-key".into()),
            model_secret_version: Some(1),
        };
        let run_id = Uuid::new_v4();
        let second_run_id = Uuid::new_v4();
        state
            .agent_runs
            .create(make_run(run_id, repo_id, "admission-agent"))
            .await?;
        state
            .agent_runs
            .create(make_run(
                second_run_id,
                second_repo_id,
                "admission-agent-two",
            ))
            .await?;
        let app = build_app(state);
        let owner = authenticated_as(&pool, "admission-agent").await;
        let second_owner = authenticated_as(&pool, "admission-agent-two").await;
        let path = format!(
            "/repos/{}/agent-runs/{run_id}/model-requests/admit",
            repo_id.as_uuid()
        );
        let second_path = format!(
            "/repos/{}/agent-runs/{second_run_id}/model-requests/admit",
            second_repo_id.as_uuid()
        );
        let request = serde_json::json!({"request_key":"explore:turn-1", "origin":"explore", "estimated_input_tokens":20});
        let second_request = serde_json::json!({"request_key":"explore:turn-2", "origin":"explore", "estimated_input_tokens":20});
        let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(2));
        let first_barrier = barrier.clone();
        let first_app = app.clone();
        let first_path = path.clone();
        let first_owner = owner.clone();
        let first_call = tokio::spawn(async move {
            first_barrier.wait().await;
            post_json_as(&first_app, Some(&first_owner), &first_path, request).await
        });
        let second_barrier = barrier.clone();
        let second_app = app.clone();
        let second_owner_for_call = second_owner.clone();
        let second_path_for_call = second_path.clone();
        let second_call = tokio::spawn(async move {
            second_barrier.wait().await;
            post_json_as(
                &second_app,
                Some(&second_owner_for_call),
                &second_path_for_call,
                second_request,
            )
            .await
        });
        let (first_response, second_response) = tokio::join!(first_call, second_call);
        let (first_status, first_body) = first_response?;
        let (second_status, second_body) = second_response?;
        let created = [first_status, second_status]
            .iter()
            .filter(|status| **status == StatusCode::CREATED)
            .count();
        let denied = [first_status, second_status]
            .iter()
            .filter(|status| **status == StatusCode::TOO_MANY_REQUESTS)
            .count();
        assert_eq!(
            (created, denied),
            (1, 1),
            "independent runs share an atomic reservation: first={first_body}, second={second_body}"
        );
        let (winner_owner, winner_path, winner_run_id, winner_repo_id, winner_key, admitted) =
            if first_status == StatusCode::CREATED {
                (owner, path, run_id, repo_id, "explore:turn-1", first_body)
            } else {
                (
                    second_owner.clone(),
                    second_path.clone(),
                    second_run_id,
                    second_repo_id,
                    "explore:turn-2",
                    second_body,
                )
            };
        assert_eq!(admitted.get("send_to_model").and_then(serde_json::Value::as_bool), Some(true));
        assert_eq!(
            admitted.get("reserved_tokens").and_then(serde_json::Value::as_i64), Some(80),
            "server uses the deployment's current output cap"
        );
        let persisted: (String, i64, Option<i64>, bool) = sqlx::query_as(
            "SELECT request_state, reserved_tokens, max_output_tokens, server_recorded_at IS NOT NULL FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1 AND request_key = $2",
        )
        .bind(deployment.id)
        .bind(winner_key)
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            persisted,
            ("reserved".into(), 80, Some(60), true),
            "the admission is durable before its caller can continue to outbound HTTP"
        );
        let remaining: i64 = sqlx::query_scalar("SELECT 140::bigint - COALESCE(sum(reserved_tokens), 0)::bigint FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1")
            .bind(deployment.id).fetch_one(&pool).await?;
        assert_eq!(
            remaining, 60,
            "a nonzero remainder can still be too small for the next full reservation"
        );

        let repeated_request = serde_json::json!({"request_key":winner_key, "origin":"explore", "estimated_input_tokens":20});
        let (status, repeated) =
            post_json_as(&app, Some(&winner_owner), &winner_path, repeated_request).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "same durable identity is a read of the existing admission: {repeated}"
        );
        assert_eq!(
            repeated.get("send_to_model").and_then(serde_json::Value::as_bool), Some(false),
            "an ambiguous admission retry must never authorize a second paid call"
        );
        assert_eq!(repeated.get("request_id"), admitted.get("request_id"));

        let (status, conflict) = post_json_as(
            &app,
            Some(&winner_owner),
            &winner_path,
            serde_json::json!({
                "request_key":winner_key, "origin":"explore", "estimated_input_tokens":21
            }),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::CONFLICT,
            "a stable key cannot be reused for a different request: {conflict}"
        );
        let usage_path = format!(
            "/repos/{}/agent-runs/{winner_run_id}/usage",
            winner_repo_id.as_uuid()
        );
        let (status, known) = post_json_as(
            &app,
            Some(&winner_owner),
            &usage_path,
            serde_json::json!({
                "request_key":winner_key, "origin":"explore", "input_tokens":5, "output_tokens":10
            }),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::OK,
            "complete usage finalizes the existing reservation: {known}"
        );
        assert_eq!(known.get("is_unknown").and_then(serde_json::Value::as_bool), Some(false));
        let (status, budget) = get_json_as(
            &app,
            Some(&winner_owner),
            &format!("/model-catalog/{}/budget", deployment.id),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::OK,
            "budget remains visible after reservation finalization: {budget}"
        );
        assert_eq!(
            budget.get("used_tokens").and_then(serde_json::Value::as_i64), Some(15),
            "actual usage replaces the reservation instead of being added to it"
        );
        assert_eq!(budget.get("reserved_tokens").and_then(serde_json::Value::as_i64), Some(0));

        let unknown_key = "explore:unknown";
        let (status, second_admission) = post_json_as(
            &app,
            Some(&winner_owner),
            &winner_path,
            serde_json::json!({"request_key":unknown_key,"origin":"explore","estimated_input_tokens":20}),
        ).await;
        assert_eq!(
            status,
            StatusCode::CREATED,
            "actual usage frees capacity for another reservation: {second_admission}"
        );
        assert_eq!(second_admission.get("reserved_tokens").and_then(serde_json::Value::as_i64), Some(80));
        let (status, unknown) = post_json_as(
            &app,
            Some(&winner_owner),
            &usage_path,
            serde_json::json!({"request_key":unknown_key,"origin":"explore","input_tokens":20}),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::OK,
            "partial usage finalizes the existing reservation as unknown: {unknown}"
        );
        assert_eq!(unknown.get("is_unknown").and_then(serde_json::Value::as_bool), Some(true));
        let (status, denied_for_unknown) = post_json_as(
            &app,
            Some(&second_owner),
            &second_path,
            serde_json::json!({
                "request_key":"explore:turn-3", "origin":"explore", "estimated_input_tokens":1
            }),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::TOO_MANY_REQUESTS,
            "unknown usage blocks subsequent admission: {denied_for_unknown}"
        );
        let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM deployment_token_usage_event WHERE deployment_catalog_entity_id = $1")
            .bind(deployment.id).fetch_one(&pool).await?;
        assert_eq!(
            rows, 2,
            "duplicate admission, budget denial and conflicting payload do not create extra ledger rows"
        );
        Ok(())
    }

    /// model-deployment-token-budget task 1.4 (REQ-AOBS-004): the live
    /// deployment budget is organization-readable, combines repositories,
    /// and never presents an unknown report as free capacity.
    #[tokio::test]
    async fn deployment_budget_read_uses_the_shared_window_and_org_read_gate() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let (org, other_org) = (common::OrgId::generate(), common::OrgId::generate());
        for (id, label) in [(org, "Budget Org"), (other_org, "Other Budget Org")] {
            state.organizations.create_organization(
                id,
                None,
                label,
                common::OrgSlug::new(format!("budget_{}", Uuid::new_v4().simple())).unwrap(),
            ).await.unwrap();
        }
        for (id, subject, role) in [
            (org, "budget-agent-one", metadata::Role::Developer),
            (org, "budget-agent-two", metadata::Role::Developer),
            (org, "budget-reader", metadata::Role::Reader),
            (other_org, "foreign-budget-reader", metadata::Role::Reader),
        ] {
            bind_and_invalidate(&state, id, subject, role, metadata::Effect::Allow).await;
        }
        let repo_one = create_repo_in_org(&state, org, &format!("budget-one-{}", Uuid::new_v4().simple())).await;
        let repo_two = create_repo_in_org(&state, org, &format!("budget-two-{}", Uuid::new_v4().simple())).await;
        let provider = state.model_catalog.create(
            org.as_uuid(), metadata::CatalogKind::Provider, "budget-provider",
            &serde_json::json!({"display_name":"Budget test", "kind":"openai-compatible", "base_url":"http://model.test/v1", "secret_ref":{"store":"platform", "name":"budget-key"}, "external":false, "enabled":true}),
            "test-admin",
        ).await.unwrap();
        let configured_body = serde_json::json!({
            "provider":"budget-provider", "model_id":"test-model",
            "compatibility_profile":"openai-chat-completions-v1", "capabilities":[],
            "max_concurrency":1, "enabled":true,
            "token_limit":100, "token_window_seconds":3600, "max_output_tokens":20
        });
        let deployment = state.model_catalog.create(
            org.as_uuid(), metadata::CatalogKind::Deployment, "budget-model", &configured_body, "test-admin",
        ).await.unwrap();
        let make_run = |id, repo_id, subject: &str| metadata::NewAgentRun {
            id, repo_id, system_id: None, spec_change_id: None, agent_task_id: None,
            repository_change_id: None, parent_run_id: None, subject: subject.into(),
            token_kind: "agent".into(), harness: "test".into(), provider: Some("openai-compatible".into()),
            model_id: Some("test-model".into()), profile_id: None, profile_version: None,
            deployment_id: Some("budget-model".into()), deployment_catalog_entity_id: Some(deployment.id),
            deployment_version: Some(1), model_secret_store: Some("platform".into()),
            model_secret_name: Some("budget-key".into()), model_secret_version: Some(1),
        };
        let run_one = Uuid::new_v4();
        let run_two = Uuid::new_v4();
        state.agent_runs.create(make_run(run_one, repo_one, "budget-agent-one")).await.unwrap();
        state.agent_runs.create(make_run(run_two, repo_two, "budget-agent-two")).await.unwrap();
        let report = |run_id, repo_id, key: &str, subject: &str, input_tokens, output_tokens| metadata::NewDeploymentTokenUsageEvent {
            deployment_catalog_entity_id: deployment.id, repo_id, agent_run_id: run_id, subject: subject.into(),
            request_key: key.into(), origin: "propose".into(), input_tokens, output_tokens,
        };
        state.agent_runs.record_deployment_usage(report(run_one, repo_one, "budget-1", "budget-agent-one", Some(12), Some(18))).await.unwrap();
        state.agent_runs.record_deployment_usage(report(run_two, repo_two, "budget-2", "budget-agent-two", Some(20), Some(10))).await.unwrap();
        let diagnostic_key = "verify-budget-event";
        assert!(state.agent_runs.admit_diagnostic_usage_request(metadata::NewDeploymentDiagnosticUsageReservation {
            deployment_catalog_entity_id: deployment.id, operation_id: Uuid::new_v4(), request_key: diagnostic_key.into(),
            origin: "model_verification".into(), reserved_tokens: 20,
        }, Some(100), Some(3600)).await.unwrap());
        state.agent_runs.record_diagnostic_usage(deployment.id, diagnostic_key, Some(3), Some(2)).await.unwrap();

        let app = build_app(state.clone());
        let reader = authenticated_as(&pool, "budget-reader").await;
        let foreign_reader = authenticated_as(&pool, "foreign-budget-reader").await;
        let uri = format!("/model-catalog/{}/budget", deployment.id);
        let (status, budget) = get_json_as(&app, Some(&reader), &uri).await;
        assert_eq!(status, StatusCode::OK, "an organization Reader can see budget status: {budget}");
        assert_eq!(budget["status"], "available");
        assert_eq!(budget["used_tokens"], 65, "managed requests and diagnostics share one deployment counter");
        assert_eq!(budget["remaining_tokens"], 35);
        assert_eq!(budget["reserved_tokens"], 0, "the final diagnostic usage replaces its reservation");
        assert_eq!(budget["token_limit"], 100);
        assert!(budget["next_expiry_at"].is_string());
        assert!(budget["retry_at"].is_string());
        assert!(budget["history_started_at"].is_string());
        assert_eq!(budget["history_complete"], false, "the ledger does not claim to reconstruct pre-ledger totals");

        state.agent_runs.record_deployment_usage(report(run_one, repo_one, "budget-unknown", "budget-agent-one", Some(1), None)).await.unwrap();
        let (status, blocked) = get_json_as(&app, Some(&reader), &uri).await;
        assert_eq!(status, StatusCode::OK, "unknown usage is a visible budget state: {blocked}");
        assert_eq!(blocked["status"], "unknown");
        assert_eq!(blocked["unknown_events"], 1);
        assert_eq!(blocked["remaining_tokens"], 0, "unknown usage must not appear as free budget");
        assert!(blocked["retry_at"].is_string(), "unknown usage leaves a visible re-evaluation time");
        assert!(blocked["next_expiry_at"].is_string());
        assert!(blocked["retry_at"].as_str().unwrap() >= blocked["next_expiry_at"].as_str().unwrap(), "the earliest event expiry is not a retry promise while a later unknown event remains");

        assert_eq!(get_json_as(&app, None, &uri).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(get_json_as(&app, Some(&foreign_reader), &uri).await.0, StatusCode::FORBIDDEN);
        let _ = provider;
    }

    #[tokio::test]
    async fn a_deployments_key_is_issued_only_to_a_live_run_in_its_organization_and_every_issue_is_audited() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let (org, other) = (common::OrgId::generate(), common::OrgId::generate());
        for (o, name) in [(org, "Cred Org"), (other, "Cred Other")] {
            state.organizations.create_organization(o, None, name, common::OrgSlug::new(format!("cred_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        }
        bind_and_invalidate(&state, org, "ctl", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org, "dev-c", metadata::Role::Developer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org, "run-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let controller = authenticated_as(&pool, "ctl").await;
        let developer = authenticated_as(&pool, "dev-c").await;
        let mut repos = Vec::new();
        for (owner, label) in [(org, "one"), (org, "two"), (other, "foreign")] {
            let repo = RepoId::generate();
            state.git_backend.create_repo(repo).await.unwrap();
            state.metadata.create_repository(repo, common::RepoPath::new(format!("cred-{label}-{}", Uuid::new_v4().simple())).unwrap(), Some(owner.as_uuid()), "/tmp/unused").await.unwrap();
            repos.push(repo);
        }
        let agent_scope = auth::pat::AgentScope { repo_ids: Some(vec![repos[0]]), path_globs: None, tool_allowlist: Some(vec!["get_working_agreement".to_owned()]), agent_run_id: None };
        let agent_token = auth::pat::create_agent_scoped(&pool, "run-agent", "credential test agent", None, agent_scope).await.unwrap();
        let agent = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", agent_token.token)));
        let app = build_app(state);
        let s = Uuid::new_v4().simple().to_string()[..6].to_owned();
        let uri = format!("/orgs/{}/model-catalog", org.as_uuid());
        let key = "sk-run-scoped-secret-value-7788";
        let (status, _) = put_json_as(&app, Some(&controller), &format!("/orgs/{}/model-catalog-secrets/key-{s}", org.as_uuid()), serde_json::json!({"value": key})).await;
        assert_eq!(status, StatusCode::OK);
        let provider = |store: &str, name: String| serde_json::json!({"display_name": "p", "kind": "openai-compatible", "base_url": "http://127.0.0.1:1/v1", "secret_ref": {"store": store, "name": name, "version": 1}, "external": false, "enabled": true});
        let deployment = |provider: &str| serde_json::json!({"provider": provider, "model_id": "m", "compatibility_profile": "openai-chat-completions-v1", "capabilities": [], "max_concurrency": 1, "enabled": true});
        let profile = format!("credential-profile-{s}");
        let runtime = format!("credential-runtime-{s}");
        let mut profile_entity: Option<String> = None;
        let mut deployment_entity: Option<String> = None;
        for (kind, slug, body) in [
            ("profile", profile.clone(), serde_json::json!({"display_name": "Credential test", "purpose": "test scoped model credential issuance", "ready": true, "allowed_tools": ["get_working_agreement"], "capabilities": ["coding"], "isolation": "standard", "image_digest": "registry/worker@sha256:abc", "service_account": "managed-agent-worker", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60})),
            ("provider", format!("held-{s}"), provider("platform", format!("key-{s}"))),
            ("provider", format!("outside-{s}"), provider("kubernetes", "elsewhere".into())),
            ("deployment", format!("dep-held-{s}"), deployment(&format!("held-{s}"))),
            ("deployment", format!("dep-outside-{s}"), deployment(&format!("outside-{s}"))),
            ("runtime", runtime.clone(), serde_json::json!({"profile_id": profile, "profile_version": 1, "role": "coding", "deployment": format!("dep-held-{s}"), "priority": 1, "max_concurrency": 1, "enabled": true})),
        ] {
            let (status, created) = post_json_as(&app, Some(&controller), &uri, serde_json::json!({"kind": kind, "slug": slug, "body": body, "accept_unverified": true})).await;
            assert_eq!(status, StatusCode::CREATED, "{kind} {slug}: {created}");
            if kind == "profile" {
                profile_entity = created["id"].as_str().map(str::to_owned);
            }
            if kind == "deployment" && slug == format!("dep-held-{s}") {
                deployment_entity = created["id"].as_str().map(str::to_owned);
            }
        }
        let deployment_entity = deployment_entity.expect("created deployment has a catalog UUID");

        // Create a real managed run through the REST contract. Its persisted
        // deployment and SecretStore version are what the issue endpoint trusts.
        let (status, created) = post_json_as(&app, Some(&agent), &format!("/repos/{}/agent-runs", repos[0].as_uuid()), serde_json::json!({
            "harness": "managed", "provider": "openai-compatible", "model_id": "m",
            "profile_id": profile, "profile_version": 1,
            "deployment_id": deployment_entity, "deployment_version": 1,
            "model_secret_store": "platform", "model_secret_name": format!("key-{s}"), "model_secret_version": 1
        })).await;
        assert_eq!(status, StatusCode::CREATED, "managed run creation accepts the canonical catalog UUID: {created}");
        assert_eq!(created["deployment_catalog_entity_id"], deployment_entity);
        let run_id = created["id"].as_str().expect("created Agent Run response has its id").to_owned();
        let (status, legacy_run) = post_json_as(&app, Some(&agent), &format!("/repos/{}/agent-runs", repos[0].as_uuid()), serde_json::json!({
            "harness": "managed", "provider": "openai-compatible", "model_id": "m",
            "profile_id": profile, "profile_version": 1,
            "deployment_id": format!("dep-held-{s}"), "deployment_version": 1,
            "model_secret_store": "platform", "model_secret_name": format!("key-{s}"), "model_secret_version": 1
        })).await;
        assert_eq!(status, StatusCode::CREATED, "legacy deployment slug remains accepted: {legacy_run}");
        assert_eq!(legacy_run["deployment_catalog_entity_id"], deployment_entity);
        // A deployment edit advances its version without changing identity. The
        // earlier run remains bound to version 1 and can still get that version's key.
        let (_, deployment_before_edit) = get_json_as(&app, Some(&controller), &format!("/model-catalog/{deployment_entity}")).await;
        let mut edited_deployment = deployment_before_edit["body"].clone();
        edited_deployment["model_id"] = serde_json::json!("m-v2");
        let (status, edited_deployment) = put_json_as(&app, Some(&controller), &format!("/model-catalog/{deployment_entity}"), serde_json::json!({"expected_version": 1, "body": edited_deployment, "accept_unverified": true})).await;
        assert_eq!((status, edited_deployment["id"].as_str(), edited_deployment["version"].as_i64()), (StatusCode::OK, Some(deployment_entity.as_str()), Some(2)), "deployment versions retain their catalog identity");

        let issue = |auth: String, repo: RepoId, run: String, dep: String| {
            let app = app.clone();
            async move {
                let request = Request::builder().method("POST").uri(format!("/repos/{}/agent-runs/{run}/model-credential", repo.as_uuid())).header("authorization", auth).header("content-type", "application/json").body(Body::from(serde_json::json!({"deployment_id": dep, "deployment_version": 1}).to_string())).unwrap();
                let response = app.oneshot(request).await.unwrap();
                let status = response.status();
                let cache = response.headers().get("cache-control").map(|v| v.to_str().unwrap().to_owned());
                let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
                (status, cache, serde_json::from_slice::<serde_json::Value>(&bytes).unwrap_or_else(|_| serde_json::Value::String(String::from_utf8_lossy(&bytes).into_owned())))
            }
        };

        // The controller (an administrator) gets it for the live run; not cacheable.
        let (status, cache, issued) = issue(controller.clone(), repos[0], run_id.clone(), format!("dep-held-{s}")).await;
        assert_eq!(status, StatusCode::OK, "{issued}");
        assert_eq!(issued["value"], key);
        assert_eq!(cache.as_deref(), Some("no-store"));
        let (status, _, issued_again) = issue(controller.clone(), repos[0], run_id.clone(), format!("dep-held-{s}")).await;
        assert_eq!(status, StatusCode::OK, "a repeated run-bound issue is allowed while the run and binding remain live: {issued_again}");
        assert_eq!(issued_again["value"], key);

        // Everyone and everything else is refused, and no plaintext is in the refusal.
        let refusals = [
            ("a developer", issue(developer.clone(), repos[0], run_id.clone(), format!("dep-held-{s}")).await, StatusCode::FORBIDDEN),
            ("a repository of another organization", issue(controller.clone(), repos[2], run_id.clone(), format!("dep-held-{s}")).await, StatusCode::NOT_FOUND),
            ("a run of a different repository", issue(controller.clone(), repos[1], run_id.clone(), format!("dep-held-{s}")).await, StatusCode::NOT_FOUND),
            ("a different deployment not bound to this run", issue(controller.clone(), repos[0], run_id.clone(), format!("dep-outside-{s}")).await, StatusCode::FORBIDDEN),
            ("an unknown deployment", issue(controller.clone(), repos[0], run_id.clone(), "no-such".into()).await, StatusCode::FORBIDDEN),
        ];
        for (label, (status, _, body), want) in &refusals {
            assert_eq!(status, want, "{label}: {body}");
            assert!(!body.to_string().contains(key), "{label}: a refusal must not carry the key");
        }

        // Live stand 2026-09-25: a profile edited after its runtime was written (a new image, more memory)
        // is still that runtime's profile. The runtime names the profile by slug; the version it was written
        // with must not make every later run "not an enabled runtime of this profile" (403). A second profile
        // and runtime keep this apart from what the rest of the test does to the first.
        let (_, first) = get_json_as(&app, Some(&controller), &format!("/model-catalog/{}", profile_entity.clone().expect("the profile was created"))).await;
        let second_profile = format!("edited-profile-{s}");
        let (status, second) = post_json_as(&app, Some(&controller), &uri, serde_json::json!({"kind": "profile", "slug": second_profile, "body": first["body"], "accept_unverified": true})).await;
        assert_eq!(status, StatusCode::CREATED, "{second}");
        let (status, made) = post_json_as(&app, Some(&controller), &uri, serde_json::json!({"kind": "runtime", "slug": format!("edited-runtime-{s}"), "body": {"profile_id": second_profile, "profile_version": 1, "role": "coding", "deployment": format!("dep-held-{s}"), "priority": 1, "max_concurrency": 1, "enabled": true}, "accept_unverified": true})).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let mut edited_body = first["body"].clone();
        edited_body["memory_limit"] = serde_json::json!("2Gi");
        let (status, edited) = put_json_as(&app, Some(&controller), &format!("/model-catalog/{}", second["id"].as_str().unwrap()), serde_json::json!({"expected_version": 1, "body": edited_body})).await;
        assert_eq!((status, edited["version"].as_i64()), (StatusCode::OK, Some(2)), "{edited}");
        let (status, after_edit) = post_json_as(&app, Some(&agent), &format!("/repos/{}/agent-runs", repos[0].as_uuid()), serde_json::json!({
            "harness": "managed", "provider": "openai-compatible", "model_id": "m",
            "profile_id": second_profile, "profile_version": 2,
            "deployment_id": format!("dep-held-{s}"), "deployment_version": 1,
            "model_secret_store": "platform", "model_secret_name": format!("key-{s}"), "model_secret_version": 1
        })).await;
        assert_eq!(status, StatusCode::CREATED, "a run of the edited profile version must be created: {after_edit}");
        // Live stand 2026-09-30: and it must get its key. The runtime still names profile version 1;
        // the feed already follows the profile by slug, the key issue must not refuse the same run
        // as "the run's profile/deployment runtime was revoked" (409).
        let edited_run = after_edit["id"].as_str().expect("the run of the edited profile has its id").to_owned();
        let (status, _, issued) = issue(controller.clone(), repos[0], edited_run, format!("dep-held-{s}")).await;
        assert_eq!(status, StatusCode::OK, "a run of the edited profile version must get its key: {issued}");
        assert_eq!(issued["value"], key);

        // Rotating the SecretStore name removes its previous version. A live
        // run stays pinned to v1 and must not silently receive the new value.
        let (status, _) = put_json_as(&app, Some(&controller), &format!("/orgs/{}/model-catalog-secrets/key-{s}", org.as_uuid()), serde_json::json!({"value": "sk-rotated-secret-value"})).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _, body) = issue(controller.clone(), repos[0], run_id.clone(), format!("dep-held-{s}")).await;
        assert_eq!(status, StatusCode::CONFLICT, "a run pinned to the removed v1 must not be rebound to v2: {body}");
        assert!(!body.to_string().contains("sk-rotated-secret-value"));

        // A run that has ended gets nothing.
        sqlx::query("UPDATE agent_run SET status = 'completed' WHERE id = $1").bind(Uuid::parse_str(&run_id).unwrap()).execute(&pool).await.unwrap();
        let (status, _, body) = issue(controller.clone(), repos[0], run_id.clone(), format!("dep-held-{s}")).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");

        // Every resolution is audited, with the run and actor and never the value.
        let rows: Vec<(serde_json::Value,)> = sqlx::query_as("SELECT payload FROM outbox WHERE topic = $1 AND repo_id = $2 ORDER BY created_at, id").bind(events::MODEL_CATALOG_CHANGED_TOPIC).bind(org.as_uuid()).fetch_all(&pool).await.unwrap();
        let resolved: Vec<&serde_json::Value> = rows.iter().map(|(p,)| p).filter(|p| p["action"] == "secret_resolved").collect();
        assert_eq!(resolved.len(), 3, "every successful resolution has its own audit record: {rows:?}");
        assert_eq!((resolved[0]["run_id"].as_str(), resolved[0]["actor"].as_str()), (Some(run_id.as_str()), Some("ctl")));
        assert!(!serde_json::to_string(&rows).unwrap().contains(key));
    }

    /// agent-coding-iteration REQ-ACI-016: the advisor's consultations are counted in the database against
    /// the limit of the run's profile, and its key is issued only for the deployment that profile names.
    /// A profile with no advisor allows no consultation however high its number; concurrent takes of the
    /// last consultation grant exactly one; a key for any other deployment, or to anyone but an
    /// administrator, or for an ended run, is refused.
    #[tokio::test]
    async fn an_advisor_consultation_is_counted_in_the_database_and_its_key_is_the_profiles_advisors_only() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org = common::OrgId::generate();
        state.organizations.create_organization(org, None, "Advisor Org", common::OrgSlug::new(format!("adv_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        bind_and_invalidate(&state, org, "adv-ctl", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org, "adv-dev", metadata::Role::Developer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org, "adv-run-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let controller = authenticated_as(&pool, "adv-ctl").await;
        let developer = authenticated_as(&pool, "adv-dev").await;
        let repo = RepoId::generate();
        state.git_backend.create_repo(repo).await.unwrap();
        state.metadata.create_repository(repo, common::RepoPath::new(format!("adv-{}", Uuid::new_v4().simple())).unwrap(), Some(org.as_uuid()), "/tmp/unused").await.unwrap();
        let agent_scope = auth::pat::AgentScope { repo_ids: Some(vec![repo]), path_globs: None, tool_allowlist: Some(vec!["get_working_agreement".to_owned()]), agent_run_id: None };
        let agent_token = auth::pat::create_agent_scoped(&pool, "adv-run-agent", "advisor test agent", None, agent_scope).await.unwrap();
        let agent = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", agent_token.token)));
        let app = build_app(state);
        let s = Uuid::new_v4().simple().to_string()[..6].to_owned();
        let uri = format!("/orgs/{}/model-catalog", org.as_uuid());
        let (own_key, advisor_key) = ("sk-executor-own-key-1111", "sk-advisor-own-key-2222");
        for (name, value) in [(format!("own-{s}"), own_key), (format!("adv-{s}"), advisor_key)] {
            let (status, _) = put_json_as(&app, Some(&controller), &format!("/orgs/{}/model-catalog-secrets/{name}", org.as_uuid()), serde_json::json!({"value": value})).await;
            assert_eq!(status, StatusCode::OK);
        }
        let provider = |name: String| serde_json::json!({"display_name": "p", "kind": "openai-compatible", "base_url": "http://127.0.0.1:1/v1", "secret_ref": {"store": "platform", "name": name, "version": 1}, "external": false, "enabled": true});
        let deployment = |provider: &str| serde_json::json!({"provider": provider, "model_id": "m", "compatibility_profile": "openai-chat-completions-v1", "capabilities": [], "max_concurrency": 1, "enabled": true});
        let profile_body = |advisor: Option<String>, consultations: u32| {
            let mut body = serde_json::json!({"display_name": "Advisor test", "purpose": "advisor", "ready": true, "allowed_tools": ["get_working_agreement"], "capabilities": ["coding"], "isolation": "standard", "image_digest": "registry/worker@sha256:abc", "service_account": "managed-agent-worker", "cpu_limit": "1", "memory_limit": "1Gi", "deadline_seconds": 60, "advisor_consultations_per_attempt": consultations});
            if let Some(advisor) = advisor { body["advisor_deployment"] = serde_json::json!(advisor); }
            body
        };
        let (with_advisor, without_advisor) = (format!("with-advisor-{s}"), format!("without-advisor-{s}"));
        let (executor_dep, advisor_dep, other_dep) = (format!("dep-exec-{s}"), format!("dep-adv-{s}"), format!("dep-other-{s}"));
        let mut advisor_entity = String::new();
        for (kind, slug, body) in [
            ("provider", format!("own-{s}"), provider(format!("own-{s}"))),
            ("provider", format!("adv-{s}"), provider(format!("adv-{s}"))),
            ("deployment", executor_dep.clone(), deployment(&format!("own-{s}"))),
            ("deployment", advisor_dep.clone(), deployment(&format!("adv-{s}"))),
            ("deployment", other_dep.clone(), deployment(&format!("adv-{s}"))),
            ("profile", with_advisor.clone(), profile_body(Some(advisor_dep.clone()), 2)),
            ("profile", without_advisor.clone(), profile_body(None, 5)),
            ("runtime", format!("rt-with-{s}"), serde_json::json!({"profile_id": with_advisor, "profile_version": 1, "role": "coding", "deployment": executor_dep, "priority": 1, "max_concurrency": 1, "enabled": true})),
            ("runtime", format!("rt-without-{s}"), serde_json::json!({"profile_id": without_advisor, "profile_version": 1, "role": "coding", "deployment": executor_dep, "priority": 1, "max_concurrency": 1, "enabled": true})),
        ] {
            let (status, created) = post_json_as(&app, Some(&controller), &uri, serde_json::json!({"kind": kind, "slug": slug, "body": body, "accept_unverified": true})).await;
            assert_eq!(status, StatusCode::CREATED, "{kind} {slug}: {created}");
            if slug == advisor_dep { advisor_entity = created["id"].as_str().unwrap().to_owned(); }
        }
        // A profile cannot name an advisor deployment the catalog does not hold.
        let (status, refused) = post_json_as(&app, Some(&controller), &uri, serde_json::json!({"kind": "profile", "slug": format!("dangling-{s}"), "body": profile_body(Some("no-such-deployment".into()), 1), "accept_unverified": true})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "a dangling advisor_deployment is refused: {refused}");

        let make_run = |profile: String| {
            let (app, agent) = (app.clone(), agent.clone());
            let (executor_dep, s) = (executor_dep.clone(), s.clone());
            async move {
                let (status, run) = post_json_as(&app, Some(&agent), &format!("/repos/{}/agent-runs", repo.as_uuid()), serde_json::json!({
                    "harness": "managed", "provider": "openai-compatible", "model_id": "m", "profile_id": profile, "profile_version": 1,
                    "deployment_id": executor_dep, "deployment_version": 1,
                    "model_secret_store": "platform", "model_secret_name": format!("own-{s}"), "model_secret_version": 1
                })).await;
                assert_eq!(status, StatusCode::CREATED, "{run}");
                run["id"].as_str().unwrap().to_owned()
            }
        };
        let take = |run: String, purpose: &'static str| {
            let (app, agent) = (app.clone(), agent.clone());
            async move { post_json_as(&app, Some(&agent), &format!("/repos/{}/agent-runs/{run}/advisor-consultations", repo.as_uuid()), serde_json::json!({"purpose": purpose})).await }
        };
        let rows = |run: String| {
            let pool = pool.clone();
            async move { sqlx::query_scalar::<_, i64>("SELECT count(*) FROM agent_run_advisor_consultation WHERE run_id = $1").bind(Uuid::parse_str(&run).unwrap()).fetch_one(&pool).await.unwrap() }
        };

        // The profile's limit (2) is the count: two granted, then refused, and the refusal is an answer.
        let run = make_run(with_advisor.clone()).await;
        let (status, first) = take(run.clone(), "plan").await;
        assert_eq!((status, &first["granted"], &first["used"], &first["limit"]), (StatusCode::OK, &serde_json::json!(true), &serde_json::json!(1), &serde_json::json!(2)), "{first}");
        let (_, second) = take(run.clone(), "failure").await;
        assert_eq!((&second["granted"], &second["used"]), (&serde_json::json!(true), &serde_json::json!(2)), "{second}");
        let (status, third) = take(run.clone(), "plan").await;
        assert_eq!((status, &third["granted"], &third["used"]), (StatusCode::OK, &serde_json::json!(false), &serde_json::json!(2)), "{third}");
        assert_eq!(rows(run.clone()).await, 2, "a refused take leaves no row: the count survives any restart of the Pod");
        let (status, _) = take(run.clone(), "anything-else").await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        // Concurrent takes of a fresh allowance of 2: exactly two are granted and none fails.
        let racing = make_run(with_advisor.clone()).await;
        let answers = futures::future::join_all((0..6).map(|_| take(racing.clone(), "plan"))).await;
        assert!(answers.iter().all(|(status, _)| *status == StatusCode::OK), "{answers:?}");
        assert_eq!(answers.iter().filter(|(_, body)| body["granted"] == true).count(), 2, "{answers:?}");
        assert_eq!(rows(racing).await, 2);

        // A profile naming no advisor allows none, whatever number it carries (5 here).
        let plain = make_run(without_advisor.clone()).await;
        let (_, none) = take(plain.clone(), "plan").await;
        assert_eq!((&none["granted"], &none["limit"]), (&serde_json::json!(false), &serde_json::json!(0)), "{none}");
        assert_eq!(rows(plain).await, 0);

        // The advisor's key: the controller gets the advisor's own, for the deployment the profile names.
        let issue = |auth: String, run: String, dep: String, role: Option<&'static str>| {
            let app = app.clone();
            async move {
                let mut body = serde_json::json!({"deployment_id": dep, "deployment_version": 1});
                if let Some(role) = role { body["role"] = serde_json::json!(role); }
                let request = Request::builder().method("POST").uri(format!("/repos/{}/agent-runs/{run}/model-credential", repo.as_uuid())).header("authorization", auth).header("content-type", "application/json").body(Body::from(body.to_string())).unwrap();
                let response = app.oneshot(request).await.unwrap();
                let status = response.status();
                let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
                (status, serde_json::from_slice::<serde_json::Value>(&bytes).unwrap_or_else(|_| serde_json::Value::String(String::from_utf8_lossy(&bytes).into_owned())))
            }
        };
        let (status, issued) = issue(controller.clone(), run.clone(), advisor_dep.clone(), Some("advisor")).await;
        assert_eq!(status, StatusCode::OK, "{issued}");
        assert_eq!(issued["value"], advisor_key, "the advisor's own key, not the executor's");
        let (status, issued_by_id) = issue(controller.clone(), run.clone(), advisor_entity.clone(), Some("advisor")).await;
        assert_eq!((status, &issued_by_id["value"]), (StatusCode::OK, &serde_json::json!(advisor_key)), "the canonical catalog id names it too");
        let (status, own) = issue(controller.clone(), run.clone(), executor_dep.clone(), None).await;
        assert_eq!((status, &own["value"]), (StatusCode::OK, &serde_json::json!(own_key)), "the run's own key stays as it was");
        let refusals = [
            ("the executor's deployment asked for as the advisor", issue(controller.clone(), run.clone(), executor_dep.clone(), Some("advisor")).await, StatusCode::FORBIDDEN),
            ("a deployment the profile does not name", issue(controller.clone(), run.clone(), other_dep.clone(), Some("advisor")).await, StatusCode::FORBIDDEN),
            ("a developer", issue(developer.clone(), run.clone(), advisor_dep.clone(), Some("advisor")).await, StatusCode::FORBIDDEN),
            ("an unknown role", issue(controller.clone(), run.clone(), advisor_dep.clone(), Some("root")).await, StatusCode::BAD_REQUEST),
        ];
        let plain_run = make_run(without_advisor.clone()).await;
        let no_advisor = issue(controller.clone(), plain_run, advisor_dep.clone(), Some("advisor")).await;
        for (label, (status, body), want) in refusals.iter().chain([&("a profile with no advisor", no_advisor, StatusCode::FORBIDDEN)]) {
            assert_eq!(status, want, "{label}: {body}");
            assert!(!body.to_string().contains(advisor_key) && !body.to_string().contains(own_key), "{label}: a refusal must not carry a key");
        }
        sqlx::query("UPDATE agent_run SET status = 'completed' WHERE id = $1").bind(Uuid::parse_str(&run).unwrap()).execute(&pool).await.unwrap();
        let (status, body) = issue(controller.clone(), run.clone(), advisor_dep.clone(), Some("advisor")).await;
        assert_eq!(status, StatusCode::CONFLICT, "an ended run gets no advisor key: {body}");
        let (status, _) = take(run.clone(), "plan").await;
        assert_eq!(status, StatusCode::CONFLICT, "an ended run consults no advisor");

        // Each issue is on record as the advisor's, with the run and never the value.
        let rows: Vec<(serde_json::Value,)> = sqlx::query_as("SELECT payload FROM outbox WHERE topic = $1 AND repo_id = $2 ORDER BY created_at, id").bind(events::MODEL_CATALOG_CHANGED_TOPIC).bind(org.as_uuid()).fetch_all(&pool).await.unwrap();
        let advisor_issues = rows.iter().filter(|(p,)| p["action"] == "advisor_secret_resolved").count();
        assert_eq!(advisor_issues, 2, "{rows:?}");
        assert!(!serde_json::to_string(&rows).unwrap().contains(advisor_key));
    }

    /// Not a test: serves a real server (ephemeral database, no Kafka) with one
    /// organization, an administrator and a worker profile, for looking at the
    /// models page in a browser. `cargo test -p server -- --ignored serve_model_catalog_for_ui --nocapture`
    #[tokio::test]
    #[ignore = "keeps a server alive for a browser; prints MODELS_UI_READY"]
    async fn serve_model_catalog_for_ui() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{port}")).await;
        let pool = state.db_pool.clone();
        let org = common::OrgId::generate();
        state.organizations.create_organization(org, None, "Acme", common::OrgSlug::new(format!("acme_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        bind_and_invalidate(&state, org, "alice", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org, "bob", metadata::Role::Developer, metadata::Effect::Allow).await;
        state.model_catalog.create(org.as_uuid(), metadata::CatalogKind::Profile, "explore-worker", &serde_json::json!({"ready": true, "capabilities": ["explore", "read-only"], "isolation": "standard", "image_digest": "registry/worker@sha256:abc123", "service_account": "managed-agent-worker", "cpu_limit": "1", "memory_limit": "4Gi", "deadline_seconds": 900}), "alice").await.unwrap();
        for path in ["acme-web", "acme-api"] {
            let repo = RepoId::generate();
            state.git_backend.create_repo(repo).await.unwrap();
            state.metadata.create_repository(repo, common::RepoPath::new(path.to_owned()).unwrap(), Some(org.as_uuid()), "/tmp/unused").await.unwrap();
        }
        let admin = auth::pat::create(&pool, "alice", "models ui admin", None).await.unwrap().token;
        let developer = auth::pat::create(&pool, "bob", "models ui developer", None).await.unwrap().token;
        let app = build_app(state);
        let serving = app.clone();
        tokio::spawn(async move { axum::serve(listener, serving).await.unwrap() });
        eprintln!("MODELS_UI_READY port={port} org={} admin={admin} developer={developer}", org.as_uuid());
        tokio::time::sleep(std::time::Duration::from_secs(1800)).await;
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

    /// Regression: the MCP `adopt_spec_change` read `source_repo_id` from
    /// `spec_change`, a column that table does not have (it is `repo_id`), so the
    /// tool failed for every change. No test went through the MCP surface, which
    /// is why it shipped. This one adopts a real change over MCP.
    #[tokio::test]
    async fn adopt_spec_change_over_mcp_turns_the_checklist_into_claimable_tasks() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Adopt Org", common::OrgSlug::new(format!("adopt_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("adopt-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();

        let system_id = Uuid::new_v4();
        sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')")
            .bind(system_id)
            .bind(format!("adopt-system-{system_id}"))
            .bind(format!("adopt_sys_{}", &system_id.simple().to_string()[..16]))
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)").bind(repo_id.as_uuid()).bind(system_id).bind("a".repeat(40)).execute(&pool).await.unwrap();
        let spec_change_id = Uuid::new_v4();
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'adopt-over-mcp', $4)").bind(spec_change_id).bind(system_id).bind(repo_id.as_uuid()).bind("a".repeat(40)).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_change_task (id, spec_change_id, section, number, text, done, position) VALUES ($1, $2, 'Worker', '2.1', 'Do the thing', false, 0)").bind(Uuid::new_v4()).bind(spec_change_id).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'PLANNED')").bind(Uuid::new_v4()).bind(spec_change_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();

        bind_and_invalidate(&state, org_id, "adopter", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, common::OrgId::new(system_id), "adopter", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let agent = format!("Bearer {}", auth::pat::create_agent(&pool, "adopter", "adopting agent", None).await.unwrap().token);
        let app = build_app(state);

        let session = mcp_initialize(&app).await;
        let adopted = mcp_call_tool(&app, &session, Some(&agent), "adopt_spec_change", serde_json::json!({"system_id": system_id, "slug": "adopt-over-mcp", "repo_id": repo_id.as_uuid()})).await;
        let out = &adopted["result"]["structuredContent"];
        assert!(out.is_object(), "adopting over MCP failed: {adopted}");
        let tasks = out["tasks"].as_array().unwrap();
        assert_eq!(tasks.len(), 1, "{adopted}");
        assert_eq!(out["repository_change_status"], "IN_PROGRESS", "{adopted}");
        // The adopted task is really in the repository's queue, linked to its checklist line.
        let (linked,): (i64,) = sqlx::query_as("SELECT count(*) FROM agent_task WHERE repo_id = $1 AND spec_change_task_id IS NOT NULL").bind(repo_id.as_uuid()).fetch_one(&pool).await.unwrap();
        assert_eq!(linked, 1);
    }

    /// agent-coding-iteration ACI28 path B (task 3.7, REQ-ACI-015, REQ-ACI-022): the declared check
    /// of a task's requirement runs on the attempt's base in the validation Job, leaves its Check Run
    /// on that exact SHA, and its verdict is read from the Job's log: red, green, or no test at all.
    /// A task whose requirements declare nothing gets no check (path A). A chain stopped on a check
    /// that proves nothing blocks its task for clarification.
    #[tokio::test]
    async fn the_declared_check_of_a_task_runs_on_its_base_and_its_log_decides_the_verdict() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        // The validation Job, without a cluster: the answer check reports what `answer_log` holds,
        // the empty check's filter matches no test and exits 0.
        let answer_log = Arc::new(std::sync::Mutex::new((false, "test answer_is_exact ... FAILED\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 3 filtered out\n")));
        let jobs = Arc::new(std::sync::Mutex::new(Vec::<(String, Vec<Vec<String>>)>::new()));
        let (log, seen) = (answer_log.clone(), jobs.clone());
        state.validation_job_runner = Some(Arc::new(move |sha: String, _image: String, commands: Vec<agentgw::ValidationCommand>| {
            let commands: Vec<Vec<String>> = commands.into_iter().map(|command| command.command).collect();
            seen.lock().unwrap().push((sha, commands.clone()));
            let (succeeded, logs) = if commands.iter().flatten().any(|part| part == "answer_is_exact") {
                *log.lock().unwrap()
            } else {
                (true, "running 0 tests\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 4 filtered out\n")
            };
            Box::pin(async move {
                Ok(agentgw::ValidateProposedChangeOutput {
                    succeeded,
                    outcome: if succeeded { "completed".into() } else { "job failed".into() },
                    logs: logs.to_owned(),
                    sandbox_profile: "isolated".into(),
                    implementation_sha: None,
                    check_context: None,
                    evidence_url: None,
                    task_id: None,
                })
            })
        }));
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Decl Org", common::OrgSlug::new(format!("decl_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("decl-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        let bare = state.storage.repo_dir(repo_id);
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
        write("openspec/changes/decl-change/proposal.md", "# Proposal\n");
        write(
            "openspec/changes/decl-change/specs/demo/spec.md",
            "## ADDED Requirements\n\n### Requirement: Answer\n<!-- id: REQ-DECL-001 -->\nThe answer MUST be 42.\n\n#### Scenario: Answer checked\n<!-- acceptance: required -->\n<!-- verify: context=ci/decl/answer -->\n- **WHEN** asked\n- **THEN** 42\n\n\
             ### Requirement: Empty\n<!-- id: REQ-DECL-002 -->\nEmpty MUST hold.\n\n#### Scenario: Empty checked\n<!-- acceptance: required -->\n<!-- verify: context=ci/decl/empty -->\n- **WHEN** e\n- **THEN** e\n\n\
             ### Requirement: Loose\n<!-- id: REQ-DECL-003 -->\nLoose MUST hold.\n\n#### Scenario: Loose described\n- **WHEN** l\n- **THEN** l\n",
        );
        write(
            ".platform/tasks.yaml",
            "tasks:\n  - id: answer\n    type: test\n    contexts: [ci/decl/answer]\n    command: [\"cargo\", \"test\", \"-p\", \"demo\", \"answer_is_exact\"]\n  - id: empty\n    type: test\n    contexts: [ci/decl/empty]\n    command: [\"cargo\", \"test\", \"-p\", \"demo\", \"ghost\"]\n",
        );
        run_git(&["add", "."], dir).await;
        run_git(&["commit", "-m", "the change"], dir).await;
        run_git(&["push", bare.to_str().unwrap(), "main"], dir).await;
        let base_sha = String::from_utf8(tokio::process::Command::new("git").args(["rev-parse", "HEAD"]).current_dir(dir).output().await.unwrap().stdout).unwrap().trim().to_owned();

        let system_id = Uuid::new_v4();
        sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')").bind(system_id).bind(format!("decl-system-{system_id}")).bind(format!("decl_sys_{}", &system_id.simple().to_string()[..16])).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)").bind(repo_id.as_uuid()).bind(system_id).bind(&base_sha).execute(&pool).await.unwrap();
        let spec_change_id = Uuid::new_v4();
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'decl-change', $4)").bind(spec_change_id).bind(system_id).bind(repo_id.as_uuid()).bind(&base_sha).execute(&pool).await.unwrap();
        for (position, number, text) in [(0, "1.1", "Make the answer exact (Sonnet; REQ-DECL-001; proof: the declared check)"), (1, "1.2", "Keep empty (Sonnet; REQ-DECL-002; proof: the declared check)"), (2, "1.3", "Loosen (Sonnet; REQ-DECL-003; proof: a test the attempt writes)")] {
            sqlx::query("INSERT INTO spec_change_task (id, spec_change_id, section, number, text, done, position) VALUES ($1, $2, 'Work', $3, $4, false, $5)").bind(Uuid::new_v4()).bind(spec_change_id).bind(number).bind(text).bind(position).execute(&pool).await.unwrap();
        }
        sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'PLANNED')").bind(Uuid::new_v4()).bind(spec_change_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();

        let subject = format!("decl-agent-{}", Uuid::new_v4().simple());
        bind_and_invalidate(&state, org_id, &subject, metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, common::OrgId::new(system_id), &subject, metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let agent = format!("Bearer {}", auth::pat::create_agent(&pool, &subject, "decl agent", None).await.unwrap().token);
        let judge = state.clone();
        let app = build_app(state);
        // ACI28 / REQ-ACI-022 (task 9.1): whether the platform vouches for a run's `verified_noop`.
        let legitimate = |run_id: &str| {
            let (judge, run_id) = (judge.clone(), run_id.parse::<Uuid>().unwrap());
            async move { managed_job_intents::verified_noop_is_legitimate(&judge, repo_id, run_id).await.unwrap() }
        };
        let call = |bearer: String, tool: &'static str, args: serde_json::Value| {
            let app = app.clone();
            async move {
                let session = mcp_initialize(&app).await;
                mcp_call_tool(&app, &session, Some(&bearer), tool, args).await
            }
        };
        let adopted = call(agent.clone(), "adopt_spec_change", serde_json::json!({"system_id": system_id, "slug": "decl-change", "repo_id": repo_id.as_uuid()})).await;
        let repository_change_id = adopted["result"]["structuredContent"]["repository_change_id"].as_str().unwrap_or_else(|| panic!("adoption failed: {adopted}")).to_owned();
        let attempt = |number: &'static str| {
            let (pool, call, agent, repository_change_id) = (pool.clone(), call.clone(), agent.clone(), repository_change_id.clone());
            async move {
                let task: Uuid = sqlx::query_scalar("SELECT t.id FROM agent_task t JOIN spec_change_task s ON s.id = t.spec_change_task_id WHERE t.repo_id = $1 AND s.number = $2 AND s.spec_change_id = $3").bind(repo_id.as_uuid()).bind(number).bind(spec_change_id).fetch_one(&pool).await.unwrap();
                let claimed = call(agent.clone(), "claim_task", serde_json::json!({"repo_id": repo_id.as_uuid(), "task_id": task})).await;
                assert!(claimed["result"]["structuredContent"].is_object(), "{claimed}");
                let created = call(agent, "create_agent_run", serde_json::json!({"repo_id": repo_id.as_uuid(), "harness": "decl-test", "repository_change_id": repository_change_id, "agent_task_id": task})).await;
                let run = created["result"]["structuredContent"].clone();
                let grant = format!("Bearer {}", run["grant_token"].as_str().unwrap_or_else(|| panic!("run must be created: {created}")));
                (task, run["id"].as_str().unwrap().to_owned(), grant)
            }
        };
        let prove = |grant: String, run_id: String, image: Option<&'static str>| call(grant, "prove_task_evidence", serde_json::json!({"repo_id": repo_id.as_uuid(), "agent_run_id": run_id, "ref": "main", "image": image}));

        // 1.1: the declared check fails on the base -- red, recorded on that exact SHA.
        let (_, run_id, grant) = attempt("1.1").await;
        let missing_image = prove(grant.clone(), run_id.clone(), None).await;
        assert!(missing_image["error"]["message"].as_str().is_some_and(|message| message.contains("needs a validation image")), "a declared check cannot run without an image: {missing_image}");
        let red_reply = prove(grant.clone(), run_id.clone(), Some("validation:latest")).await;
        let red = &red_reply["result"]["structuredContent"];
        assert!(red.is_object(), "{red_reply}");
        assert_eq!(red["sha"], base_sha.as_str(), "{red}");
        let checks = red["checks"].as_array().unwrap_or_else(|| panic!("{red}"));
        assert_eq!(checks.len(), 1, "only the task's own requirement is checked: {red}");
        assert_eq!((checks[0]["verdict"].as_str(), checks[0]["tests_run"].as_u64(), checks[0]["requirement_id"].as_str()), (Some("red"), Some(1), Some("REQ-DECL-001")), "{red}");
        assert_eq!(checks[0]["commands"], serde_json::json!([["cargo", "test", "-p", "demo", "answer_is_exact"]]));
        let context = checks[0]["check_context"].as_str().unwrap().to_owned();
        assert!(context.starts_with("acceptance/") && context.ends_with("/ci/decl/answer"), "{context}");
        let (recorded_sha, conclusion): (String, Option<String>) = sqlx::query_as("SELECT sha, conclusion FROM mr_status_check WHERE repo_id = $1 AND context = $2").bind(repo_id.as_uuid()).bind(&context).fetch_one(&pool).await.unwrap();
        assert_eq!(recorded_sha, base_sha, "the platform's own Check Run sits on the base SHA");
        assert_ne!(conclusion.as_deref(), Some("success"));
        assert!(jobs.lock().unwrap().iter().all(|(sha, _)| sha == &base_sha));
        assert!(!legitimate(&run_id).await, "a declared check that fails on the base does not make a no-op legitimate");

        // The same check passing on the base: green (a legitimate no-op for the worker).
        *answer_log.lock().unwrap() = (true, "test answer_is_exact ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 3 filtered out\n");
        let green = prove(grant, run_id.clone(), Some("validation:latest")).await;
        assert_eq!(green["result"]["structuredContent"]["checks"][0]["verdict"], "green", "{green}");
        assert!(legitimate(&run_id).await, "the platform recorded the declared check green on the attempt's base: the no-op is legitimate");
        // What ties the check to the attempt is the platform's own record that it proved the task on that commit.
        sqlx::query("DELETE FROM agent_provenance WHERE agent_run_id = $1 AND action = 'prove_task_evidence'").bind(run_id.parse::<Uuid>().unwrap()).execute(&pool).await.unwrap();
        assert!(!legitimate(&run_id).await, "a green Check Run alone, with no record that the platform proved this attempt's base, is not vouching");

        // 1.2: the declared filter matches no test and the Job exits 0 -- not green.
        let (empty_task, run_id, grant) = attempt("1.2").await;
        let empty = prove(grant.clone(), run_id.clone(), Some("validation:latest")).await;
        assert_eq!(empty["result"]["structuredContent"]["checks"][0]["verdict"], "no_tests", "{empty}");
        assert!(!legitimate(&run_id).await, "a check that exited 0 without running a test is not green evidence");
        // The worker cannot supply what only the platform may record: `acceptance/*` is closed to callers that report checks.
        let forged_context = empty["result"]["structuredContent"]["checks"][0]["check_context"].as_str().unwrap().to_owned();
        let forged = call(grant.clone(), "post_check_run", serde_json::json!({
            "repo_id": repo_id.as_uuid(), "agent_run_id": run_id, "sha": base_sha, "context": forged_context, "status": "completed", "conclusion": "success",
            "details_json": {"implementation_sha": base_sha, "scenario_key": forged_context.split('/').nth(1).unwrap(), "requirement_id": "REQ-DECL-002", "verification_context": "ci/decl/empty", "task_id": "empty",
                             "logs": "test ghost ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n"},
        })).await;
        assert!(forged["error"]["message"].as_str().is_some_and(|message| message.contains("reserved")), "a reported acceptance check must be refused: {forged}");
        assert!(!legitimate(&run_id).await, "a refused report changes nothing");
        // Its chain stops for clarification, and only with the class that justifies it.
        for (class, accepted) in [("test_failed", false), ("evidence_invalid", true)] {
            let stopped = call(grant.clone(), "transition_agent_run", serde_json::json!({"repo_id": repo_id.as_uuid(), "run_id": run_id, "status": "failed", "summary": "the declared check ran no test", "outcome": "needs_clarification", "failure": {"class": class, "data": {}}})).await;
            assert_eq!(stopped["result"]["structuredContent"].is_object(), accepted, "{class}: {stopped}");
        }
        let (status, reason): (String, Option<String>) = sqlx::query_as("SELECT status, blocked_reason FROM agent_task WHERE id = $1").bind(empty_task).fetch_one(&pool).await.unwrap();
        assert_eq!((status.as_str(), reason.as_deref()), ("blocked", Some("clarification")));

        // 1.3: its requirement declares nothing -- no check, no Job, path A.
        let jobs_before = jobs.lock().unwrap().len();
        let (loose_task, run_id, grant) = attempt("1.3").await;
        assert!(!legitimate(&run_id).await, "an attempt the platform never proved anything for has no legitimate no-op");
        let none = prove(grant.clone(), run_id.clone(), None).await;
        let none = &none["result"]["structuredContent"];
        assert_eq!((none["checks"].as_array().map(Vec::len), none.get("invalid")), (Some(0), None), "{none}");
        assert_eq!(jobs.lock().unwrap().len(), jobs_before);
        assert!(!legitimate(&run_id).await, "a task that declares no check has nothing the platform could have proved");

        // Path A's other end (task 3.6): the attempt could not express the task's proof as a test. Its
        // chain stops for a person -- and only with the class that justifies it -- and the task text is untouched.
        let description_before: String = sqlx::query_scalar("SELECT description FROM agent_task WHERE id = $1").bind(loose_task).fetch_one(&pool).await.unwrap();
        for (class, accepted) in [("no_edit", false), ("unclear_task", true)] {
            let stopped = call(grant.clone(), "transition_agent_run", serde_json::json!({"repo_id": repo_id.as_uuid(), "run_id": run_id, "status": "failed", "summary": "the proof is a page a person looks at", "outcome": "needs_clarification", "failure": {"class": class, "data": {"reason": "not a test"}}})).await;
            assert_eq!(stopped["result"]["structuredContent"].is_object(), accepted, "{class}: {stopped}");
        }
        let (status, reason, description): (String, Option<String>, String) = sqlx::query_as("SELECT status, blocked_reason, description FROM agent_task WHERE id = $1").bind(loose_task).fetch_one(&pool).await.unwrap();
        assert_eq!((status.as_str(), reason.as_deref()), ("blocked", Some("clarification")));
        assert_eq!(description, description_before, "asking a person never rewrites the task");
        let (class, outcome): (String, Option<String>) = sqlx::query_as("SELECT f.class, r.outcome FROM agent_run r JOIN agent_run_failure f ON f.run_id = r.id WHERE r.id = $1").bind(run_id.parse::<Uuid>().unwrap()).fetch_one(&pool).await.unwrap();
        assert_eq!((class.as_str(), outcome.as_deref()), ("unclear_task", Some("needs_clarification")));
    }

    /// REQ-ACI-022: `acceptance/*` Check Runs are what the platform's own validation records, and a
    /// verified no-op is judged by them, so the REST route that reports Check Runs refuses the prefix for
    /// every caller -- while an ordinary context is still accepted.
    #[tokio::test]
    async fn the_rest_check_run_route_refuses_the_platform_only_acceptance_prefix() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Reserved Org", common::OrgSlug::new(format!("reserved_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("reserved-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        let alice = authenticated_as(&pool, "alice").await;
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let app = build_app(state);
        let sha = "a".repeat(40);
        let uri = format!("/repos/{repo_id}/commits/{sha}/check-runs");
        let report = |context: &str| serde_json::json!({ "context": context, "status": "completed", "conclusion": "success", "details_json": {} });

        let (status, body) = post_json_as(&app, Some(&alice), &uri, report("acceptance/abc/ci/x")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(body.as_str().is_some_and(|message| message.contains("reserved")), "{body}");
        let (status, body) = post_json_as(&app, Some(&alice), &uri, report("ci/build")).await;
        assert!(status.is_success(), "an ordinary context is still reportable: {status} {body}");
    }

    /// REQ-AIP-006, task 4.4: a failed check becomes one rework task for an agent, with bounded evidence.
    /// Delivering the same failure again, even at the same moment, gives back that task; a failure on a new
    /// commit is a new attempt and a new task; a check that did not fail makes none. The route never retries
    /// the external operation itself.
    #[tokio::test]
    async fn a_failed_check_makes_one_bounded_rework_task_and_a_new_commit_makes_another() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Rework Org", common::OrgSlug::new(format!("rework_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("rework-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        let alice = authenticated_as(&pool, "alice").await;
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let app = build_app(state.clone());
        let sha_a = "a".repeat(40);
        let sha_b = "b".repeat(40);
        let report = |sha: String, context: &'static str, status: &'static str, conclusion: Option<&'static str>, details: serde_json::Value| {
            let (app, alice) = (app.clone(), alice.clone());
            let repo = repo_id;
            async move {
                let (code, body) = post_json_as(&app, Some(&alice), &format!("/repos/{repo}/commits/{sha}/check-runs"), serde_json::json!({ "context": context, "status": status, "conclusion": conclusion, "details_json": details })).await;
                assert!(code.is_success(), "{code} {body}");
            }
        };
        let rework_tasks = || {
            let pool = pool.clone();
            async move {
                sqlx::query_as::<_, (Uuid, String, String, String, String, serde_json::Value)>(
                    "SELECT t.id, t.task_kind, t.status, r.source_sha, r.context, r.evidence FROM agent_rework_task r JOIN agent_task t ON t.id = r.task_id WHERE r.repo_id = $1 ORDER BY r.created_at, r.context",
                ).bind(repo_id.as_uuid()).fetch_all(&pool).await.unwrap()
            }
        };

        // A check that did not fail makes no task.
        report(sha_a.clone(), "ci/green", "completed", Some("success"), serde_json::json!({})).await;
        report(sha_a.clone(), "ci/running", "in_progress", None, serde_json::json!({})).await;
        assert!(rework_tasks().await.is_empty(), "only a completed failure makes a rework task");

        // A failure with a very large log: one open rework task, evidence bounded and marked as cut.
        let huge = serde_json::json!({ "summary": "2 tests failed", "log": "x".repeat(200_000) });
        report(sha_a.clone(), "ci/test", "completed", Some("failure"), huge.clone()).await;
        let tasks = rework_tasks().await;
        assert_eq!(tasks.len(), 1, "one failure, one rework task");
        let (first_task, kind, status, source_sha, context, evidence) = tasks[0].clone();
        assert_eq!((kind.as_str(), status.as_str(), source_sha.as_str(), context.as_str()), ("rework", "open", sha_a.as_str(), "ci/test"));
        assert_eq!(evidence["truncated"], true, "evidence over the limit is cut and says so");
        assert!(serde_json::to_vec(&evidence).unwrap().len() < 32 * 1024, "the stored evidence is bounded");
        assert_eq!(evidence["summary"], "2 tests failed", "what the agent needs first survives the cut");

        // The same failure delivered again, and at the same moment, is the same task.
        report(sha_a.clone(), "ci/test", "completed", Some("failure"), huge.clone()).await;
        tokio::join!(
            report(sha_a.clone(), "ci/lint", "completed", Some("failure"), serde_json::json!({ "summary": "lint" })),
            report(sha_a.clone(), "ci/lint", "completed", Some("failure"), serde_json::json!({ "summary": "lint" })),
            report(sha_a.clone(), "ci/lint", "completed", Some("failure"), serde_json::json!({ "summary": "lint" })),
        );
        let tasks = rework_tasks().await;
        assert_eq!(tasks.len(), 2, "a repeated or simultaneous delivery adds no second task: {:?}", tasks.iter().map(|t| (&t.4, &t.3)).collect::<Vec<_>>());
        assert!(tasks.iter().any(|t| t.0 == first_task && t.4 == "ci/test"), "the first task is still the one for ci/test");

        // The function behind the route says the same by itself: a failure gives back the task it made, and
        // a check that is not a completed failure gives none.
        let oid_a = common::Oid::new(sha_a.clone()).unwrap();
        let runs = state.check_runs.list_check_runs(repo_id, &oid_a).await.unwrap();
        let of = |context: &str| runs.iter().find(|run| run.context == context).cloned().unwrap();
        let again = crate::rework::ensure_for_check(&state, repo_id, &oid_a, &of("ci/test")).await.unwrap().expect("a failure has a task");
        assert_eq!(again.id, first_task, "the failure's own task comes back, not a new one");
        assert!(crate::rework::ensure_for_check(&state, repo_id, &oid_a, &of("ci/green")).await.unwrap().is_none(), "a success makes no task");
        assert!(crate::rework::ensure_for_check(&state, repo_id, &oid_a, &of("ci/running")).await.unwrap().is_none(), "a check still running makes no task");

        // The fix is a new commit; its failure is a new attempt and a new task, and the old one stays.
        report(sha_b.clone(), "ci/test", "completed", Some("failure"), serde_json::json!({ "summary": "still failing" })).await;
        let tasks = rework_tasks().await;
        assert_eq!(tasks.len(), 3, "a failure on a new commit is a new rework task");
        assert!(tasks.iter().any(|t| t.3 == sha_b && t.4 == "ci/test"));
        assert!(tasks.iter().any(|t| t.0 == first_task && t.3 == sha_a), "the task for the first commit is kept");
    }

    /// REQ-ACI-020: the process definition a chain is reserved under is kept with its intent. A redelivered
    /// reservation, even one carrying a newer document, keeps the original; a task a person reopens starts
    /// a new chain, which takes the document it is then reserved with.
    #[tokio::test]
    async fn a_chain_is_pinned_to_the_process_of_its_first_reservation() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Pin Org", common::OrgSlug::new(format!("pin_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("pin-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        let task = state.agent_tasks.create(Uuid::new_v4(), repo_id, "pinned chain", "task text", metadata::AgentTaskPriority::Normal, "controller", None, None, &[]).await.unwrap();
        let controller = authenticated_as(&pool, "controller").await;
        bind_and_invalidate(&state, org_id, "controller", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let app = build_app(state);
        let uri = format!("/repos/{repo_id}/managed-job-intents");
        let process = |version: u32| serde_json::json!({"id": "weak-model-cycle", "version": version, "stages": [{"name": "locate", "kind": "platform"}]});
        let reserve = |process: serde_json::Value| {
            let (app, uri, controller) = (app.clone(), uri.clone(), controller.clone());
            async move {
                let (status, body) = post_json_as(&app, Some(&controller), &uri, serde_json::json!({"dedup_key": "pin-chain", "task_id": task.id, "profile_id": "coding", "profile_version": 1, "process": process})).await;
                assert!(status.is_success(), "{status} {body}");
                body
            }
        };

        let first = reserve(process(1)).await;
        assert_eq!((first["attempt"].as_i64(), &first["process"]), (Some(1), &process(1)));
        let redelivered = reserve(process(2)).await;
        assert_eq!((redelivered["attempt"].as_i64(), &redelivered["process"]), (Some(1), &process(1)), "a newer document must not replace the chain's pinned one");

        // A person's reopen of a blocked chain begins a new one.
        sqlx::query("UPDATE managed_job_intent SET state = 'blocked' WHERE id = $1").bind(Uuid::parse_str(first["id"].as_str().unwrap()).unwrap()).execute(&pool).await.unwrap();
        let reopened = reserve(process(2)).await;
        assert_eq!((reopened["attempt"].as_i64(), &reopened["process"]), (Some(2), &process(2)), "a new chain takes the document it is reserved with");

        let (status, body) = post_json_as(&app, Some(&controller), &uri, serde_json::json!({"dedup_key": "pin-other", "task_id": task.id, "profile_id": "coding", "profile_version": 1, "process": "not an object"})).await;
        assert!(status.is_client_error(), "a process that is not a document is refused: {status} {body}");
    }

    /// REQ-AIP-006, task 4.3: Dev verification is about what the stand runs, not about the build that was
    /// asked for. Against a fake Jenkins: starting takes the Dev lease, records the intent and session and
    /// sends only the parameters the architecture binding allows; a second start while the lease is held
    /// waits and does not touch Jenkins; a build that succeeded but left another commit on the stand is
    /// `contaminated`, fails its check and makes a rework task; a build that reports no deployed version is
    /// `unknown`, never green; a build that left the desired commit is `succeeded` and releases the lease.
    #[derive(Clone, Default)]
    pub(super) struct FakeJenkins { builds: Arc<std::sync::Mutex<Vec<std::collections::HashMap<String, String>>>>, deployed: Arc<std::sync::Mutex<Option<String>>>, base: Arc<std::sync::Mutex<String>> }
    async fn trigger(axum::extract::State(fake): axum::extract::State<FakeJenkins>, axum::extract::Form(form): axum::extract::Form<std::collections::HashMap<String, String>>) -> impl axum::response::IntoResponse {
        fake.builds.lock().unwrap().push(form);
        let base = fake.base.lock().unwrap().clone();
        (StatusCode::CREATED, [(axum::http::header::LOCATION, format!("{base}/queue/item/7/"))])
    }
    async fn queue(axum::extract::State(fake): axum::extract::State<FakeJenkins>) -> axum::Json<serde_json::Value> {
        let base = fake.base.lock().unwrap().clone();
        axum::Json(serde_json::json!({ "executable": { "url": format!("{base}/job/dev/42/") } }))
    }
    async fn build(axum::extract::State(fake): axum::extract::State<FakeJenkins>) -> axum::Json<serde_json::Value> {
        let actions = match fake.deployed.lock().unwrap().clone() {
            Some(sha) => serde_json::json!([{ "parameters": [{ "name": "PLATFORM_DEPLOYED_CODE_SHA", "value": sha }] }]),
            None => serde_json::json!([]),
        };
        axum::Json(serde_json::json!({ "building": false, "result": "SUCCESS", "actions": actions }))
    }
    struct DevVerifyFixture { fake: FakeJenkins, state: AppState, pool: sqlx::PgPool, repo_id: RepoId, plan_id: Uuid, alice: String, environment_id: Uuid, desired_sha: String, other_sha: String, _repo_root: tempfile::TempDir, _env: tokio::sync::MutexGuard<'static, ()> }

    /// The Jenkins address is read from the process environment, so tests that point it at their own fake take turns.
    static DEV_VERIFY_ENV: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    /// A repository with a Dev environment whose Jenkins binding points at a fake Jenkins, the credential the
    /// binding names, and an approved execution plan.
    async fn dev_verify_fixture() -> DevVerifyFixture {
        let env_guard = DEV_VERIFY_ENV.lock().await;
        let fake = FakeJenkins::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        *fake.base.lock().unwrap() = format!("http://{}", listener.local_addr().unwrap());
        let jenkins = axum::Router::new()
            .route("/job/dev/buildWithParameters", axum::routing::post(trigger))
            .route("/queue/item/7/api/json", axum::routing::get(queue))
            .route("/job/dev/42/api/json", axum::routing::get(build))
            .with_state(fake.clone());
        tokio::spawn(async move { axum::serve(listener, jenkins).await.unwrap() });
        // SAFETY: no other test reads this variable.
        unsafe { std::env::set_var("APP_JENKINS_BASE_URL", fake.base.lock().unwrap().clone()) };

        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Dev Verify Org", common::OrgSlug::new(format!("devver_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("devver-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        let alice = authenticated_as(&pool, "alice").await;
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Maintainer, metadata::Effect::Allow).await;

        // The Dev environment, its Jenkins binding and the credential the binding names.
        let environment_id = Uuid::new_v4();
        sqlx::query("INSERT INTO environment (id, org_id, name) VALUES ($1, $2, 'dev')").bind(environment_id).bind(org_id.as_uuid()).execute(&pool).await.unwrap();
        let binding = architecture::DeploymentBinding { adapter: "jenkins".into(), integration_ref: None, job: Some("dev".into()), secret_refs: vec!["jenkins/dev".into()], parameters: vec![architecture::DeploymentParameter { name: "image_tag".into(), parameter_type: "string".into(), required: false }], status_endpoint: None, logs_endpoint: None, result_policy: None };
        state.architecture.replace_deployment_binding(environment_id, repo_id, Some(&binding), "architecture.yaml").await.unwrap();
        let secret_id = state.secret_store.put_secret(b"jenkins-token").await.unwrap();
        sqlx::query("INSERT INTO deployment_secret_ref (id, repo_id, name, secret_id, version) VALUES ($1, $2, 'jenkins/dev', $3, 1)").bind(Uuid::new_v4()).bind(repo_id.as_uuid()).bind(secret_id.as_uuid()).execute(&pool).await.unwrap();

        // An approved execution plan for a change in this repository.
        let desired_sha = "c".repeat(40);
        let other_sha = "d".repeat(40);
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', 'deadbeef')").bind(repo_id.as_uuid()).bind(org_id.as_uuid()).execute(&pool).await.unwrap();
        let spec_change_id = Uuid::new_v4();
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'dev-verify', 'deadbeef')").bind(spec_change_id).bind(org_id.as_uuid()).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'IN_PROGRESS')").bind(Uuid::new_v4()).bind(spec_change_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        let proposal_mr = Uuid::new_v4();
        sqlx::query("INSERT INTO merge_request (id, target_repo_id, source_repo_id, target_branch, source_branch, title, author_subject, status) VALUES ($1, $2, $2, 'main', 'agent/dev-verify', 'Proposal', 'alice', 'merged')").bind(proposal_mr).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        let plan_id: Uuid = sqlx::query_scalar("INSERT INTO spec_execution_plan (spec_change_id, proposal_merge_request_id, approved_intent_sha, approved_spec_sha, approved_proposal_commit_sha) VALUES ($1, $2, 'i', 's', 'p') RETURNING id").bind(spec_change_id).bind(proposal_mr).fetch_one(&pool).await.unwrap();
        DevVerifyFixture { fake, state, pool, repo_id, plan_id, alice, environment_id, desired_sha, other_sha, _repo_root: repo_root, _env: env_guard }
    }

    #[tokio::test]
    async fn dev_verification_is_green_only_for_the_version_the_stand_reports() {
        let DevVerifyFixture { fake, state, pool, repo_id, plan_id, alice, environment_id: _, desired_sha, other_sha, _repo_root, _env } = dev_verify_fixture().await;
        let app = build_app(state.clone());
        let start_uri = format!("/repos/{repo_id}/execution-plans/{plan_id}/dev-verifications");
        let start = |parameters: serde_json::Value| { let (app, alice, uri) = (app.clone(), alice.clone(), start_uri.clone()); async move { post_json_as(&app, Some(&alice), &uri, serde_json::json!({ "environment": "dev", "parameters": parameters })).await } };
        let status_of = |operation: String| { let (app, alice) = (app.clone(), alice.clone()); let uri = format!("/repos/{repo_id}/execution-plans/{plan_id}/dev-verifications/{operation}"); async move { get_json_as(&app, Some(&alice), &uri).await } };
        let builds = || fake.builds.lock().unwrap().len();

        // Only what the architecture binding allows reaches Jenkins.
        let (code, body) = start(serde_json::json!({ "code_sha": desired_sha, "job": "evil" })).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "a parameter outside the binding is refused: {body}");
        let (code, body) = start(serde_json::json!({ "image_tag": "v1" })).await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "the exact commit is required: {body}");
        assert_eq!(builds(), 0, "a refused request never reaches Jenkins");

        // A start takes the lease, records the session and sends the idempotency key and the fencing epoch.
        let (code, started) = start(serde_json::json!({ "code_sha": desired_sha, "image_tag": "v1" })).await;
        assert_eq!(code, StatusCode::ACCEPTED, "{started}");
        assert_eq!((started["status"].as_str(), started["lease"]["status"].as_str()), (Some("submitted"), Some("active")));
        let operation = started["operation_id"].as_str().unwrap().to_string();
        assert_eq!(builds(), 1);
        {
            let sent = fake.builds.lock().unwrap();
            assert_eq!(sent[0].get("code_sha"), Some(&desired_sha));
            assert_eq!(sent[0].get("image_tag").map(String::as_str), Some("v1"));
            assert_eq!(sent[0].get("PLATFORM_IDEMPOTENCY_KEY"), Some(&operation));
            assert_eq!(sent[0].get("PLATFORM_FENCING_EPOCH").map(String::as_str), Some("1"));
        }
        let (session_status, desired): (String, serde_json::Value) = sqlx::query_as("SELECT status, desired_versions FROM dev_verification_session WHERE operation_id = $1").bind(&operation).fetch_one(&pool).await.unwrap();
        assert_eq!((session_status.as_str(), &desired), ("submitted", &serde_json::json!({ "code_sha": desired_sha })));

        // The build succeeded, but the stand runs another commit: not green, a failing check, a rework task.
        *fake.deployed.lock().unwrap() = Some(other_sha.clone());
        let (code, observed) = status_of(operation.clone()).await;
        assert_eq!(code, StatusCode::OK, "{observed}");
        assert_eq!(observed["status"], "contaminated", "a successful build that left another version is not a verified stand: {observed}");
        assert_eq!(observed["actual_versions"], serde_json::json!({ "code_sha": other_sha }));
        let (conclusion,): (Option<String>,) = sqlx::query_as("SELECT conclusion FROM mr_status_check WHERE repo_id = $1 AND sha = $2 AND context = 'dev-verification/dev'").bind(repo_id.as_uuid()).bind(&desired_sha).fetch_one(&pool).await.unwrap();
        assert_eq!(conclusion.as_deref(), Some("failure"));
        let rework: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_rework_task WHERE repo_id = $1 AND source_sha = $2 AND context = 'dev-verification/dev'").bind(repo_id.as_uuid()).bind(&desired_sha).fetch_one(&pool).await.unwrap();
        assert_eq!(rework, 1, "the contaminated stand makes one rework task");
        let lease_status: String = sqlx::query_scalar("SELECT status FROM environment_verification_lease WHERE id = $1").bind(started["lease"]["id"].as_str().unwrap().parse::<Uuid>().unwrap()).fetch_one(&pool).await.unwrap();
        assert_eq!(lease_status, "released", "the lease is released once the verdict is in");

        // A build that cannot say what it deployed is unknown, never green.
        *fake.deployed.lock().unwrap() = None;
        let (_, second) = start(serde_json::json!({ "code_sha": desired_sha })).await;
        assert_eq!(second["status"], "submitted", "the released lease lets the next start through: {second}");
        let (_, observed) = status_of(second["operation_id"].as_str().unwrap().to_string()).await;
        assert_eq!(observed["status"], "unknown", "{observed}");

        // The stand runs the desired commit: verified, the check passes.
        *fake.deployed.lock().unwrap() = Some(desired_sha.clone());
        let (_, third) = start(serde_json::json!({ "code_sha": desired_sha })).await;
        assert_eq!(third["status"], "submitted", "{third}");
        let (_, observed) = status_of(third["operation_id"].as_str().unwrap().to_string()).await;
        assert_eq!(observed["status"], "succeeded", "{observed}");
        assert_eq!(observed["actual_versions"], observed["desired_versions"]);
        let (conclusion,): (Option<String>,) = sqlx::query_as("SELECT conclusion FROM mr_status_check WHERE repo_id = $1 AND sha = $2 AND context = 'dev-verification/dev'").bind(repo_id.as_uuid()).bind(&desired_sha).fetch_one(&pool).await.unwrap();
        assert_eq!(conclusion.as_deref(), Some("success"), "the verified stand turns the same check green");

        // While the lease is held, another start waits and Jenkins is not contacted.
        let sent_before = builds();
        let (_, fourth) = start(serde_json::json!({ "code_sha": desired_sha })).await;
        assert_eq!(fourth["status"], "submitted", "{fourth}");
        let (code, queued) = start(serde_json::json!({ "code_sha": desired_sha })).await;
        assert_eq!((code, queued["status"].as_str()), (StatusCode::ACCEPTED, Some("queued")), "{queued}");
        assert_eq!(builds(), sent_before + 1, "a queued start does not contact Jenkins");
    }

    /// REQ-AIP-006, task 4.3: a Dev verification that had to wait is not lost. It runs when its lease is
    /// promoted, whichever way the holder let go (a verdict, an explicit release, a deadline that passed),
    /// exactly once, with the whole duration it asked for; a start that cannot run leaves a failed session and
    /// does not keep the environment.
    #[tokio::test]
    async fn a_dev_verification_that_waited_runs_when_its_lease_is_promoted() {
        let DevVerifyFixture { fake, state, pool, repo_id, plan_id, alice, environment_id, desired_sha, other_sha: _, _repo_root, _env } = dev_verify_fixture().await;
        let app = build_app(state.clone());
        let start_uri = format!("/repos/{repo_id}/execution-plans/{plan_id}/dev-verifications");
        let start = |sha: String| { let (app, alice, uri) = (app.clone(), alice.clone(), start_uri.clone()); async move { post_json_as(&app, Some(&alice), &uri, serde_json::json!({ "environment": "dev", "parameters": { "code_sha": sha } })).await } };
        let status_of = |operation: String| { let (app, alice) = (app.clone(), alice.clone()); let uri = format!("/repos/{repo_id}/execution-plans/{plan_id}/dev-verifications/{operation}"); async move { get_json_as(&app, Some(&alice), &uri).await } };
        let builds = || fake.builds.lock().unwrap().len();
        let sha = |c: char| c.to_string().repeat(40);
        *fake.deployed.lock().unwrap() = Some(desired_sha.clone());

        // A holds the lease; B waits. Jenkins has seen only A. B has waited an hour of its half hour.
        let (_, a) = start(desired_sha.clone()).await;
        assert_eq!(a["status"], "submitted", "{a}");
        let (code, b) = start(sha('1')).await;
        assert_eq!((code, b["status"].as_str()), (StatusCode::ACCEPTED, Some("queued")), "{b}");
        assert_eq!(builds(), 1);
        let b_lease = b["lease"]["id"].as_str().unwrap().parse::<Uuid>().unwrap();
        sqlx::query("UPDATE environment_verification_lease SET queued_at = queued_at - interval '1 hour', deadline_at = deadline_at - interval '1 hour' WHERE id = $1").bind(b_lease).execute(&pool).await.unwrap();

        // A's verdict releases its lease: B is promoted and Jenkins is asked for B's commit, once.
        let (_, observed) = status_of(a["operation_id"].as_str().unwrap().to_string()).await;
        assert_eq!(observed["status"], "succeeded", "{observed}");
        assert_eq!(builds(), 2, "the waiting start ran when its lease was promoted");
        {
            let sent = fake.builds.lock().unwrap();
            assert_eq!(sent[1].get("code_sha"), Some(&sha('1')), "it ran with the parameters it waited with");
            assert_eq!(sent[1].get("PLATFORM_FENCING_EPOCH").map(String::as_str), Some("2"), "under the fencing epoch of its own lease");
        }
        let (lease_status, remaining_secs): (String, f64) = sqlx::query_as("SELECT status, extract(epoch FROM deadline_at - now())::float8 FROM environment_verification_lease WHERE id = $1").bind(b_lease).fetch_one(&pool).await.unwrap();
        assert_eq!(lease_status, "active");
        assert!(remaining_secs > 25.0 * 60.0, "the time spent waiting does not count against the lease: {remaining_secs}s left");
        let pending: i64 = sqlx::query_scalar("SELECT count(*) FROM dev_verification_pending_start WHERE lease_id = $1").bind(b_lease).fetch_one(&pool).await.unwrap();
        assert_eq!(pending, 0, "a started request is not kept to be started again");
        crate::dev_verification::launch_pending(&state).await;
        crate::dev_verification::sweep(&state).await;
        assert_eq!(builds(), 2, "nothing runs twice");

        // C waits behind B; B is released explicitly: C runs.
        let (_, c) = start(sha('2')).await;
        assert_eq!(c["status"], "queued", "{c}");
        let (code, _) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/verification-leases/{b_lease}/release"), serde_json::json!({ "reason": "done by hand" })).await;
        assert!(code.is_success());
        assert_eq!(builds(), 3, "an explicit release runs the next waiting start");

        // D waits behind C, whose holder is gone: the deadline passes and the sweep moves the queue on.
        let (_, d) = start(sha('3')).await;
        assert_eq!(d["status"], "queued", "{d}");
        let c_lease = c["lease"]["id"].as_str().unwrap().parse::<Uuid>().unwrap();
        sqlx::query("UPDATE environment_verification_lease SET deadline_at = now() - interval '1 second' WHERE id = $1").bind(c_lease).execute(&pool).await.unwrap();
        assert_eq!(builds(), 3, "nothing happens before the sweep");
        crate::dev_verification::sweep(&state).await;
        assert_eq!(builds(), 4, "the sweep expired the lease of the holder that is gone and ran the next start");
        let c_state: String = sqlx::query_scalar("SELECT status FROM environment_verification_lease WHERE id = $1").bind(c_lease).fetch_one(&pool).await.unwrap();
        assert_eq!(c_state, "expired");

        // E and F wait behind D while the environment's binding is gone: neither can start, each leaves a
        // failed session, and the environment is free again rather than held by a start that never ran.
        let (_, e) = start(sha('4')).await;
        let (_, f) = start(sha('5')).await;
        assert_eq!((e["status"].as_str(), f["status"].as_str()), (Some("queued"), Some("queued")));
        sqlx::query("DELETE FROM environment_deployment_binding WHERE environment_id = $1").bind(environment_id).execute(&pool).await.unwrap();
        let d_lease = d["lease"]["id"].as_str().unwrap().parse::<Uuid>().unwrap();
        let (code, _) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/verification-leases/{d_lease}/release"), serde_json::json!({})).await;
        assert!(code.is_success());
        assert_eq!(builds(), 4, "no binding, no Jenkins");
        let failed: i64 = sqlx::query_scalar("SELECT count(*) FROM dev_verification_session WHERE repo_id = $1 AND status = 'failed' AND lease_id = ANY($2)").bind(repo_id.as_uuid()).bind(vec![e["lease"]["id"].as_str().unwrap().parse::<Uuid>().unwrap(), f["lease"]["id"].as_str().unwrap().parse::<Uuid>().unwrap()]).fetch_one(&pool).await.unwrap();
        assert_eq!(failed, 2, "each start that could not run says so");
        let held: i64 = sqlx::query_scalar("SELECT count(*) FROM environment_verification_lease WHERE repo_id = $1 AND status IN ('active', 'queued')").bind(repo_id.as_uuid()).fetch_one(&pool).await.unwrap();
        assert_eq!(held, 0, "the environment is not held by a start that never ran");
    }

    /// REQ-AIP-007 and review-work-items R2-B, task 5.3: the review loop on an agent's MR, end to end. A
    /// blocking comment makes one follow-up task and holds the merge; the agent presents its fix and the
    /// merge is still held; the actor that presented the fix cannot resolve it and an agent cannot dismiss a
    /// blocking item; the author of the issue cannot resolve it; another person can, and then the merge goes
    /// through. An actor is the subject together with the kind of token, so the person who owns the agent's
    /// grant is another actor than the agent, and two grants of one agent are the same one.
    #[tokio::test]
    async fn a_blocking_review_item_is_resolved_by_someone_other_than_the_one_who_presented_the_fix() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Review Chain Org", common::OrgSlug::new(format!("revchain_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        let bare_path = state.storage.repo_dir(repo_id);
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("revchain-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), &bare_path.to_string_lossy()).await.unwrap();
        for who in ["agent-owner", "bob", "carol"] { bind_and_invalidate(&state, org_id, who, metadata::Role::Maintainer, metadata::Effect::Allow).await; }
        let checkout = tempfile::tempdir().unwrap();
        let cwd = checkout.path().to_string_lossy().into_owned();
        run_git(&["init", "-b", "main"], &cwd).await;
        run_git(&["config", "user.name", "Test"], &cwd).await;
        run_git(&["config", "user.email", "test@example.invalid"], &cwd).await;
        run_git(&["commit", "--allow-empty", "-m", "initial"], &cwd).await;
        std::fs::write(checkout.path().join("feature.txt"), "feature\n").unwrap();
        run_git(&["checkout", "-b", "agent/work"], &cwd).await;
        run_git(&["add", "."], &cwd).await;
        run_git(&["commit", "-m", "work"], &cwd).await;
        let bare_url = bare_path.to_string_lossy().into_owned();
        run_git(&["remote", "add", "origin", &bare_url], &cwd).await;
        run_git(&["push", "origin", "main:refs/heads/main", "agent/work:refs/heads/agent/work"], &cwd).await;
        let mr_id = Uuid::new_v4();
        state.merge_requests.create(mr_id, repo_id, "main", repo_id, "agent/work", "Agent work", "", "agent-owner", false, None).await.unwrap();

        // Three people, and the agent: a grant of a run, owned by the same subject as the person "agent-owner".
        let (owner, bob, carol) = (authenticated_as(&pool, "agent-owner").await, authenticated_as(&pool, "bob").await, authenticated_as(&pool, "carol").await);
        let run = state.agent_runs.create(metadata::NewAgentRun {
            id: Uuid::new_v4(), repo_id, system_id: None, spec_change_id: None, agent_task_id: None, repository_change_id: None, parent_run_id: None,
            subject: "agent-owner".into(), token_kind: "agent".into(), harness: "claude".into(), provider: None, model_id: None, profile_id: None, profile_version: None,
            deployment_id: None, deployment_catalog_entity_id: None, deployment_version: None, model_secret_store: None, model_secret_name: None, model_secret_version: None,
        }).await.unwrap();
        let grant = auth::pat::create_agent_scoped_for_run(&pool, "agent-owner", "fix grant", None, auth::pat::AgentScope { repo_ids: Some(vec![repo_id]), path_globs: None, tool_allowlist: None, agent_run_id: Some(run.id) }, run.id).await.unwrap();
        let agent = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", grant.token)));
        let app = build_app(state.clone());
        let comments = format!("/repos/{repo_id}/merge-requests/{mr_id}/comments");
        let merge = format!("/repos/{repo_id}/merge-requests/{mr_id}/merge");
        let transition = |comment: String, who: String, state_name: &'static str, reason: Option<&'static str>| { let app = app.clone(); let uri = format!("/repos/{repo_id}/comments/{comment}/review-task/transition"); async move { post_json_as(&app, Some(&who), &uri, serde_json::json!({ "state": state_name, "reason": reason })).await } };
        let follow_ups = || { let pool = pool.clone(); async move { sqlx::query_scalar::<_, i64>("SELECT count(*) FROM agent_task WHERE merge_request_id = $1 AND task_kind = 'review_follow_up'").bind(mr_id).fetch_one(&pool).await.unwrap() } };

        // Bob raises a blocking item (and a second one): one follow-up task, and the merge is held.
        let (code, first) = post_json_as(&app, Some(&bob), &comments, serde_json::json!({ "body": "this breaks the build", "category": "issue", "severity": "blocking" })).await;
        assert_eq!(code, StatusCode::CREATED, "{first}");
        let first_id = first["id"].as_str().unwrap().to_string();
        let (_, second) = post_json_as(&app, Some(&bob), &comments, serde_json::json!({ "body": "and this leaks a secret", "category": "issue", "severity": "blocking" })).await;
        let second_id = second["id"].as_str().unwrap().to_string();
        assert_eq!(follow_ups().await, 1, "two blocking items on one MR are one follow-up task");
        let (code, held) = post_json_as(&app, Some(&carol), &merge, serde_json::json!({})).await;
        assert!(!code.is_success(), "an open blocking item holds the merge: {code} {held}");

        // The agent presents its fix: the item is addressed, and the merge is still held.
        let (code, addressed) = transition(first_id.clone(), agent.clone(), "addressed", None).await;
        assert_eq!(code, StatusCode::OK, "{addressed}");
        assert_eq!(addressed["review_state"], "addressed");
        let (code, held) = post_json_as(&app, Some(&carol), &merge, serde_json::json!({})).await;
        assert!(!code.is_success(), "a presented fix is not an accepted one: {code} {held}");

        // Neither the one who presented it, nor the one who raised it, accepts it; the agent cannot dismiss.
        let (code, body) = transition(first_id.clone(), agent.clone(), "resolved", None).await;
        assert_eq!(code, StatusCode::FORBIDDEN, "the agent that presented the fix cannot resolve it: {body}");
        let (code, body) = transition(first_id.clone(), agent.clone(), "dismissed", Some("not a problem")).await;
        assert_eq!(code, StatusCode::FORBIDDEN, "an agent cannot dismiss a blocking item: {body}");
        let (code, body) = transition(first_id.clone(), bob.clone(), "resolved", None).await;
        assert_eq!(code, StatusCode::FORBIDDEN, "the author of the issue cannot accept it: {body}");

        // Carol resolves the first. The second is still open, so the merge is still held.
        let (code, resolved) = transition(first_id.clone(), carol.clone(), "resolved", None).await;
        assert_eq!(code, StatusCode::OK, "{resolved}");
        let (code, held) = post_json_as(&app, Some(&carol), &merge, serde_json::json!({})).await;
        assert!(!code.is_success(), "the second item still holds the merge: {code} {held}");

        // The second: the agent presents it; the person who owns the agent's grant is another actor and accepts it.
        assert_eq!(transition(second_id.clone(), agent.clone(), "addressed", None).await.0, StatusCode::OK);

        // The agent closes the follow-up task. A finished task does not accept the fix: the second item
        // is still presented, not resolved, and still holds the merge, for its own reason.
        let task_id: Uuid = sqlx::query_scalar("SELECT id FROM agent_task WHERE merge_request_id = $1 AND task_kind = 'review_follow_up'").bind(mr_id).fetch_one(&pool).await.unwrap();
        let (code, body) = post_json_as(&app, Some(&agent), &format!("/repos/{repo_id}/tasks/{task_id}/claim"), serde_json::json!({})).await;
        assert!(code.is_success(), "{code} {body}");
        let (code, body) = post_json_as(&app, Some(&agent), &format!("/repos/{repo_id}/tasks/{task_id}/complete"), serde_json::json!({})).await;
        assert!(code.is_success(), "{code} {body}");
        let (code, held) = post_json_as(&app, Some(&carol), &merge, serde_json::json!({})).await;
        assert!(!code.is_success() && held.to_string().contains(&second_id), "the finished task does not release a presented, unresolved item: {code} {held}");
        let (code, body) = transition(second_id.clone(), owner.clone(), "resolved", None).await;
        assert_eq!(code, StatusCode::OK, "the person who owns the grant is not the agent: {body}");

        // What happened is on the record, with who did it.
        let (code, history) = get_json_as(&app, Some(&carol), &format!("/repos/{repo_id}/comments/{first_id}/review-task/history")).await;
        assert_eq!(code, StatusCode::OK, "{history}");
        let steps: Vec<(String, String)> = history.as_array().unwrap().iter().map(|h| (h["to_state"].as_str().unwrap().to_string(), h["actor_kind"].as_str().unwrap_or("").to_string())).collect();
        assert!(steps.contains(&("addressed".to_string(), "agent".to_string())) && steps.contains(&("resolved".to_string(), "human".to_string())), "{steps:?}");
        assert!(!steps.iter().any(|(to, _)| to == "dismissed"), "the refused dismissal left no step: {steps:?}");

        let (code, merged) = post_json_as(&app, Some(&carol), &merge, serde_json::json!({})).await;
        assert_eq!(code, StatusCode::OK, "with every blocking item resolved by someone else the merge goes through: {merged}");
        assert_eq!(follow_ups().await, 1, "the loop made no further follow-up tasks");
    }

    /// REQ-AIP-008, task 6.1: the change view keeps changes apart by identity and not by title, adds up the
    /// usage of every attempt and leaves it unknown when an attempt has no figure, and names each blocker with
    /// who waits and what comes next. Two changes of one repository are built from objects that carry the same
    /// titles on purpose.
    #[tokio::test]
    async fn the_change_view_keeps_changes_apart_sums_attempts_and_names_each_blocker() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Change View Org", common::OrgSlug::new(format!("chview_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("chview-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        bind_and_invalidate(&state, org_id, "alice", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let alice = authenticated_as(&pool, "alice").await;
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', 'deadbeef')").bind(repo_id.as_uuid()).bind(org_id.as_uuid()).execute(&pool).await.unwrap();

        struct Seeded { change: Uuid, task_open: Uuid, mr: Uuid, run_parent: Uuid, run_child: Uuid, check: Uuid, comment: Uuid, session: Uuid }
        // Every title below is the same for both changes.
        let seed = |slug: &'static str, parent_cost: Option<i64>, child_cost: Option<i64>| { let (pool, org, repo) = (pool.clone(), org_id.as_uuid(), repo_id.as_uuid()); async move {
            let spec_change = Uuid::new_v4();
            sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, $4, 'deadbeef')").bind(spec_change).bind(org).bind(repo).bind(slug).execute(&pool).await.unwrap();
            let change = Uuid::new_v4();
            sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'IN_PROGRESS')").bind(change).bind(spec_change).bind(repo).execute(&pool).await.unwrap();
            let (task_open, task_done) = (Uuid::new_v4(), Uuid::new_v4());
            for (id, status) in [(task_open, "open"), (task_done, "done")] {
                sqlx::query("INSERT INTO agent_task (id, repo_id, title, author_subject, status, repository_change_id) VALUES ($1, $2, 'Implementation', 'alice', $3, $4)").bind(id).bind(repo).bind(status).bind(change).execute(&pool).await.unwrap();
            }
            let mr = Uuid::new_v4();
            let branch = format!("agent/{slug}");
            sqlx::query("INSERT INTO merge_request (id, target_repo_id, source_repo_id, target_branch, source_branch, title, author_subject) VALUES ($1, $2, $2, 'main', $3, 'Implementation', 'alice')").bind(mr).bind(repo).bind(&branch).execute(&pool).await.unwrap();
            sqlx::query("UPDATE agent_task SET merge_request_id = $2 WHERE id = $1").bind(task_done).bind(mr).execute(&pool).await.unwrap();
            let sha = if slug == "view-a" { "a".repeat(40) } else { "b".repeat(40) };
            sqlx::query("INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, repository_change_id, agent_task_id, commit_sha) VALUES ($1, 'alice', 'agent', 'propose_file_change', $2, $3, $4, $5)").bind(repo).bind(&branch).bind(change).bind(task_done).bind(&sha).execute(&pool).await.unwrap();
            sqlx::query("INSERT INTO agent_provenance (repo_id, subject, token_kind, action, resource_ref, repository_change_id, agent_task_id, merge_request_id) VALUES ($1, 'alice', 'agent', 'open_merge_request', $2, $3, $4, $5)").bind(repo).bind(mr.to_string()).bind(change).bind(task_done).bind(mr).execute(&pool).await.unwrap();
            let check = Uuid::new_v4();
            sqlx::query("INSERT INTO mr_status_check (id, repo_id, sha, context, status, conclusion) VALUES ($1, $2, $3, 'ci/test', 'completed', 'failure')").bind(check).bind(repo).bind(&sha).execute(&pool).await.unwrap();
            let comment = Uuid::new_v4();
            sqlx::query("INSERT INTO commit_comment (id, repo_id, sha, author_subject, body, mr_id, category, severity, review_state) VALUES ($1, $2, NULL, 'bob', 'Review', $3, 'issue', 'blocking', 'open')").bind(comment).bind(repo).bind(mr).execute(&pool).await.unwrap();
            // An attempt and the attempt that recovered it after the Pod was lost.
            let (run_parent, run_child) = (Uuid::new_v4(), Uuid::new_v4());
            sqlx::query("INSERT INTO agent_run (id, repo_id, agent_task_id, repository_change_id, subject, token_kind, harness, status, input_tokens, output_tokens, reported_cost_micros) VALUES ($1, $2, $3, $4, 'alice', 'agent', 'claude', 'failed', 100, 10, $5)").bind(run_parent).bind(repo).bind(task_done).bind(change).bind(parent_cost).execute(&pool).await.unwrap();
            sqlx::query("INSERT INTO agent_run (id, repo_id, agent_task_id, repository_change_id, parent_run_id, subject, token_kind, harness, status, input_tokens, output_tokens, reported_cost_micros) VALUES ($1, $2, $3, $4, $5, 'alice', 'agent', 'claude', 'completed', 50, 5, $6)").bind(run_child).bind(repo).bind(task_done).bind(change).bind(run_parent).bind(child_cost).execute(&pool).await.unwrap();
            // A Dev verification that left another version on the stand.
            let proposal_mr = Uuid::new_v4();
            sqlx::query("INSERT INTO merge_request (id, target_repo_id, source_repo_id, target_branch, source_branch, title, author_subject, status) VALUES ($1, $2, $2, 'main', $3, 'Proposal', 'alice', 'merged')").bind(proposal_mr).bind(repo).bind(format!("agent/{slug}-proposal")).execute(&pool).await.unwrap();
            let plan = Uuid::new_v4();
            sqlx::query("INSERT INTO spec_execution_plan (id, spec_change_id, proposal_merge_request_id, approved_intent_sha, approved_spec_sha, approved_proposal_commit_sha) VALUES ($1, $2, $3, 'i', 's', 'p')").bind(plan).bind(spec_change).bind(proposal_mr).execute(&pool).await.unwrap();
            let lease = Uuid::new_v4();
            sqlx::query("INSERT INTO environment_verification_lease (id, repo_id, scope_key, holder_change, fencing_epoch, status, deadline_at) VALUES ($1, $2, $3, 'x', 1, 'released', now() + interval '1 hour')").bind(lease).bind(repo).bind(format!("scope-{slug}")).execute(&pool).await.unwrap();
            let session = Uuid::new_v4();
            sqlx::query("INSERT INTO dev_verification_session (id, execution_plan_id, repo_id, environment, lease_id, operation_id, desired_parameters, desired_versions, actual_versions, status) VALUES ($1, $2, $3, 'dev', $4, $5, '{}'::jsonb, $6, $7, 'contaminated')").bind(session).bind(plan).bind(repo).bind(lease).bind(format!("op-{slug}")).bind(serde_json::json!({ "code_sha": sha })).bind(serde_json::json!({ "code_sha": "9".repeat(40) })).execute(&pool).await.unwrap();
            Seeded { change, task_open, mr, run_parent, run_child, check, comment, session }
        } };
        let a = seed("view-a", Some(300), Some(200)).await;
        let b = seed("view-b", Some(7000), None).await;
        let app = build_app(state.clone());
        let view_of = |change: Uuid| { let (app, alice) = (app.clone(), alice.clone()); async move { get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/changes/{change}/view")).await } };
        let ids = |view: &serde_json::Value, key: &str| -> Vec<String> { view[key].as_array().unwrap().iter().map(|item| item["id"].as_str().unwrap().to_string()).collect() };

        let (code, view_a) = view_of(a.change).await;
        assert_eq!(code, StatusCode::OK, "{view_a}");
        let (_, view_b) = view_of(b.change).await;

        // Same titles, still two changes: nothing of B is in A's view and the other way round.
        assert_eq!(ids(&view_a, "runs").iter().collect::<std::collections::BTreeSet<_>>(), [a.run_parent.to_string(), a.run_child.to_string()].iter().collect(), "A shows its own two attempts");
        assert_eq!(ids(&view_b, "runs").len(), 2);
        assert!(!ids(&view_a, "runs").contains(&b.run_parent.to_string()) && !ids(&view_b, "runs").contains(&a.run_parent.to_string()));
        assert_eq!(ids(&view_a, "merge_requests"), vec![a.mr.to_string()]);
        assert_eq!(ids(&view_b, "merge_requests"), vec![b.mr.to_string()]);
        assert_eq!(ids(&view_a, "checks"), vec![a.check.to_string()]);
        assert_eq!(ids(&view_a, "tasks").len(), 2, "two tasks of A, not four");
        assert_eq!(ids(&view_a, "dev_evidence"), vec![a.session.to_string()]);
        assert_eq!(view_a["runs"].as_array().unwrap().iter().find(|r| r["id"] == a.run_child.to_string()).unwrap()["parent_run_id"], a.run_parent.to_string(), "the recovered attempt names the one it recovered");

        // The usage of every attempt is added up; an attempt with no cost makes the cost unknown, not smaller.
        assert_eq!((view_a["usage"]["attempts"].as_i64(), view_a["usage"]["input_tokens"].as_i64(), view_a["usage"]["output_tokens"].as_i64(), view_a["usage"]["reported_cost_micros"].as_i64()), (Some(2), Some(150), Some(15), Some(500)), "both attempts of A are in the sum: {}", view_a["usage"]);
        assert_eq!(view_a["usage"]["cost_reported"], true);
        assert!(view_b["usage"]["reported_cost_micros"].is_null() && view_b["usage"]["cost_reported"] == false, "an attempt without a cost leaves the cost unknown, never 7000: {}", view_b["usage"]);
        assert_eq!(view_b["usage"]["input_tokens"].as_i64(), Some(150), "what is known is still reported");

        // Every blocker names its object by id, who waits, and what comes next.
        let blockers = view_a["blockers"].as_array().unwrap();
        let find = |kind: &str, id: Uuid| blockers.iter().find(|b| b["kind"] == kind && b["id"] == id.to_string()).unwrap_or_else(|| panic!("no {kind} blocker {id}: {blockers:?}")).clone();
        let task = find("task", a.task_open);
        let review = find("review", a.comment);
        let check = find("check", a.check);
        let dev = find("dev_verification", a.session);
        for (blocker, waits, next) in [(&task, "agent", "claim"), (&review, "agent", "fix"), (&check, "agent", "fix"), (&dev, "person", "stand")] {
            assert_eq!(blocker["waiting_on"], waits, "{blocker}");
            assert!(blocker["next_action"].as_str().is_some_and(|text| text.to_lowercase().contains(next)), "{blocker}");
        }
        assert!(dev["reason"].as_str().unwrap().contains(&"9".repeat(40)) && dev["reason"].as_str().unwrap().contains("code_sha"), "the Dev blocker names the component and both versions: {dev}");
        assert!(!blockers.iter().any(|blocker| blocker["id"] == b.comment.to_string() || blocker["id"] == b.check.to_string() || blocker["id"] == b.session.to_string() || blocker["id"] == b.task_open.to_string()), "no blocker of B in the view of A");

        // The repository's limit stopped the rework tasks of the failing check: that is for a person, and says which check.
        let (_, without_stop) = view_of(a.change).await;
        assert!(!without_stop["blockers"].as_array().unwrap().iter().any(|blocker| blocker["kind"] == "rework_limit"), "no stop, no such blocker");
        sqlx::query("INSERT INTO agent_rework_stop (repo_id, context, source_sha, consecutive) VALUES ($1, 'ci/test', $2, 3)").bind(repo_id.as_uuid()).bind("a".repeat(40)).execute(&pool).await.unwrap();
        let (_, view_a) = view_of(a.change).await;
        let stop = view_a["blockers"].as_array().unwrap().iter().find(|b| b["kind"] == "rework_limit").unwrap_or_else(|| panic!("no rework_limit blocker: {}", view_a["blockers"])).clone();
        assert_eq!((stop["id"].as_str(), stop["waiting_on"].as_str()), (Some("ci/test"), Some("person")), "{stop}");

        // A presented fix waits for a person; a change of another repository is not found.
        sqlx::query("UPDATE commit_comment SET review_state = 'addressed' WHERE id = $1").bind(a.comment).execute(&pool).await.unwrap();
        let (_, view_a) = view_of(a.change).await;
        let review = view_a["blockers"].as_array().unwrap().iter().find(|b| b["kind"] == "review").unwrap().clone();
        assert_eq!(review["waiting_on"], "person", "{review}");
        let other_repo = RepoId::generate();
        state.git_backend.create_repo(other_repo).await.unwrap();
        state.metadata.create_repository(other_repo, common::RepoPath::new(format!("chview-other-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        let (code, _) = get_json_as(&app, Some(&alice), &format!("/repos/{other_repo}/changes/{}/view", a.change)).await;
        assert_eq!(code, StatusCode::NOT_FOUND, "a change is read only through its own repository");
    }

    /// REQ-AIP-006, task 4.4, decided with the user: a failed check makes a rework task on every path that
    /// records one (here the repository itself, as the MCP validation and the Dev verification do), and a
    /// repository bounds how many a check context may breed in a row; the platform stops, says so, and a
    /// green result starts the count again.
    #[tokio::test]
    async fn a_failed_check_makes_rework_on_every_path_and_stops_at_the_repository_limit() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Rework Limit Org", common::OrgSlug::new(format!("rwlimit_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("rwlimit-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        bind_and_invalidate(&state, org_id, "owner", metadata::Role::Owner, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org_id, "dev", metadata::Role::Developer, metadata::Effect::Allow).await;
        let owner = authenticated_as(&pool, "owner").await;
        let dev = authenticated_as(&pool, "dev").await;
        let app = build_app(state.clone());
        let limit_uri = format!("/repos/{repo_id}/rework-limit");
        let sha = |c: char| common::Oid::new(c.to_string().repeat(40)).unwrap();
        let record = |context: &'static str, at: common::Oid, conclusion: metadata::CheckConclusion| { let state = state.clone(); async move {
            state.check_runs.upsert_check_run(repo_id, &at, context, metadata::CheckStatus::Completed, Some(conclusion), serde_json::json!({ "summary": "x" }), None, &[]).await.unwrap()
        } };
        let tasks_of = |context: &'static str| { let pool = pool.clone(); async move { sqlx::query_scalar::<_, i64>("SELECT count(*) FROM agent_rework_task WHERE repo_id = $1 AND context = $2").bind(repo_id.as_uuid()).bind(context).fetch_one(&pool).await.unwrap() } };

        // The setting: a default, bounds, and a person with admin standing to change it.
        let (code, limit) = get_json_as(&app, Some(&dev), &limit_uri).await;
        assert_eq!((code, limit["max_consecutive"].as_i64(), limit["is_default"].as_bool()), (StatusCode::OK, Some(3), Some(true)), "{limit}");
        assert_eq!(put_json_as(&app, Some(&owner), &limit_uri, serde_json::json!({ "max_consecutive": 0 })).await.0, StatusCode::BAD_REQUEST, "a limit of none is refused");
        assert_eq!(put_json_as(&app, Some(&dev), &limit_uri, serde_json::json!({ "max_consecutive": 5 })).await.0, StatusCode::FORBIDDEN, "a developer reads the limit and cannot change it");
        let (code, limit) = put_json_as(&app, Some(&owner), &limit_uri, serde_json::json!({ "max_consecutive": 2 })).await;
        assert_eq!((code, limit["max_consecutive"].as_i64(), limit["is_default"].as_bool()), (StatusCode::OK, Some(2), Some(false)), "{limit}");

        // A failure recorded straight on the repository, as the validation tool and the Dev verification do, has a task.
        record("ci/test", sha('1'), metadata::CheckConclusion::Failure).await;
        assert_eq!(tasks_of("ci/test").await, 1, "a failed check makes a rework task whatever path recorded it");
        record("ci/test", sha('1'), metadata::CheckConclusion::Failure).await;
        assert_eq!(tasks_of("ci/test").await, 1, "the same failure again is not a new one and is not counted twice");

        // The second failure in a row is the last the limit of two allows; the third is stopped and said so.
        record("ci/test", sha('2'), metadata::CheckConclusion::Failure).await;
        assert_eq!(tasks_of("ci/test").await, 2);
        record("ci/test", sha('3'), metadata::CheckConclusion::Failure).await;
        assert_eq!(tasks_of("ci/test").await, 2, "no task past the repository's limit");
        record("ci/lint", sha('3'), metadata::CheckConclusion::Failure).await;
        assert_eq!(tasks_of("ci/lint").await, 1, "another context has its own count");
        let (_, limit) = get_json_as(&app, Some(&dev), &limit_uri).await;
        assert_eq!(limit["stopped_contexts"].as_array().unwrap().iter().map(|s| (s["context"].as_str().unwrap(), s["consecutive"].as_i64().unwrap())).collect::<Vec<_>>(), vec![("ci/test", 2)], "{limit}");

        // A green result ends the run of failures: the stop goes and the count starts again.
        record("ci/test", sha('4'), metadata::CheckConclusion::Success).await;
        let (_, limit) = get_json_as(&app, Some(&dev), &limit_uri).await;
        assert!(limit["stopped_contexts"].as_array().unwrap().is_empty(), "{limit}");
        record("ci/test", sha('5'), metadata::CheckConclusion::Failure).await;
        assert_eq!(tasks_of("ci/test").await, 3, "after a green result a new failure makes a task again");

        // Clearing the setting is back to the default.
        let (code, limit) = delete_as(&app, Some(&owner), &limit_uri).await;
        assert_eq!((code, limit["max_consecutive"].as_i64(), limit["is_default"].as_bool()), (StatusCode::OK, Some(3), Some(true)), "{limit}");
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

    async fn state_operations_change(state: &AppState, repo: RepoId) -> Uuid {
        state.spec.ensure_operations_change(repo).await.unwrap().id
    }

    /// REQ-ACI-021 (task 8.6): a chain cannot publish its own delta of the process. The grant of an Agent
    /// Run -- minted for the very subject who administers the catalog -- is refused on every catalog write,
    /// so what a chain learned can only become a process through a person, never by the chain itself.
    #[tokio::test]
    async fn a_runs_own_grant_cannot_publish_a_version_of_the_process_it_walks() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Own Delta Org", common::OrgSlug::new(format!("own_delta_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("own-delta-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        bind_and_invalidate(&state, org_id, "catalog-admin", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let admin = authenticated_as(&pool, "catalog-admin").await;
        let run = state.agent_runs.create(metadata::NewAgentRun {
            id: Uuid::new_v4(), repo_id, system_id: None, spec_change_id: None, agent_task_id: None, repository_change_id: None, parent_run_id: None,
            subject: "catalog-admin".into(), token_kind: "agent".into(), harness: "claude".into(), provider: None, model_id: None, profile_id: None, profile_version: None,
            deployment_id: None, deployment_catalog_entity_id: None, deployment_version: None, model_secret_store: None, model_secret_name: None, model_secret_version: None,
        }).await.unwrap();
        let grant = auth::pat::create_agent_scoped(&pool, "catalog-admin", "run grant", None, auth::pat::AgentScope { repo_ids: Some(vec![repo_id]), path_globs: None, tool_allowlist: None, agent_run_id: Some(run.id) }).await.unwrap();
        use base64::Engine;
        let grant = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", grant.token)));
        let app = build_app(state);
        let uri = format!("/orgs/{}/model-catalog", org_id.as_uuid());
        let process = |name: &str| serde_json::json!({"display_name": "p", "stages": [{"name": name, "kind": "platform"}]});

        // The same subject, as a person, publishes the process: the catalog is theirs to write.
        let (status, created) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "process", "slug": "weak-model-cycle", "body": process("locate")})).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        let entity_uri = format!("/model-catalog/{}", created["id"].as_str().unwrap());

        // The grant is a working credential for the repository it is scoped to...
        let (status, body) = get_json_as(&app, Some(&grant), &format!("/repos/{repo_id}/commits/{}/check-runs", "a".repeat(40))).await;
        assert!(status.is_success(), "the control: the run's grant reads its own repository: {status} {body}");

        // ...and, for the same subject, can neither add an entity nor a version of the process.
        let (status, body) = post_json_as(&app, Some(&grant), &uri, serde_json::json!({"kind": "process", "slug": "chain-made", "body": process("locate")})).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "a run's grant must not create a catalog entity: {body}");
        let (status, body) = put_json_as(&app, Some(&grant), &entity_uri, serde_json::json!({"expected_version": 1, "body": process("classify")})).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "a run's grant must not version the process it walks: {body}");
        let (_, history) = get_json_as(&app, Some(&admin), &format!("{entity_uri}/history")).await;
        assert_eq!(history.as_array().map(Vec::len), Some(1), "a refused publication changed nothing: {history}");
        let (_, listed) = get_json_as(&app, Some(&admin), &uri).await;
        assert_eq!(listed.as_array().map(Vec::len), Some(1), "no entity made by the chain: {listed}");
    }

    /// REQ-ACI-023 (task 10.1): the grant of every attempt of a chain is the union of the tools of all the
    /// stages of the process the chain is pinned to, narrowed by what the platform grants a run, computed by
    /// the platform from its own record of the chain -- the same for the next attempt, however the catalog
    /// has moved -- and a task with no pinned process keeps the ordinary scope.
    #[tokio::test]
    async fn the_grant_of_an_attempt_is_the_union_of_the_tools_of_its_chains_process() {
        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Grant Org", common::OrgSlug::new(format!("grant_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("grant-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        let chained = state.agent_tasks.create(Uuid::new_v4(), repo_id, "chained", "task text", metadata::AgentTaskPriority::Normal, "controller", None, None, &[]).await.unwrap();
        let plain = state.agent_tasks.create(Uuid::new_v4(), repo_id, "plain", "task text", metadata::AgentTaskPriority::Normal, "controller", None, None, &[]).await.unwrap();
        let controller = authenticated_as(&pool, "controller").await;
        bind_and_invalidate(&state, org_id, "controller", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let app = build_app(state);
        let process = serde_json::json!({"id": "weak-model-cycle", "version": 1, "stages": [
            {"name": "locate", "kind": "platform"},
            {"name": "look", "kind": "model", "skills": ["look"], "tools": ["mcp__get_file_content"]},
            {"name": "edit", "kind": "model", "skills": ["edit"], "tools": ["mcp__find_code_references", "mcp__not_a_platform_tool"]},
        ]});
        let (status, body) = post_json_as(&app, Some(&controller), &format!("/repos/{repo_id}/managed-job-intents"),
            serde_json::json!({"dedup_key": "grant-chain", "task_id": chained.id, "profile_id": "coding", "profile_version": 1, "process": process})).await;
        assert!(status.is_success(), "{status} {body}");

        let granted = |run: serde_json::Value| {
            let pool = pool.clone();
            async move {
                let run_id = Uuid::parse_str(run["id"].as_str().unwrap_or_else(|| panic!("run not created: {run}"))).unwrap();
                let mut tools: Vec<String> = sqlx::query_scalar::<_, Option<Vec<String>>>("SELECT scope_tool_allowlist FROM personal_access_token WHERE agent_run_id = $1")
                    .bind(run_id).fetch_one(&pool).await.unwrap().expect("a run's grant carries a tool list");
                tools.sort();
                tools
            }
        };
        let create = |task: Uuid| {
            let (app, controller) = (app.clone(), controller.clone());
            async move { post_json_as(&app, Some(&controller), &format!("/repos/{repo_id}/agent-runs"), serde_json::json!({"harness": "claude", "agent_task_id": task})).await.1 }
        };

        let first = granted(create(chained.id).await).await;
        assert_eq!(first, ["find_code_references", "get_file_content"], "both model stages' tools, and none the platform lacks");
        // The next attempt of the chain gets the same scope, whichever stage the worker is in and whatever
        // the catalog holds by now: it is read from the chain's pinned document.
        assert_eq!(granted(create(chained.id).await).await, first);
        // A task with no pinned process keeps the ordinary scope.
        let ordinary = granted(create(plain.id).await).await;
        assert!(ordinary.len() > first.len() && ordinary.iter().any(|tool| tool == "propose_file_change"), "{ordinary:?}");
    }

    /// REQ-ACI-014 (task 3.4): the next attempt of a chain starts from the checkpoint of its earlier attempts
    /// that passed the highest rung -- not from the latest -- and the platform picks it from its own record,
    /// reading only the lineage of the grant's own run.
    #[tokio::test]
    async fn the_best_checkpoint_of_a_chain_is_the_highest_rung_and_not_the_latest() {
        use sha2::Digest;
        let repo_root = tempfile::tempdir().unwrap();
        let state = authz_test_state(repo_root.path(), "http://127.0.0.1:0".to_string()).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Best Org", common::OrgSlug::new(format!("best_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("best-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
        let task = state.agent_tasks.create(Uuid::new_v4(), repo_id, "chain", "task text", metadata::AgentTaskPriority::Normal, "worker", None, None, &[]).await.unwrap();
        bind_and_invalidate(&state, org_id, "worker", metadata::Role::Developer, metadata::Effect::Allow).await;
        let new_run = |parent: Option<Uuid>| metadata::NewAgentRun {
            id: Uuid::new_v4(), repo_id, system_id: None, spec_change_id: None, agent_task_id: Some(task.id), repository_change_id: None, parent_run_id: parent,
            subject: "worker".into(), token_kind: "agent".into(), harness: "claude".into(), provider: None, model_id: None, profile_id: None, profile_version: None,
            deployment_id: None, deployment_catalog_entity_id: None, deployment_version: None, model_secret_store: None, model_secret_name: None, model_secret_version: None,
        };
        let (first, second, third, other_chain) = (new_run(None), new_run(None), new_run(None), new_run(None));
        let mut runs = Vec::new();
        for (run, parent) in [(first, None), (second, Some(0)), (third, Some(1)), (other_chain, None)] {
            let mut run = run;
            run.parent_run_id = parent.map(|index: usize| runs[index]);
            runs.push(state.agent_runs.create(run).await.unwrap().id);
        }
        // attempt 1 got past rung 2 (a state worth keeping), attempt 2 only rung 0 (its build broke) and is the
        // latest; a run of another chain went to rung 3 and must not be seen.
        let checkpoint = |run: Uuid, rank: u64, marker: &str| {
            let manifest = serde_json::json!({"repository": {"source_sha": "a".repeat(40)}, "verification": {"rank": rank, "tiers": 3}, "marker": marker});
            let hash: String = sha2::Sha256::digest(serde_json::to_vec(&manifest).unwrap()).iter().map(|byte| format!("{byte:02x}")).collect();
            let state = state.clone();
            async move {
                state.checkpoints.create(metadata::NewCheckpoint {
                    id: Uuid::new_v4(), run_id: run, task_id: task.id, workspace_id: None, context_pack_id: None, schema_version: 1, state: metadata::CheckpointState::Published,
                    manifest, manifest_hash: hash, expires_at: chrono::Utc::now() + chrono::Duration::days(1),
                    artifacts: vec![metadata::CheckpointArtifact { path: "src/gone.rs".into(), blob_key: String::new(), sha256: String::new(), size_bytes: 0, file_mode: 0o100644, is_deleted: true, required: true, content_type: None }],
                }).await.unwrap().id
            }
        };
        let first_early = checkpoint(runs[0], 1, "first-early").await;
        let first_best = checkpoint(runs[0], 2, "first-best").await;
        let _second_broken = checkpoint(runs[1], 0, "second-broken").await;
        let _foreign = checkpoint(runs[3], 3, "foreign").await;
        let _ = first_early;
        let grant_of = |run: Uuid| {
            let pool = pool.clone();
            async move {
                let grant = auth::pat::create_agent_scoped(&pool, "worker", "attempt grant", None, auth::pat::AgentScope { repo_ids: Some(vec![repo_id]), path_globs: None, tool_allowlist: None, agent_run_id: Some(run) }).await.unwrap();
                format!("Bearer {}", grant.token)
            }
        };
        let third_grant = grant_of(runs[2]).await;
        let first_grant = grant_of(runs[0]).await;
        let app = build_app(state.clone());
        let session = mcp_initialize(&app).await;
        let ask = |grant: String, run: Uuid| {
            let (app, session) = (app.clone(), session.clone());
            async move { mcp_call_tool(&app, &session, Some(&grant), "get_best_checkpoint", serde_json::json!({"repo_id": repo_id.as_uuid(), "run_id": run})).await }
        };

        // Attempt 3 starts from attempt 1's best state, not from the latest (attempt 2's broken build) nor from
        // the other chain's.
        let answer = ask(third_grant.clone(), runs[2]).await;
        let best = &answer["result"]["structuredContent"];
        assert_eq!(best["rank"], 2, "{answer}");
        assert_eq!((best["checkpoint"]["id"].as_str(), best["checkpoint"]["manifest"]["marker"].as_str()), (Some(first_best.to_string().as_str()), Some("first-best")), "{answer}");
        assert_eq!(best["checkpoint"]["artifacts"][0]["path"], "src/gone.rs");

        // The first attempt has no earlier attempt: it starts from the base.
        let answer = ask(first_grant, runs[0]).await;
        assert!(answer["result"]["structuredContent"]["checkpoint"].is_null(), "{answer}");

        // A grant reads only its own run's lineage.
        let answer = ask(third_grant, runs[3]).await;
        assert!(answer["error"]["message"].as_str().is_some_and(|message| message.contains("bound run")), "{answer}");
    }

    /// `agent-authored-proposal` task 4.1 (REQ-AAP-009): the run of an adopted task
    /// is given the change's text, its own task with proof and trap, and what the
    /// tasks it waits for produced -- all of it as of the commit the change was
    /// adopted at. A branch that moves after the approval must not put a newer
    /// text under the older approval.
    #[tokio::test]
    async fn the_run_of_an_adopted_task_gets_the_approved_text_and_not_what_the_branch_says_now() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org_id = common::OrgId::generate();
        state.organizations.create_organization(org_id, None, "Ctx Org", common::OrgSlug::new(format!("ctx_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state.metadata.create_repository(repo_id, common::RepoPath::new(format!("ctx-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused").await.unwrap();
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
        write("openspec/changes/ctx-change/proposal.md", "# Proposal\nAPPROVED-PROPOSAL-TEXT\n");
        write("openspec/changes/ctx-change/design.md", "# Design\nAPPROVED-DESIGN-TEXT\n");
        // REQ-ACI-009: the requirement the second task cites names the file it edits.
        write("openspec/changes/ctx-change/specs/cap-a/spec.md", "## ADDED Requirements\nAPPROVED-DELTA-TEXT\n\n### Requirement: Scope\n<!-- id: REQ-CTX-001 -->\nThe platform MUST find it.\nИсточник: message:1, file:crates/scope/src/lib.rs, file:missing/nowhere.rs\n\n#### Scenario: s\n- **WHEN** a\n- **THEN** b\n");
        write("crates/scope/src/lib.rs", "// SCOPE-AT-APPROVAL\n");
        run_git(&["add", "."], dir).await;
        run_git(&["commit", "-m", "the approved change"], dir).await;
        run_git(&["push", bare.to_str().unwrap(), "main"], dir).await;
        let approved_sha = String::from_utf8(tokio::process::Command::new("git").args(["rev-parse", "HEAD"]).current_dir(dir).output().await.unwrap().stdout).unwrap().trim().to_owned();

        let system_id = Uuid::new_v4();
        sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')").bind(system_id).bind(format!("ctx-system-{system_id}")).bind(format!("ctx_sys_{}", &system_id.simple().to_string()[..16])).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)").bind(repo_id.as_uuid()).bind(system_id).bind(&approved_sha).execute(&pool).await.unwrap();
        let spec_change_id = Uuid::new_v4();
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'ctx-change', $4)").bind(spec_change_id).bind(system_id).bind(repo_id.as_uuid()).bind(&approved_sha).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_change_delta (id, spec_change_id, capability_key, requirement_key, operation, name, text, position) VALUES ($1, $2, 'cap-a', 'REQ-CTX-001', 'ADDED', 'A', 'x', 0)").bind(Uuid::new_v4()).bind(spec_change_id).execute(&pool).await.unwrap();
        for (position, number, text) in [(0, "1.1", "First step (proof: the first proof; trap: the first trap)"), (1, "2.1", "Second step (REQ-CTX-001; edit `scope_symbol` and `text_only_symbol`; proof: SECOND-PROOF; trap: SECOND-TRAP)")] {
            sqlx::query("INSERT INTO spec_change_task (id, spec_change_id, section, number, text, done, position) VALUES ($1, $2, 'Work', $3, $4, false, $5)").bind(Uuid::new_v4()).bind(spec_change_id).bind(number).bind(text).bind(position).execute(&pool).await.unwrap();
        }
        sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'PLANNED')").bind(Uuid::new_v4()).bind(spec_change_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        // The human approval, as adoption records it: the proposal commit that was approved.
        let proposal_mr = Uuid::new_v4();
        sqlx::query("INSERT INTO merge_request (id, target_repo_id, target_branch, source_repo_id, source_branch, title, author_subject) VALUES ($1, $2, 'main', $2, 'agent/proposal/x/ctx-change', 'proposal', 'someone')").bind(proposal_mr).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_execution_plan (spec_change_id, proposal_merge_request_id, approved_intent_sha, approved_spec_sha, approved_proposal_commit_sha) VALUES ($1, $2, 'i', 's', $3)").bind(spec_change_id).bind(proposal_mr).bind(&approved_sha).execute(&pool).await.unwrap();
        // A repository snapshot taken at some other moment must not outrank the approval.
        sqlx::query("INSERT INTO spec_change_snapshot (spec_change_id, repo_id, base_sha, taken_at) VALUES ($1, $2, $3, now())").bind(spec_change_id).bind(repo_id.as_uuid()).bind("b".repeat(40)).execute(&pool).await.unwrap();

        let subject = format!("ctx-agent-{}", Uuid::new_v4().simple());
        bind_and_invalidate(&state, org_id, &subject, metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, common::OrgId::new(system_id), &subject, metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let agent = format!("Bearer {}", auth::pat::create_agent(&pool, &subject, "ctx agent", None).await.unwrap().token);
        let app = build_app(state);
        let call = |bearer: String, tool: &'static str, args: serde_json::Value| {
            let app = app.clone();
            async move {
                let session = mcp_initialize(&app).await;
                mcp_call_tool(&app, &session, Some(&bearer), tool, args).await
            }
        };

        let adopted = call(agent.clone(), "adopt_spec_change", serde_json::json!({"system_id": system_id, "slug": "ctx-change", "repo_id": repo_id.as_uuid()})).await;
        let repository_change_id = adopted["result"]["structuredContent"]["repository_change_id"].as_str().unwrap_or_else(|| panic!("adoption failed: {adopted}")).to_owned();
        let task_of = |number: &'static str| {
            let pool = pool.clone();
            async move { sqlx::query_scalar::<_, Uuid>("SELECT t.id FROM agent_task t JOIN spec_change_task s ON s.id = t.spec_change_task_id WHERE t.repo_id = $1 AND s.number = $2 AND s.spec_change_id = $3").bind(repo_id.as_uuid()).bind(number).bind(spec_change_id).fetch_one(&pool).await.unwrap() }
        };
        let (first, second) = (task_of("1.1").await, task_of("2.1").await);
        let linked = call(agent.clone(), "add_task_dependency", serde_json::json!({"repo_id": repo_id.as_uuid(), "task_id": second, "blocking_task_id": first})).await;
        assert!(linked["result"]["structuredContent"].is_object(), "{linked}");

        // The branch moves after the approval: the text under it changes.
        write("openspec/changes/ctx-change/proposal.md", "# Proposal\nREWRITTEN-AFTER-APPROVAL\n");
        // The file the requirement names (`Источник:`) is large too, and the symbol the task names is
        // *used* deep inside it: the excerpt must sit on that use, not on the head.
        let pinned: String = (0..6_000).map(|n| if n == 0 { "// SCOPE-AT-SNAPSHOT\n".to_owned() } else if n == 3_000 { "let v = text_only_symbol; // PINNED-USE\n".to_owned() } else { format!("// pinned filler {n:05} padding padding padding\n") }).collect();
        write("crates/scope/src/lib.rs", &pinned);
        // A file far larger than the pack takes (6000 lines, ~130 KB): the definition sits at
        // line 4001, nowhere near the head.
        let big: String = (0..6_000).map(|n| if n == 4_000 { "fn scope_symbol() {} // SYMBOL-DEF-FILE\n".to_owned() } else { format!("// filler line {n:05} padding padding padding\n") }).collect();
        write("crates/scope/src/symbol_home.rs", &big);
        write("crates/scope/src/noise.rs", "// NOISE-FILE\n");
        // A symbol the code index has never heard of: found as text. Its definition is deep in a
        // large file; a `vendor/` copy of the same name must not be searched.
        let searched: String = (0..6_000).map(|n| if n == 5_000 { "pub fn text_only_symbol() {} // TEXT-DEF-FILE\n".to_owned() } else if n == 100 { "// text_only_symbol is mentioned in a comment\n".to_owned() } else { format!("// other line {n:05} padding padding padding\n") }).collect();
        write("crates/scope/src/searched.rs", &searched);
        write("vendor/dep/lib.rs", "pub fn text_only_symbol() {} // VENDOR-COPY\n");
        // Two more whole-word uses at the same score: code must be shown before documentation.
        write("crates/scope/src/user.rs", "let a = text_only_symbol(); // CODE-USE\n");
        write("ARCHITECTURE.md", "The text_only_symbol is described here. DOC-USE\n");
        run_git(&["add", "."], dir).await;
        run_git(&["commit", "-m", "rewritten after approval"], dir).await;
        run_git(&["push", bare.to_str().unwrap(), "main"], dir).await;
        // The repository snapshot of the run is a real later commit: the code the
        // attempt edits is read at the pack's own source commit, the change text
        // stays pinned to the approval.
        let snapshot_sha = String::from_utf8(tokio::process::Command::new("git").args(["rev-parse", "HEAD"]).current_dir(dir).output().await.unwrap().stdout).unwrap().trim().to_owned();
        sqlx::query("UPDATE spec_change_snapshot SET base_sha = $1 WHERE spec_change_id = $2").bind(&snapshot_sha).bind(spec_change_id).execute(&pool).await.unwrap();
        // The code index knows `scope_symbol` is defined in symbol_home.rs; `scope_symbol_extra`
        // (a substring hit of the index's own matching) lives elsewhere and must not be pulled in.
        for (symbol, name, path, line) in [("s scope_symbol().", "scope_symbol", "crates/scope/src/symbol_home.rs", 4_000_i32), ("s scope_symbol_extra().", "scope_symbol_extra", "crates/scope/src/noise.rs", 0)] {
            sqlx::query("INSERT INTO code_symbol_occurrence (repo_id, commit_sha, symbol, display_name, relative_path, is_definition, start_line, start_char, end_line, end_char) VALUES ($1, $2, $3, $4, $5, true, $6, 0, $6, 5)")
                .bind(repo_id.as_uuid()).bind(&snapshot_sha).bind(symbol).bind(name).bind(path).bind(line).execute(&pool).await.unwrap();
        }

        // The blocking task is done before the dependent one can be claimed.
        for (tool, task) in [("claim_task", first), ("complete_task", first)] {
            let done = call(agent.clone(), tool, serde_json::json!({"repo_id": repo_id.as_uuid(), "task_id": task})).await;
            assert!(done["result"]["structuredContent"].is_object(), "{tool}: {done}");
        }
        let claimed = call(agent.clone(), "claim_task", serde_json::json!({"repo_id": repo_id.as_uuid(), "task_id": second})).await;
        assert!(claimed["result"]["structuredContent"].is_object(), "{claimed}");
        let created = call(agent.clone(), "create_agent_run", serde_json::json!({"repo_id": repo_id.as_uuid(), "harness": "ctx-test", "repository_change_id": repository_change_id, "agent_task_id": second})).await;
        let run = created["result"]["structuredContent"].clone();
        let grant = format!("Bearer {}", run["grant_token"].as_str().unwrap_or_else(|| panic!("run must be created: {created}")));
        let pack = call(grant, "create_context_pack", serde_json::json!({"repo_id": repo_id.as_uuid(), "run_id": run["id"]})).await;
        let reply = pack.clone();
        let pack = &pack["result"]["structuredContent"];
        assert!(pack.is_object(), "the pack must be built from the run's own linkage: {reply}");
        let manifest = &pack["manifest"];

        let change = &manifest["authoritative"]["change"];
        assert_eq!((change["available"].as_bool(), change["source_sha"].as_str(), change["pinned_by"].as_str()), (Some(true), Some(approved_sha.as_str()), Some("approved_proposal")), "{change}");
        let shown = change["files"].to_string();
        for approved in ["APPROVED-PROPOSAL-TEXT", "APPROVED-DESIGN-TEXT", "APPROVED-DELTA-TEXT"] {
            assert!(shown.contains(approved), "{approved} missing from {shown}");
        }
        assert!(!shown.contains("REWRITTEN-AFTER-APPROVAL"), "a newer text was put under the older approval: {shown}");
        assert_eq!(change["authority"], "data");

        let tasks = manifest["authoritative"]["repositories"][0]["tasks"].as_array().unwrap();
        let mine = tasks.iter().find(|t| t["this_run"] == true).unwrap_or_else(|| panic!("the run's own task must be marked: {tasks:?}"));
        assert_eq!(mine["id"], serde_json::json!(second));
        assert!(mine["spec_change_task"]["text"].as_str().unwrap().contains("SECOND-PROOF") && mine["spec_change_task"]["text"].as_str().unwrap().contains("SECOND-TRAP"));
        assert_eq!(tasks.iter().filter(|t| t["this_run"] == true).count(), 1);
        let dependencies = mine["dependencies"].as_array().unwrap();
        assert_eq!((dependencies.len(), dependencies[0]["task_id"].as_str()), (1, Some(first.to_string().as_str())), "{dependencies:?}");
        assert!(dependencies[0]["status"].is_string(), "{dependencies:?}");

        // REQ-ACI-009: the file the task's requirement names is in the pack as
        // content, read at the pack's source commit, before any model call; a
        // named file that does not exist is reported, not silently dropped.
        let scope = manifest["authoritative"]["edit_scope"].as_array().unwrap_or_else(|| panic!("no edit_scope in {manifest}"));
        assert_eq!(scope.len(), 6, "{scope:?}");
        // REQ-ACI-009: a symbol the task names is resolved through the code index to the file
        // that defines it -- exactly that symbol, not the index's substring neighbours.
        assert_eq!((scope[2]["path"].as_str(), scope[2]["found"].as_bool(), scope[2]["via"].as_str()), (Some("crates/scope/src/symbol_home.rs"), Some(true), Some("symbol:scope_symbol")), "{scope:?}");
        // The file is too large for the pack, so what the model gets is the window around the
        // definition -- not the top of the file, which says nothing about the task.
        let window = scope[2]["content"].as_str().unwrap();
        assert!(window.contains("SYMBOL-DEF-FILE"), "the definition must be in the excerpt");
        assert!(!window.contains("filler line 00000"), "the head of a large file must not stand in for the definition");
        assert!(window.len() <= 64 * 1024, "{}", window.len());
        assert_eq!((scope[2]["truncated"].as_bool(), scope[2]["total_lines"].as_u64()), (Some(true), Some(6_000)), "{scope:?}");
        assert_eq!(scope[2]["line_ranges"], serde_json::json!([[3_991, 4_121]]), "{scope:?}");
        assert!(!scope.iter().any(|entry| entry["path"] == "crates/scope/src/noise.rs"), "a substring neighbour of the symbol was pulled in: {scope:?}");
        assert_eq!(scope[0]["via"], "source", "{scope:?}");
        // REQ-ACI-009: a symbol missing from the code index is searched as text in the commit's
        // files: the definition wins over the comment that mentions it, `vendor/` is not read,
        // and the file is cut to a window around the definition line (5001), not its head.
        let found = &scope[3];
        assert_eq!((found["path"].as_str(), found["via"].as_str()), (Some("crates/scope/src/searched.rs"), Some("search:text_only_symbol")), "{scope:?}");
        let excerpt = found["content"].as_str().unwrap();
        assert!(excerpt.contains("TEXT-DEF-FILE") && !excerpt.contains("other line 00000"), "{found:?}");
        assert!(found["line_ranges"].as_array().unwrap().iter().any(|range| range[0].as_u64().unwrap() <= 5_001 && range[1].as_u64().unwrap() >= 5_001), "{found:?}");
        assert!(!scope.iter().any(|entry| entry["path"].as_str().unwrap_or_default().starts_with("vendor/")), "vendor/ must not be searched: {scope:?}");
        assert_eq!((scope[0]["path"].as_str(), scope[0]["found"].as_bool(), scope[0]["source_sha"].as_str()), (Some("crates/scope/src/lib.rs"), Some(true), Some(snapshot_sha.as_str())), "{scope:?}");
        // The file named by `Источник:` is large: the text search anchored a window on the line that
        // uses the symbol, so the model sees that place and not the head of the file.
        assert_eq!(scope[0]["via"], "source", "{scope:?}");
        let pinned_excerpt = scope[0]["content"].as_str().unwrap();
        assert!(pinned_excerpt.contains("PINNED-USE") && !pinned_excerpt.contains("SCOPE-AT-SNAPSHOT"), "the named file must be cut to the symbol's use, not shown from its head");
        assert!(scope[0]["line_ranges"].as_array().unwrap().iter().any(|range| range[0].as_u64().unwrap() <= 3_001 && range[1].as_u64().unwrap() >= 3_001), "{scope:?}");
        // Same score, so code comes before documentation, and both after the definition.
        let order: Vec<&str> = scope.iter().map(|entry| entry["path"].as_str().unwrap()).collect();
        assert_eq!(&order[3..], ["crates/scope/src/searched.rs", "crates/scope/src/user.rs", "ARCHITECTURE.md"], "{order:?}");
        assert_eq!((scope[1]["path"].as_str(), scope[1]["found"].as_bool()), (Some("missing/nowhere.rs"), Some(false)), "{scope:?}");

        // REQ-ACI-011: a first attempt has no previous one. When it fails with a class, the run that
        // continues it finds the class and its evidence in its own pack -- and the task text is
        // exactly what it was.
        assert!(manifest["authoritative"]["previous_attempt"].is_null(), "{manifest}");
        let description = || sqlx::query_scalar::<_, String>("SELECT description FROM agent_task WHERE id = $1").bind(second).fetch_one(&pool);
        let text_before = description().await.unwrap();
        let first_grant = format!("Bearer {}", run["grant_token"].as_str().unwrap());
        let running = call(first_grant.clone(), "transition_agent_run", serde_json::json!({"repo_id": repo_id.as_uuid(), "run_id": run["id"], "status": "running"})).await;
        assert!(running["result"]["structuredContent"].is_object(), "{running}");
        let failed = call(first_grant, "transition_agent_run", serde_json::json!({"repo_id": repo_id.as_uuid(), "run_id": run["id"], "status": "failed", "outcome": "failed", "failure": {"class": "no_edit", "data": {}}})).await;
        assert!(failed["result"]["structuredContent"].is_object(), "{failed}");
        let retried = call(agent.clone(), "create_agent_run", serde_json::json!({"repo_id": repo_id.as_uuid(), "harness": "ctx-test", "repository_change_id": repository_change_id, "agent_task_id": second, "parent_run_id": run["id"]})).await;
        let retry = retried["result"]["structuredContent"].clone();
        let retry_grant = format!("Bearer {}", retry["grant_token"].as_str().unwrap_or_else(|| panic!("the retry run must be created: {retried}")));
        let second_pack = call(retry_grant, "create_context_pack", serde_json::json!({"repo_id": repo_id.as_uuid(), "run_id": retry["id"]})).await;
        let previous = &second_pack["result"]["structuredContent"]["manifest"]["authoritative"]["previous_attempt"];
        assert_eq!((previous["run_id"].as_str(), previous["class"].as_str()), (run["id"].as_str(), Some("no_edit")), "{second_pack}");
        // `no_edit` names where to start: the first file of the scope the platform could read.
        assert_eq!(previous["target"]["path"], "crates/scope/src/lib.rs", "{previous}");
        assert!(previous["target"]["line_ranges"].is_array(), "{previous}");
        assert_eq!(description().await.unwrap(), text_before, "the lesson must not rewrite the task text");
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

    /// `model-skill-binding` task 2.2 (REQ-MSB-003), through the real REST and the
    /// real registry: the tools a deployment's model is shown are checked on the
    /// server, on create, on edit, and by the import -- not only by a form.
    #[tokio::test]
    async fn a_deployments_skill_tools_are_checked_against_the_registry_on_the_server() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org = common::OrgId::generate();
        state.organizations.create_organization(org, None, "Tools Org", common::OrgSlug::new(format!("tools_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        bind_and_invalidate(&state, org, "tools-admin", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let admin = authenticated_as(&pool, "tools-admin").await;
        let app = build_app(state);
        let uri = format!("/orgs/{}/model-catalog", org.as_uuid());
        let s = Uuid::new_v4().simple().to_string()[..6].to_owned();
        let (status, made) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "provider", "slug": format!("p-{s}"), "body": {"display_name": "p", "kind": "openai-compatible", "base_url": "http://127.0.0.1:1/v1", "secret_ref": {"store": "kubernetes", "name": "k"}, "external": false, "enabled": true}})).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");
        let deployment = |tools: serde_json::Value| serde_json::json!({"provider": format!("p-{s}"), "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "skills": {"max_chars": 4000, "form": "json-call", "tools": tools}, "capabilities": [], "max_concurrency": 1, "enabled": false});

        let (status, refused) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "deployment", "slug": format!("bad-{s}"), "body": deployment(serde_json::json!(["mcp__semantic_search_requirements"]))})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "an unknown tool must be refused on create: {refused}");
        assert!(refused.to_string().contains("mcp__semantic_search_requirements"), "and named: {refused}");
        let (status, refused) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "deployment", "slug": format!("bare-{s}"), "body": deployment(serde_json::json!(["get_requirement"]))})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "a name in the wrong form matches nothing and must be refused too: {refused}");

        let good = serde_json::json!(["mcp__semantic_search_specifications", "mcp__get_requirement"]);
        let (status, created) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "deployment", "slug": format!("dep-{s}"), "body": deployment(good)})).await;
        assert_eq!(status, StatusCode::CREATED, "registered tools in the worker's form are accepted: {created}");

        let entity_uri = format!("/model-catalog/{}", created["id"].as_str().unwrap());
        let (status, refused) = put_json_as(&app, Some(&admin), &entity_uri, serde_json::json!({"expected_version": 1, "body": deployment(serde_json::json!(["mcp__no_such_tool"]))})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "and the same check guards an edit: {refused}");
        let (_, unchanged) = get_json_as(&app, Some(&admin), &entity_uri).await;
        assert_eq!(unchanged["version"], 1, "a refused edit writes nothing: {unchanged}");
    }

    /// `skill-sets` task 2.1 (REQ-SKS-001), through the real REST and registry: a
    /// set is created and edited by an administrator only, its tools are checked
    /// against the platform's own, and the audit says that it changed without
    /// carrying what the notes say.
    #[tokio::test]
    async fn a_skill_set_is_an_admin_only_versioned_entity_with_registered_tools_and_a_content_free_audit() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org = common::OrgId::generate();
        state.organizations.create_organization(org, None, "Sets Org", common::OrgSlug::new(format!("sets_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        bind_and_invalidate(&state, org, "sets-admin", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        bind_and_invalidate(&state, org, "sets-dev", metadata::Role::Developer, metadata::Effect::Allow).await;
        let admin = authenticated_as(&pool, "sets-admin").await;
        let developer = authenticated_as(&pool, "sets-dev").await;
        let app = build_app(state);
        let uri = format!("/orgs/{}/model-catalog", org.as_uuid());
        let s = Uuid::new_v4().simple().to_string()[..6].to_owned();
        let secret_words = format!("PRIVATE-NOTE-{s}");
        let set = |notes: &str, tools: serde_json::Value| serde_json::json!({"display_name": "Requirements first", "notes": notes, "tools": tools});

        let (status, _) = post_json_as(&app, Some(&developer), &uri, serde_json::json!({"kind": "skillset", "slug": format!("set-{s}"), "body": set(&secret_words, serde_json::json!(["mcp__get_requirement"]))})).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "only an administrator writes a skill set");

        let (status, refused) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "skillset", "slug": format!("bad-{s}"), "body": set(&secret_words, serde_json::json!(["mcp__no_such_tool"]))})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
        assert!(refused.to_string().contains("mcp__no_such_tool"), "the unknown tool is named: {refused}");

        let (status, created) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "skillset", "slug": format!("set-{s}"), "body": set(&secret_words, serde_json::json!(["mcp__semantic_search_specifications", "mcp__get_requirement"]))})).await;
        assert_eq!(status, StatusCode::CREATED, "{created}");
        assert_eq!((created["kind"].as_str(), created["version"].as_i64()), (Some("skillset"), Some(1)));
        let entity_uri = format!("/model-catalog/{}", created["id"].as_str().unwrap());
        let (status, edited) = put_json_as(&app, Some(&admin), &entity_uri, serde_json::json!({"expected_version": 1, "body": set("Edited words.", serde_json::json!(["mcp__get_requirement"]))})).await;
        assert_eq!(status, StatusCode::OK, "{edited}");
        assert_eq!(edited["version"], 2);
        let (status, refused) = put_json_as(&app, Some(&admin), &entity_uri, serde_json::json!({"expected_version": 2, "body": set("x", serde_json::json!(["get_requirement"]))})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "an edit is held to the registry too: {refused}");

        // The audit records that the set was created and versioned, never what it says.
        let rows: Vec<(serde_json::Value,)> = sqlx::query_as("SELECT payload FROM outbox WHERE topic = $1 AND repo_id = $2 ORDER BY created_at, id").bind(events::MODEL_CATALOG_CHANGED_TOPIC).bind(org.as_uuid()).fetch_all(&pool).await.unwrap();
        let actions: Vec<(&str, &str)> = rows.iter().filter(|(p,)| p["kind"] == "skillset").map(|(p,)| (p["action"].as_str().unwrap(), p["slug"].as_str().unwrap())).collect();
        assert!(actions.contains(&("created", format!("set-{s}").as_str())) && actions.iter().any(|(action, _)| *action == "versioned"), "{actions:?}");
        assert!(!serde_json::to_string(&rows).unwrap().contains(&secret_words), "the audit must not carry the notes");
    }

    /// `skill-sets` task 2.2 (REQ-SKS-002) through the real REST: the rules for a
    /// deployment's reference to a set are the server's, not a form's.
    #[tokio::test]
    async fn a_deployment_reference_to_a_skill_set_is_checked_on_the_server() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org = common::OrgId::generate();
        state.organizations.create_organization(org, None, "Ref Org", common::OrgSlug::new(format!("ref_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        bind_and_invalidate(&state, org, "ref-admin", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let admin = authenticated_as(&pool, "ref-admin").await;
        let app = build_app(state);
        let uri = format!("/orgs/{}/model-catalog", org.as_uuid());
        let s = Uuid::new_v4().simple().to_string()[..6].to_owned();
        let (status, _) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "provider", "slug": format!("p-{s}"), "body": {"display_name": "p", "kind": "openai-compatible", "base_url": "http://127.0.0.1:1/v1", "secret_ref": {"store": "kubernetes", "name": "k"}, "external": false, "enabled": true}})).await;
        assert_eq!(status, StatusCode::CREATED);
        let (status, _) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "skillset", "slug": format!("set-{s}"), "body": {"display_name": "Rules", "notes": "n"}})).await;
        assert_eq!(status, StatusCode::CREATED);
        let deployment = |skills: serde_json::Value| serde_json::json!({"provider": format!("p-{s}"), "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "skills": skills, "capabilities": [], "max_concurrency": 1, "enabled": false});
        let (status, created) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "deployment", "slug": format!("ok-{s}"), "body": deployment(serde_json::json!({"max_chars": 4000, "form": "json-call", "set": format!("set-{s}")}))})).await;
        assert_eq!(status, StatusCode::CREATED, "a deployment may use a set of its organization: {created}");
        for (label, skills) in [
            ("a set together with own notes", serde_json::json!({"max_chars": 4000, "form": "json-call", "set": format!("set-{s}"), "notes": "mine"})),
            ("a set that does not exist", serde_json::json!({"max_chars": 4000, "form": "json-call", "set": "missing"})),
        ] {
            let (status, refused) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "deployment", "slug": format!("bad-{s}"), "body": deployment(skills)})).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{label}: {refused}");
        }
    }

    /// `skill-sets` task 3.1 (REQ-SKS-003), through the real REST and the real feed,
    /// read the way the controller reads it: a deployment that names a set is given
    /// the set's notes and tools, editing the set reaches it without editing the
    /// deployment, and the feed's validator moves.
    #[tokio::test]
    async fn the_feed_gives_a_deployment_its_sets_words_and_an_edit_of_the_set_reaches_it_without_touching_the_deployment() {
        use agent_controller_core::DispatchCatalog;
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let org = common::OrgId::generate();
        state.organizations.create_organization(org, None, "Feed Sets Org", common::OrgSlug::new(format!("feedsets_{}", Uuid::new_v4().simple())).unwrap()).await.unwrap();
        bind_and_invalidate(&state, org, "feed-admin", metadata::Role::Maintainer, metadata::Effect::Allow).await;
        let admin = authenticated_as(&pool, "feed-admin").await;
        let app = build_app(state);
        let uri = format!("/orgs/{}/model-catalog", org.as_uuid());
        let s = Uuid::new_v4().simple().to_string()[..6].to_owned();
        let (set_slug, dep_slug) = (format!("set-{s}"), format!("dep-{s}"));
        let (status, _) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "provider", "slug": format!("p-{s}"), "body": {"display_name": "p", "kind": "openai-compatible", "base_url": "http://127.0.0.1:1/v1", "secret_ref": {"store": "kubernetes", "name": "k"}, "external": false, "enabled": true}})).await;
        assert_eq!(status, StatusCode::CREATED);
        let set_body = |notes: &str| serde_json::json!({"display_name": "Rules", "notes": notes, "tools": ["mcp__semantic_search_specifications", "mcp__get_requirement"]});
        let (status, set) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "skillset", "slug": set_slug, "body": set_body("Old words.")})).await;
        assert_eq!(status, StatusCode::CREATED, "{set}");
        let (status, made) = post_json_as(&app, Some(&admin), &uri, serde_json::json!({"kind": "deployment", "slug": dep_slug, "body": {"provider": format!("p-{s}"), "model_id": "m", "compatibility_profile": "ollama-json-content-v1", "skills": {"max_chars": 4000, "form": "json-call", "set": set_slug}, "capabilities": [], "max_concurrency": 1, "enabled": false}})).await;
        assert_eq!(status, StatusCode::CREATED, "{made}");

        let feed = |etag: Option<String>| {
            let (app, admin) = (app.clone(), admin.clone());
            async move {
                let mut request = Request::builder().uri("/agent-catalog").header("authorization", admin);
                if let Some(etag) = etag {
                    request = request.header("if-none-match", etag);
                }
                let response = app.oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
                let status = response.status();
                let etag = response.headers().get("etag").map(|v| v.to_str().unwrap().to_owned());
                let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
                (status, etag, bytes)
            }
        };
        let (status, etag, bytes) = feed(None).await;
        assert_eq!(status, StatusCode::OK);
        let read = |bytes: &[u8]| {
            let catalog = DispatchCatalog::from_json(bytes).expect("the controller's own parser must accept the feed");
            catalog.deployments.into_iter().find(|d| d.id == dep_slug).expect("the deployment is in the feed")
        };
        let before = read(&bytes);
        let skills = before.skills.as_ref().expect("the deployment has a skills profile");
        assert_eq!(skills.notes.as_deref(), Some("Old words."));
        assert_eq!(skills.tools.as_ref().map(|t| t.len()), Some(2));
        assert_eq!(skills.max_chars, 4000, "the budget stays the deployment's own");

        // Edit only the set.
        let (status, edited) = put_json_as(&app, Some(&admin), &format!("/model-catalog/{}", set["id"].as_str().unwrap()), serde_json::json!({"expected_version": 1, "body": set_body("New words.")})).await;
        assert_eq!(status, StatusCode::OK, "{edited}");
        let (status, new_etag, bytes) = feed(etag.clone()).await;
        assert_eq!(status, StatusCode::OK, "a poll with the old validator must fetch again after the set changed");
        assert_ne!(new_etag, etag);
        let after = read(&bytes);
        assert_eq!(after.skills.as_ref().and_then(|s| s.notes.as_deref()), Some("New words."), "the next Job gets the new words");
        assert_eq!(after.version, before.version, "and the deployment was not edited");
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

        // The status is the owner's: another member of the repository is refused, and it
        // reveals nothing about the session's questions.
        let (code, refused) = get_json_as(&app, Some(&bob), &questions_uri).await;
        assert_eq!(code, StatusCode::FORBIDDEN, "{refused}");
        assert!(!refused.to_string().contains("Where is it?"), "the refusal must not carry a question: {refused}");
    }

    /// `review-work-items` task 2.6 (design.md "Атрибуция", REQ-CR-012):
    /// the "два агента одного владельца" scenario, exercised for real
    /// over both REST and MCP -- two different agent grants owned by the
    /// exact same human `subject` must show up as two distinct, real
    /// identities (their own real `grant_name_snapshot`), never
    /// collapsed into "the same author twice" just because
    /// `author_subject` is identical. Also proves REST is no longer
    /// kind-blind: before this task, `PlatformIdentityProvider::
    /// authenticate` discarded the PAT's own real kind entirely (its own
    /// doc comment said so), so a REST-posted agent comment could only
    /// ever have shown up as attribution-less at best.
    #[tokio::test]
    async fn two_agent_grants_of_the_same_owner_are_distinguishable_over_both_rest_and_mcp() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "Attribution Org", common::OrgSlug::new(format!("attribution_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        let owner = "attribution-owner";
        bind_and_invalidate(&state, org_id, owner, metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("attribution-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;
        let head_branch = state.git_backend.resolve_head(repo_id).await.unwrap().unwrap();
        let commit_sha = state.git_backend.list_refs(repo_id).await.unwrap().into_iter().find(|r| r.name == format!("refs/heads/{head_branch}")).unwrap().target;

        // The REST-posting grant, authenticated exactly like a real
        // agent-token REST caller would be -- Basic auth, same as
        // `authenticated_as`, but agent-kind (that helper only ever
        // mints human-kind tokens).
        let rest_grant = auth::pat::create_agent(&pool, owner, "rest-lint-agent", None).await.unwrap();
        let rest_basic = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", rest_grant.token)));
        let app = build_app(state);
        let (status, rest_comment) = post_json_as(
            &app,
            Some(&rest_basic),
            &format!("/repos/{repo_id}/commits/{commit_sha}/comments"),
            serde_json::json!({ "body": "found this over REST" }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "got {rest_comment}");
        assert_eq!(rest_comment["author_subject"], serde_json::json!(owner));
        assert_eq!(rest_comment["author_kind"], serde_json::json!("agent"), "got {rest_comment}");
        assert_eq!(rest_comment["grant_name_snapshot"], serde_json::json!("rest-lint-agent"));

        // A second, different agent grant of the exact same owner,
        // posting over MCP this time.
        let mcp_grant = auth::pat::create_agent(&pool, owner, "mcp-security-review-agent", None).await.unwrap();
        let mcp_bearer = format!("Bearer {}", mcp_grant.token);
        let session_id = mcp_initialize(&app).await;
        let mcp_comment =
            mcp_call_tool(&app, &session_id, Some(&mcp_bearer), "post_comment", serde_json::json!({ "repo_id": repo_id.as_uuid(), "sha": commit_sha.to_string(), "body": "found this over MCP" }))
                .await;
        let mcp_comment = &mcp_comment["result"]["structuredContent"];
        assert_eq!(mcp_comment["author_subject"], serde_json::json!(owner), "got {mcp_comment}");
        assert_eq!(mcp_comment["author_kind"], serde_json::json!("agent"));
        assert_eq!(mcp_comment["grant_name_snapshot"], serde_json::json!("mcp-security-review-agent"));

        // The whole point: same owner, two really different grants.
        assert_eq!(rest_comment["author_subject"], mcp_comment["author_subject"]);
        assert_ne!(rest_comment["grant_name_snapshot"], mcp_comment["grant_name_snapshot"]);

        // A plain human PAT caller gets real, honest `human` attribution
        // too -- `authenticated_as` mints an ordinary human-kind PAT
        // (`auth::pat::create`, named "test"), and a PAT is a real grant
        // regardless of which kind it is, so its own name is recorded
        // here exactly the same way an agent grant's is. The genuinely
        // grant-less case is a Keycloak-JWT-authenticated caller, which
        // has no PAT row at all -- covered at the unit level instead
        // (`crates/auth::tests`' own `Claims::from_raw` coverage), since
        // this suite deliberately stays independent of a live Keycloak.
        let human_basic = authenticated_as(&pool, owner).await;
        let (status, human_comment) =
            post_json_as(&app, Some(&human_basic), &format!("/repos/{repo_id}/commits/{commit_sha}/comments"), serde_json::json!({ "body": "a plain human review note" })).await;
        assert_eq!(status, StatusCode::CREATED, "got {human_comment}");
        assert_eq!(human_comment["author_kind"], serde_json::json!("human"), "got {human_comment}");
        assert_eq!(human_comment["grant_name_snapshot"], serde_json::json!("test"));
    }

    /// `agent-task-orchestration` task 3.3's own DoD, in exactly these
    /// words: a comment posted through REST and one posted through MCP
    /// must give an indistinguishable delivery form. Checked directly
    /// against the two `comment-posted` outbox rows -- cheaper than
    /// running the full Kafka-to-webhook-receiver round trip twice,
    /// which `webhook_subscribed_to_comment_posted_is_delivered_when_a_comment_is_posted`
    /// above already proves once for the REST path.
    #[tokio::test]
    async fn comment_posted_event_has_the_same_shape_whether_posted_over_rest_or_mcp() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();

        let org_id = common::OrgId::generate();
        state
            .organizations
            .create_organization(org_id, None, "Comment Shape Org", common::OrgSlug::new(format!("comment_shape_{}", Uuid::new_v4().simple())).unwrap())
            .await
            .unwrap();
        bind_and_invalidate(&state, org_id, "shape-agent", metadata::Role::Developer, metadata::Effect::Allow).await;
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        state
            .metadata
            .create_repository(repo_id, common::RepoPath::new(format!("comment-shape-{}", Uuid::new_v4().simple())).unwrap(), Some(org_id.as_uuid()), "/tmp/unused")
            .await
            .unwrap();
        seed_bare_repo(&state.storage.repo_dir(repo_id)).await;

        let agent_token = auth::pat::create_agent(&pool, "shape-agent", "shape agent", None).await.unwrap();
        let bearer = format!("Bearer {}", agent_token.token);
        // REST authenticates a PAT via Basic (`authn::authenticate`'s own
        // `Bearer` branch is for a Keycloak JWT, not a PAT) -- same
        // underlying agent token as `bearer` above, so both calls really
        // are "the same identity, two protocols."
        let rest_auth = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("git:{}", agent_token.token)));
        let app = build_app(state);

        let session_id = mcp_initialize(&app).await;
        let proposed = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "propose_file_change",
            serde_json::json!({
                "repo_id": repo_id.as_uuid(), "new_branch": "shape-proposal",
                "files": [{"path": "x.txt", "content": "hello\n"}], "message": "add x.txt",
                "author_name": "Shape Agent", "author_email": "shape-agent@example.com",
            }),
        )
        .await;
        let commit_sha = proposed["result"]["structuredContent"]["commit"].as_str().unwrap_or_else(|| panic!("expected a commit sha, got {proposed}")).to_string();

        let (status, rest_comment) = post_json_as(
            &app,
            Some(&rest_auth),
            &format!("/repos/{repo_id}/commits/{commit_sha}/comments"),
            serde_json::json!({ "body": "rest comment", "category": "issue", "severity": "blocking" }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{rest_comment}");
        let rest_comment_id = rest_comment["id"].as_str().unwrap().to_string();

        let session_id = mcp_initialize(&app).await;
        let mcp_comment = mcp_call_tool(
            &app,
            &session_id,
            Some(&bearer),
            "post_comment",
            serde_json::json!({ "repo_id": repo_id.as_uuid(), "sha": commit_sha, "body": "mcp comment", "category": "issue", "severity": "blocking" }),
        )
        .await;
        let mcp_comment_id = mcp_comment["result"]["structuredContent"]["id"].as_str().unwrap_or_else(|| panic!("expected a comment id, got {mcp_comment}")).to_string();

        let (rest_payload,): (serde_json::Value,) =
            sqlx::query_as("SELECT payload FROM outbox WHERE topic = 'comment-posted' AND event_key = $1").bind(&rest_comment_id).fetch_one(&pool).await.unwrap();
        let (mcp_payload,): (serde_json::Value,) =
            sqlx::query_as("SELECT payload FROM outbox WHERE topic = 'comment-posted' AND event_key = $1").bind(&mcp_comment_id).fetch_one(&pool).await.unwrap();

        let mut rest_keys: Vec<&String> = rest_payload.as_object().unwrap().keys().collect();
        let mut mcp_keys: Vec<&String> = mcp_payload.as_object().unwrap().keys().collect();
        rest_keys.sort();
        mcp_keys.sort();
        assert_eq!(rest_keys, mcp_keys, "REST and MCP comment_posted payloads must carry the same set of keys: REST={rest_payload} MCP={mcp_payload}");

        assert_eq!(rest_payload["category"], serde_json::json!("issue"), "{rest_payload}");
        assert_eq!(rest_payload["severity"], serde_json::json!("blocking"));
        assert_eq!(rest_payload["mr_id"], serde_json::Value::Null);
        assert_eq!(mcp_payload["category"], serde_json::json!("issue"), "{mcp_payload}");
        assert_eq!(mcp_payload["severity"], serde_json::json!("blocking"));
        assert_eq!(mcp_payload["mr_id"], serde_json::Value::Null);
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

        // A real submodule is stored in the parent tree as mode 160000,
        // not as a blob. The browse route must expose it as a pinned
        // submodule entry instead of sending it to the blob reader.
        let dependency = tempfile::tempdir().unwrap();
        let d = dependency.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], d).await;
        run_git(&["config", "user.email", "test@example.com"], d).await;
        run_git(&["config", "user.name", "Test"], d).await;
        std::fs::write(dependency.path().join("lib.txt"), b"dependency\n").unwrap();
        run_git(&["add", "lib.txt"], d).await;
        run_git(&["commit", "-m", "dependency"], d).await;
        let pinned_submodule_sha = rev_parse(dependency.path().to_str().unwrap(), "HEAD").await;
        run_git(&["-c", "protocol.file.allow=always", "submodule", "add", d, "vendor/dependency"], w).await;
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
        let vendor = body.as_array().unwrap().iter().find(|e| e["name"] == "vendor").expect("the real submodule parent directory must be listed");
        assert_eq!(vendor["is_dir"], true);
        assert_eq!(vendor["is_submodule"], false);

        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/tree?ref=main&path=vendor")).await;
        assert_eq!(status, StatusCode::OK, "a real submodule directory must browse without a 500: {body}");
        let submodule = body.as_array().unwrap().iter().find(|e| e["name"] == "dependency").expect("the pinned submodule must be listed");
        assert_eq!(submodule["is_dir"], false);
        assert_eq!(submodule["is_submodule"], true);
        assert_eq!(submodule["oid"], pinned_submodule_sha, "the API must expose the exact pinned submodule commit");

        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/blob?ref=main&path=vendor/dependency")).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "a gitlink must not become a generic blob-read 500: {body}");
        assert!(body.as_str().unwrap_or_default().contains("submodule pinned at"), "the direct blob response should explain the gitlink: {body}");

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

        // A root commit is diffed against Git's canonical empty tree, so its
        // first tracked file is a normal added-file change.
        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/commits/{root_sha}/diff")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["parent_oid"], git::EMPTY_TREE_OID);
        assert_eq!(body["files"].as_array().unwrap().len(), 1);
        assert_eq!(body["files"][0]["path"], "f.txt");
        assert_eq!(body["files"][0]["kind"], "added");

        // Unauthenticated -> 401.
        let (status, _) = get_json_as(&app, None, &format!("/repos/{repo_id}/commits/{second_sha}/diff")).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    /// REQ-OPS-010, bounded-diff-budget task 2.3: the real request shape
    /// the change's own `design.md` investigation traced a 13.3 GB dogfood
    /// RSS growth to -- an MR whose diff adds a large file used to
    /// materialize every line of it for one `GET .../diff` call. Proves
    /// the bound applies end to end (REST) with a real over-budget file,
    /// not just at the `crates/git` unit level task 2.1 already covers,
    /// and that REST and MCP agree on `truncated` for the same diff --
    /// this task's own named trap.
    #[tokio::test]
    async fn get_mr_diff_over_budget_is_truncated_and_mcp_get_diff_agrees() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let (repo_id, bare_repo_path) = create_test_repo(&state, &format!("mrdiffbudgettest-{}", Uuid::new_v4().simple())).await;

        let work = tempfile::tempdir().unwrap();
        let w = work.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(work.path().join("small.txt"), "one\ntwo\nthree\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "root"], w).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "main"], w).await;

        run_git(&["checkout", "-b", "feature"], w).await;
        // One 16-byte line repeated past DiffBudget::DEFAULT_MAX_CONTENT_BYTES
        // (4 MiB) -- big enough that this file alone must be truncated.
        let line = "0123456789abcde\n";
        let big_content = line.repeat(6 * 1024 * 1024 / line.len());
        std::fs::write(work.path().join("big.txt"), &big_content).unwrap();
        std::fs::write(work.path().join("small.txt"), "one\nTWO CHANGED\nthree\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "add a large file"], w).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "feature"], w).await;

        let app = build_app(state);
        let alice = authenticated_as(&pool, "alice").await;

        let (status, mr) = post_json_as(
            &app,
            Some(&alice),
            &format!("/repos/{repo_id}/merge-requests"),
            serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature", "target_branch": "main", "title": "add a large file" }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{mr}");
        let mr_id = mr["id"].as_str().unwrap();

        let (status, diff) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/diff")).await;
        assert_eq!(status, StatusCode::OK, "{diff}");
        assert_eq!(diff["truncated"], true, "an MR diff over budget must say so at the top level: {diff}");
        let files = diff["files"].as_array().unwrap();
        let paths: Vec<&str> = files.iter().map(|f| f["path"].as_str().unwrap()).collect();
        assert_eq!(paths.len(), 2, "the changed-path list must stay complete regardless of the budget: {paths:?}");
        assert!(paths.contains(&"big.txt") && paths.contains(&"small.txt"));
        let big = files.iter().find(|f| f["path"] == "big.txt").unwrap();
        assert_eq!(big["truncated"], true, "the over-budget file must be marked truncated: {big}");
        assert_eq!(big["hunks"].as_array().unwrap().len(), 0, "an over-budget file's content must not be materialized: {big}");
        let small = files.iter().find(|f| f["path"] == "small.txt").unwrap();
        assert_eq!(small["truncated"], false, "a file that fit the budget must not be marked truncated: {small}");
        assert!(!small["hunks"].as_array().unwrap().is_empty(), "a file that fit the budget must carry its real hunks: {small}");

        // Same diff, over MCP -- this task's own named trap is REST
        // truncating while the MCP tool keeps returning everything.
        // (MCP wants a Bearer JWT/PAT, not the Basic-auth git credential
        // `authenticated_as` mints for the REST calls above.)
        let alice_mcp = format!("Bearer {}", auth::pat::create(&pool, "alice", "mr-diff-mcp", None).await.unwrap().token);
        let session_id = mcp_initialize(&app).await;
        let mcp_diff = mcp_call_tool(&app, &session_id, Some(&alice_mcp), "get_diff", serde_json::json!({ "repo_id": repo_id.as_uuid(), "mr_id": mr_id })).await;
        let mcp_result = &mcp_diff["result"]["structuredContent"];
        assert_eq!(mcp_result["truncated"], true, "MCP get_diff must agree with REST that this diff was truncated: {mcp_diff}");
        let mcp_files = mcp_result["files"].as_array().unwrap();
        let mcp_big = mcp_files.iter().find(|f| f["path"] == "big.txt").unwrap();
        assert_eq!(mcp_big["truncated"], true, "{mcp_diff}");
        assert_eq!(mcp_big["hunks"].as_array().unwrap().len(), 0, "MCP must not materialize over-budget content either: {mcp_diff}");
    }

    /// `review-work-items` task 2.2 (REQ-CR-007/008): after the source
    /// branch moves on, `GET .../merge-requests/{id}/comments` places each
    /// diff-anchored comment in the *current* diff. A line that survived
    /// (as context) is `moved` to its new number; a line the later push
    /// rewrote is `outdated` -- never silently treated as resolved -- and
    /// the stored anchor is untouched.
    #[tokio::test]
    async fn mr_comments_report_a_moved_and_an_outdated_position_after_the_source_branch_moves_on() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let (repo_id, bare_repo_path) = create_test_repo(&state, &format!("mrremaptest-{}", Uuid::new_v4().simple())).await;
        let bare = bare_repo_path.to_str().unwrap();

        let work = tempfile::tempdir().unwrap();
        let w = work.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(work.path().join("f.txt"), "l1\nl2\nl3\nl4\nl5\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "root"], w).await;
        run_git(&["push", bare, "main"], w).await;
        let base_sha = rev_parse(w, "main").await;

        run_git(&["checkout", "-b", "feature"], w).await;
        std::fs::write(work.path().join("f.txt"), "l1\nL2\nl3\nl4\nl5\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "edit line 2"], w).await;
        run_git(&["push", bare, "feature"], w).await;
        let head_sha = rev_parse(w, "feature").await;

        let app = build_app(state);
        let alice = authenticated_as(&pool, "alice").await;
        let (status, mr) = post_json_as(
            &app,
            Some(&alice),
            &format!("/repos/{repo_id}/merge-requests"),
            serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature", "target_branch": "main", "title": "edit" }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{mr}");
        let mr_id = mr["id"].as_str().unwrap();

        let anchored = |line: i32, body: &str| {
            serde_json::json!({ "body": body, "file_path": "f.txt", "line": line, "diff_base_sha": base_sha, "diff_head_sha": head_sha, "side": "new" })
        };
        let (status, rewritten) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/comments"), anchored(2, "on the edited line")).await;
        assert_eq!(status, StatusCode::CREATED, "{rewritten}");
        let (status, kept) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/comments"), anchored(5, "on an untouched line")).await;
        assert_eq!(status, StatusCode::CREATED, "{kept}");

        // Same tip: nothing has moved yet.
        let (status, before) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/comments")).await;
        assert_eq!(status, StatusCode::OK, "{before}");
        assert!(before.as_array().unwrap().iter().all(|c| c["position"]["state"] == "same"), "{before}");

        // A later push: a new first line shifts everything down, and line 2 is rewritten again.
        std::fs::write(work.path().join("f.txt"), "l0\nl1\nLL2\nl3\nl4\nl5\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "shift and rewrite"], w).await;
        run_git(&["push", bare, "feature"], w).await;

        let (status, after) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/comments")).await;
        assert_eq!(status, StatusCode::OK, "{after}");
        let find = |id: &serde_json::Value| after.as_array().unwrap().iter().find(|c| c["id"] == *id).unwrap().clone();
        let rewritten_after = find(&rewritten["id"]);
        let kept_after = find(&kept["id"]);
        assert_eq!(rewritten_after["position"]["state"], "outdated", "a rewritten line must be outdated, not resolved: {rewritten_after}");
        assert_eq!(rewritten_after["line"], 2, "the stored anchor must not move: {rewritten_after}");
        assert_eq!(kept_after["position"]["state"], "moved", "{kept_after}");
        assert_eq!(kept_after["position"]["line"], 6, "{kept_after}");
        assert_eq!(kept_after["line"], 5, "the stored anchor must not move: {kept_after}");
    }

    /// `review-work-items` task 2.2 follow-up (design.md R1, bounded tree
    /// loading): the MR comments listing inlines at most 20 replies per
    /// root and tells the client the true total; the rest is reachable
    /// through the paginated replies endpoint, with nothing lost or repeated.
    #[tokio::test]
    async fn mr_comments_cap_inlined_replies_per_root_and_the_replies_endpoint_pages_the_rest() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let (repo_id, bare_repo_path) = create_test_repo(&state, &format!("mrrepliescap-{}", Uuid::new_v4().simple())).await;
        let bare = bare_repo_path.to_str().unwrap();

        let work = tempfile::tempdir().unwrap();
        let w = work.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(work.path().join("f.txt"), "one\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "root"], w).await;
        run_git(&["push", bare, "main"], w).await;
        run_git(&["checkout", "-b", "feature"], w).await;
        std::fs::write(work.path().join("f.txt"), "two\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "edit"], w).await;
        run_git(&["push", bare, "feature"], w).await;

        let app = build_app(state);
        let alice = authenticated_as(&pool, "alice").await;
        let (status, mr) = post_json_as(
            &app,
            Some(&alice),
            &format!("/repos/{repo_id}/merge-requests"),
            serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature", "target_branch": "main", "title": "edit" }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{mr}");
        let mr_id = mr["id"].as_str().unwrap();
        let comments_uri = format!("/repos/{repo_id}/merge-requests/{mr_id}/comments");

        let (status, root) = post_json_as(&app, Some(&alice), &comments_uri, serde_json::json!({ "body": "root" })).await;
        assert_eq!(status, StatusCode::CREATED, "{root}");
        let root_id = root["id"].as_str().unwrap().to_string();
        for n in 0..22 {
            let (status, reply) = post_json_as(&app, Some(&alice), &comments_uri, serde_json::json!({ "body": format!("reply {n}"), "parent_id": root_id })).await;
            assert_eq!(status, StatusCode::CREATED, "{reply}");
        }

        let (status, listed) = get_json_as(&app, Some(&alice), &comments_uri).await;
        assert_eq!(status, StatusCode::OK, "{listed}");
        let listed = listed.as_array().unwrap();
        assert_eq!(listed.len(), 21, "the root plus at most 20 inlined replies");
        let listed_root = listed.iter().find(|c| c["id"] == root_id.as_str()).unwrap();
        assert_eq!(listed_root["reply_count"], 22, "the root must report the true total: {listed_root}");
        let inlined: Vec<&serde_json::Value> = listed.iter().filter(|c| c["root_id"] == root_id.as_str()).collect();
        assert_eq!(inlined.len(), 20);
        assert_eq!(inlined[0]["body"], "reply 0", "the oldest replies are the ones inlined");

        let last_inlined_at = inlined[19]["created_at"].as_str().unwrap();
        let (status, page) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/comments/{root_id}/replies?after={}", last_inlined_at.replace('+', "%2B"))).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        let rest: Vec<&str> = page["replies"].as_array().unwrap().iter().map(|r| r["body"].as_str().unwrap()).collect();
        assert_eq!(rest, vec!["reply 20", "reply 21"], "the remaining replies, nothing repeated: {page}");
        assert_eq!(page["total"], 22);
    }

    /// Follow-up to bounded-diff-budget task 2.3 (found live, filed as
    /// `e47a90a0`): `get_workspace_context`'s own per-repository diff was
    /// left calling `DiffBudget::unlimited()` when 2.3 bounded
    /// `get_mr_diff`/MCP `get_diff` -- the same materialize-every-hunk risk,
    /// just reached through a coordinated workspace instead of a single MR.
    /// No prior test exercised this tool at all (a real, pre-existing gap:
    /// building the full System/spec-change/workspace provisioning chain
    /// through its own MCP tools needs `system_id`, which task `848d42e0`
    /// already found agents can't self-serve), so this builds the minimal
    /// real FK chain directly via SQL -- the same technique
    /// `crates/agentgw`'s own `agent_workspace_merge_request_tests::fixture`
    /// already uses for the identical reason -- rather than skipping proof
    /// altogether.
    #[tokio::test]
    async fn get_workspace_context_over_budget_is_truncated_at_top_level_and_per_file() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let (repo_id, bare_repo_path) = create_test_repo(&state, &format!("workspace-budget-test-{}", Uuid::new_v4().simple())).await;

        let work = tempfile::tempdir().unwrap();
        let w = work.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(work.path().join("small.txt"), "one\ntwo\nthree\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "root"], w).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "main"], w).await;
        let baseline_sha = rev_parse(w, "HEAD").await;

        run_git(&["checkout", "-b", "agent/workspace/demo-change/demo-workspace"], w).await;
        let line = "0123456789abcde\n";
        let big_content = line.repeat(6 * 1024 * 1024 / line.len());
        std::fs::write(work.path().join("big.txt"), &big_content).unwrap();
        std::fs::write(work.path().join("small.txt"), "one\nTWO CHANGED\nthree\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "add a large file"], w).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "agent/workspace/demo-change/demo-workspace"], w).await;

        // Minimal real FK chain: a System, its SPEC repository (so
        // `authorize_system_tool`'s Read fallback resolves), a spec_change,
        // a repository_change scoping the test repo into it, and a
        // workspace with one real branch pointing at the commit above.
        let system_id = Uuid::new_v4();
        sqlx::query("INSERT INTO organization (id, name, slug, path, kind) VALUES ($1, $2, $3, $3::ltree, 'SYSTEM')")
            .bind(system_id).bind(format!("system-{system_id}")).bind(system_id.simple().to_string()).execute(&pool).await.unwrap();
        let spec_repo_id = Uuid::new_v4();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(spec_repo_id).bind(format!("spec-{spec_repo_id}")).bind(format!("/tmp/{spec_repo_id}")).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO system_repository (system_id, repo_id, role) VALUES ($1, $2, 'SPEC')")
            .bind(system_id).bind(spec_repo_id).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', 'deadbeef')")
            .bind(spec_repo_id).bind(system_id).execute(&pool).await.unwrap();
        let spec_change_id = Uuid::new_v4();
        sqlx::query("INSERT INTO spec_change (id, system_id, repo_id, slug, created_from_sha) VALUES ($1, $2, $3, 'demo-change', 'deadbeef')")
            .bind(spec_change_id).bind(system_id).bind(spec_repo_id).execute(&pool).await.unwrap();
        let repository_change_id = Uuid::new_v4();
        sqlx::query("INSERT INTO repository_change (id, spec_change_id, repo_id, status) VALUES ($1, $2, $3, 'READY')")
            .bind(repository_change_id).bind(spec_change_id).bind(repo_id.as_uuid()).execute(&pool).await.unwrap();
        let workspace_id = Uuid::new_v4();
        sqlx::query("INSERT INTO agent_workspace (id, system_id, spec_change_id, workspace_key, branch_prefix, status, created_by) VALUES ($1, $2, $3, 'demo-workspace', 'agent/workspace', 'READY', 'test')")
            .bind(workspace_id).bind(system_id).bind(spec_change_id).execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO agent_workspace_repository (workspace_id, repository_change_id, repo_id, branch_name, baseline_sha, status) VALUES ($1, $2, $3, 'agent/workspace/demo-change/demo-workspace', $4, 'CREATED')")
            .bind(workspace_id).bind(repository_change_id).bind(repo_id.as_uuid()).bind(&baseline_sha).execute(&pool).await.unwrap();

        let app = build_app(state);
        let alice_mcp = format!("Bearer {}", auth::pat::create(&pool, "alice", "workspace-context-budget-test", None).await.unwrap().token);
        let session_id = mcp_initialize(&app).await;
        let context = mcp_call_tool(&app, &session_id, Some(&alice_mcp), "get_workspace_context", serde_json::json!({ "workspace_id": workspace_id })).await;
        let result = &context["result"]["structuredContent"];
        let repositories = result["repositories"].as_array().unwrap_or_else(|| panic!("expected a readable repository in the workspace: {context}"));
        assert_eq!(repositories.len(), 1, "{context}");
        let repo = &repositories[0];
        assert_eq!(repo["truncated"], true, "a workspace repository whose diff exceeds the budget must say so at the top level: {repo}");
        let files = repo["files"].as_array().unwrap();
        let paths: Vec<&str> = files.iter().map(|f| f["path"].as_str().unwrap()).collect();
        assert_eq!(paths.len(), 2, "the changed-path list must stay complete regardless of the budget: {paths:?}");
        let big = files.iter().find(|f| f["path"] == "big.txt").unwrap();
        assert_eq!(big["truncated"], true, "{big}");
        assert_eq!(big["hunks"].as_array().unwrap().len(), 0, "an over-budget file's content must not be materialized over MCP either: {big}");
        let small = files.iter().find(|f| f["path"] == "small.txt").unwrap();
        assert_eq!(small["truncated"], false, "{small}");
        assert!(!small["hunks"].as_array().unwrap().is_empty(), "a file that fit the budget must still carry its real hunks: {small}");
    }

    /// bounded-diff-budget task 2.4 (REQ-OPS-011). `get_codeowners_for_mr`
    /// switched from `diff_tree` to `diff_tree_paths` in task 2.2; this is
    /// the real, MR-shaped proof that routing didn't change as a result --
    /// an independent reference computed here calls the *old* code path
    /// (`diff_tree(unlimited)` reduced to paths) and must agree exactly
    /// with the real endpoint's response. The task's own named trap is a
    /// coincidental match on a tiny MR that would mask a real divergence,
    /// so this MR spans every rule in the fixture `CODEOWNERS` (including
    /// one matching a file past `DiffBudget::DEFAULT_MAX_CONTENT_BYTES`,
    /// to also confirm routing is genuinely budget-independent, not just
    /// coincidentally unaffected on small content) plus one unmatched
    /// path.
    #[tokio::test]
    async fn get_codeowners_for_mr_matches_the_old_full_diff_tree_computation_on_a_real_mr() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let (repo_id, bare_repo_path) = create_test_repo(&state, &format!("codeownersbudgettest-{}", Uuid::new_v4().simple())).await;

        let work = tempfile::tempdir().unwrap();
        let w = work.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(
            work.path().join("CODEOWNERS"),
            "*.rs @rust-owner\ndocs/* @docs-owner\nbig.txt @big-owner\n",
        )
        .unwrap();
        std::fs::write(work.path().join("lib.rs"), "fn base() {}\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "root"], w).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "main"], w).await;

        run_git(&["checkout", "-b", "feature"], w).await;
        std::fs::write(work.path().join("lib.rs"), "fn base() { /* changed */ }\n").unwrap();
        std::fs::create_dir_all(work.path().join("docs")).unwrap();
        std::fs::write(work.path().join("docs/guide.md"), "# Guide\n").unwrap();
        let line = "0123456789abcde\n";
        std::fs::write(work.path().join("big.txt"), line.repeat(6 * 1024 * 1024 / line.len())).unwrap();
        std::fs::write(work.path().join("unowned.txt"), "no rule covers this\n").unwrap();
        run_git(&["add", "-A"], w).await;
        run_git(&["commit", "-m", "touch every owner plus an unowned file"], w).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "feature"], w).await;

        let app = build_app(state.clone());
        let alice = authenticated_as(&pool, "alice").await;

        let (status, mr) = post_json_as(
            &app,
            Some(&alice),
            &format!("/repos/{repo_id}/merge-requests"),
            serde_json::json!({ "source_repo_id": repo_id.as_uuid(), "source_branch": "feature", "target_branch": "main", "title": "touch every owner" }),
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{mr}");
        let mr_id = mr["id"].as_str().unwrap();
        let target_tip = common::Oid::new(rev_parse(w, "main").await).unwrap();
        run_git(&["checkout", "feature"], w).await;
        let source_tip = common::Oid::new(rev_parse(w, "feature").await).unwrap();

        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/merge-requests/{mr_id}/codeowners")).await;
        assert_eq!(status, StatusCode::OK, "{body}");

        // Independent reference: the *old* path -- full diff_tree, reduced
        // to paths -- through the exact same codeowners::route/required_reviewers
        // this endpoint calls.
        let old_diff = state.git_backend.diff_tree(repo_id, target_tip.clone(), source_tip, git::DiffBudget::unlimited()).await.unwrap();
        let reference_paths: Vec<String> = old_diff.files.into_iter().map(|f| f.path).collect();
        let codeowners_content = state.git_backend.read_blob_at_path(repo_id, target_tip, "CODEOWNERS").await.unwrap().unwrap();
        let rules = codeowners::parse(&String::from_utf8(codeowners_content).unwrap());
        let reference_routed = codeowners::route(&rules, &reference_paths);
        let reference_required: std::collections::BTreeSet<String> = codeowners::required_reviewers(&rules, &reference_paths).into_iter().collect();

        let actual_required: std::collections::BTreeSet<String> = body["required_reviewers"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
        assert_eq!(actual_required, reference_required, "required_reviewers must match the old full-diff_tree computation exactly: {body}");
        assert_eq!(actual_required, std::collections::BTreeSet::from(["@rust-owner".to_string(), "@docs-owner".to_string(), "@big-owner".to_string()]), "sanity: every rule in the fixture must actually be exercised, got {body}");

        let actual_routed = body["routed"].as_object().unwrap();
        assert_eq!(actual_routed.len(), reference_routed.len(), "routed must cover the same set of paths as the old computation: {body}");
        for (path, reference_owners) in &reference_routed {
            let actual_owners: Vec<&str> = actual_routed.get(path).unwrap_or_else(|| panic!("routed must cover {path}, got {body}")).as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
            assert_eq!(actual_owners, reference_owners.as_slice(), "owners for {path} must match the old computation: {body}");
        }
        assert!(!actual_routed.contains_key("unowned.txt"), "a path no rule covers must stay absent, same as before: {body}");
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

    /// Backlog item 10 (tasks/impove_05_09.md): the branch/commit network
    /// graph endpoint must (1) merge diverging branches into one walk
    /// rather than only showing whichever branch `ref`/HEAD would resolve
    /// to, (2) attach ref labels (branch, default branch, tag) to the
    /// exact commits they point at, and (3) report `truncated` honestly
    /// when `limit` cuts the walk short.
    #[tokio::test]
    async fn get_commit_graph_merges_branches_and_labels_refs() {
        let repo_root = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = authz_test_state(repo_root.path(), format!("http://127.0.0.1:{}", addr.port())).await;
        let pool = state.db_pool.clone();
        let (repo_id, bare_repo_path) = create_test_repo(&state, &format!("graphtest-{}", Uuid::new_v4().simple())).await;

        let work = tempfile::tempdir().unwrap();
        let w = work.path().to_str().unwrap();
        run_git(&["init", "--initial-branch=main"], w).await;
        run_git(&["config", "user.email", "test@example.com"], w).await;
        run_git(&["config", "user.name", "Test"], w).await;
        std::fs::write(work.path().join("f.txt"), b"c1\n").unwrap();
        run_git(&["add", "f.txt"], w).await;
        run_git(&["commit", "-m", "c1"], w).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "main"], w).await;
        let c1 = rev_parse(w, "main").await;
        run_git(&["tag", "v1.0.0"], w).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "v1.0.0"], w).await;

        std::fs::write(work.path().join("f.txt"), b"c2\n").unwrap();
        run_git(&["commit", "-am", "c2 on main"], w).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "main"], w).await;
        let c2 = rev_parse(w, "main").await;

        run_git(&["checkout", "-b", "feature", &c1], w).await;
        std::fs::write(work.path().join("f.txt"), b"c3\n").unwrap();
        run_git(&["commit", "-am", "c3 on feature"], w).await;
        run_git(&["push", bare_repo_path.to_str().unwrap(), "feature"], w).await;
        let c3 = rev_parse(w, "feature").await;

        let app = build_app(state);
        let alice = authenticated_as(&pool, "alice").await;

        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/commit-graph")).await;
        assert_eq!(status, StatusCode::OK, "body: {body}");
        let commits = body["commits"].as_array().unwrap();
        let oids: Vec<&str> = commits.iter().map(|c| c["oid"].as_str().unwrap()).collect();
        assert_eq!(oids.len(), 3, "c1 (shared), c2 (main), c3 (feature) -- each real commit exactly once: {oids:?}");
        assert!(oids.contains(&c1.as_str()) && oids.contains(&c2.as_str()) && oids.contains(&c3.as_str()));
        assert_eq!(body["truncated"], false);

        let by_oid = |oid: &str| commits.iter().find(|c| c["oid"] == oid).unwrap();
        let c1_refs: Vec<&str> = by_oid(&c1)["refs"].as_array().unwrap().iter().map(|r| r["name"].as_str().unwrap()).collect();
        assert!(c1_refs.contains(&"v1.0.0"), "c1 must carry its own tag label: {c1_refs:?}");
        let c1_tag = by_oid(&c1)["refs"].as_array().unwrap().iter().find(|r| r["name"] == "v1.0.0").unwrap();
        assert_eq!(c1_tag["is_tag"], true);
        assert_eq!(c1_tag["is_default"], false, "a tag is never the default branch");

        let c2_refs = by_oid(&c2)["refs"].as_array().unwrap();
        assert_eq!(c2_refs.len(), 1, "c2 (main's tip) must carry exactly the main branch label: {c2_refs:?}");
        assert_eq!(c2_refs[0]["name"], "main");
        assert_eq!(c2_refs[0]["is_tag"], false);
        assert_eq!(c2_refs[0]["is_default"], true, "main is this repo's real default branch");

        let c3_refs = by_oid(&c3)["refs"].as_array().unwrap();
        assert_eq!(c3_refs.len(), 1);
        assert_eq!(c3_refs[0]["name"], "feature");
        assert_eq!(c3_refs[0]["is_default"], false);

        // limit=2 across a merged 3-commit graph must stop at exactly 2 and
        // honestly report that the window was cut short.
        let (status, body) = get_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/commit-graph?limit=2")).await;
        assert_eq!(status, StatusCode::OK, "body: {body}");
        assert_eq!(body["commits"].as_array().unwrap().len(), 2);
        assert_eq!(body["truncated"], true);

        // Unauthenticated -> 401.
        let (status, _) = get_json_as(&app, None, &format!("/repos/{repo_id}/commit-graph")).await;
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

    /// Backlog item 9: the agent task queue (`agent_tasks.rs`). Real
    /// Postgres, real HTTP -- the REST half of the same `state.agent_tasks`
    /// trait object `crates/agentgw`'s own MCP tools use (see the MCP
    /// tests near `mcp_open_merge_request_tool_...` for that other half).
    mod agent_task_lifecycle {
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
    }

    /// Phase 9, task 9a-1 (`tasks/phase-9-context.md` D12/D13/D18):
    /// `system_repository`'s REST surface. `metadata::system_repository`'s
    /// own test suite covers the trait/Postgres layer directly (the
    /// D12/D14 constraints, the SPEC uniqueness index); what this module
    /// adds is that the *route* wires D18's authorization split correctly
    /// end to end — real HTTP, real casbin, real Postgres.
    mod system_repositories_tests {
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
            sqlx::query("INSERT INTO agent_run (id, repo_id, agent_task_id, repository_change_id, subject, token_kind, harness) VALUES ($1, $2, $3, $4, $5, 'human', 'checkpoint-test')")
                .bind(run_id).bind(repo_id.as_uuid()).bind(task_id).bind(repository_change_id).bind("checkpoint-alice").execute(&pool).await.unwrap();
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
            let continuation_pack_id = resumed["context_pack_id"].as_str().expect("continuation must receive a context pack");
            let continuation_run_id = resumed["run_id"].as_str().expect("continuation must return the new run id");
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
            let (status, _) = post_json_as(&app, Some(&alice), &format!("/repos/{repo_id}/agent-runs/{run_id}/checkpoints/{checkpoint_id}/resume"), serde_json::json!({})).await;
            assert_eq!(status, StatusCode::CONFLICT, "a second continuation must not create a second owner");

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
    }

    #[tokio::test]
    async fn merged_approved_proposal_reconciles_once_after_repeated_delivery() {
        merged_proposal_scenario(false, false, false).await;
    }

    /// The sweep reads durable state, not branches: a proposal that is approved but not merged yet is not adopted
    /// by any number of sweeps, and once it is merged it is adopted once.
    #[tokio::test]
    async fn an_approved_proposal_that_is_not_merged_is_adopted_by_no_sweep_and_once_it_is_merged_once() {
        merged_proposal_scenario(false, false, true).await;
    }

    /// A person edits the proposal on its branch after approving it and then merges: what is merged is not
    /// what was approved, so the queue refuses and nothing is adopted. The branch is still there.
    #[tokio::test]
    async fn a_proposal_edited_on_its_branch_after_approval_does_not_reach_the_queue() {
        merged_proposal_scenario(false, true, false).await;
    }

    /// The same edit, and the branch is deleted after the merge, so the branch tip can no longer be compared
    /// with the approved commit: the merged file is compared with the approved one instead.
    #[tokio::test]
    async fn a_proposal_edited_after_approval_and_merged_with_its_branch_deleted_does_not_reach_the_queue() {
        merged_proposal_scenario(true, true, false).await;
    }

    /// Live stand 2026-09-26: the person merged the proposal and deleted its branch, which is what one
    /// does after a merge, and adoption never happened: it asked for the branch to still exist.
    #[tokio::test]
    async fn a_merged_proposal_whose_branch_was_deleted_afterwards_is_still_adopted() {
        merged_proposal_scenario(true, false, false).await;
    }

    async fn merged_proposal_scenario(delete_branch_after_merge: bool, edit_after_approval: bool, sweep_before_merge: bool) {
        let repo_root = tempfile::tempdir().unwrap();
        let state = test_state_real_db(repo_root.path()).await;
        let pool = state.db_pool.clone();
        let system_id = common::OrgId::generate();
        state.organizations.create_organization(
            system_id, None, "Proposal adoption test system",
            common::OrgSlug::new(format!("proposal_test_{}", Uuid::new_v4().simple())).unwrap(),
        ).await.unwrap();
        state.organizations.update_project_fields(system_id, metadata::OrgKind::System, None).await.unwrap();
        let repo_id = RepoId::generate();
        state.git_backend.create_repo(repo_id).await.unwrap();
        let bare_path = state.storage.repo_dir(repo_id);
        state.metadata.create_repository(
            repo_id,
            common::RepoPath::new(format!("proposal-adoption-{}", Uuid::new_v4().simple())).unwrap(),
            Some(system_id.as_uuid()),
            &bare_path.to_string_lossy(),
        ).await.unwrap();
        bind_and_invalidate(&state, system_id, "human-reviewer", metadata::Role::Owner, metadata::Effect::Allow).await;
        let checkout = tempfile::tempdir().unwrap();
        let checkout_path = checkout.path().to_string_lossy().into_owned();
        run_git(&["init", "-b", "main"], &checkout_path).await;
        run_git(&["config", "user.name", "Integration Test"], &checkout_path).await;
        run_git(&["config", "user.email", "integration@example.invalid"], &checkout_path).await;
        run_git(&["commit", "--allow-empty", "-m", "initial"], &checkout_path).await;
        let bare_url = bare_path.to_string_lossy().into_owned();
        run_git(&["remote", "add", "origin", &bare_url], &checkout_path).await;
        run_git(&["push", "origin", "HEAD:refs/heads/main"], &checkout_path).await;
        let base_sha = rev_parse(&checkout_path, "HEAD").await;

        sqlx::query("INSERT INTO spec_source (repo_id, system_id, scope, source_sha) VALUES ($1, $2, 'SYSTEM', $3)")
            .bind(repo_id.as_uuid()).bind(system_id.as_uuid()).bind("fixture-spec-sha")
            .execute(&pool).await.unwrap();
        let slug = format!("approved-change-{}", Uuid::new_v4().simple());
        // The change as the importer projects it. In the deleted-branch variant it names no repository at
        // first (as the live proposal did, having no scope.yaml): adoption is blocked, the person deletes the
        // merged branch, and only then does the scope appear.
        let change = |repositories: Vec<Uuid>| spec::ParsedChangeInput {
            slug: slug.clone(),
            title: Some("Approved implementation".to_string()),
            proposal: Some("Implement one real task".to_string()),
            created_from_sha: base_sha.clone(),
            archived_at: None,
            repository_ids: repositories,
            deltas: vec![],
            tasks: vec![spec::ChangeTask {
                section: Some("Implementation".to_string()), number: Some("1.1".to_string()),
                text: "Implement the accepted behavior".to_string(), done: false, id: None,
            }],
        };
        let initial_scope = if delete_branch_after_merge && !edit_after_approval { Vec::new() } else { vec![repo_id.as_uuid()] };
        state.spec.replace_changes(repo_id, system_id.as_uuid(), &[change(initial_scope)]).await.unwrap();
        let spec_change_id: Uuid = sqlx::query_scalar("SELECT id FROM spec_change WHERE system_id = $1 AND slug = $2")
            .bind(system_id.as_uuid()).bind(&slug).fetch_one(&pool).await.unwrap();

        let intent_sha = "intent-version-1";
        let spec_sha = "spec-version-1";
        let session = state.conversations.create_session(metadata::NewConversationSession {
            repo_id, subject: "human-reviewer".to_string(), title: Some("Approve implementation".to_string()),
            mode: metadata::ConversationMode::Intent, intent_sha: Some(intent_sha.to_string()), spec_sha: Some(spec_sha.to_string()),
        }).await.unwrap();
        state.conversations.approve_version(
            session.id, intent_sha, spec_sha, intent_sha, spec_sha, "human-reviewer", "approval-1", None,
            &serde_json::json!({}), &[],
        ).await.unwrap();

        let branch = format!("agent/proposal/{}/{}", session.id, slug);
        let base_oid = common::Oid::new(base_sha.clone()).unwrap();
        let tree = state.git_backend.write_tree_with_files(repo_id, base_oid.clone(), &[git::FileOp::Write {
            path: "openspec/changes/accepted/proposal.md".to_string(), mode: git::FileMode::Regular,
            content: b"approved proposal
".to_vec(),
        }]).await.unwrap();
        let approved_commit = state.git_backend.create_commit(
            repo_id, tree, &[base_oid.clone()],
            git::Signature { name: "human-reviewer".to_string(), email: "reviewer@example.invalid".to_string() },
            "approved proposal",
        ).await.unwrap();
        state.git_backend.update_ref(
            repo_id, &format!("refs/heads/{branch}"), common::Oid::new("0".repeat(40)).unwrap(), approved_commit.clone(),
        ).await.unwrap();

        if edit_after_approval {
            // One byte of the approved file changes on the branch after the approval was given.
            let edited_tree = state.git_backend.write_tree_with_files(repo_id, approved_commit.clone(), &[git::FileOp::Write {
                path: "openspec/changes/accepted/proposal.md".to_string(), mode: git::FileMode::Regular,
                content: b"approved proposal, edited
".to_vec(),
            }]).await.unwrap();
            let edited_commit = state.git_backend.create_commit(
                repo_id, edited_tree, &[approved_commit.clone()],
                git::Signature { name: "human-reviewer".to_string(), email: "reviewer@example.invalid".to_string() },
                "edit after approval",
            ).await.unwrap();
            state.git_backend.update_ref(repo_id, &format!("refs/heads/{branch}"), approved_commit.clone(), edited_commit.clone()).await.unwrap();
        }

        let mr_id = Uuid::new_v4();
        state.merge_requests.create(
            mr_id, repo_id, "main", repo_id, &branch, "Approved implementation", "", "human-reviewer", false, None,
        ).await.unwrap();
        state.conversations.append_event(metadata::NewConversationEvent {
            session_id: session.id, client_event_id: "proposal-created".to_string(), kind: "provenance".to_string(),
            actor_subject: "human-reviewer".to_string(), payload: serde_json::json!({
                "action": "proposal_created", "session_id": session.id, "branch": branch,
                "commit": approved_commit.to_string(), "merge_request_id": mr_id,
                "intent_sha": intent_sha, "spec_sha": spec_sha,
                "artifact_paths": ["openspec/changes/accepted/proposal.md"]
            }),
        }).await.unwrap();
        if sweep_before_merge {
            // An approved proposal that is not merged yet is a draft: the coordinator's sweep adopts nothing from it,
            // however often it runs.
            crate::proposal_adoption::reconcile_all_merged_proposals(&state).await.unwrap();
            crate::proposal_adoption::reconcile_all_merged_proposals(&state).await.unwrap();
            let plans: i64 = sqlx::query_scalar("SELECT count(*) FROM spec_execution_plan WHERE spec_change_id = $1").bind(spec_change_id).fetch_one(&pool).await.unwrap();
            let tasks: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_task WHERE spec_change_task_id IN (SELECT id FROM spec_change_task WHERE spec_change_id = $1)").bind(spec_change_id).fetch_one(&pool).await.unwrap();
            assert_eq!((plans, tasks), (0, 0), "nothing is planned or adopted from a proposal that is not merged");
        }
        let human = authenticated_as(&pool, "human-reviewer").await;
        let app = build_app(state.clone());
        let (merge_status, merge_response) = post_json_as(
            &app,
            Some(&human),
            &format!("/repos/{repo_id}/merge-requests/{mr_id}/merge"),
            serde_json::json!({}),
        ).await;
        assert_eq!(merge_status, StatusCode::OK, "the normal Merge Gate and merge route must perform this proposal merge: {merge_response}");
        assert_eq!(merge_response["status"], "merged");
        if edit_after_approval {
            if delete_branch_after_merge {
                let tip = state.git_backend.list_refs(repo_id).await.unwrap().into_iter().find(|r| r.name == format!("refs/heads/{branch}")).expect("the edited branch still exists after the merge").target;
                state.git_backend.update_ref(repo_id, &format!("refs/heads/{branch}"), tip, common::Oid::new("0".repeat(40)).unwrap()).await.unwrap();
            }
            let mr_uuid = mr_id;
            let refused = crate::proposal_adoption::reconcile_merged_proposal(&state, mr_uuid).await.expect_err("a proposal edited after its approval must not be adopted");
            assert!(refused.to_string().contains("proposal queue is blocked"), "the refusal names the blocked queue: {refused}");
            crate::proposal_adoption::reconcile_all_merged_proposals(&state).await.unwrap();
            let plans: i64 = sqlx::query_scalar("SELECT count(*) FROM spec_execution_plan WHERE spec_change_id = $1").bind(spec_change_id).fetch_one(&pool).await.unwrap();
            let tasks: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_task WHERE spec_change_task_id IN (SELECT id FROM spec_change_task WHERE spec_change_id = $1)").bind(spec_change_id).fetch_one(&pool).await.unwrap();
            assert_eq!((plans, tasks), (0, 0), "nothing is planned or adopted from a proposal that is not what was approved");
            return;
        }
        if delete_branch_after_merge {
            state.git_backend.update_ref(repo_id, &format!("refs/heads/{branch}"), approved_commit.clone(), common::Oid::new("0".repeat(40)).unwrap()).await.unwrap();
            assert!(!state.git_backend.list_refs(repo_id).await.unwrap().iter().any(|r| r.name == format!("refs/heads/{branch}")), "the branch is gone");
            let plans: i64 = sqlx::query_scalar("SELECT count(*) FROM spec_execution_plan WHERE spec_change_id = $1").bind(spec_change_id).fetch_one(&pool).await.unwrap();
            let tasks_before: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_task WHERE spec_change_task_id IN (SELECT id FROM spec_change_task WHERE spec_change_id = $1)").bind(spec_change_id).fetch_one(&pool).await.unwrap();
            assert_eq!(tasks_before, 0, "with no repository scope nothing was adopted (plan rows: {plans})");
            state.spec.replace_changes(repo_id, system_id.as_uuid(), &[change(vec![repo_id.as_uuid()])]).await.unwrap();
        }

        // Re-delivery (or restart recovery) must be safe after any prior partial progress.
        crate::proposal_adoption::reconcile_all_merged_proposals(&state).await.unwrap();
        crate::proposal_adoption::reconcile_all_merged_proposals(&state).await.unwrap();

        let plan_count: i64 = sqlx::query_scalar("SELECT count(*) FROM spec_execution_plan WHERE spec_change_id = $1")
            .bind(spec_change_id).fetch_one(&pool).await.unwrap();
        let task_count: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_task WHERE spec_change_task_id IN (SELECT id FROM spec_change_task WHERE spec_change_id = $1)")
            .bind(spec_change_id).fetch_one(&pool).await.unwrap();
        let dispatch_count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM outbox WHERE topic = $1 AND event_key = (SELECT id::text FROM agent_task WHERE spec_change_task_id IN (SELECT id FROM spec_change_task WHERE spec_change_id = $2) LIMIT 1) AND payload->>'old_status' = 'created' AND payload->>'new_status' = 'open'",
        ).bind(events::TASK_STATUS_CHANGED_TOPIC).bind(spec_change_id).fetch_one(&pool).await.unwrap();
        assert_eq!(plan_count, 1, "reconciliation must create one immutable execution plan");
        assert_eq!(task_count, 1, "reconciliation must adopt the checklist item once");
        assert_eq!(dispatch_count, 1, "reconciliation must publish one claimable-task dispatch event");
    }
}
