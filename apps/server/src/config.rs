//! Layered configuration (P0-1): env vars, with sane defaults for local dev.
//! Grows with later phases (file-based config, secrets, etc.) — see
//! `ARCHITECTURE.md` §5 (figment is the chosen config crate workspace-wide).

use figment::{
    providers::{Env, Serialized},
    Figment,
};
use serde::{Deserialize, Serialize};

fn default_tokio_worker_threads() -> usize {
    std::thread::available_parallelism()
        .map(|parallelism| parallelism.get().min(16))
        .unwrap_or(4)
}

fn default_embedding_intra_threads() -> usize {
    std::thread::available_parallelism().map(|parallelism| parallelism.get().min(4)).unwrap_or(1)
}

/// Controls which historical intelligence projections are rebuilt during
/// startup. `missing` is intentionally the safe default: it preserves
/// recovery of absent projections while avoiding an operator-surprising full
/// replay on every ordinary restart. Freshness/coverage checks that make the
/// distinction between `missing` and `full` exact are added by task 3.2.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum IntelligenceBackfillMode {
    Off,
    #[default]
    Missing,
    Full,
}

const MAX_OUTBOX_INTERVAL_MS: u64 = 60 * 60 * 1000;

/// Operator-controlled relay timing. The minimum is the shortest fallback
/// sleep after a drain, the maximum is the upper bound the event-driven relay
/// may use while idle, and the delivery budget is the promised upper bound
/// for a newly committed outbox row. Keeping these values in configuration
/// lets dev, pilot and production choose a measured profile without baking a
/// broker/latency assumption into the binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutboxTimingConfig {
    pub min_idle_interval_ms: u64,
    pub max_idle_interval_ms: u64,
    pub max_delivery_delay_ms: u64,
}

