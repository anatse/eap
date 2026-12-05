//! The config-driven overrides `main` applies to the `AppState` that `build_state` returns:
//! `build_state` takes no `AppConfig` (dozens of test call sites would have to pass one),
//! so only the real boot path sets these. Moved out of `async_main` unchanged.

use crate::*;

/// Applies, in order, every config-driven override to the freshly built `state`.
///
/// Boot-time misconfiguration fails loudly here, before the process serves a request, so
/// `panic`/`unwrap_used` are allowed for the same reason they are on `main` and `async_main`.
#[allow(clippy::panic, clippy::unwrap_used)]
pub(crate) async fn apply_config(state: &mut AppState, cfg: &AppConfig, keycloak: &KeycloakJwtVerifier) {
    // Phase 7, 7F: `build_state` itself takes no `AppConfig` (every one
    // of its ~26 test call sites would need updating for two fields only
    // the real production boot path actually needs to override) --
    // `build_state` sets sensible defaults, and only the real entry
    // point overrides them from the real config, the same "narrow,
    // explicit override after construction" shape as any other
    // config-driven field this deliberately unparameterized function
    // doesn't take.
    state.availability.mark_identity_state_stale(keycloak.started_on_persisted_state());
    state.mirror_sync_limiter.configure(
        cfg.mirror_sync_global_concurrency,
        cfg.mirror_sync_host_concurrency,
        cfg.mirror_sync_credential_concurrency,
    );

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
    state.mcp_session_keep_alive = std::time::Duration::from_secs(cfg.mcp_session_keep_alive_secs);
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
    state.agent_run_grant_ttl_seconds = cfg.agent_run_grant_ttl_seconds;
    tracing::info!(
        max_artifacts = cfg.checkpoint_max_artifacts,
        max_artifact_bytes = cfg.checkpoint_max_artifact_bytes,
        max_total_bytes = cfg.checkpoint_max_total_bytes,
        download_url_ttl_seconds = cfg.checkpoint_download_url_ttl_seconds,
        retention_days = cfg.checkpoint_retention_days,
        continuation_pack_max_bytes = cfg.continuation_pack_max_bytes,
        "effective checkpoint limits"
    );
    state.mr_diff_max_content_bytes = cfg.mr_diff_max_content_bytes;
    state.checkpoint_limits = crate::agent_checkpoints::CheckpointLimits {
        max_artifacts: cfg.checkpoint_max_artifacts,
        max_artifact_bytes: cfg.checkpoint_max_artifact_bytes,
        max_checkpoint_bytes: cfg.checkpoint_max_total_bytes,
        download_url_ttl: std::time::Duration::from_secs(cfg.checkpoint_download_url_ttl_seconds),
        retention_days: cfg.checkpoint_retention_days,
        max_continuation_pack_bytes: cfg.continuation_pack_max_bytes,
    };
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
        storage::OpenDalBlobStore::new(&blob_store_config_from(cfg)).expect("failed to construct the configured blob store"),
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
}
