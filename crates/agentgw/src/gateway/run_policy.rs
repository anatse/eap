//! The Agent Run: its checks, its policy and its timeline.

use crate::*;

/// The human approval for this action/facts pair, from this run or any run it
/// continues. A checkpoint continuation is a new run ID for the same operation;
/// the human decision stays bound to the exact action and facts hash, so an
/// unchanged operation does not need a second approval while a changed one
/// still does.
async fn approved_by_for_run(
    connection: &mut sqlx::PgConnection,
    run_id: Uuid,
    action: &str,
    facts_hash: &str,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "WITH RECURSIVE lineage(id, parent_run_id) AS (
             SELECT id, parent_run_id FROM agent_run WHERE id = $1
             UNION ALL
             SELECT run.id, run.parent_run_id
               FROM agent_run run
               JOIN lineage ON run.id = lineage.parent_run_id
         )
         SELECT approval.approved_by
           FROM agent_run_policy_approval approval
           JOIN lineage ON lineage.id = approval.agent_run_id
          WHERE approval.action = $2
            AND approval.facts_hash = $3
            AND approval.approver_kind = 'human'
          ORDER BY approval.created_at DESC
          LIMIT 1",
    )
    .bind(run_id)
    .bind(action)
    .bind(facts_hash)
    .fetch_optional(connection)
    .await
}

