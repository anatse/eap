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
mod agent_run_journal;
mod agent_run_journal_retention;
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
mod oci_registry;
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
            metadata: state.metadata.clone(),
            model_catalog: state.model_catalog.clone(),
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
    agent_run_journal_retention::spawn_scheduler(&state, std::time::Duration::from_secs(900));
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
        .route("/build-info", get(build_info))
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
        .route("/repos/{id}/tasks/{task_id}/history", get(agent_tasks::get_task_history))
        .route("/repos/{id}/agent-runs", get(agent_runs::list_agent_runs).post(agent_runs::create_agent_run))
        .route("/repos/{id}/agent-runs/{run_id}/model-requests/admit", post(agent_runs::admit_deployment_model_request))
        .route("/agent-catalog", get(agent_catalog::get))
        .route("/orgs/{id}/model-catalog", get(model_catalog::list).post(model_catalog::create))
        .route("/orgs/{id}/model-catalog/import", post(model_catalog_import::import))
        .route("/orgs/{id}/agent-images", get(model_catalog::list_images))
        .route("/orgs/{id}/agent-images/register", post(model_catalog::register_image))
        .route("/model-catalog/{id}/discover", get(model_catalog::discover_images))
        .route("/orgs/{id}/stack-tags", get(model_catalog::get_stack_tags).put(model_catalog::put_stack_tags))
        .route("/orgs/{id}/agent-run-journal", get(agent_runs::get_journal_settings).put(agent_runs::put_journal_settings))
        .route("/orgs/{id}/agent-run-journal/entries", axum::routing::delete(agent_runs::delete_journals))
        .route("/orgs/{id}/model-catalog-secrets", get(model_catalog::list_secrets))
        .route("/orgs/{id}/model-catalog-secrets/{name}", put(model_catalog::put_secret).delete(model_catalog::delete_secret))
        .route("/model-catalog/{id}", get(model_catalog::get).put(model_catalog::new_version).delete(model_catalog::delete))
        .route("/model-catalog/{id}/budget", get(model_catalog::budget))
        .route("/model-catalog/{id}/history", get(model_catalog::history))
        .route("/model-catalog/{id}/verify", post(model_catalog::verify))
        .route("/model-catalog/{id}/verify-image", post(model_catalog::verify_image_route))
        .route("/model-catalog/{id}/verify-propose", post(model_catalog::verify_propose))
        .route("/model-catalog/{id}/propose-admission", get(model_catalog::propose_admission))
        .route("/model-catalog/{id}/verify-coding", post(model_catalog::verify_coding))
        .route("/model-catalog/{id}/coding-admission", get(model_catalog::coding_admission))
        .route("/repos/{id}/agent-runs/{run_id}/model-credential", post(model_catalog::model_credential))
        .route("/repos/{id}/agent-runs/{run_id}/registry-pull-credential", post(model_catalog::registry_pull_credential))
        .route("/model-catalog/{id}/verification", get(model_catalog::verification))
        .route("/repos/{id}/conversations", get(conversations::list_sessions).post(conversations::create_session))
        .route("/repos/{id}/changes/{change_id}/view", get(change_view::get_change_view))
        .route("/repos/{id}/changes/{change_id}/acceptance", post(mvp_acceptance::accept_change))
        .route("/repos/{id}/conversations/{session_id}", get(conversations::get_session).patch(conversations::update_session).delete(conversations::delete_session))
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
        .route("/managed-job-intents/undispatched-tasks", get(managed_job_intents::list_undispatched))
        .route("/managed-job-retries/due", get(managed_job_intents::list_due_retries))
        .route("/repos/{id}/tasks/{task_id}/resume-wait", post(managed_job_intents::resume_wait))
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
        .route("/repos/{id}/agent-runs/{run_id}/journal-state", put(agent_run_journal::put_gap))
        .route("/repos/{id}/agent-runs/{run_id}/journal", get(agent_run_journal::get_journal))
        .route("/repos/{id}/agent-runs/{run_id}/journal/{seq}", put(agent_run_journal::put_entry).layer(axum::extract::DefaultBodyLimit::max(agent_run_journal::MAX_REQUEST_BYTES)))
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
        // Product-process definitions are read from the Git importer projection.
        .route("/repos/{id}/product-processes", get(spec_api::get_product_processes))
        .route(
            "/repos/{id}/changes/{change_id}/product-process-executions",
            get(spec_api::list_product_process_executions).post(spec_api::start_product_process_execution),
        )
        .route(
            "/repos/{id}/changes/{change_id}/product-process-executions/{execution_id}/discovery-results",
            post(spec_api::record_product_process_discovery_result),
        )
        .route(
            "/repos/{id}/changes/{change_id}/product-process-executions/{execution_id}/commands",
            post(spec_api::command_product_process_execution),
        )
        .route("/repos/{id}/tasks/{task_id}/product-process-execution", post(spec_api::attach_task_to_product_process_execution))
        .route(
            "/repos/{id}/product-process-executions/pausing",
            get(spec_api::list_pausing_product_process_executions),
        )
        .route(
            "/repos/{id}/product-process-executions/{execution_id}/pause-confirmation",
            post(spec_api::confirm_product_process_pause),
        )
        .route(
            "/product-process-executions/cancelling-work",
            get(spec_api::list_product_process_cancellation_work),
        )
        .route(
            "/repos/{id}/product-process-executions/{execution_id}/cancellation-confirmation",
            post(spec_api::confirm_product_process_cancellation),
        )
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
            agentgw::service({
                let gateway = agentgw::AgentGateway::new(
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
            .with_validation_job_runner_if(state.validation_job_runner.clone());
                gateway.start_validation_dispatcher();
                gateway
            },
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

async fn build_info(
    axum::extract::State(state): axum::extract::State<AppState>,
    headers: axum::http::HeaderMap,
) -> axum::response::Response {
    match authn::authenticate(&state, &headers).await {
        Ok(_) => axum::response::IntoResponse::into_response(axum::Json(agentgw::backend_build_info())),
        Err(response) => response,
    }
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
mod tests;
