//! Construction and configuration of the gateway.

use crate::*;

impl AgentGateway {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        db_pool: PgPool,
        authorizer: Arc<dyn Authorizer>,
        metadata: Arc<dyn MetadataRepository>,
        spec: Arc<spec::SpecStore>,
        impact_analysis: Arc<ImpactAnalysis>,
        git_backend: Arc<dyn GitBackend>,
        search_index: Arc<search::CommitSearchIndex>,
        merge_requests: Arc<dyn MergeRequestRepository>,
        branch_protection: Arc<dyn BranchProtectionRepository>,
        mr_reviews: Arc<dyn MrReviewRepository>,
        commit_comments: Arc<dyn CommitCommentRepository>,
        code_intel: Arc<intelligence::CodeIntelIndex>,
        rationale_graph: Arc<intelligence::RationaleGraph>,
        embedder: Arc<dyn intelligence::Embedder>,
        vector_index: Arc<intelligence::PgVectorIndex>,
        organizations: Arc<dyn OrganizationRepository>,
        role_bindings: Arc<dyn RoleBindingRepository>,
        system_repositories: Arc<dyn SystemRepositoryRepository>,
        git_clone_base_url: String,
        kata_runtime_class: Option<String>,
        task_references: Arc<dyn TaskReferenceRepository>,
        task_tracker: Arc<dyn TaskTrackerConnector>,
        keycloak: Arc<auth::keycloak_admin::KeycloakAdminClient>,
        image_allowlist: Vec<String>,
        check_runs: Arc<dyn CheckRunRepository>,
        agent_tasks: Arc<dyn AgentTaskRepository>,
        agent_runs: Arc<dyn AgentRunRepository>,
        context_packs: Arc<dyn ContextPackRepository>,
        checkpoints: Arc<dyn metadata::CheckpointRepository>,
        blob_store: Arc<dyn storage::BlobStore>,
        run_secret_masker: Arc<dyn RunSecretMasker>,
        mcp_audit: Arc<dyn McpAuditPublisher>,
        mcp_gateway_enabled: Arc<AtomicBool>,
    ) -> Self {
        Self {
            db_pool,
            authorizer,
            metadata,
            spec,
            impact_analysis,
            git_backend,
            search_index,
            merge_requests,
            authoritative_gate: None,
            branch_protection,
            mr_reviews,
            commit_comments,
            code_intel,
            rationale_graph,
            embedder,
            vector_index,
            organizations,
            role_bindings,
            system_repositories,
            git_clone_base_url,
            kata_runtime_class,
            task_references,
            task_tracker,
            keycloak,
            image_allowlist,
            check_runs,
            agent_tasks,
            agent_runs,
            model_ledger: None,
            context_packs,
            checkpoints,
            blob_store,
            run_secret_masker,
            mcp_audit,
            mcp_gateway_enabled,
            rate_limits: Arc::new(Mutex::new(HashMap::new())),
            rate_limit_config: RateLimitConfig::default(),
            agent_run_budget_config: AgentRunBudgetConfig::default(),
            agent_run_path_policy_config: AgentRunPathPolicyConfig::default(),
            agent_run_grant_ttl_seconds: AGENT_RUN_GRANT_TTL_DEFAULT_SECONDS,
            validation_in_flight: Arc::new(Mutex::new(HashMap::new())),
            validation_job_runner: None,
            external_mcp_secret_resolver: None,
            model_catalog_write_service: None,
            conversation_acceptance: None,
        }
    }
    /// Gives `submit_conversation_action` the server's acceptance: the same facts and the same statement as the REST action route.
    pub fn with_conversation_acceptance(mut self, service: Arc<dyn conversation_acceptance::ConversationAcceptanceService>) -> Self {
        self.conversation_acceptance = Some(service);
        self
    }
    /// REQ-UVE-011 (EE-1 task 3.2, defect `21dcc54c`): injects the server's
    /// own merge gate evaluation so MCP and REST answer from one evaluator.
    /// Omitting it keeps the historical input-gathering mirror.
    pub fn with_authoritative_merge_gate(mut self, gate: Arc<dyn AuthoritativeMergeGate>) -> Self {
        self.authoritative_gate = Some(gate);
        self
    }
    /// Gives the gateway the ledger of model requests. Without it the tool `record_agent_run_usage` refuses, and a run that ends leaves its
    /// unreported requests as they are.
    pub fn with_model_ledger(mut self, ledger: Arc<dyn model_core::ModelLedger>) -> Self {
        self.model_ledger = Some(ledger);
        self
    }
    /// Resolves org-scoped MCP credentials on every proxy call.
    pub fn with_external_mcp_secret_resolver(mut self, resolver: Arc<dyn ExternalMcpSecretResolver>) -> Self {
        self.external_mcp_secret_resolver = Some(resolver);
        self
    }
    /// Gives future model catalog tools the same server-owned write path as REST.
    pub fn with_model_catalog_write_service(mut self, service: Arc<dyn model_catalog_service::ModelCatalogWriteService>) -> Self {
        self.model_catalog_write_service = Some(service);
        self
    }
    /// The model catalog tools refuse writes when the composition root has not supplied the service.
    pub fn model_catalog_write_service(&self) -> Option<Arc<dyn model_catalog_service::ModelCatalogWriteService>> {
        self.model_catalog_write_service.clone()
    }
    /// Replaces the Kubernetes validation Job, for a composition root that has no cluster; `None`
    /// keeps the Job.
    pub fn with_validation_job_runner_if(mut self, runner: Option<ValidationJobRunner>) -> Self {
        self.validation_job_runner = runner;
        self
    }
    /// Applies operator-provided rate limits before the gateway is mounted.
    /// The builder keeps existing test fixtures on the safe defaults while
    /// letting the production composition root use `AppConfig` values.
    pub fn with_rate_limit_config(mut self, config: RateLimitConfig) -> Self {
        self.rate_limit_config = config;
        self
    }
    /// Applies operator-provided Agent Run action budgets before the gateway
    /// is mounted. Values are checked at the policy-evaluation boundary, so
    /// a refused action is still persisted as an auditable evaluation.
    pub fn with_agent_run_budget_config(mut self, config: AgentRunBudgetConfig) -> Self {
        self.agent_run_budget_config = config;
        self
    }
    /// Applies the operator-controlled low/medium-risk path allowlist. High
    /// risk decisions keep the classifier's empty path set and remain gated.
    pub fn with_agent_run_path_policy_config(mut self, config: AgentRunPathPolicyConfig) -> Self {
        self.agent_run_path_policy_config = config;
        self
    }
    /// REQ-AEP-010: the run-scoped grant's lifetime is operator configuration
    /// (`APP_AGENT_RUN_GRANT_TTL_SECONDS`), not a constant. It must cover the
    /// run's own deadline; the run's end still revokes the grant.
    pub fn with_agent_run_grant_ttl_seconds(mut self, seconds: i64) -> Self {
        self.agent_run_grant_ttl_seconds = seconds;
        self
    }
    /// NF-21: flips the kill-switch — `false` refuses every subsequent
    /// tool call (checked in `authenticate_with_kind`, before anything
    /// else) on **every** clone of this gateway, live, no restart:
    /// `mcp_gateway_enabled` is an `Arc`, so every session's own cloned
    /// `AgentGateway` (and `apps/server`'s own `AppState`, which holds
    /// the same `Arc`) observes the flip immediately. Same shape as
    /// `auth::authz::Authorizer::set_strict_org_scoping`.
    pub fn set_mcp_gateway_enabled(&self, enabled: bool) {
        self.mcp_gateway_enabled.store(enabled, Ordering::Relaxed);
    }
    /// The complement read of [`Self::set_mcp_gateway_enabled`].
    pub fn is_mcp_gateway_enabled(&self) -> bool {
        self.mcp_gateway_enabled.load(Ordering::Relaxed)
    }
    /// NF-20: a real, macro-maintained enumeration of every registered
    /// MCP tool — `Self::tool_router()` (generated by
    /// `#[tool_router(server_handler)]` below, one entry per `#[tool(...)]`
    /// method) is the actual source of truth `rmcp`'s own `tools/list`
    /// answers from; this just exposes the same list as a plain,
    /// `apps/server`-friendly type instead of leaking `rmcp::model::Tool`
    /// across the crate boundary. `apps/server`'s `GET /agent-tools`
    /// route is the one real caller — the web SPA needs this enumerable
    /// over plain REST (`tools/list` only exists behind the MCP protocol
    /// itself, at `/mcp`), and a hand-maintained array here would go
    /// stale the moment a tool is added or renamed, exactly the failure
    /// mode this task's own DoD calls "a silent allowlist gap, i.e. a
    /// security bug, not a cosmetic one." Callable with no live instance
    /// (an associated function, not a method) since the tool set itself
    /// is static, known at compile time.
    pub fn registered_tool_names() -> Vec<AgentToolInfo> {
        Self::tool_router()
            .list_all()
            .into_iter()
            .map(|t| AgentToolInfo {
                name: t.name.to_string(),
                description: t.description.map(|d| d.to_string()),
                input_schema: serde_json::Value::Object((*t.input_schema).clone()),
            })
            .collect()
    }
}
