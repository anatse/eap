//! Every background task `serve` starts: the outbox relay, the Kafka consumers, the schedulers
//! and the periodic sweeps. Moved out of `async_main` unchanged and in the same order; the
//! boot regression test (`tests/boot_tests.rs`) checks that each consumer really starts.

use crate::*;

/// Spawns every background task, in order. Needs a running tokio runtime.
///
/// Boot-time misconfiguration fails loudly here, before the process serves a request, so
/// `panic`/`unwrap_used` are allowed for the same reason they are on `main` and `serve`.
#[allow(clippy::panic, clippy::unwrap_used)]
pub(crate) fn spawn_all(cfg: &AppConfig, state: &AppState) {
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
    agent_run_journal_retention::spawn_scheduler(state, std::time::Duration::from_secs(900));
    // managed-agent-operability 3.3 (REQ-MAR-013): a `created` Run that never started is closed and loses its grant once
    // it outlives the abandonment threshold -- the limit REQ-SCR-001 already uses for "does not hold anything back", but
    // until now nothing ended the Run or revoked what it kept. Hourly: the threshold is measured in days.
    agent_run_liveness_sweep::spawn_scheduler(
        state.db_pool.clone(),
        state.agent_runs.clone(),
        agent_run_liveness_sweep::DEFAULT_SWEEP_INTERVAL,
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
        state.mirror_sync_limiter.clone(),
        state.availability.clone(),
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
        state.mirrors.clone(),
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
    let validation_trigger_gateway = plain_agent_gateway(state);
    verify_trigger::spawn_consumer(
        &cfg.kafka_brokers,
        "verify-trigger",
        state.git_backend.clone(),
        state.merge_requests.clone(),
        state.check_runs.clone(),
        validation_trigger_gateway.clone(),
    );
    // durable-validation-runtime option B: a push to a branch with an open merge request starts `agent/validate` by itself, in a
    // repository whose administrator turned that on. Its own consumer and shared group: one run per push, never one per node.
    validation_autostart_trigger::spawn_consumer(&cfg.kafka_brokers, state.clone(), validation_trigger_gateway.clone());
    // managed-mr-ai-review task 1.2: title/status and head-SHA events queue a
    // durable AI-review run for a repository whose rule is enabled and whose
    // merge request title carries the `AI Review` marker. The rows are the
    // durable queue; the pipeline that drains them is task 1.3.
    ai_review_trigger::spawn_consumer(&cfg.kafka_brokers, state.db_pool.clone(), state.git_backend.clone(), state.merge_requests.clone(), state.metadata.clone(), state.organizations.clone());
    // managed-mr-ai-review 2.3: the drain of queued AI review runs. v1 executes reviewers through
    // the model gateway (D6's managed-role adapter is a later replacement behind the same trait).
    ai_review_worker::spawn(state.clone(), validation_trigger_gateway);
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
    product_process_human_gate::spawn_consumer(&cfg.kafka_brokers, state.db_pool.clone());
    // evidence-gated-transitions: a recorded statement about a commit decides again the transitions that wait for it.
    product_process_evidence::spawn_consumer(&cfg.kafka_brokers, state.spec.clone());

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
}

/// The gateway the event-driven validation triggers call (`verify_trigger`, `validation_autostart_trigger`): the same construction as
/// the `/mcp` route's own, so the image allowlist and the rest of the admission apply to them too. A function so a test can build it.
pub(crate) fn plain_agent_gateway(state: &AppState) -> agentgw::AgentGateway {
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
        std::sync::Arc::new(crate::agent_run_journal::ServerRunSecretMasker::new(state.clone())),
        Arc::new(mcp_audit::KafkaMcpAuditPublisher::new(state.db_pool.clone())),
        state.mcp_gateway_enabled.clone(),
    )
    .with_rate_limit_config(state.mcp_rate_limit_config)
    .with_agent_run_budget_config(state.agent_run_budget_config)
    .with_agent_run_path_policy_config(state.agent_run_path_policy_config.clone())
    .with_agent_run_grant_ttl_seconds(state.agent_run_grant_ttl_seconds)
    // REQ-UVE-011 (EE-1 task 3.2): the background gateway answers the gate
    // from the same server evaluator as REST and the mounted MCP route.
    .with_authoritative_merge_gate(Arc::new(crate::merge_requests::ServerAuthoritativeMergeGate(state.clone())))
}
