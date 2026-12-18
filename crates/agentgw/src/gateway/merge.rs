//! The merge gate and mergeability of a merge request.

use crate::*;

/// REQ-UVE-011 (EE-1 task 3.2, defect `21dcc54c`): the authoritative
/// server-side merge gate evaluation, injected by the composition root.
/// This crate's own mirror of the gate input-gathering cannot call
/// `apps/server::merge_requests::evaluate_merge_gate_for` (wrong
/// dependency direction), so it silently missed whole gate layers (the
/// managed AI-review check, the required OpenSpec acceptance blockers) and
/// an agent's mergeability read disagreed with the server's answer for the
/// same merge request. With the injection both sides answer from the *one*
/// evaluator — there is no second evaluator to drift (the task's own
/// trap); the mirror below stays only as the fallback for composition
/// roots that inject nothing.
#[async_trait::async_trait]
pub trait AuthoritativeMergeGate: Send + Sync {
    async fn evaluate(&self, mr: &metadata::MergeRequest) -> Result<metadata::merge_gate::GateDecision, String>;
}

impl AgentGateway {
    /// Mirrors `apps/server::merge_requests::evaluate_merge_gate_for`
    /// exactly (same field names on the same shared repository traits) --
    /// unlike the git-tree check below, this needed no duplicated *logic*
    /// once `metadata::merge_gate` moved out of `apps/server` (2026-09,
    /// user-reported: this crate's own `mergeability` read was silently
    /// missing the gate dimension too), only this input-gathering glue.
    pub(crate) async fn evaluate_merge_gate(&self, mr: &MergeRequest) -> Result<metadata::merge_gate::GateDecision, McpError> {
        // REQ-UVE-011: the injected server evaluation is the one answer;
        // the mirror below is the fallback, not a second opinion.
        if let Some(gate) = &self.authoritative_gate {
            return gate.evaluate(mr).await.map_err(|e| {
                McpError::internal_error(format!("failed to evaluate the merge gate: {e}"), None)
            });
        }
        let source_tip_for_gate = self
            .resolve_branch_tip(mr.source_repo_id, &mr.source_branch)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to evaluate the merge gate: {e}"), None))?;
        let checks = self
            .check_runs
            .list_check_runs(mr.source_repo_id, &source_tip_for_gate)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to evaluate the merge gate: {e}"), None))?;
        let rules = self
            .branch_protection
            .list_effective_rules(mr.target_repo_id)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to evaluate the merge gate: {e}"), None))?;
        let target_ref_name_for_gate = format!("refs/heads/{}", mr.target_branch);
        let matched_rule = metadata::matching_rule(&rules, &target_ref_name_for_gate);
        let required_check_contexts = matched_rule.map(|rule| rule.required_check_contexts.as_slice()).unwrap_or(&[]);
        let now = chrono::Utc::now();
        let check_state = metadata::merge_gate::aggregate_required_check_state(&checks, required_check_contexts, now);
        // Backlog item 7 (tasks/impove_05_09.md, user-reported): mirrors
        // `apps/server::merge_requests::evaluate_merge_gate_for`'s own
        // identical naming of the specific blocking context(s).
        let blocking_check_contexts = metadata::merge_gate::blocking_check_contexts(&checks, required_check_contexts, now);
        let required_approvals = matched_rule.map(|r| r.required_approvals).unwrap_or(0);
        let required_human_approvals = matched_rule.map(|r| r.required_human_approvals).unwrap_or(0);
        let reviews = self
            .mr_reviews
            .list_reviews(mr.id)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to evaluate the merge gate: {e}"), None))?;
        let approvals_satisfied = metadata::required_approvals_satisfied(&reviews, required_approvals);
        let human_approvals_satisfied = metadata::required_human_approvals_satisfied(&reviews, required_human_approvals);
        let mut decision = metadata::merge_gate::evaluate(check_state, approvals_satisfied, human_approvals_satisfied, false, &blocking_check_contexts);

        // Backlog item 10 (tasks/improve_25-08.md): mirrors
        // `apps/server::merge_requests::evaluate_merge_gate_for`'s own
        // identical append -- this crate cannot call that function (wrong
        // dependency direction), so the check is duplicated here against
        // the same shared `agent_tasks` repository, same reasoning as
        // this method's own doc comment above.
        let linked_tasks = self
            .agent_tasks
            .list_for_merge_request(mr.id)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to evaluate the merge gate: {e}"), None))?;
        for task in linked_tasks.into_iter().filter(|t| !matches!(t.status, metadata::AgentTaskStatus::Done | metadata::AgentTaskStatus::Cancelled)) {
            decision.allowed = false;
            decision.reasons.push(format!("linked task not yet closed: {}", task.title));
        }

        let blocking_comments = self
            .commit_comments
            .list_comments_for_mr(mr.id)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to evaluate the merge gate: {e}"), None))?;
        for comment in blocking_comments.into_iter().filter(metadata::is_unresolved_blocking_review_task) {
            decision.allowed = false;
            decision.reasons.push(format!(
                "unresolved blocking review task {}: {}",
                comment.id, comment.body
            ));
        }

        Ok(decision)
    }
    /// `openspec/changes/mr-mergeability-status` (REQ-CR-001/002/005/006).
    /// This crate cannot call `apps/server::merge_requests::evaluate_mergeability_for`
    /// (wrong dependency direction, same reason `mr_diff_tips` above
    /// mirrors `resolve_mr_diff_tips` instead of calling it) -- so this
    /// mirrors that function's interpretation of the one real shared
    /// primitive both sides call, `GitBackend::merge_trees`, the same way
    /// `MergeRequestDetail` already mirrors `MergeRequestResponse`
    /// field-for-field (NF-22's own precedent). Live on every call,
    /// nothing cached — REQ-CR-001's own rule, not a second one.
    pub(crate) async fn evaluate_mergeability(&self, mr: &MergeRequest) -> Result<MergeabilityInfo, McpError> {
        if mr.status != MergeRequestStatus::Open || mr.is_draft {
            return Ok(MergeabilityInfo { status: "UNKNOWN", conflicting_paths: Vec::new(), gate_reasons: Vec::new(), obligations: Vec::new(), blocked_by_base: None });
        }
        if let Some(base_mr_id) = mr.stacked_on_mr_id
            && let Ok(base_mr) = self.merge_requests.get(base_mr_id).await
            && base_mr.status != MergeRequestStatus::Merged
        {
            return Ok(MergeabilityInfo {
                status: "UNKNOWN",
                conflicting_paths: Vec::new(),
                gate_reasons: Vec::new(),
                obligations: Vec::new(),
                blocked_by_base: Some(BlockedByBaseInfo { merge_request_id: base_mr_id, status: base_mr.status.as_str() }),
            });
        }
        // Mirrors `evaluate_mergeability_for`'s own order: the gate before
        // the git tree merge, matching `merge_one`'s real behavior -- if
        // the gate would refuse, whether the tree also conflicts is moot.
        let gate_decision = self.evaluate_merge_gate(mr).await?;
        if !gate_decision.allowed {
            return Ok(MergeabilityInfo { status: "GATE_BLOCKED", conflicting_paths: Vec::new(), gate_reasons: gate_decision.reasons, obligations: serde_json::to_value(&gate_decision.obligations).unwrap_or_default().as_array().cloned().unwrap_or_default(), blocked_by_base: None });
        }
        let unknown = || MergeabilityInfo { status: "UNKNOWN", conflicting_paths: Vec::new(), gate_reasons: Vec::new(), obligations: Vec::new(), blocked_by_base: None };
        let target_tip = match self.resolve_branch_tip(mr.target_repo_id, &mr.target_branch).await {
            Ok(tip) => tip,
            Err(_) => return Ok(unknown()),
        };
        let source_tip = if mr.source_repo_id == mr.target_repo_id {
            match self.resolve_branch_tip(mr.source_repo_id, &mr.source_branch).await {
                Ok(tip) => tip,
                Err(_) => return Ok(unknown()),
            }
        } else {
            let source_ref_name = format!("refs/heads/{}", mr.source_branch);
            let dest_ref = format!("refs/mr-source/{}", mr.id);
            match self.git_backend.import_ref(mr.target_repo_id, mr.source_repo_id, &source_ref_name, &dest_ref).await {
                Ok(tip) => tip,
                Err(_) => return Ok(unknown()),
            }
        };
        let base = match self.git_backend.merge_base(mr.target_repo_id, target_tip.clone(), source_tip.clone(), None).await {
            Ok(base) => base,
            Err(_) => return Ok(unknown()),
        };
        let merge_result = self
            .git_backend
            .merge_trees(mr.target_repo_id, base, target_tip, source_tip, git::MergeStrategy::Ort)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to evaluate mergeability: {e}"), None))?;
        if merge_result.conflicts.is_empty() {
            Ok(MergeabilityInfo { status: "MERGEABLE", conflicting_paths: Vec::new(), gate_reasons: Vec::new(), obligations: Vec::new(), blocked_by_base: None })
        } else {
            Ok(MergeabilityInfo { status: "CONFLICT", conflicting_paths: merge_result.conflicts, gate_reasons: Vec::new(), obligations: Vec::new(), blocked_by_base: None })
        }
    }
}