impl AgentGateway {
    /// `repo-scoped-agent-path-policy` (REQ-AEP-002): the allowed-path-globs
    /// source for a LOW/MEDIUM decision is now `agent_run_path_policy`'s own
    /// repo→org→deployment resolution, not unconditionally the deployment-
    /// wide `agent_run_path_policy_config` -- that config is now only the
    /// resolver's own fallback when no row exists at any level (its original
    /// role, before this repo/org override existed). A resolver failure
    /// (unreachable DB, corrupt row) falls back to the same deployment
    /// default rather than failing the whole policy evaluation -- the
    /// override is an operator convenience, not a trust boundary the rest of
    /// this decision depends on.
    pub(crate) async fn apply_agent_run_path_policy(&self, mut decision: RiskDecision, repo_id: RepoId) -> RiskDecision {
        if decision.risk_class != metadata::RiskClass::High {
            let default = &self.agent_run_path_policy_config.allowed_path_globs;
            decision.allowed_path_globs = match metadata::PostgresAgentRunPathPolicyRepository::new(self.db_pool.clone()).resolve_for(repo_id, default).await {
                Ok(resolved) => resolved.allowed_path_globs,
                Err(error) => {
                    tracing::warn!(%error, %repo_id, "failed to resolve repository agent-run path policy, falling back to the deployment default");
                    default.clone()
                }
            };
        }
        decision
    }
    /// Pilot Track PT-1: an action may be attributed to one active run only
    /// when that run belongs to the same repository and subject.
    pub(crate) async fn validate_agent_run(&self, repo_id: RepoId, agent_run_id: Option<Uuid>, subject: &str, bound_run_id: Option<Uuid>) -> Result<(), McpError> {
        if let Some(bound_run_id) = bound_run_id
            && agent_run_id != Some(bound_run_id)
        {
            return Err(McpError::invalid_request("this Agent Run grant may only be used with its bound agent_run_id", None));
        }
        let Some(agent_run_id) = agent_run_id else { return Ok(()) };
        let run = self.agent_runs.get(agent_run_id).await.map_err(|e| McpError::invalid_request(format!("agent_run_id is not readable: {e}"), None))?;
        if run.repo_id != repo_id {
            return Err(McpError::invalid_request("agent_run_id is not scoped to this repository", None));
        }
        if run.subject != subject {
            return Err(McpError::invalid_request("agent_run_id belongs to another subject", None));
        }
        if run.status.is_terminal() {
            return Err(McpError::invalid_request("agent_run_id is already terminal", None));
        }
        let fence: Option<bool> = sqlx::query_scalar("SELECT active FROM agent_run_fence WHERE run_id = $1")
            .bind(agent_run_id)
            .fetch_optional(&self.db_pool)
            .await
            .map_err(|error| McpError::internal_error(format!("failed to verify Agent Run fencing epoch: {error}"), None))?;
        if fence == Some(false) {
            return Err(McpError::invalid_request("agent_run_id belongs to a fenced-off ownership epoch", None));
        }
        Ok(())
    }
    /// A change set is a **System-level** operation, so its Agent Run is
    /// validated against the System rather than one repository:
    /// `agent_run.repo_id` names a single repository by its own schema, and
    /// a set spans several, so [`AgentGateway::validate_agent_run`]'s own
    /// per-repository check would reject every repository in the set but
    /// one. The grant binding -- an Agent Run grant may only ever be used
    /// with the run it is bound to -- is repository-independent and is
    /// enforced here unchanged, because that one is a real security gate
    /// rather than a scoping question.
    pub(crate) async fn validate_agent_run_for_system(&self, system_id: Uuid, agent_run_id: Option<Uuid>, subject: &str, bound_run_id: Option<Uuid>) -> Result<(), McpError> {
        if let Some(bound_run_id) = bound_run_id
            && agent_run_id != Some(bound_run_id)
        {
            return Err(McpError::invalid_request("this Agent Run grant may only be used with its bound agent_run_id", None));
        }
        let Some(agent_run_id) = agent_run_id else { return Ok(()) };
        let run = self.agent_runs.get(agent_run_id).await.map_err(|e| McpError::invalid_request(format!("agent_run_id is not readable: {e}"), None))?;
        if run.system_id != Some(system_id) {
            return Err(McpError::invalid_request("agent_run_id is not scoped to this System", None));
        }
        if run.subject != subject {
            return Err(McpError::invalid_request("agent_run_id belongs to another subject", None));
        }
        if run.status.is_terminal() {
            return Err(McpError::invalid_request("agent_run_id is already terminal", None));
        }
        Ok(())
    }
    pub(crate) fn validate_bound_run(bound_run_id: Option<Uuid>, requested_run_id: Uuid) -> Result<(), McpError> {
        if let Some(bound_run_id) = bound_run_id
            && bound_run_id != requested_run_id
        {
            return Err(McpError::invalid_request("this Agent Run grant may only access its bound run", None));
        }
        Ok(())
    }
    /// PT-6.2/PT-6.3: apply the immutable run baseline to a concrete tool
    /// action, augmenting it with facts observed from the submitted files.
    /// The evaluation is persisted before the caller is allowed to mutate
    /// Git or metadata, so a missing audit row fails closed.
    #[allow(clippy::too_many_arguments)] // one call site (open_merge_request's own tool body); a params-struct would just move the same field count into a second type the caller still fills in by hand.
    pub(crate) async fn enforce_run_policy(
        &self,
        agent_run_id: Uuid,
        subject: &str,
        tool: &str,
        paths: &[String],
        contains_deletion: bool,
        contains_binary: bool,
        changes_permission_mode: bool,
    ) -> Result<(), McpError> {
        self.enforce_run_policy_for_ref(agent_run_id, subject, tool, paths, contains_deletion, contains_binary, changes_permission_mode, None).await
    }
    /// [`Self::enforce_run_policy`] for an action that writes a named ref
    /// (`agent-run-action-scoped-protection`, REQ-AEP-010): the "protected target
    /// branch" fact belongs to the action, so it is set only when that ref is
    /// covered by a branch-protection rule. An action that writes no ref passes
    /// `None`; a run in a repository whose default branch is protected is no
    /// longer HIGH for that reason alone.
    #[allow(clippy::too_many_arguments)] // the same field count `enforce_run_policy` takes, plus the ref the action writes.
    pub(crate) async fn enforce_run_policy_for_ref(
        &self,
        agent_run_id: Uuid,
        subject: &str,
        tool: &str,
        paths: &[String],
        contains_deletion: bool,
        contains_binary: bool,
        changes_permission_mode: bool,
        target_ref: Option<&str>,
    ) -> Result<(), McpError> {
        let row: Option<(serde_json::Value, serde_json::Value)> = sqlx::query_as(
            "SELECT facts, decision FROM agent_run_policy_decision WHERE agent_run_id = $1",
        )
        .bind(agent_run_id)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(|error| McpError::internal_error(format!("failed to load Agent Run policy: {error}"), None))?;
        let Some((facts_json, baseline_json)) = row else {
            return Err(McpError::invalid_request(
                "Agent Run has no persisted risk policy decision",
                None,
            ));
        };
        let mut facts: RiskFacts = serde_json::from_value(facts_json)
            .map_err(|error| McpError::internal_error(format!("stored Agent Run policy facts are invalid: {error}"), None))?;
        let baseline_mode = baseline_json
            .get("autonomy_mode")
            .and_then(serde_json::Value::as_str)
            .and_then(metadata::AutonomyMode::parse)
            // A run created before S4 stays Strict rather than silently
            // gaining Standard on a later policy change.
            .unwrap_or(metadata::AutonomyMode::StrictControl);
        let baseline: RiskDecision = serde_json::from_value(baseline_json)
            .map_err(|error| McpError::internal_error(format!("stored Agent Run policy decision is invalid: {error}"), None))?;
        // `repo-scoped-agent-path-policy` (REQ-AEP-002): the repo/org
        // override resolves against this run's own repository, fetched
        // once here (not deferred to the escalate/human_gate branch below,
        // which only fetches it for the status transition) so every branch
        // -- allow included -- sees the same resolved globs the baseline
        // decision would have.
        let run = self.agent_runs.get(agent_run_id).await.map_err(Self::map_agent_run_error)?;
        let repo_id = run.repo_id;
        let task_tags = match run.agent_task_id {
            Some(task_id) => self.agent_tasks.get(task_id).await.map(|task| task.skill_tags).unwrap_or_default(),
            None => Vec::new(),
        };
        observe_changed_paths(&mut facts, paths);
        if let Some(target_ref) = target_ref {
            let rules = self
                .branch_protection
                .list_effective_rules(repo_id)
                .await
                .map_err(|error| McpError::internal_error(format!("failed to inspect branch policy for the action's target ref: {error}"), None))?;
            facts.protected_branch |= metadata::matching_rule(&rules, target_ref).is_some();
        }
        facts.contains_deletion |= contains_deletion;
        facts.contains_binary |= contains_binary;
        facts.changes_permission_mode |= changes_permission_mode;
        let decision = self.apply_agent_run_path_policy(metadata::evaluate_risk(&facts), repo_id).await;
        let current_autonomy = metadata::agent_autonomy_policy::resolve_for(
            &self.db_pool,
            repo_id,
            &task_tags,
            metadata::AutonomyMode::StrictControl,
            false,
        )
        .await
        .unwrap_or(metadata::ResolvedAutonomyPolicy {
            mode: metadata::AutonomyMode::StrictControl,
            source: metadata::AutonomySource::Default,
            source_org_path: None,
            mandatory: false,
        });
        // The run's starting mode is the floor: a later Strict->Standard
        // change cannot expand it. Current mandatory/task tightening does
        // apply immediately (current_autonomy is Strict).
        let autonomy_mode = if baseline_mode == metadata::AutonomyMode::StrictControl
            || current_autonomy.mode == metadata::AutonomyMode::StrictControl
        {
            metadata::AutonomyMode::StrictControl
        } else {
            metadata::AutonomyMode::StandardEngineeringAutonomy
        };

        let (mut initial_verdict, mut initial_reason) = if !decision.allow {
            if decision.risk_class > baseline.risk_class {
                ("escalate", "concrete change facts increased the minimum risk; human decision required".to_string())
            } else {
                ("human_gate", "the run risk policy requires human approval before this action".to_string())
            }
        } else if !decision.allowed_tools.iter().any(|allowed| allowed == tool) {
            ("deny", format!("tool {tool:?} is not allowed by the run risk policy"))
        } else if !paths.is_empty()
            && !decision.allowed_path_globs.is_empty()
            && paths.iter().any(|path| !decision.allowed_path_globs.iter().any(|glob| path_glob_matches(path, glob)))
        {
            ("deny", "one or more requested paths are outside the run risk policy".to_string())
        } else {
            ("allow", "the run risk policy allows this action for the observed facts".to_string())
        };
        // S4 REQ-AAU-002: Standard Engineering Autonomy may prepare the
        // change in an approved branch without a human gate. The risk facts
        // and risk class stay exactly as evaluated; this only removes the
        // intermediate approval for the preparation actions.
        if matches!(initial_verdict, "human_gate" | "escalate")
            && autonomy_mode == metadata::AutonomyMode::StandardEngineeringAutonomy
            && standard_autonomy_allows_preparation(tool, &facts, paths, &decision.allowed_path_globs)
        {
            initial_verdict = "allow";
            initial_reason = "standard engineering autonomy allows preparing this change; the risk facts remain for review and merge".to_string();
        }

        let facts_json = serde_json::to_value(&facts)
            .map_err(|error| McpError::internal_error(format!("failed to serialize policy facts: {error}"), None))?;
        let decision_json = serde_json::to_value(&decision)
            .map_err(|error| McpError::internal_error(format!("failed to serialize policy decision: {error}"), None))?;
        let facts_hash = Self::policy_facts_hash(tool, &facts, paths)?;
        // Serialize the check-and-record pair per run. Without a transaction
        // lock, two concurrent MCP sessions could both observe the last free
        // action and exceed the configured budget.
        let mut tx = self
            .db_pool
            .begin()
            .await
            .map_err(|error| McpError::internal_error(format!("failed to start Agent Run policy transaction: {error}"), None))?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(agent_run_id.to_string())
            .execute(&mut *tx)
            .await
            .map_err(|error| McpError::internal_error(format!("failed to serialize Agent Run policy evaluation: {error}"), None))?;
        let task_id: Option<Uuid> = sqlx::query_scalar("SELECT agent_task_id FROM agent_run WHERE id = $1")
            .bind(agent_run_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(|error| McpError::internal_error(format!("failed to resolve Agent Run task budget: {error}"), None))?;
        // Read the live repository override for every evaluation, inside the
        // same transaction as the reservation. `NULL` inherits the deployment
        // default; zero is an explicit unlimited budget.
        let repo_override: Option<(Option<i64>, Option<i64>, Option<i64>)> = sqlx::query_as(
            "SELECT low_actions, medium_actions, high_actions FROM agent_run_action_budget_override WHERE repo_id = $1",
        )
        .bind(repo_id.as_uuid())
        .fetch_optional(&mut *tx)
        .await
        .map_err(|error| McpError::internal_error(format!("failed to load repository Agent Run action budget: {error}"), None))?;
        let budget_limit = effective_agent_run_action_budget(repo_override, baseline.risk_class, self.agent_run_budget_config);
        let (budget_used, budget_limit, budget_exhausted) = if let Some(task_id) = task_id {
            // One atomic reservation ledger spans every run belonging to the
            // task. A failed/denied policy evaluation remains consumed: it
            // spent an attempt and must not be made free by a continuation.
            reserve_task_action_budget(&mut tx, task_id, budget_limit).await?
        } else {
            let used: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_run_policy_evaluation WHERE agent_run_id = $1")
                .bind(agent_run_id).fetch_one(&mut *tx).await
                .map_err(|error| McpError::internal_error(format!("failed to read Agent Run action budget: {error}"), None))?;
            (used, budget_limit, agent_run_action_budget_exhausted(budget_limit, used))
        };
        let approved_by: Option<String> = if matches!(initial_verdict, "human_gate" | "escalate") {
            approved_by_for_run(&mut tx, agent_run_id, tool, &facts_hash)
                .await
                .map_err(|error| McpError::internal_error(format!("failed to load Agent Run policy approval: {error}"), None))?
        } else {
            None
        };
        let (verdict, reason) = agent_run_policy_verdict(
            initial_verdict,
            initial_reason,
            budget_exhausted,
            budget_used,
            budget_limit,
            approved_by,
        );
        let evaluation_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO agent_run_policy_evaluation (id, agent_run_id, action, verdict, policy_version, risk_class, facts, decision, reason, requested_paths, facts_hash) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
        )
        .bind(evaluation_id)
        .bind(agent_run_id)
        .bind(tool)
        .bind(&verdict)
        .bind(&decision.policy_version)
        .bind(decision.risk_class.as_str())
        .bind(facts_json)
        .bind(decision_json)
        .bind(&reason)
        .bind(paths.to_vec())
        .bind(&facts_hash)
        .execute(&mut *tx)
        .await
        .map_err(|error| McpError::internal_error(format!("failed to persist Agent Run policy evaluation: {error}"), None))?;
        tx.commit()
            .await
            .map_err(|error| McpError::internal_error(format!("failed to commit Agent Run policy evaluation: {error}"), None))?;

        if verdict == "allow" {
            Ok(())
        } else {
            if matches!(verdict.as_str(), "human_gate" | "escalate")
                && let Ok(run) = self.agent_runs.get(agent_run_id).await
                && run.status == AgentRunStatus::Running
                && let Err(error) = self.agent_runs.transition(agent_run_id, subject, AgentRunStatus::WaitingHuman, Some(&reason), None, &metadata::AgentRunUsageReport::default()).await
            {
                tracing::warn!(%error, %agent_run_id, "policy gate was recorded but Agent Run could not enter waiting_human");
            }
            Err(McpError::invalid_request(
                format!("Agent Run policy {verdict}: {reason}"),
                Some(serde_json::json!({
                    "policy_evaluation_id": evaluation_id,
                    "verdict": verdict,
                    "risk_class": decision.risk_class.as_str(),
                    "reasons": decision.reasons,
                    "facts_hash": facts_hash,
                    "budget_used": budget_used + 1,
                    "budget_limit": budget_limit,
                })),
            ))
        }
    }
    pub(crate) fn policy_facts_hash(action: &str, facts: &RiskFacts, paths: &[String]) -> Result<String, McpError> {
        let payload = serde_json::json!({ "action": action, "facts": facts, "requested_paths": paths });
        let bytes = serde_json::to_vec(&payload)
            .map_err(|error| McpError::internal_error(format!("failed to serialize policy facts hash: {error}"), None))?;
        let digest = Sha256::digest(bytes);
        Ok(digest.iter().map(|byte| format!("{byte:02x}")).collect())
    }
    pub(crate) fn map_agent_run_error(error: common::Error) -> McpError {
        match error {
            common::Error::NotFound(message)
            | common::Error::Conflict(message)
            | common::Error::Forbidden(message)
            | common::Error::InvalidInput(message) => McpError::invalid_request(message, None),
            other => McpError::internal_error(format!("agent run operation failed: {other}"), None),
        }
    }
    /// Build the ordered, server-observed timeline for a run. The underlying
    /// append-only tables remain the source of truth; this projection gives an
    /// agent or auditor one explanation of what happened, including artifact
    /// and feedback identifiers, without reconstructing SQL joins themselves.
    pub(crate) async fn agent_run_timeline(&self, run_id: Uuid) -> Result<Vec<AgentRunTimelineEntry>, McpError> {
        let mut entries = Vec::new();

        type ProvenanceRow = (String, String, Option<String>, chrono::DateTime<chrono::Utc>, Option<String>, Option<Uuid>, Option<Uuid>, Option<String>, Option<Uuid>, Option<String>);
        let provenance: Vec<ProvenanceRow> = sqlx::query_as(
            "SELECT action, resource_ref, outcome, created_at, subject, repository_change_id,
                    agent_task_id, commit_sha, merge_request_id, token_kind
             FROM agent_provenance
             WHERE agent_run_id = $1
             ORDER BY created_at ASC, resource_ref ASC",
        )
        .bind(run_id)
        .fetch_all(&self.db_pool)
        .await
        .map_err(|error| McpError::internal_error(format!("failed to read Agent Run provenance: {error}"), None))?;
        for (action, resource_ref, outcome, created_at, subject, repository_change_id, agent_task_id, commit_sha, merge_request_id, token_kind) in provenance {
            entries.push(AgentRunTimelineEntry {
                event_type: "action".to_string(), action: Some(action), resource_ref: Some(resource_ref), outcome,
                subject, token_kind, repository_change_id, agent_task_id, commit_sha, merge_request_id,
                sha: None, context: None, conclusion: None, risk_class: None, verdict: None, reason: None,
                title: None, body: None, created_at,
            });
        }

        type FeedbackRow = (String, String, Option<Uuid>, Option<String>, Option<String>, Option<String>, chrono::DateTime<chrono::Utc>);
        let feedback: Vec<FeedbackRow> = sqlx::query_as(
            "SELECT topic, event_key, merge_request_id, sha, context, conclusion, created_at
             FROM agent_run_feedback_event
             WHERE agent_run_id = $1
             ORDER BY created_at ASC, id ASC
             LIMIT 200",
        )
        .bind(run_id)
        .fetch_all(&self.db_pool)
        .await
        .map_err(|error| McpError::internal_error(format!("failed to read Agent Run feedback: {error}"), None))?;
        for (topic, event_key, merge_request_id, sha, context, conclusion, created_at) in feedback {
            entries.push(AgentRunTimelineEntry {
                event_type: "feedback".to_string(), action: Some(topic), resource_ref: Some(event_key),
                outcome: None, subject: None, token_kind: None, repository_change_id: None, agent_task_id: None,
                commit_sha: None, merge_request_id, sha, context, conclusion, risk_class: None, verdict: None, reason: None,
                title: None, body: None, created_at,
            });
        }

        type PolicyRow = (Uuid, String, String, String, String, chrono::DateTime<chrono::Utc>);
        let policies: Vec<PolicyRow> = sqlx::query_as(
            "SELECT id, action, verdict, risk_class, reason, created_at
             FROM agent_run_policy_evaluation
             WHERE agent_run_id = $1
             ORDER BY created_at ASC, id ASC",
        )
        .bind(run_id)
        .fetch_all(&self.db_pool)
        .await
        .map_err(|error| McpError::internal_error(format!("failed to read Agent Run policy evaluations: {error}"), None))?;
        for (id, action, verdict, risk_class, reason, created_at) in policies {
            entries.push(AgentRunTimelineEntry {
                event_type: "policy_evaluation".to_string(), action: Some(action), resource_ref: Some(id.to_string()),
                outcome: None, subject: None, token_kind: None, repository_change_id: None, agent_task_id: None,
                commit_sha: None, merge_request_id: None, sha: None, context: None, conclusion: None,
                risk_class: Some(risk_class), verdict: Some(verdict), reason: Some(reason), title: None, body: None, created_at,
            });
        }

        type ApprovalRow = (Uuid, String, String, String, Option<String>, chrono::DateTime<chrono::Utc>);
        let approvals: Vec<ApprovalRow> = sqlx::query_as(
            "SELECT id, action, risk_class, approved_by, reason, created_at
             FROM agent_run_policy_approval
             WHERE agent_run_id = $1
             ORDER BY created_at ASC, id ASC",
        )
        .bind(run_id)
        .fetch_all(&self.db_pool)
        .await
        .map_err(|error| McpError::internal_error(format!("failed to read Agent Run human decisions: {error}"), None))?;
        for (id, action, risk_class, approved_by, reason, created_at) in approvals {
            entries.push(AgentRunTimelineEntry {
                event_type: "human_decision".to_string(), action: Some(action), resource_ref: Some(id.to_string()),
                outcome: Some("approved".to_string()), subject: Some(approved_by), token_kind: Some("human".to_string()),
                repository_change_id: None, agent_task_id: None, commit_sha: None, merge_request_id: None,
                sha: None, context: None, conclusion: None, risk_class: Some(risk_class), verdict: Some("allow".to_string()),
                reason, title: None, body: None, created_at,
            });
        }

        entries.sort_by_key(|entry| (entry.created_at, entry.event_type.clone(), entry.resource_ref.clone()));
        Ok(entries)
    }
    /// Hydrate the immutable policy decision and the complete timeline that
    /// belong to a durable run. `AgentRun` remains the lifecycle record while
    /// each append-only artifact table retains its own facts.
    pub(crate) async fn agent_run_output(&self, run: AgentRun) -> Result<AgentRunOutput, McpError> {
        let policy: Option<(Uuid, String)> = sqlx::query_as(
            "SELECT id, risk_class FROM agent_run_policy_decision WHERE agent_run_id = $1",
        )
        .bind(run.id)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(|error| McpError::internal_error(format!("failed to read Agent Run policy decision: {error}"), None))?;
        let context_pack_manifest_hash: Option<String> = sqlx::query_scalar(
            "SELECT manifest_hash FROM context_pack WHERE run_id = $1",
        )
        .bind(run.id)
        .fetch_optional(&self.db_pool)
        .await
        .map_err(|error| McpError::internal_error(format!("failed to read Agent Run Context Pack hash: {error}"), None))?;
        let agent_identity_id: Option<Uuid> = sqlx::query_scalar("SELECT agent_identity_id FROM agent_run WHERE id = $1")
            .bind(run.id).fetch_optional(&self.db_pool).await
            .map_err(|error| McpError::internal_error(format!("failed to read Agent Run identity: {error}"), None))?.flatten();
        let mut output = AgentRunOutput::from(run);
        if let Some((id, risk_class)) = policy {
            output.policy_decision_id = Some(id);
            output.risk_class = Some(risk_class);
        }
        output.context_pack_manifest_hash = context_pack_manifest_hash;
        output.agent_identity_id = agent_identity_id;
        output.timeline = self.agent_run_timeline(output.id).await?;
        Ok(output)
    }
}