impl OutboxTimingConfig {
    pub fn validate(self) -> Result<(), String> {
        if self.min_idle_interval_ms == 0 {
            return Err("APP_OUTBOX_MIN_IDLE_INTERVAL_MS must be at least 1 ms".to_string());
        }
        if self.max_idle_interval_ms < self.min_idle_interval_ms {
            return Err(format!(
                "APP_OUTBOX_MAX_IDLE_INTERVAL_MS ({}) must be greater than or equal to APP_OUTBOX_MIN_IDLE_INTERVAL_MS ({})",
                self.max_idle_interval_ms, self.min_idle_interval_ms
            ));
        }
        if self.max_idle_interval_ms > MAX_OUTBOX_INTERVAL_MS {
            return Err(format!(
                "APP_OUTBOX_MAX_IDLE_INTERVAL_MS must not exceed {MAX_OUTBOX_INTERVAL_MS} ms"
            ));
        }
        if self.max_delivery_delay_ms == 0 {
            return Err("APP_OUTBOX_MAX_DELIVERY_DELAY_MS must be at least 1 ms".to_string());
        }
        if self.max_delivery_delay_ms < self.min_idle_interval_ms {
            return Err(format!(
                "APP_OUTBOX_MAX_DELIVERY_DELAY_MS ({}) must be greater than or equal to APP_OUTBOX_MIN_IDLE_INTERVAL_MS ({})",
                self.max_delivery_delay_ms, self.min_idle_interval_ms
            ));
        }
        if self.max_delivery_delay_ms > MAX_OUTBOX_INTERVAL_MS {
            return Err(format!(
                "APP_OUTBOX_MAX_DELIVERY_DELAY_MS must not exceed {MAX_OUTBOX_INTERVAL_MS} ms"
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AppConfig {
    /// Address the HTTP server binds to, e.g. "0.0.0.0:8080".
    pub bind_addr: String,
    /// Directory containing bare git repositories (`GIT_PROJECT_ROOT` for
    /// `git http-backend`, ARCHITECTURE.md §4.9 — this is the
    /// `RepositoryStorage` hot path, local filesystem for now).
    pub repo_root: String,
    /// Comma-separated roots for independent regional git replicas.
    /// Empty keeps the existing single-root storage mode.
    pub git_replica_roots: String,
    /// Number of copies (including active) that must confirm a git write.
    pub git_replica_quorum: usize,
    /// Postgres connection string. Defaults match `docker-compose.yml`'s
    /// dev credentials.
    pub database_url: String,
    /// Kafka-protocol broker address (Redpanda by default, ARCHITECTURE.md
    /// §4.2/§5 — "Kafka protocol, not NATS").
    pub kafka_brokers: String,
    /// Keycloak realm JWKS endpoint (ARCHITECTURE.md §3.3 — enterprise
    /// auth path). Default matches `keycloak/realm-export.json`'s
    /// "platform" realm on the dev Keycloak.
    pub keycloak_jwks_url: String,
    /// The `aud` claim tokens must carry to be accepted (P1-2). Matches
    /// `keycloak/realm-export.json`'s `platform-api-audience` client scope
    /// — without that scope applied, Keycloak's default `aud` is its own
    /// built-in `"account"`, not this.
    pub keycloak_expected_audience: String,
    /// Local last-known-good JWKS snapshot. Production mounts this file read-only.
    pub keycloak_jwks_state_path: String,
    /// HMAC key for the local JWKS snapshot; deployments must override the dev default.
    pub keycloak_jwks_state_integrity_key: String,
    /// NF-26:  the base URL and realm `KeycloakAdminClient` talks to —
    /// spelled out explicitly rather than parsed back out of
    /// `keycloak_jwks_url`, matching this struct's own convention of one
    /// field per real config knob (`git_clone_base_url` alongside
    /// `bind_addr` is the same pattern already established here).
    pub keycloak_base_url: String,
    pub keycloak_realm: String,
    /// The server's own Keycloak identity for Admin API calls
    /// (`platform-server`'s service account) — never used to verify an
    /// *incoming* token (that's `keycloak_jwks_url`'s job), only to
    /// authenticate *outgoing* calls to Keycloak itself. Default secret
    /// matches `keycloak/realm-export.json`'s dev-mode fixed value — same
    /// "fixed dev secret, never a real deployment's" posture `vault_token`
    /// and the OTLP credentials below already have.
    pub keycloak_admin_client_id: String,
    pub keycloak_admin_client_secret: String,
    /// P1-11 (`ARCHITECTURE.md` §4.10): the dev KMS `SecretStore`'s
    /// KMS-envelope implementation wraps every data-encryption-key under.
    /// Default matches `docker-compose.yml`'s `vault` service (dev-mode,
    /// fixed root token — never a real deployment's credential).
    pub vault_addr: String,
    pub vault_token: String,
    /// The Transit key name `scripts/init-vault-transit.sh` creates.
    pub vault_transit_key_name: String,
    /// P2-7 (`ARCHITECTURE.md` §4.8): base URL for the real
    /// `TaskTrackerConnector` — the reference double
    /// (`scripts/task-tracker-reference-server.py`) by default; a real
    /// deployment points this at an actual tracker's own API base.
    pub task_tracker_url: String,
    /// P3-6: address the SSH git transport (`ssh_server.rs`) binds to,
    /// separate from `bind_addr` — a real git-over-SSH client always
    /// connects on its own port (conventionally 22, but a real deployment
    /// puts this behind its own listener/port regardless), never
    /// multiplexed onto the HTTP port the way `internal_tls`'s hooks
    /// listener is deliberately loopback-only rather than shared with it.
    /// **2233, not the more conventional 2222**: this sandbox's own
    /// `scripts/setup-shared-fs-mount.sh` (P1-10's `sshfs` NFS
    /// substitute) already binds 2222 for its unrelated backing `sshd` —
    /// discovered as a real port collision when the demo stand's `server`
    /// process failed to bind at startup, not assumed ahead of time.
    pub ssh_bind_addr: String,
    /// P3-6: where the SSH host key is persisted across restarts — see
    /// `ssh_server::load_or_generate_host_key`'s doc for why a fresh key
    /// every boot is not an option for a real deployment.
    pub ssh_host_key_path: String,
    /// P3-4: OpenObserve's real OTLP/gRPC ingestion endpoint
    /// (`docker-compose.yml`'s `openobserve` service, e.g.
    /// `http://127.0.0.1:5081`). `None` (the default) means tracing/logs
    /// stay stdout-JSON-only, exactly as every environment before this
    /// task already depends on — this is opt-in instrumentation, not a
    /// new hard runtime dependency. See `main.rs::init_tracing`'s own doc.
    pub otlp_endpoint: Option<String>,
    /// Basic-auth credentials for the OTLP endpoint above — only ever
    /// read when `otlp_endpoint` is `Some`. Defaults match
    /// `docker-compose.yml`'s own dev-mode OpenObserve credentials (same
    /// "fixed dev secret, never a real deployment's" posture every other
    /// dev-stack credential in this file already has — Vault's root
    /// token, Keycloak's admin password, MinIO's root credentials).
    pub otlp_auth_email: String,
    pub otlp_auth_password: String,
    /// OpenObserve's own multi-tenancy unit — `"default"` is its own
    /// always-present org, not a value this platform invented.
    pub otlp_organization: String,
    /// The OpenObserve stream both traces and logs are written to
    /// (distinguished from each other by stream *type*, not by a
    /// separate name — confirmed for real: OpenObserve auto-creates one
    /// `<name>` stream of type `traces` and one of type `logs` from the
    /// same `stream-name` gRPC metadata header).
    pub otlp_stream_name: String,
    /// Native TLS termination on the *main* listener (`bind_addr` above),
    /// off by default. `ARCHITECTURE.md`'s own deployment diagram assumes
    /// a real deployment terminates TLS upstream, at an nginx-class
    /// gateway — this flag is the one path that doesn't exist there: a
    /// self-contained "the site itself speaks HTTPS" mode for
    /// environments (this sandbox included) that never stood that gateway
    /// up. Every existing test/demo script talks plain HTTP, so this
    /// defaults `false` rather than changing any of their behavior.
    pub tls_enabled: bool,
    /// Where the main listener's TLS cert/key are persisted across
    /// restarts — same "generate once, reuse" reasoning `ssh_host_key_path`
    /// already established (a fresh self-signed cert every boot would
    /// mean re-trusting/re-clicking-through a browser warning every
    /// restart, not just once). Only read when `tls_enabled` is true.
    pub tls_cert_path: String,
    pub tls_key_path: String,
    /// Phase 7, 7F (`ARCHITECTURE.md` §4.13's Ephemeral Agent Workspace):
    /// the URL `crates/agentgw`'s `validate_proposed_change` tool gives
    /// an ephemeral k8s Job so its own in-container `git clone` can reach
    /// this server. Deliberately separate from `callback_base_url`
    /// (`main.rs`) — that one is the *internal*, mTLS-only hooks
    /// listener a `git` subprocess calls back on; this is the *public*
    /// git-over-HTTP address an arbitrary validation container clones
    /// from, a different concern with a different trust boundary. A
    /// real multi-node deployment needs this set to a real,
    /// externally-reachable address — the `127.0.0.1` default only ever
    /// works when the Job's own pod shares the server's host network
    /// (this project's own dev-stack convention, `k8s/dev-stack/*.yaml`'s
    /// `hostNetwork: true`), named here rather than assumed to work
    /// everywhere.
    pub git_clone_base_url: String,
    /// The `RuntimeClass` name (`k8s/kata-runtimeclass.yaml`'s own
    /// `kata-qemu`) `validate_proposed_change`'s own Job requests for
    /// real Kata isolation — `ARCHITECTURE.md` §4.13's own "an agent gets
    /// a sandbox... it touches nothing shared" default. `None` (the
    /// default) omits `runtimeClassName` entirely, falling back to the
    /// cluster's plain `runc` handler — most deployments of this
    /// platform won't have Kata installed at all (P4-4's own real,
    /// sudo-gated survey), so requiring it unconditionally would break
    /// every one of them; an operator who *has* done the Kata install
    /// opts in explicitly by setting this.
    pub kata_runtime_class: Option<String>,
    /// NF-1 (`tasks/new_features_plan.md`): the only container images
    /// `validate_proposed_change` will run, comma-separated (this
    /// struct's own existing convention for a list-shaped field — see
    /// `region_role`'s doc for why free text over a `Vec` here). Changed
    /// by operator request (2026-09-07) from NF-1's original fail-closed
    /// posture: the empty default now means **no restriction** — an
    /// operator who hasn't set this gets a validation tool that runs
    /// whatever image a caller names, not one that silently refuses
    /// every call. Set this to opt into an actual allowlist; once set,
    /// it is exclusive (only the named images run). Parsed once into a
    /// real `Vec<String>` at startup (`main()`), same shape as
    /// `region_role` being parsed once into `state::RegionRole`.
    pub validation_image_allowlist: String,
    /// Hostnames or `host:port` authorities the MCP `/mcp` endpoint
    /// (`rmcp::transport::streamable_http_server`) accepts in an inbound
    /// `Host` header, comma-separated (same list-shaped-field convention
    /// as `validation_image_allowlist` above). rmcp's own default
    /// (`localhost,127.0.0.1,::1`) is a DNS-rebinding guard, not a
    /// business rule -- it silently rejects every MCP call once the
    /// server is reachable under any other name (a real IP, a domain, a
    /// port-forward), which reads as "the MCP endpoint is broken" with no
    /// hint that the fix is this setting. An operator deploying under a
    /// different host MUST add it here; setting this to an empty string
    /// disables the check entirely (rmcp's own "not recommended" escape
    /// hatch, kept available but never the default).
    pub mcp_allowed_hosts: String,
    /// Idle timeout of one MCP session, in seconds (`APP_MCP_SESSION_KEEP_ALIVE_SECS`). rmcp ends a session that has
    /// seen no client message and no tool reply for this long, and a tool call in flight sends neither: with rmcp's
    /// own 300 seconds every call that ran longer (a validation Job on a cold build) was cut and its Job dropped. The
    /// default covers the one-hour deadline of a validation execution plus a margin; it is not a limit on idle clients,
    /// only on how long the server keeps an abandoned session in memory.
    pub mcp_session_keep_alive_secs: u64,
    /// NF-21: maximum MCP calls a subject may make before the sustained
    /// refill rate applies. The default (300) fits several agent runs in one
    /// session; `APP_MCP_RATE_LIMIT_BURST` raises or lowers it per stand.
    pub mcp_rate_limit_burst: f64,
    /// NF-21: tokens added to a subject's MCP bucket per second. This is an
    /// operator setting rather than a compile-time constant so production,
    /// pilot and demo traffic profiles can be chosen independently.
    pub mcp_rate_limit_refill_per_sec: f64,
    /// Pilot Track PT-6: maximum number of policy-evaluated actions for a
    /// low-risk Agent Run. This is configuration, not a compiled product
    /// limit, so a pilot can choose a smaller or larger operating envelope.
    pub agent_run_budget_low_actions: i64,
    /// Pilot Track PT-6: maximum number of policy-evaluated actions for a
    /// medium-risk Agent Run.
    pub agent_run_budget_medium_actions: i64,
    /// Pilot Track PT-6: maximum number of policy-evaluated actions for a
    /// high-risk Agent Run. High-risk runs remain human-gated as well.
    pub agent_run_budget_high_actions: i64,
    /// Comma-separated repository-relative globs permitted for low/medium
    /// risk Agent Run changes. Defaults cover this monorepo; production
    /// deployments should set the value to their own source layout.
    pub agent_run_allowed_path_globs: String,
    /// REQ-AEP-010: how long a run-scoped Agent Run grant lives. It must cover
    /// the run's own deadline plus room for the terminal report; a profile may
    /// declare a deadline of hours, so this is a deployment decision, not a
    /// compile-time constant. Bounded by `validate` so it can never become an
    /// unbounded credential (the run's end revokes it anyway).
    pub agent_run_grant_ttl_seconds: i64,
    /// `APP_CHECKPOINT_MAX_ARTIFACTS` — maximum number of artifacts in one
    /// checkpoint. Default 256, allowed 1..=4096.
    pub checkpoint_max_artifacts: usize,
    /// `APP_CHECKPOINT_MAX_ARTIFACT_BYTES` — maximum size of one artifact.
    /// Default 8 MiB, allowed 1 B..=512 MiB.
    pub checkpoint_max_artifact_bytes: u64,
    /// `APP_CHECKPOINT_MAX_TOTAL_BYTES` — maximum total size of a checkpoint's
    /// artifacts. Default 64 MiB, allowed 1 B..=4 GiB; never below
    /// `checkpoint_max_artifact_bytes`.
    pub checkpoint_max_total_bytes: u64,
    /// `APP_CHECKPOINT_DOWNLOAD_URL_TTL_SECONDS` — lifetime of a presigned
    /// artifact download URL. Default 900 s, allowed 60..=86400.
    pub checkpoint_download_url_ttl_seconds: u64,
    /// `APP_CHECKPOINT_RETENTION_DAYS` — how long a published checkpoint stays
    /// recoverable. Default 30, allowed 1..=3650.
    pub checkpoint_retention_days: i64,
    /// `APP_CONTINUATION_PACK_MAX_BYTES` — size cap of the continuation
    /// context pack written on resume. Default 32 KiB, allowed 1 B..=4 MiB.
    pub continuation_pack_max_bytes: usize,
    /// `APP_MR_DIFF_MAX_CONTENT_BYTES` — blob content one MR diff page may
    /// read for hunks. Default 4194304 (4 MiB), allowed 1 B..=256 MiB. The
    /// changed-path list is never cut by this bound.
    pub mr_diff_max_content_bytes: u64,
    /// Minimum delay before retrying a failed pull mirror. The delay is
    /// doubled for each consecutive failure and capped by the max below.
    /// These are operator settings so demo, pilot and production can choose
    /// different retry pressure without rebuilding the server.
    pub mirror_failure_backoff_base_secs: u64,
    pub mirror_failure_backoff_max_secs: u64,
    /// Period between pull-mirror scheduler sweeps. Kept configurable so a
    /// demo, pilot and production deployment can choose different freshness
    /// and database/network pressure profiles.
    pub mirror_scheduler_interval_secs: u64,
    /// Cluster-wide concurrent mirror operations, coordinated through PostgreSQL slot leases.
    pub mirror_sync_global_concurrency: usize,
    /// Concurrent mirror operations to one normalized external host across all nodes.
    pub mirror_sync_host_concurrency: usize,
    /// Concurrent mirror operations using one credential across all nodes.
    pub mirror_sync_credential_concurrency: usize,
    /// Phase 5 (P5-4, `ARCHITECTURE.md` §4.7's own geo-replication
    /// sketch): `"primary"` (the default — every existing deployment
    /// keeps behaving exactly as before) or `"read_replica"`. A
    /// `"read_replica"` node is meant to run against a region-B Postgres
    /// subscriber (P5-1) and a region-B-local `RepositoryStorage` kept
    /// current via push-mirroring (P5-3) — this field itself carries no
    /// storage wiring (that's just which `DATABASE_URL`/`repo_root` the
    /// process was started with), only the *behavioral* switch: reads
    /// are served locally, writes are forwarded to `primary_base_url`
    /// instead of being accepted and silently diverging from the real
    /// write region. Free text, not a strict enum, matching this
    /// struct's own existing convention (`tls_enabled` aside, every
    /// other mode-ish field here is a plain string) — parsed once into
    /// `state::RegionRole` at startup, where an unrecognized value is a
    /// real, loud startup failure, not a silent fallback to "primary."
    pub region_role: String,
    /// Required (and only meaningful) when `region_role = "read_replica"`
    /// — the real write region's own externally-reachable base URL,
    /// matching `ARCHITECTURE.md` §4.7's own diagram arrow ("writes
    /// forwarded to Region A"). `None` on a primary node.
    #[serde(default)]
    pub primary_base_url: Option<String>,
    /// NF-12 (`tasks/new_features_plan.md`): when `true`,
    /// `auth::authz::CasbinAuthorizer::enforce` denies an org-less
    /// resource (`Decision::AllowedUnscoped`) instead of allowing it for
    /// any authenticated caller — the P1-5 unscoped default `ARCHITECTURE.md`
    /// itself calls out as a real, tracked gap. Defaults `true` **only
    /// because `NF-11` has already run** on every environment this default
    /// matters for — the real blast radius (which org-less resources this
    /// would newly deny) is a *measured* zero on the live dogfood database
    /// at the time this default flipped, not a guess; a deployment that
    /// still has org-less repositories (this migration not yet applied)
    /// should set this `false` explicitly until it has.
    pub strict_org_scoping: bool,
    /// NF-27 (`tasks/new_features_plan.md`): the "disable-able" half of
    /// the lazy/disable-able intelligence layer — when `false`, `main()`
    /// never spawns `semantic_indexer::spawn_consumer`, so nothing in a
    /// normal deployment's background operation ever calls `.embed()`
    /// and the real ~200MB ONNX model (`NF-7`'s own measured
    /// `RssAnon`/`VmRSS` numbers) never loads. Defaults `true` —
    /// preserving every existing deployment's current behavior; an
    /// operator selling/running a smaller footprint (the "turn off the
    /// intelligence layer" framing this DoD names, not "we optimized")
    /// opts out explicitly. Semantic search itself (the MCP tool) is
    /// unaffected either way — a direct call still lazily loads the model
    /// on its own first use (`build_state`'s `LazyEmbedder`), same as
    /// today; this flag only stops the *automatic* background path.
    pub intelligence_enabled: bool,
    /// Startup replay policy for existing semantic rows/files. Keeping this
    /// separate from `intelligence_enabled` lets a memory-constrained node
    /// serve semantic search and index new events without launching a
    /// potentially large historical replay at boot. Accepted values are
    /// `off`, `missing`, and `full`; Figment rejects any other value during
    /// startup rather than silently selecting an unsafe mode.
    pub intelligence_backfill_mode: IntelligenceBackfillMode,
    /// Minimum fallback sleep used by the outbox relay while it is idle.
    /// `APP_OUTBOX_MIN_IDLE_INTERVAL_MS` is deliberately configurable so a
    /// pilot can choose its latency/empty-query tradeoff.
    pub outbox_min_idle_interval_ms: u64,
    /// Maximum idle fallback interval available to the event-driven relay.
    pub outbox_max_idle_interval_ms: u64,
    /// Maximum permitted delivery delay for a newly committed outbox row.
    pub outbox_max_delivery_delay_ms: u64,
    /// Maximum number of repository/index backfills allowed to run at once.
    /// Backfills share the Tantivy writers and the ONNX embedder; a default
    /// of one prevents several whole-repository scans from multiplying their
    /// transient memory while larger deployments can raise it explicitly.
    pub index_backfill_concurrency: usize,
    /// Tokio's default is the host's complete CPU count. That is excessive
    /// for this I/O-heavy server on high-core developer machines and creates
    /// a large virtual address-space footprint from thread stacks. This is
    /// an explicit deployment setting rather than an implicit host choice.
    pub tokio_worker_threads: usize,
    /// Maximum number of ONNX Runtime threads used inside one embedding
    /// operation.  `fastembed` otherwise defaults to every host CPU, which
    /// is unsafe for a background indexer on high-core machines.  This is a
    /// real deployment knob (`APP_EMBEDDING_INTRA_THREADS`), not a fixed
    /// production limit.
    pub embedding_intra_threads: usize,
    /// Read-only directory containing the complete local embedding model
    /// bundle. The server never downloads model files; provision this path
    /// in the image or mount it as a volume before enabling intelligence.
    pub embedding_model_dir: String,
    /// Maximum number of texts passed to one ONNX inference batch.
    ///
    /// **Safe range: 1..=32; 1 is the default and is always safe.** Raising
    /// this used to be unconditionally bad advice, and was measured to be so
    /// on 2026-09-06: at 32 the dogfood instance doubled its RSS (1.5 →
    /// 3.0 GB) and made no visible backfill progress for 195 seconds, where
    /// 1 kept progressing. The cause was not the batch size itself but the
    /// order passages reached the model in — `fastembed` pads every passage
    /// in a chunk up to the longest one beside it, so a batch of 32 that
    /// mixed one long source file with 31 short ones paid for 32 long
    /// sequences. `intelligence`'s `plan_inference_batches` now groups
    /// passages by length and budgets each chunk by token positions before
    /// the model sees them, which is what makes a larger batch
    /// trade memory for throughput rather than losing on both.
    ///
    /// The default stays at 1 because the win is a throughput/memory trade
    /// an operator should opt into per node size, not a free one: peak ONNX
    /// activation memory still scales with this value (`fastembed`
    /// preallocates `longest_in_chunk * batch_size` positions per chunk).
    /// Moving this default, or widening the documented range, means
    /// re-measuring on a real corpus first — see `REQ-OPS-008`.
    pub embedding_batch_size: usize,
    /// NF-29 (`tasks/new_features_plan.md`): where the real, node-local,
    /// on-disk tantivy commit-search index lives — **deliberately not
    /// under `repo_root`**. `repo_root` is routinely a *shared*
    /// filesystem across a real cluster's nodes (`ARCHITECTURE.md` §4.3;
    /// `shared_fs_repo_root`'s own chaos tests exercise exactly this), and
    /// tantivy's `IndexWriter` isn't multi-writer-safe — a second node
    /// opening the same on-disk index directory fails outright with
    /// `Error::FileAlreadyExists` the moment it tries to take tantivy's
    /// own write lock a first node already holds (confirmed against
    /// `tantivy::indexer::index_writer`'s own doc). Each node needs its
    /// *own* independent on-disk copy, at its own local path — the
    /// correct shape for a per-node structure under this platform's
    /// "no sticky routing" cluster model (`search_index`'s own doc in
    /// `state.rs` has the fuller reasoning, matching `policy_relay`'s
    /// identical per-node precedent). Default assumes local disk under
    /// the same working directory `repo_root`'s own default lives under —
    /// fine for this sandbox's single-node/dev-stack setup, wrong for a
    /// real multi-node deployment sharing `repo_root` over NFS/sshfs,
    /// which must point this at genuinely node-local storage instead.
    pub search_index_dir: String,
    /// A real, client-reported OOM blocker (`tasks/impr_and_errors.md`):
    /// `code_search_indexer`'s cold-start backfill used to read every
    /// eligible file in a repository's current tree into one unbounded
    /// `Vec` before writing any of it to the index — measured (a
    /// synthetic 8,000-file/112 MB repo) at a ~4.3x RSS multiplier over
    /// the raw content size, a one-time high-water-mark spike that never
    /// shrinks back down (the allocator doesn't return freed pages to the
    /// OS), proportional to whichever *single* repository being indexed
    /// is largest. `code_search_indexer::index_files_in_batches` now
    /// flushes to the real tantivy writer every time accumulated content
    /// crosses this many bytes, bounding peak memory to roughly one
    /// batch's worth regardless of repository size — configurable, not
    /// hardcoded, since the right tradeoff (memory ceiling vs. tantivy
    /// commit/segment-merge frequency) depends on the deployment's own
    /// memory budget (`docs/sizing.md`'s own per-node profiles).
    pub code_search_batch_bytes: usize,
    /// NF-34 (`tasks/new_features_plan.md` §3.9, Git LFS): which real
    /// `storage::BlobStoreConfig` variant to build — `"s3"` (the default,
    /// pointed at this dev stack's own real MinIO, `scripts/init-minio-bucket.sh`'s
    /// `blobtest` bucket) or `"fs"` (`blob_store_fs_root` below, a plain
    /// local directory via `opendal`'s own `fs` service — same "kept
    /// specifically so config-only backend selection can be exercised
    /// against a second real backend" reasoning `crates/storage`'s own
    /// `BlobStoreConfig::Fs` doc already gives). Free text, not a strict
    /// enum, matching this struct's own existing convention
    /// (`region_role`'s doc has the fuller reasoning) — parsed once in
    /// `main()`, where an unrecognized value is a real, loud startup
    /// failure.
    pub blob_store_backend: String,
    pub blob_store_s3_bucket: String,
    pub blob_store_s3_endpoint: String,
    pub blob_store_s3_region: String,
    pub blob_store_s3_access_key_id: String,
    pub blob_store_s3_secret_access_key: String,
    /// Only read when `blob_store_backend = "fs"`.
    pub blob_store_fs_root: String,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            bind_addr: "0.0.0.0:8080".to_string(),
            repo_root: "./data/repos".to_string(),
            git_replica_roots: String::new(),
            git_replica_quorum: 1,
            database_url: "postgres://platform:platform@127.0.0.1:5432/platform".to_string(),
            kafka_brokers: "127.0.0.1:9092".to_string(),
            keycloak_jwks_url:
                "http://127.0.0.1:8081/realms/platform/protocol/openid-connect/certs".to_string(),
            keycloak_expected_audience: "platform-api".to_string(),
            keycloak_jwks_state_path: "./data/keycloak-jwks.json".to_string(),
            keycloak_jwks_state_integrity_key: "platform-dev-jwks-integrity-key".to_string(),
            keycloak_base_url:  "http://127.0.0.1:8081".to_string(),
            keycloak_realm: "platform".to_string(),
            keycloak_admin_client_id: "platform-server".to_string(),
            keycloak_admin_client_secret: "platform-server-secret".to_string(),
            vault_addr: "http://127.0.0.1:8200".to_string(),
            vault_token: "platform-dev-root-token".to_string(),
            vault_transit_key_name: "platform-secrets-kek".to_string(),
            task_tracker_url: "http://127.0.0.1:9300".to_string(),
            ssh_bind_addr: "0.0.0.0:2233".to_string(),
            ssh_host_key_path: "./data/ssh_host_key".to_string(),
            otlp_endpoint: None,
            otlp_auth_email: "admin@platform.dev".to_string(),
            otlp_auth_password: "Platform-Dev-Obs1!".to_string(),
            otlp_organization: "default".to_string(),
            otlp_stream_name: "platform_server".to_string(),
            tls_enabled: false,
            tls_cert_path: "./data/server_tls_cert.pem".to_string(),
            tls_key_path: "./data/server_tls_key.pem".to_string(),
            mcp_allowed_hosts: "localhost,127.0.0.1,::1".to_string(),
            mcp_session_keep_alive_secs: 3900,
            git_clone_base_url: "http://127.0.0.1:8080".to_string(),
            kata_runtime_class: None,
            validation_image_allowlist: String::new(),
            mcp_rate_limit_burst: 300.0,
            mcp_rate_limit_refill_per_sec: 1.0,
            agent_run_budget_low_actions: 100,
            agent_run_budget_medium_actions: 50,
            agent_run_budget_high_actions: 10,
            agent_run_allowed_path_globs: "**/src/**,**/tests/**".to_string(),
            agent_run_grant_ttl_seconds: 86_400,
            checkpoint_max_artifacts: 256,
            checkpoint_max_artifact_bytes: 8 * 1024 * 1024,
            checkpoint_max_total_bytes: 64 * 1024 * 1024,
            checkpoint_download_url_ttl_seconds: 15 * 60,
            checkpoint_retention_days: 30,
            continuation_pack_max_bytes: 32 * 1024,
            mr_diff_max_content_bytes: 4 * 1024 * 1024,
            mirror_failure_backoff_base_secs: 900,
            mirror_failure_backoff_max_secs: 21600,
            mirror_scheduler_interval_secs: 300,
            mirror_sync_global_concurrency: 32,
            mirror_sync_host_concurrency: 4,
            mirror_sync_credential_concurrency: 2,
            region_role: "primary".to_string(),
            primary_base_url: None,
            strict_org_scoping: true,
            intelligence_enabled: true,
            intelligence_backfill_mode: IntelligenceBackfillMode::default(),
            outbox_min_idle_interval_ms: 250,
            outbox_max_idle_interval_ms: 5_000,
            outbox_max_delivery_delay_ms: 2_000,
            index_backfill_concurrency: 1,
            tokio_worker_threads: default_tokio_worker_threads(),
            embedding_intra_threads: default_embedding_intra_threads(),
            embedding_model_dir: "./data/embedding-model".to_string(),
            embedding_batch_size: 1,
            search_index_dir: "./data/search-index".to_string(),
            // 8 MiB: small enough to keep a single batch's transient
            // memory modest even on a memory-constrained host, large
            // enough that a real source tree doesn't trigger a tantivy
            // commit (and the segment-merge work that follows) on every
            // handful of files.
            code_search_batch_bytes: 8 * 1024 * 1024,
            blob_store_backend: "s3".to_string(),
            blob_store_s3_bucket: "blobtest".to_string(),
            blob_store_s3_endpoint: "http://127.0.0.1:9000".to_string(),
            blob_store_s3_region: "us-east-1".to_string(),
            blob_store_s3_access_key_id: "platform".to_string(),
            blob_store_s3_secret_access_key: "platform123".to_string(),
            blob_store_fs_root: "./data/blob-store".to_string(),
        }
    }
}

impl AppConfig {
    /// Loads config from environment variables prefixed `APP_` (e.g.
    /// `APP_BIND_ADDR`), layered over defaults.
    pub fn load() -> Result<Self, Box<figment::Error>> {
        Figment::from(Serialized::defaults(AppConfig::default()))
            .merge(Env::prefixed("APP_"))
            .extract()
            .map_err(Box::new)
    }

    pub fn validate(&self) -> Result<(), String> {
        OutboxTimingConfig {
            min_idle_interval_ms: self.outbox_min_idle_interval_ms,
            max_idle_interval_ms: self.outbox_max_idle_interval_ms,
            max_delivery_delay_ms: self.outbox_max_delivery_delay_ms,
        }
        .validate()?;

        const MAX_MIRROR_SYNC_CONCURRENCY: usize = 1_024;
        for (name, value) in [
            ("APP_MIRROR_SYNC_GLOBAL_CONCURRENCY", self.mirror_sync_global_concurrency),
            ("APP_MIRROR_SYNC_HOST_CONCURRENCY", self.mirror_sync_host_concurrency),
            ("APP_MIRROR_SYNC_CREDENTIAL_CONCURRENCY", self.mirror_sync_credential_concurrency),
        ] {
            if !(1..=MAX_MIRROR_SYNC_CONCURRENCY).contains(&value) {
                return Err(format!("{name} must be between 1 and {MAX_MIRROR_SYNC_CONCURRENCY}"));
            }
        }

        // REQ-AEP-010: a bounded deployment credential, never unbounded. The
        // lower bound keeps a configured value from expiring before a run can
        // report; the upper bound keeps a misconfiguration from becoming a
        // long-lived token.
        if !(60..=2_592_000).contains(&self.agent_run_grant_ttl_seconds) {
            return Err(format!(
                "APP_AGENT_RUN_GRANT_TTL_SECONDS ({}) must be between 60 and 2592000",
                self.agent_run_grant_ttl_seconds
            ));
        }
        for (name, value, min, max) in [
            ("APP_CHECKPOINT_MAX_ARTIFACTS", self.checkpoint_max_artifacts as u64, 1, 4096),
            ("APP_CHECKPOINT_MAX_ARTIFACT_BYTES", self.checkpoint_max_artifact_bytes, 1, 512 * 1024 * 1024),
            ("APP_CHECKPOINT_MAX_TOTAL_BYTES", self.checkpoint_max_total_bytes, 1, 4 * 1024 * 1024 * 1024),
            ("APP_CHECKPOINT_DOWNLOAD_URL_TTL_SECONDS", self.checkpoint_download_url_ttl_seconds, 60, 86_400),
            ("APP_CHECKPOINT_RETENTION_DAYS", self.checkpoint_retention_days as u64, 1, 3_650),
            ("APP_CONTINUATION_PACK_MAX_BYTES", self.continuation_pack_max_bytes as u64, 1, 4 * 1024 * 1024),
            ("APP_MR_DIFF_MAX_CONTENT_BYTES", self.mr_diff_max_content_bytes, 1, 256 * 1024 * 1024),
        ] {
            if !(min..=max).contains(&value) {
                return Err(format!("{name} ({value}) must be between {min} and {max}"));
            }
        }
        if self.checkpoint_max_artifact_bytes > self.checkpoint_max_total_bytes {
            return Err("APP_CHECKPOINT_MAX_ARTIFACT_BYTES must not exceed APP_CHECKPOINT_MAX_TOTAL_BYTES".into());
        }

        let replica_roots: Vec<_> = self.git_replica_roots.split(',').map(str::trim).filter(|root| !root.is_empty()).collect();
        if replica_roots.is_empty() {
            if self.git_replica_quorum != 1 {
                return Err("APP_GIT_REPLICA_QUORUM must be 1 when APP_GIT_REPLICA_ROOTS is empty".to_string());
            }
        } else {
            if replica_roots.len() < 2 {
                return Err("APP_GIT_REPLICA_ROOTS must name at least two roots".to_string());
            }
            if self.git_replica_quorum < 2 || self.git_replica_quorum > replica_roots.len() {
                return Err(format!(
                    "APP_GIT_REPLICA_QUORUM ({}) must be between 2 and the number of configured roots ({})",
                    self.git_replica_quorum, replica_roots.len()
                ));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)] // see main.rs's own test-module comment for why
mod tests {
    use super::*;

    #[test]
    fn checkpoint_limits_have_documented_defaults_and_validation() {
        let cfg = AppConfig::default();
        assert_eq!(cfg.checkpoint_max_artifacts, 256);
        assert_eq!(cfg.checkpoint_max_artifact_bytes, 8 * 1024 * 1024);
        assert_eq!(cfg.checkpoint_max_total_bytes, 64 * 1024 * 1024);
        assert_eq!(cfg.checkpoint_download_url_ttl_seconds, 900);
        assert_eq!(cfg.checkpoint_retention_days, 30);
        assert_eq!(cfg.continuation_pack_max_bytes, 32 * 1024);
        assert!(cfg.validate().is_ok(), "the defaults are a valid configuration");

        let mut bad = AppConfig::default();
        bad.checkpoint_max_artifacts = 0;
        assert!(bad.validate().unwrap_err().contains("APP_CHECKPOINT_MAX_ARTIFACTS"));

        let mut bad = AppConfig::default();
        bad.checkpoint_max_artifact_bytes = bad.checkpoint_max_total_bytes + 1;
        assert!(bad.validate().unwrap_err().contains("must not exceed APP_CHECKPOINT_MAX_TOTAL_BYTES"));
    }

    #[test]
    fn defaults_when_no_env_set() {
        // Deliberately does not touch process env — verifies the Default
        // impl directly, since mutating env vars in parallel tests is racy.
        let cfg = AppConfig::default();
        assert_eq!(cfg.bind_addr, "0.0.0.0:8080");
        assert_eq!(cfg.repo_root, "./data/repos");
        assert!(cfg.git_replica_roots.is_empty());
        assert_eq!(cfg.git_replica_quorum, 1);
        assert_eq!(cfg.database_url, "postgres://platform:platform@127.0.0.1:5432/platform");
        assert_eq!(cfg.kafka_brokers, "127.0.0.1:9092");
        assert_eq!(
            cfg.keycloak_jwks_url,
            "http://127.0.0.1:8081/realms/platform/protocol/openid-connect/certs"
        );
        assert_eq!(cfg.keycloak_expected_audience, "platform-api");
        assert_eq!(cfg.keycloak_jwks_state_path, "./data/keycloak-jwks.json");
        assert_eq!(cfg.keycloak_jwks_state_integrity_key, "platform-dev-jwks-integrity-key");
        assert_eq!(cfg.vault_addr, "http://127.0.0.1:8200");
        assert_eq!(cfg.vault_token, "platform-dev-root-token");
        assert_eq!(cfg.vault_transit_key_name, "platform-secrets-kek");
        assert_eq!(cfg.task_tracker_url, "http://127.0.0.1:9300");
        assert_eq!(cfg.ssh_bind_addr, "0.0.0.0:2233");
        assert_eq!(cfg.ssh_host_key_path, "./data/ssh_host_key");
        assert_eq!(cfg.otlp_endpoint, None);
        assert_eq!(cfg.otlp_auth_email, "admin@platform.dev");
        assert_eq!(cfg.otlp_auth_password, "Platform-Dev-Obs1!");
        assert_eq!(cfg.otlp_organization, "default");
        assert_eq!(cfg.otlp_stream_name, "platform_server");
        assert!(!cfg.tls_enabled);
        assert_eq!(cfg.tls_cert_path, "./data/server_tls_cert.pem");
        assert_eq!(cfg.tls_key_path, "./data/server_tls_key.pem");
        assert_eq!(cfg.git_clone_base_url, "http://127.0.0.1:8080");
        assert_eq!(cfg.kata_runtime_class, None);
        assert_eq!(cfg.validation_image_allowlist, "", "fail-open default -- empty means no restriction on validation image");
        assert_eq!(cfg.mcp_allowed_hosts, "localhost,127.0.0.1,::1", "matches rmcp's own StreamableHttpServerConfig default");
        assert_eq!(cfg.mcp_session_keep_alive_secs, 3900, "longer than the one-hour deadline of a validation execution");
        assert_eq!(cfg.mcp_rate_limit_burst, 300.0);
        assert_eq!(cfg.mcp_rate_limit_refill_per_sec, 1.0);
        assert_eq!(cfg.agent_run_budget_low_actions, 100);
        assert_eq!(cfg.agent_run_budget_medium_actions, 50);
        assert_eq!(cfg.agent_run_budget_high_actions, 10);
        assert_eq!(cfg.agent_run_allowed_path_globs, "**/src/**,**/tests/**");
        assert_eq!(cfg.agent_run_grant_ttl_seconds, 86_400);
        assert_eq!(cfg.mirror_failure_backoff_base_secs, 900);
        assert_eq!(cfg.mirror_failure_backoff_max_secs, 21600);
        assert_eq!(cfg.mirror_scheduler_interval_secs, 300);
        assert_eq!(cfg.mirror_sync_global_concurrency, 32);
        assert_eq!(cfg.mirror_sync_host_concurrency, 4);
        assert_eq!(cfg.mirror_sync_credential_concurrency, 2);
        assert_eq!(cfg.region_role, "primary");
        assert_eq!(cfg.primary_base_url, None);
        assert!(cfg.strict_org_scoping, "NF-11 has run, so this defaults true now");
        assert_eq!(cfg.intelligence_backfill_mode, IntelligenceBackfillMode::Missing);
        assert_eq!(cfg.outbox_min_idle_interval_ms, 250);
        assert_eq!(cfg.outbox_max_idle_interval_ms, 5_000);
        assert_eq!(cfg.outbox_max_delivery_delay_ms, 2_000);
        assert_eq!(cfg.index_backfill_concurrency, 1);
        assert!(cfg.tokio_worker_threads >= 1);
        assert!(cfg.embedding_intra_threads >= 1);
        assert_eq!(cfg.embedding_model_dir, "./data/embedding-model");
        assert!(cfg.embedding_batch_size >= 1);
        assert_eq!(cfg.code_search_batch_bytes, 8 * 1024 * 1024);
    }

    #[test]
    fn env_override_wins_over_default() {
        // figment::Jail gives each test an isolated, temp-dir-scoped
        // process-env sandbox, so this is safe to run in parallel with
        // other tests despite mutating env vars.
        //
        // The closure's `Result<(), figment::Error>` return type is
        // `Jail::expect_with`'s own signature, not ours to shrink.
        #[allow(clippy::result_large_err)]
        figment::Jail::expect_with(|jail| {
            jail.set_env("APP_BIND_ADDR", "127.0.0.1:9999");
            jail.set_env("APP_MCP_RATE_LIMIT_BURST", "100");
            jail.set_env("APP_MCP_RATE_LIMIT_REFILL_PER_SEC", "2.5");
            jail.set_env("APP_AGENT_RUN_BUDGET_LOW_ACTIONS", "11");
            jail.set_env("APP_AGENT_RUN_BUDGET_MEDIUM_ACTIONS", "9");
            jail.set_env("APP_AGENT_RUN_BUDGET_HIGH_ACTIONS", "3");
            jail.set_env("APP_AGENT_RUN_ALLOWED_PATH_GLOBS", "services/**,tests/**");
            jail.set_env("APP_AGENT_RUN_GRANT_TTL_SECONDS", "172800");
            jail.set_env("APP_MIRROR_FAILURE_BACKOFF_BASE_SECS", "17");
            jail.set_env("APP_MIRROR_FAILURE_BACKOFF_MAX_SECS", "61");
            jail.set_env("APP_MIRROR_SCHEDULER_INTERVAL_SECS", "23");
            jail.set_env("APP_MIRROR_SYNC_GLOBAL_CONCURRENCY", "12");
            jail.set_env("APP_MIRROR_SYNC_HOST_CONCURRENCY", "3");
            jail.set_env("APP_MIRROR_SYNC_CREDENTIAL_CONCURRENCY", "1");
            jail.set_env("APP_INTELLIGENCE_BACKFILL_MODE", "off");
            jail.set_env("APP_OUTBOX_MIN_IDLE_INTERVAL_MS", "100");
            jail.set_env("APP_OUTBOX_MAX_IDLE_INTERVAL_MS", "1500");
            jail.set_env("APP_OUTBOX_MAX_DELIVERY_DELAY_MS", "800");
            jail.set_env("APP_INDEX_BACKFILL_CONCURRENCY", "3");
            jail.set_env("APP_TOKIO_WORKER_THREADS", "6");
            jail.set_env("APP_EMBEDDING_INTRA_THREADS", "2");
            jail.set_env("APP_EMBEDDING_MODEL_DIR", "/opt/platform/models/multilingual-e5-small");
            jail.set_env("APP_EMBEDDING_BATCH_SIZE", "7");
            jail.set_env("APP_MCP_ALLOWED_HOSTS", "mcp.example.com,192.168.1.89:8080");
            jail.set_env("APP_MCP_SESSION_KEEP_ALIVE_SECS", "7200");
            let cfg = AppConfig::load().expect("config should load");
            assert_eq!(cfg.bind_addr, "127.0.0.1:9999");
            assert_eq!(cfg.mcp_rate_limit_burst, 100.0);
            assert_eq!(cfg.mcp_rate_limit_refill_per_sec, 2.5);
            assert_eq!(cfg.agent_run_budget_low_actions, 11);
            assert_eq!(cfg.agent_run_budget_medium_actions, 9);
            assert_eq!(cfg.agent_run_budget_high_actions, 3);
            assert_eq!(cfg.agent_run_allowed_path_globs, "services/**,tests/**");
            assert_eq!(cfg.agent_run_grant_ttl_seconds, 172_800);
            assert_eq!(cfg.mirror_failure_backoff_base_secs, 17);
            assert_eq!(cfg.mirror_failure_backoff_max_secs, 61);
            assert_eq!(cfg.mirror_scheduler_interval_secs, 23);
            assert_eq!(cfg.mirror_sync_global_concurrency, 12);
            assert_eq!(cfg.mirror_sync_host_concurrency, 3);
            assert_eq!(cfg.mirror_sync_credential_concurrency, 1);
            assert_eq!(cfg.intelligence_backfill_mode, IntelligenceBackfillMode::Off);
            assert_eq!(cfg.outbox_min_idle_interval_ms, 100);
            assert_eq!(cfg.outbox_max_idle_interval_ms, 1500);
            assert_eq!(cfg.outbox_max_delivery_delay_ms, 800);
            assert_eq!(cfg.index_backfill_concurrency, 3);
            assert_eq!(cfg.tokio_worker_threads, 6);
            assert_eq!(cfg.embedding_intra_threads, 2);
            assert_eq!(cfg.embedding_model_dir, "/opt/platform/models/multilingual-e5-small");
            assert_eq!(cfg.embedding_batch_size, 7);
            assert_eq!(cfg.mcp_allowed_hosts, "mcp.example.com,192.168.1.89:8080");
            assert_eq!(cfg.mcp_session_keep_alive_secs, 7200);
            Ok(())
        });
    }

    #[test]
    fn code_search_batch_bytes_is_configurable_via_env() {
        // The real point of this field (`tasks/impr_and_errors.md`'s OOM
        // report): the right memory/commit-frequency tradeoff depends on
        // the deployment's own memory budget, so it must be a real,
        // loadable env override, not just a compile-time constant.
        #[allow(clippy::result_large_err)]
        figment::Jail::expect_with(|jail| {
            jail.set_env("APP_CODE_SEARCH_BATCH_BYTES", "1048576");
            let cfg = AppConfig::load().expect("config should load");
            assert_eq!(cfg.code_search_batch_bytes, 1024 * 1024);
            Ok(())
        });
    }

    #[test]
    fn invalid_backfill_mode_is_rejected() {
        #[allow(clippy::result_large_err)]
        figment::Jail::expect_with(|jail| {
            jail.set_env("APP_INTELLIGENCE_BACKFILL_MODE", "sometimes");
            let error = AppConfig::load().expect_err("unknown backfill mode must fail startup validation");
            assert!(error.to_string().contains("sometimes"));
            Ok(())
        });
    }

    #[test]
    fn invalid_outbox_timing_is_rejected_before_startup() {
        assert!(OutboxTimingConfig { min_idle_interval_ms: 0, max_idle_interval_ms: 1, max_delivery_delay_ms: 1 }.validate().is_err());
        assert!(OutboxTimingConfig { min_idle_interval_ms: 1000, max_idle_interval_ms: 999, max_delivery_delay_ms: 1 }.validate().is_err());
        assert!(OutboxTimingConfig { min_idle_interval_ms: 1, max_idle_interval_ms: MAX_OUTBOX_INTERVAL_MS + 1, max_delivery_delay_ms: 1 }.validate().is_err());
        assert!(OutboxTimingConfig { min_idle_interval_ms: 1, max_idle_interval_ms: 1, max_delivery_delay_ms: 0 }.validate().is_err());
        assert!(OutboxTimingConfig { min_idle_interval_ms: 100, max_idle_interval_ms: 100, max_delivery_delay_ms: 99 }.validate().is_err());
        assert!(OutboxTimingConfig { min_idle_interval_ms: 1, max_idle_interval_ms: 1, max_delivery_delay_ms: MAX_OUTBOX_INTERVAL_MS + 1 }.validate().is_err());
    }
}
