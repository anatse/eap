//! Shared application state (P0-4/P0-5). `apps/server` is the composition
//! root (`ARCHITECTURE.md` §4.1, §7) — as of P1-1 this struct is where the
//! five target trait crates (`storage`, `git`, `metadata`, `auth`,
//! `secrets`) actually get wired together into concrete implementations;
//! every handler depends on the traits, never a concrete type directly.

use crate::backfill_status::BackfillRegistry;
use crate::events::EventProducer;
use crate::internal_tls::HookClientPaths;
use auth::authz::Authorizer;
use auth::IdentityProvider;
use common::RepoId;
use git::GitBackend;
use metadata::{
    AgentRunFeedbackRepository, AgentRunRepository, AgentTaskRepository, BranchProtectionRepository, CheckpointRepository, CheckRunRepository, ExternalOperationRepository,
    CommitCommentRepository, CommitIndexRepository, ConversationRepository, MergeRequestRepository, MetadataRepository,
    MirrorRepository, MrReviewRepository, OrganizationRepository, ReleaseRepository,
    MrRequestedReviewerRepository, RepoDefaultReviewerRepository, RepoStarRepository, RoleBindingRepository, SystemRepositoryRepository, TaskReferenceRepository,
    TaskTrackerConnector, ContextPackRepository, WorkingAgreementDeclarationRepository,
};
use secrets::SecretStore;
use std::sync::Arc;
use storage::RepositoryStorage;

/// Where the control plane asks the model through the Model Gateway (`model-gateway` REQ-MGW-009), and the secret it presents. Without it the
/// control plane's model verifications call the provider themselves, as before the cutover.
#[derive(Clone)]
pub struct ModelGatewayEndpoint {
    pub base_url: String,
    pub service_token: String,
}

impl std::fmt::Debug for ModelGatewayEndpoint {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("ModelGatewayEndpoint").field("base_url", &self.base_url).field("service_token", &"<redacted>").finish()
    }
}

