//! Building the `AppState`: the shared embedder, `build_state` itself and the blob store
//! selection. Moved out of `main.rs` unchanged; only the items `main` and the tests use
//! are `pub(crate)`.

use crate::*;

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

pub(crate) fn shared_embedder_with_options(model_dir: &Path, intra_threads: usize, batch_size: usize) -> Arc<dyn intelligence::Embedder> {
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
pub(crate) struct LazyEmbedder {
    pub(crate) model_dir: PathBuf,
    pub(crate) intra_threads: usize,
    pub(crate) batch_size: usize,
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
pub(crate) async fn build_state(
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
    let model_ledger: Arc<dyn model_core::ModelLedger> = Arc::new(model_core::PostgresModelLedger::new(db_pool.clone()));
    let conversations: Arc<dyn ConversationRepository> = Arc::new(PostgresConversationRepository::new(db_pool.clone()));
    match metadata::PostgresModelCatalogRepository::new(db_pool.clone()).versions_out_of_step().await {
        Ok(entities) => {
            for (id, kind, slug, current, newest) in entities {
                tracing::warn!(%id, %kind, %slug, current_version = current, newest_version = newest, "catalog entity has a version row above current_version; the next edit continues from the newest row");
            }
        }
        Err(error) => tracing::warn!(%error, "could not check catalog versions"),
    }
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
    // review-approval-covers-ancestors EVR-D6: a store without the ancestry would silently read each commit as contained only by itself, so
    // the one every route, consumer and tool uses is built here with it.
    let git_backend: Arc<dyn git::GitBackend> = Arc::new(GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(repo_root)));
    let spec = Arc::new(spec::SpecStore::new(db_pool.clone()).with_ancestry(Arc::new(crate::commit_ancestry::GitCommitAncestry::new(git_backend.clone()))));

    AppState {
        // P1-8: wrapped unconditionally — `ForkAwareRepositoryStorage`
        // no-ops for any repo that isn't a fork (no marker file, no
        // fallback attempted), so this composition root never needs to
        // know which repos are forks any more than any other caller does
        // (`ARCHITECTURE.md` §4.6: "no component outside `storage` needs
        // to know forks exist").
        storage: Arc::new(ForkAwareRepositoryStorage::new(LocalFilesystemRepositoryStorage::new(repo_root))),
        git_backend,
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
        mirror_sync_limiter: Arc::new(crate::mirror_concurrency::MirrorSyncLimiter::new(db_pool.clone(), 32, 4, 2)),
        merge_requests,
        mr_reviews,
        releases,
        agent_tasks,
        agent_runs,
        model_ledger,
        model_gateway: match (std::env::var("APP_MODEL_GATEWAY_URL"), std::env::var("APP_GATEWAY_SERVICE_TOKEN")) {
            (Ok(base_url), Ok(service_token)) if !base_url.trim().is_empty() && !service_token.is_empty() => Some(crate::state::ModelGatewayEndpoint { base_url, service_token }),
            _ => None,
        },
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
        agent_run_grant_ttl_seconds: agentgw::AGENT_RUN_GRANT_TTL_DEFAULT_SECONDS,
        checkpoint_limits: crate::agent_checkpoints::CheckpointLimits::default(),
        mr_diff_max_content_bytes: 4 * 1024 * 1024,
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
        mcp_session_keep_alive: std::time::Duration::from_secs(3900),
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
pub(crate) fn blob_store_config_from(cfg: &AppConfig) -> storage::BlobStoreConfig {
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