/// The actions Standard Engineering Autonomy may prepare without an
/// intermediate human gate. Merge, protected refs, permission changes and
/// deletions keep the strict behaviour.
fn standard_autonomy_allows_preparation(tool: &str, facts: &metadata::RiskFacts, paths: &[String], allowed_path_globs: &[String]) -> bool {
    matches!(tool, "propose_file_change" | "create_merge_request")
        && facts.sensitive_path_count == 0
        && !facts.changes_infrastructure
        && !facts.protected_branch
        && !facts.changes_permission_mode
        && !facts.contains_deletion
        && (paths.is_empty() || allowed_path_globs.is_empty() || paths.iter().all(|path| allowed_path_globs.iter().any(|glob| path_glob_matches(path, glob))))
}

#[cfg(test)]
mod approval_lineage_tests {
    use super::approved_by_for_run;
    use sqlx::PgPool;
    use uuid::Uuid;

    async fn fixture(pool: &PgPool) -> (Uuid, Uuid) {
        let repo_id = Uuid::new_v4();
        sqlx::query("INSERT INTO repository (id, path, disk_path) VALUES ($1, $2, $3)")
            .bind(repo_id)
            .bind(format!("lineage-{repo_id}"))
            .bind("/tmp/unused")
            .execute(pool)
            .await
            .unwrap();
        let parent = Uuid::new_v4();
        let child = Uuid::new_v4();
        for (id, parent_id) in [(parent, None), (child, Some(parent))] {
            sqlx::query("INSERT INTO agent_run (id, repo_id, subject, token_kind, harness, parent_run_id) VALUES ($1, $2, 'human', 'human', 'test', $3)")
                .bind(id)
                .bind(repo_id)
                .bind(parent_id)
                .execute(pool)
                .await
                .unwrap();
        }
        (parent, child)
    }