#[derive(Clone)]
pub struct AppState {
    pub storage: Arc<dyn RepositoryStorage>,
    pub git_backend: Arc<dyn GitBackend>,
    pub metadata: Arc<dyn MetadataRepository>,
    /// The org tree (P1-4, `ARCHITECTURE.md` §4.4a) — a separate trait from
    /// `metadata` (see `metadata::organization`'s module doc for why),
    /// wired in as its own `AppState` field for the same reason `metadata`
    /// gets one: handlers depend on the trait, never the concrete Postgres
    /// impl.
    pub organizations: Arc<dyn OrganizationRepository>,
    /// `ORG_ROLE_BINDING` rows (P1-5) — the admin/write side of the policy
    /// store. The *read* side is inside `authorizer`, which loads through
    /// this same trait; handlers use this one only to create, list and
    /// delete bindings.
    pub role_bindings: Arc<dyn RoleBindingRepository>,
    /// `system_repository` rows (Phase 9, task 9a-1) — a System's
    /// explicit engineering *composition*, deliberately a different trait
    /// (and a different `AppState` field) from `role_bindings`/
    /// `organizations`: this table answers "what does this System
    /// consist of," never "who may administer this repository" — see
    /// `metadata::system_repository`'s own module doc.
    pub system_repositories: Arc<dyn SystemRepositoryRepository>,
    /// `branch_protection` rows (P1-7) — which branch-name patterns on
    /// which repos block direct/force pushes. Read from
    /// `hooks::branch_protection_check` (the actual enforcement, called
    /// from `pre-receive`) and written through `branch_protection.rs`'s
    /// REST handlers; a separate trait for the same reason `role_bindings`
    /// is one rather than living on `metadata` directly.
    pub branch_protection: Arc<dyn BranchProtectionRepository>,
    /// `working_agreement_declaration` rows: the platform-side channel of a
    /// repository's working agreement (`add-working-agreement-tool`
    /// 1.10/1.11). A separate trait for the same reason `branch_protection`
    /// is one.
    pub working_agreement: Arc<dyn WorkingAgreementDeclarationRepository>,
    /// `agent_run_path_policy` rows (`repo-scoped-agent-path-policy` task
    /// 1.3, REQ-AEP-002): a repository's own override of the Agent Run
    /// path-glob allowlist `agentgw::AgentGateway` otherwise falls back to
    /// `agent_run_path_policy_config` for (below). Written through
    /// `agent_run_path_policy.rs`'s REST handlers; read both there (for the
    /// GET route's "effective value" answer) and by `agentgw` itself
    /// (constructed ad-hoc from `db_pool` there, mirroring
    /// `agent_write_trace_policy`'s own access pattern -- this field exists
    /// for `apps/server`'s own REST surface, not because `agentgw` needs it
    /// injected).
    pub agent_run_path_policy: Arc<dyn metadata::AgentRunPathPolicyRepository>,
    /// Per-repository action-budget overrides; unset risk classes inherit
    /// `agent_run_budget_config`'s deployment defaults.
    pub agent_run_action_budgets: Arc<dyn metadata::AgentRunActionBudgetRepository>,
    /// `repo_star` rows (backlog item 2) — who starred which repository;
    /// a separate trait for the same reason `branch_protection` is one
    /// rather than living on `metadata` directly.
    pub repo_stars: Arc<dyn RepoStarRepository>,
    /// `repo_default_reviewer` rows (backlog item 3) — the repo-scoped
    /// default-reviewer list; a separate trait for the same reason
    /// `branch_protection` is one rather than living on `metadata`
    /// directly.
    pub repo_default_reviewers: Arc<dyn RepoDefaultReviewerRepository>,
    /// `mr_requested_reviewer` rows (backlog item 4) — per-MR requested
    /// reviewers, seeded from `repo_default_reviewers` on open and
    /// separately addable; a separate trait for the same reason
    /// `branch_protection` is one rather than living on `metadata`
    /// directly.
    pub mr_requested_reviewers: Arc<dyn MrRequestedReviewerRepository>,
    /// `mirror_config` rows (P3-7) — pull-mirror settings, read by
    /// `mirror_scheduler`'s periodic sweep and written through
    /// `mirrors.rs`'s REST handler; a separate trait for the same reason
    /// `branch_protection` is one rather than living on `metadata`
    /// directly.
    pub mirrors: Arc<dyn MirrorRepository>,
    /// Cluster-wide PostgreSQL slot leases for bounded mirror sync concurrency.
    pub mirror_sync_limiter: Arc<crate::mirror_concurrency::MirrorSyncLimiter>,
    /// `merge_request` rows (P2-4) — read from and written through
    /// `merge_requests.rs`'s REST handlers, the same "handlers depend on
    /// the trait, never the concrete Postgres impl" shape every other
    /// `AppState` field follows.
    pub merge_requests: Arc<dyn MergeRequestRepository>,
    /// `mr_review` rows (P2-5) — read from and written through
    /// `merge_requests.rs`'s `submit_review`/`list_reviews` handlers.
    pub mr_reviews: Arc<dyn MrReviewRepository>,
    /// `release`/`release_asset` rows (backlog item 8) — read from and
    /// written through `releases.rs`'s REST handlers; asset bytes
    /// themselves live in `blob_store`, this only ever holds their
    /// metadata, the same split `lfs`/`blob_store` already have.
    pub releases: Arc<dyn ReleaseRepository>,
    /// `agent_task` rows (backlog item 9) — a flat, repo-scoped task
    /// queue so multiple AI agents can pull work without colliding
    /// (`claim` is an atomic CAS at the `metadata` layer). Read from and
    /// written through both `agent_tasks.rs`'s REST handlers and
    /// `crates/agentgw`'s own `list_open_tasks`/`claim_task`/
    /// `release_task`/`complete_task`/`create_task` MCP tools.
    pub agent_tasks: Arc<dyn AgentTaskRepository>,
    /// Pilot Track PT-1: durable lifecycle for one external agent execution.
    /// The transport's MCP session remains separate from this product-level
    /// object, which is why REST and MCP share this repository.
    pub agent_runs: Arc<dyn AgentRunRepository>,
    /// The ledger of model requests and the circuit breaker of a deployment (`model-core`): what a model request has taken and whether the
    /// next one may be sent. The platform server and the Model Gateway answer from the same code.
    pub model_ledger: Arc<dyn model_core::ModelLedger>,
    /// The Model Gateway the model verifications go through, when one is configured (`APP_MODEL_GATEWAY_URL` and `APP_GATEWAY_SERVICE_TOKEN`).
    pub model_gateway: Option<ModelGatewayEndpoint>,
    /// Durable human/agent conversation sessions and append-only protocol events.
    pub conversations: Arc<dyn ConversationRepository>,
    /// `model-provider-admin`: versioned providers, model deployments and runtimes.
    pub model_catalog: Arc<dyn metadata::ModelCatalogRepository>,
    /// Pilot Track PT-5: immutable feedback facts routed back to an Agent Run.
    pub agent_run_feedback: Arc<dyn AgentRunFeedbackRepository>,
    /// Pilot Track PT-3: immutable context manifests linked to runs.
    pub context_packs: Arc<dyn ContextPackRepository>,
    /// `agent-work-continuity` task 2.1: immutable Agent Run checkpoints.
    pub checkpoints: Arc<dyn CheckpointRepository>,
    /// `agent-work-continuity` task 2.5/2.6: durable intent + bounded
    /// reconciliation journal for external side effects.
    pub external_operations: Arc<dyn ExternalOperationRepository>,
    /// `commit_index`/`branch_metadata` rows (P2-6) — written by
    /// `indexer::spawn_consumer`'s `RepositoryUpdated` handler, no REST
    /// route reads them yet (this task's own DoD is the read-model
    /// itself, not a query API on top of it — see the module's own doc).
    #[allow(dead_code)]
    pub commit_index: Arc<dyn CommitIndexRepository>,
    /// `mr_status_check`/`check_annotation` rows (P2-8) — written through
    /// `check_runs.rs`'s inbound REST handlers, read by both that
    /// module's own `list_check_runs` route and (P2-9) the Merge Gate.
    pub check_runs: Arc<dyn CheckRunRepository>,
    /// `commit_comment` rows (P2-7) — written through `commit_comments.rs`'s REST handlers.
    pub commit_comments: Arc<dyn CommitCommentRepository>,
    /// `task_reference`/`task_reference_pattern` rows (P2-7) — patterns
    /// via `task_references.rs`'s REST handlers, reference rows written
    /// by `indexer::spawn_consumer`'s extraction step.
    pub task_references: Arc<dyn TaskReferenceRepository>,
    /// A real `TaskTrackerConnector` (P2-7) — see that module's own doc
    /// for the dev-target decision. Consumed by `indexer::spawn_consumer`.
    pub task_tracker: Arc<dyn TaskTrackerConnector>,
    /// NF-21: the Agent Gateway's own kill-switch, `true` by default. The
    /// *same* `Arc` is handed to the `AgentGateway` instance the `/mcp`
    /// route builds (`main.rs`), so flipping it here takes effect on the
    /// very next tool call, live, no restart — see
    /// `agentgw::AgentGateway::set_mcp_gateway_enabled`'s own doc for why
    /// this has to be owned here (by the one composition root that can
    /// hand the same live handle to both a REST caller and the gateway
    /// itself) rather than built fresh inside `AgentGateway::new`.
    pub mcp_gateway_enabled: Arc<std::sync::atomic::AtomicBool>,
    /// NF-21: operator-provided MCP rate limits shared by the public gateway
    /// and the verification consumer.
    pub mcp_rate_limit_config: agentgw::RateLimitConfig,
    /// Pilot Track PT-6: operator-provided maximum policy-evaluated actions
    /// per Agent Run, selected by the run's immutable risk class.
    pub agent_run_budget_config: agentgw::AgentRunBudgetConfig,
    /// Operator-provided path globs for low/medium-risk Agent Runs. This is
    /// configurable because the repository is a monorepo and production
    /// deployments may use a different source layout.
    pub agent_run_path_policy_config: agentgw::AgentRunPathPolicyConfig,
    /// REQ-AEP-010: operator-configured lifetime of a run-scoped grant. Both
    /// the REST create path and the MCP gateway mint the grant with it.
    pub agent_run_grant_ttl_seconds: i64,
    /// Checkpoint and continuation-pack bounds (`APP_CHECKPOINT_*`). Defaults
    /// are the former compile-time constants.
    pub checkpoint_limits: crate::agent_checkpoints::CheckpointLimits,
    /// Content budget of one MR diff page (`APP_MR_DIFF_MAX_CONTENT_BYTES`).
    /// The changed-path list is complete regardless.
    pub mr_diff_max_content_bytes: u64,
    /// `None` in production: the gateway runs validation Jobs on Kubernetes. A test without a
    /// cluster supplies its own runner here (ACI28 declared checks).
    pub validation_job_runner: Option<agentgw::ValidationJobRunner>,
    /// Verifies Keycloak-issued JWTs on the git HTTP route (P0-6).
    pub identity_provider: Arc<dyn IdentityProvider>,
    /// Answers "may this identity do this to this resource" (P1-5,
    /// `ARCHITECTURE.md` §4.4a) — casbin over the org tree. Every route
    /// that touches an org-scoped resource goes through it; see
    /// `apps/server/src/authn.rs` for the authentication half.
    pub authorizer: Arc<dyn Authorizer>,
    /// NF-26: a real Keycloak Admin API client (`platform-server`'s own
    /// service account) — the *same* instance handed to `authorizer.
    /// set_keycloak_admin_client` (`main()`), so `GET /users` (`users.rs`)
    /// and the authorizer's own team-binding expansion share one token
    /// cache rather than each minting their own.
    pub keycloak: Arc<auth::keycloak_admin::KeycloakAdminClient>,
    /// Publishes domain events (`ARCHITECTURE.md` §4.2) — used by the
    /// outbox relay (`outbox::spawn_relay`, PFIX-4), not by request
    /// handlers directly any more (`hooks::post_receive` only writes
    /// `outbox` rows now).
    pub event_producer: EventProducer,
    /// Raw pool, kept alongside `metadata` because the transactional
    /// outbox (PFIX-4) needs a single Postgres transaction spanning
    /// several `INSERT`s — a shape `MetadataRepository`'s per-call methods
    /// don't (and shouldn't) expose. Also carries the push write lease
    /// (PFIX-7) and the `REF` read-model (PFIX-3).
    pub db_pool: sqlx::PgPool,
    /// Identifies this process as a lease holder (PFIX-7). Purely for
    /// diagnostics — "which node is holding this repository" has to be
    /// answerable from the `job_lease` table when a push is stuck. Fresh
    /// per process start, since a restarted node is a different holder as
    /// far as any lease it left behind is concerned.
    pub node_id: String,
    /// Task 2.2 / `REQ-OPS-007`: this node's live view of the six startup
    /// index backfills, served by `GET /cluster/backfills`. In-memory and
    /// per-process, unlike `cluster_node`'s shared Postgres rows — see
    /// [`crate::backfill_status`]'s own module doc for why a per-node
    /// answer is the only honest one here, and why the registry is built
    /// with every `AppState` rather than only in `main` (a test state's
    /// registry is simply empty, which is the truthful report for a process
    /// that spawned no backfills).
    pub backfills: Arc<BackfillRegistry>,
    /// Per-operation availability counters; liveness is intentionally not a sample.
    pub availability: Arc<crate::availability::AvailabilityMetrics>,
    /// Our own real bound loopback address, e.g. "https://127.0.0.1:54321"
    /// — used as the target for the `post-receive`/`reference-transaction`
    /// hook callbacks (P0-5). Deliberately *not* derived from the
    /// configured `bind_addr` (which may be "0.0.0.0") or from any
    /// client-facing request — hooks always run on the same host as this
    /// process (they're literal subprocess descendants), so the real bound
    /// loopback address is the only correct target regardless of how
    /// clients reach us externally.
    ///
    /// **Since the cross-architecture review's Finding 1 (2026-07-28):**
    /// this points at the *internal*, mTLS-protected listener
    /// (`internal_tls`, `main::build_internal_app`), not the public one —
    /// the two used to be the same listener, which is exactly how an
    /// anonymous caller could reach `/internal/hooks/*` with no auth at
    /// all.
    pub callback_base_url: String,
    /// File paths a hook script needs to present its client certificate to
    /// `callback_base_url` (see [`HookClientPaths`]'s doc). Threaded down
    /// through `git::smart_http::HookCallbacks` into the CGI subprocess's
    /// env, same path `callback_base_url` itself already travels.
    pub hook_client_paths: HookClientPaths,
    /// Cross-architecture review Finding 3 (2026-07-28), resolved
    /// 2026-07-29: the git-HTTP route's address → `RepoId` resolution
    /// (`git_http::resolve_repository`) survives a Postgres outage by
    /// falling back to the last successful resolution instead of hanging
    /// or erroring — see [`common::StaleWhileErrorCache`]'s doc for why
    /// this is a *different* cache shape from `authorizer`'s. `Arc`, not
    /// owned directly: `AppState` is cloned per request (axum's `State`
    /// extractor), and every clone must share the one real cache, not get
    /// its own empty one.
    pub repo_address_cache: Arc<common::StaleWhileErrorCache<String, RepoId>>,
    /// P1-11 (`ARCHITECTURE.md` §4.10) — the KMS-envelope `SecretStore`.
    /// No handler consumes this yet (no REST route, no mirror/webhook
    /// credential path exists to call it from), matching P1-9's own
    /// "crate is real and tested, nothing wires it into a route yet"
    /// precedent for `BlobStore` — wired into `AppState` now so the first
    /// real consumer (P1-14's webhook HMAC secret, or Phase 6 CI
    /// credentials) doesn't also have to touch the composition root.
    /// `#[allow(dead_code)]`: `apps/server`'s own tests exercise it
    /// directly (`resolving_a_secret_through_app_state_publishes_a_real_secret_decrypted_event`),
    /// but nothing in the non-test binary reads the field yet, which
    /// `cargo build` (without `--tests`) would otherwise warn on.
    #[allow(dead_code)]
    pub secret_store: Arc<dyn SecretStore>,
    /// P3-5 (`ARCHITECTURE.md` §3/§7/§11) — the real tantivy commit-search
    /// index. Written by `search_indexer::spawn_consumer` (its own
    /// `RepositoryUpdated` subscriber), read by `search_api::search_commits`.
    /// One real, on-disk index per process, at `AppConfig::search_index_dir`
    /// (NF-29) — **not** a path under `repo_root`, which is routinely
    /// shared across a real cluster's nodes; see that config field's own
    /// doc, and `build_state`'s own comment, for why a node-local path is
    /// the correct shape here. Was an in-RAM index until NF-29 (real
    /// measured memory cost, unbounded growth) moved it onto tantivy's
    /// already-written, already-tested `open_or_create`.
    pub search_index: Arc<search::CommitSearchIndex>,
    /// NF-35 (`new_features.md` §3.7) — the real tantivy file-content
    /// index, `search_index`'s sibling. Written by
    /// `code_search_indexer::spawn_consumer`/`spawn_backfill`, read by
    /// `search_api::search_code`. A separate on-disk directory from
    /// `search_index` (`AppConfig::search_index_dir`'s own `file-content`
    /// subdirectory, see `build_state`) — two independent tantivy
    /// `Index`es, each with its own writer lock, can't share one
    /// directory.
    pub file_content_index: Arc<search::FileContentIndex>,
    /// Parsed once from `config::AppConfig::code_search_batch_bytes` —
    /// same "narrow, explicit override after construction" shape as
    /// `validation_image_allowlist` below. `code_search_indexer`'s own
    /// module doc has the real "why" (a client-reported OOM blocker).
    pub code_search_batch_bytes: usize,
    /// P4-2 (`ARCHITECTURE.md` §4.5) — the `wasmtime`-backed WASM plugin
    /// host (`crates/plugin`). One `Engine`/`Linker` per process, shared
    /// across every request the same way `search_index` is: constructing
    /// an `Engine` isn't free, and nothing about it is per-request state.
    /// First real caller is `webhooks.rs`'s optional per-`webhook_config`
    /// payload transform.
    pub wasm_host: Arc<plugin::WasmHost>,
    /// NF-13 (`tasks/new_features_plan.md`): a shared `reqwest::Client`
    /// for outbound webhook delivery — used both by `webhooks::spawn_consumer`
    /// (replacing what used to be a fresh `reqwest::Client::new()` at
    /// that one call site) and by the new on-demand
    /// `POST .../deliveries/{delivery_id}/redeliver` handler, so a manual
    /// redelivery reuses the same connection pool the background
    /// consumer already warmed up rather than paying a fresh TLS
    /// handshake every time. Cheap to clone (internally `Arc`'d, per
    /// `reqwest`'s own docs) — the same "construct once, share" reasoning
    /// `search_index`/`wasm_host` above already establish.
    pub http_client: reqwest::Client,
    /// Phase 7, 7B (`ARCHITECTURE.md` §4.13) — the real SCIP code-intel
    /// read-model (`crates/intelligence`). Cheap to hold (a `PgPool`
    /// clone, same as `db_pool` itself); first real caller is
    /// `crates/agentgw`'s `index_repository`/`find_code_references`.
    pub code_intel: Arc<intelligence::CodeIntelIndex>,
    /// Phase 7, 7D (`ARCHITECTURE.md` §4.13's rationale graph). Cheap to
    /// hold, same reasoning as `code_intel` -- a `PgPool` clone plus four
    /// `Arc<dyn ...>` clones of trait objects `AppState` already holds
    /// (`commit_index`, `merge_requests`, `mr_reviews`, `task_references`).
    /// First real caller is `crates/agentgw`'s `explain_commit`/
    /// `record_decision` tools.
    pub rationale_graph: Arc<intelligence::RationaleGraph>,
    /// Phase 7, 7C (`ARCHITECTURE.md` §4.13's Semantic Index). A real
    /// local ONNX model (`intfloat/multilingual-e5-small` via `fastembed`,
    /// NF-38's real §5.1-decided swap off the original
    /// `BAAI/bge-small-en-v1.5`) -- decided directly with the user over an
    /// external-API-key
    /// alternative. One process-wide instance, same "construction cost
    /// isn't per-request" reasoning `search_index`/`wasm_host` already
    /// established -- loading the ONNX session isn't free, and nothing
    /// about it is per-request state.
    pub embedder: Arc<dyn intelligence::Embedder>,
    /// The real pgvector-backed store `embedder`'s own output is written
    /// to and queried from. Cheap to hold, same reasoning as
    /// `code_intel`/`rationale_graph` -- a `PgPool` clone. First real
    /// writer is `semantic_indexer`'s own `RepositoryUpdated` consumer;
    /// first real reader is `crates/agentgw`'s `semantic_search_commits`.
    pub vector_index: Arc<intelligence::PgVectorIndex>,
    /// Phase 8, 8a-5/8a-7: the `architecture.yaml` projection
    /// (`arch_source`/`arch_element`/`arch_binding`/`arch_relation`).
    /// Cheap to hold, same `PgPool`-handle reasoning as `code_intel`/
    /// `vector_index` above. Written by `architecture_import`'s own
    /// `RepositoryUpdated` consumer; read by `architecture_api`'s REST
    /// route.
    pub architecture: Arc<architecture::ArchitectureStore>,
    /// Phase 9, 9a-4/9a-5: the OpenSpec projection
    /// (`spec_source`/`spec_capability`/`spec_requirement`/
    /// `spec_scenario`/`spec_finding`). Same `PgPool`-handle reasoning as
    /// `architecture` above. Written by `spec_import`'s own
    /// `RepositoryUpdated` consumer; read by `spec_api`'s REST routes.
    pub spec: Arc<spec::SpecStore>,
    /// Phase 7, 7F: see `config::AppConfig::git_clone_base_url`'s own
    /// doc. `build_state` sets the same default `AppConfig` does; only
    /// `main()`'s real production boot path overrides it from the real
    /// config (this function deliberately takes no `AppConfig` of its
    /// own — see that override's own comment).
    pub git_clone_base_url: String,
    /// See `config::AppConfig::kata_runtime_class`'s own doc.
    pub kata_runtime_class: Option<String>,
    /// Parsed once from `config::AppConfig::validation_image_allowlist`
    /// at startup (see that field's own doc for the fail-open-empty
    /// reasoning). `build_state` defaults this to empty, the same
    /// "sensible default, only `main()`'s real boot path overrides it"
    /// shape as `git_clone_base_url`/`kata_runtime_class`.
    pub validation_image_allowlist: Vec<String>,
    /// Parsed once from `config::AppConfig::mcp_allowed_hosts` at startup,
    /// threaded into `agentgw::service`'s `StreamableHttpServerConfig` --
    /// see that config field's own doc for why this exists (rmcp's
    /// DNS-rebinding `Host` allowlist has no config knob of its own).
    /// `build_state` defaults this to rmcp's own built-in default so a
    /// helper that never touches this field still behaves like an
    /// un-configured server, not a wide-open one.
    pub mcp_allowed_hosts: Vec<String>,
    /// From `config::AppConfig::mcp_session_keep_alive_secs`: how long an MCP session may see no event, and with it
    /// how long one tool call may run. `build_state` uses the config default.
    pub mcp_session_keep_alive: std::time::Duration,
    /// Phase 5, P5-4: parsed once from `config::AppConfig::region_role`
    /// at startup (see that field's own doc) — a real, loud panic on an
    /// unrecognized value rather than a silent fallback to `Primary`.
    /// `build_state` defaults this the same way `git_clone_base_url`/
    /// `kata_runtime_class` are defaulted; only `main()`'s real
    /// production boot path overrides it from the real config.
    pub region_role: RegionRole,
    /// See `config::AppConfig::primary_base_url`'s own doc. `None` on a
    /// `Primary` node; must be `Some` for `region_forwarding`'s own
    /// middleware to do anything on a `ReadReplica` node (checked at
    /// startup in `main()`, not silently ignored).
    pub primary_base_url: Option<String>,
    /// NF-34 (`tasks/new_features_plan.md` §3.9, Git LFS): the real
    /// object store LFS blobs live in — `crates/storage::BlobStore`, real
    /// and tested since P1-9 but, per that task's own doc, wired into
    /// `AppState` with no real consumer until now. `build_state` defaults
    /// this to the real dev MinIO (`AppConfig::blob_store_*`'s own
    /// defaults), the same "sensible real default, only `main()`'s real
    /// boot path overrides it" shape `git_clone_base_url` already uses —
    /// safe here because `storage::OpenDalBlobStore::new` only builds an
    /// `opendal::Operator` handle, doing no I/O of its own (confirmed
    /// against `opendal`'s own `Operator::new` before relying on it,
    /// same discipline NF-26's `opendal` upgrade work already applied).
    pub blob_store: Arc<dyn storage::BlobStore>,
    /// `LFS_OBJECT_META` (NF-34) — see that module's own doc for why this
    /// is written only by the real Batch API's "verify" step, never by
    /// the presigned-upload response itself.
    pub lfs: Arc<dyn metadata::LfsObjectMetaRepository>,
    /// `EXTERNAL_ISSUE`/`EXTERNAL_ISSUE_COMMENT` (NF-39) — populated by
    /// `gitlab_import`'s real GitLab REST v4 client, never written
    /// directly by a route handler the way most other fields here are.
    pub external_issues: Arc<dyn metadata::ExternalIssueRepository>,
}

/// Phase 5, P5-4 (`ARCHITECTURE.md` §4.7's own geo-replication sketch —
/// "Region B — read-only git ops ... writes forwarded to Region A").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RegionRole {
    #[default]
    Primary,
    ReadReplica,
}

impl RegionRole {
    /// The only two real values `config::AppConfig::region_role` accepts
    /// — anything else is a startup-time configuration error, surfaced
    /// loudly (`main()` panics with a clear message) rather than
    /// silently defaulting to `Primary` and accepting writes a
    /// misconfigured read-replica node was never meant to accept.
    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "primary" => Ok(RegionRole::Primary),
            "read_replica" => Ok(RegionRole::ReadReplica),
            other => Err(format!(
                "unrecognized region_role {other:?} (expected \"primary\" or \"read_replica\")"
            )),
        }
    }
}