    #[tokio::test]
    async fn an_approval_on_a_parent_authorizes_the_same_operation_on_its_continuation() {
        let pool = test_support::ephemeral_db_pool().await;
        let (parent, child) = fixture(&pool).await;
        let evaluation = Uuid::new_v4();
        let action = "propose_file_change";
        let facts_hash = "same-operation";
        sqlx::query("INSERT INTO agent_run_policy_evaluation (id, agent_run_id, action, verdict, policy_version, risk_class, facts, decision, reason, requested_paths, facts_hash) VALUES ($1, $2, $3, 'escalate', 'risk-v1', 'HIGH', '{}', '{}', 'human decision required', ARRAY['src/lib.rs'], $4)")
            .bind(evaluation)
            .bind(parent)
            .bind(action)
            .bind(facts_hash)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO agent_run_policy_approval (agent_run_id, policy_evaluation_id, action, risk_class, facts_hash, approved_by, approver_kind) VALUES ($1, $2, $3, 'HIGH', $4, 'human', 'human')")
            .bind(parent)
            .bind(evaluation)
            .bind(action)
            .bind(facts_hash)
            .execute(&pool)
            .await
            .unwrap();

        let mut connection = pool.acquire().await.unwrap();
        assert_eq!(
            approved_by_for_run(&mut connection, child, action, facts_hash).await.unwrap().as_deref(),
            Some("human"),
            "the continuation inherits the exact operation's approval"
        );
        assert_eq!(
            approved_by_for_run(&mut connection, child, action, "changed-facts").await.unwrap(),
            None,
            "a changed operation still needs its own approval"
        );
    }
    /// REQ-AAU-002: Standard autonomy may prepare auth/dependency changes in
    /// an approved branch, but merge, protected refs, permission changes and
    /// deletions keep the strict behaviour.
    #[test]
    fn standard_autonomy_allows_preparation_but_not_merge_protected_or_permissions() {
        let facts = metadata::RiskFacts {
            repository_count: 1, file_count: 2, sensitive_path_count: 0,
            changes_security: true, changes_infrastructure: false, changes_public_api: false,
            changes_shared_dependency: true, protected_branch: false, required_check_count: 0,
            required_check_contexts: Vec::new(), contains_deletion: false, contains_binary: false,
            changes_permission_mode: false,
        };
        let paths = vec!["src/auth/session.rs".to_string(), "Cargo.lock".to_string()];
        let globs = vec!["src/**".to_string(), "Cargo.lock".to_string()];
        assert!(super::standard_autonomy_allows_preparation("propose_file_change", &facts, &paths, &globs));
        assert!(super::standard_autonomy_allows_preparation("create_merge_request", &facts, &paths, &globs));
        assert!(!super::standard_autonomy_allows_preparation("merge_merge_request", &facts, &paths, &globs));
        assert!(!super::standard_autonomy_allows_preparation("propose_file_change", &facts, &["docs/readme.md".into()], &globs), "out of scope");

        let mut protected = facts.clone();
        protected.protected_branch = true;
        assert!(!super::standard_autonomy_allows_preparation("propose_file_change", &protected, &paths, &globs));
        let mut permissions = facts.clone();
        permissions.changes_permission_mode = true;
        assert!(!super::standard_autonomy_allows_preparation("propose_file_change", &permissions, &paths, &globs));
        let mut sensitive = facts.clone();
        sensitive.sensitive_path_count = 1;
        assert!(!super::standard_autonomy_allows_preparation("propose_file_change", &sensitive, &paths, &globs));
        let mut infra = facts.clone();
        infra.changes_infrastructure = true;
        assert!(!super::standard_autonomy_allows_preparation("propose_file_change", &infra, &paths, &globs));
        let mut deletion = facts;
        deletion.contains_deletion = true;
        assert!(!super::standard_autonomy_allows_preparation("propose_file_change", &deletion, &paths, &globs));
    }

}
