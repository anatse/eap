//! The bodies of the tools about validating, proposing and deleting changes, and their helpers. The tool
//! methods in `lib.rs` keep their attributes and signatures and call these.

use crate::*;

impl AgentGateway {
    pub(crate) async fn apply_review_fix_impl(
        &self,
        params: ApplyReviewFixParams,
        parts: http::request::Parts,
    ) -> Result<Json<ProposeFileChangeOutput>, McpError> {
        const TOOL: &str = "apply_review_fix";
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let (Some(run_id), Some(grant_id)) = (claims.agent_scope.agent_run_id, claims.grant_id) else {
            return Err(McpError::invalid_request("the fix requires a bound Agent Run grant", None));
        };
        if kind != auth::pat::TokenKind::Agent || params.files.is_empty() {
            return Err(McpError::invalid_request("the fix requires an agent grant and file changes", None));
        }
        let repo = RepoId::new(params.repo_id);
        for file in &params.files {
            self.authorize_tool(&claims, repo, Action::Write, TOOL, Some(&file.path)).await?;
        }
        self.validate_agent_run(repo, Some(run_id), &claims.subject, Some(run_id)).await?;
        let run = self.agent_runs.get(run_id).await.map_err(Self::map_agent_run_error)?;
        self.validate_artifact_trace(repo, run.repository_change_id, run.agent_task_id).await?;
        let trace_policy_source = self
            .enforce_agent_write_trace(repo, kind, Some(run_id), run.repository_change_id, run.agent_task_id)
            .await?;
        let mr = self.merge_requests.get(params.merge_request_id).await
            .map_err(|error| McpError::invalid_request(error.to_string(), None))?;
        if mr.source_repo_id != repo || mr.target_repo_id != repo || mr.source_branch == mr.target_branch {
            return Err(McpError::invalid_request("the fix requires distinct source and target branches in the run's repository", None));
        }
        let source_ref = format!("refs/heads/{}", mr.source_branch);
        let target_ref = format!("refs/heads/{}", mr.target_branch);
        let (paths, deletion, binary, mode_change) = policy_file_facts(&params.files);
        self.enforce_run_policy_for_ref(
            run_id, &claims.subject, TOOL, &paths, deletion, binary, mode_change, Some(&source_ref),
        ).await?;
        let ops = file_ops(&params.files)?;

        let db_error = |error: sqlx::Error| {
            McpError::internal_error(format!("failed to authorize or record the review fix: {error}"), None)
        };
        let git_error = |error: common::Error| McpError::invalid_request(error.to_string(), None);
        let mut tx = metadata::ref_lock::acquire(&self.db_pool, repo.as_uuid()).await.map_err(db_error)?;
        // Keep process version and selection stable until the guarded ref update commits.
        sqlx::query("LOCK TABLE ai_review_process IN SHARE MODE")
            .execute(&mut *tx).await.map_err(db_error)?;
        type FixSnapshot = (String, String, bool, Option<Uuid>, Option<String>, Option<String>);
        let snapshot: Option<FixSnapshot> = sqlx::query_as(
            "SELECT review.head_sha, review.base_sha, finding.confirmed_at IS NOT NULL,
                    attempt.evidence_execution_id, finding.requirement_id, comment.file_path
             FROM ai_review_fix_attempt attempt
             JOIN agent_run worker ON worker.id = attempt.agent_run_id
             JOIN personal_access_token grant_token ON grant_token.id = worker.grant_id
             JOIN ai_review_finding finding ON finding.comment_id = attempt.finding_comment_id
             JOIN commit_comment comment ON comment.id = finding.comment_id
             JOIN ai_review_run review ON review.id = finding.review_run_id
             JOIN merge_request mr ON mr.id = review.mr_id
             JOIN ai_review_generation generation ON generation.repo_id = review.repo_id AND generation.mr_id = mr.id
             JOIN LATERAL (SELECT ai_review_current_process_policy(
                 review.repo_id, mr.tags, review.process_id, review.process_version, review.selected_tag
             ) AS config) policy ON true
             WHERE worker.id = $1 AND worker.repo_id = $2 AND worker.grant_id = $3
               AND worker.status = 'running' AND grant_token.revoked_at IS NULL
               AND (grant_token.expires_at IS NULL OR grant_token.expires_at > clock_timestamp())
               AND mr.id = $4 AND mr.target_repo_id = $2 AND mr.source_repo_id = $2
               AND mr.source_branch = $5 AND mr.target_branch = $6 AND mr.status = 'open' AND NOT mr.is_draft
               AND attempt.applied_commit IS NULL
               AND comment.category = 'issue' AND comment.review_state = 'open' AND finding.severity = 'critical'
               AND review.state = 'published' AND NOT review.dry_run
               AND generation.marker_present AND generation.generation = review.generation
               AND (policy.config->>'follow_up_tasks')::boolean AND (policy.config->'auto_fix_categories') ? finding.category
               AND review.id = (
                   SELECT latest.id FROM ai_review_run latest
                   WHERE latest.repo_id = $2 AND latest.mr_id = $4 AND NOT latest.dry_run
                   ORDER BY latest.created_at DESC, latest.id DESC LIMIT 1
               )
             FOR UPDATE OF attempt
             FOR SHARE OF worker, grant_token, finding, comment, review, mr, generation",
        )
        .bind(run_id).bind(repo.as_uuid()).bind(grant_id).bind(mr.id)
        .bind(&mr.source_branch).bind(&mr.target_branch)
        .fetch_optional(&mut *tx).await.map_err(db_error)?;
        let Some((head_sha, base_sha, confirmed, evidence_id, requirement, finding_path)) = snapshot else {
            return Err(McpError::invalid_request("the review fix is no longer authorized for this merge request", None));
        };
        if !confirmed {
            let scenario_matches = crate::review_evidence::scenario_failures(&mut *tx, repo, &head_sha)
                .await.map_err(git_error)?.iter().any(|failure| {
                    evidence_id == Some(failure.execution_id)
                        && requirement.as_deref() == Some(failure.requirement_id.as_str())
                });
            let declared_matches = if !scenario_matches {
                if let (Some(evidence_id), Some(finding_path)) = (evidence_id, finding_path) {
                    let head_oid = common::Oid::new(head_sha.clone()).map_err(git_error)?;
                    if let Some(task_graph) = self.git_backend.read_blob_at_path(repo, head_oid, ".platform/tasks.yaml").await.map_err(git_error)? {
                        crate::review_evidence::declared_check_failures(
                            &mut *tx, repo, &head_sha, &task_graph, &finding_path,
                        ).await.map_err(git_error)?.contains(&evidence_id)
                    } else {
                        false
                    }
                } else {
                    false
                }
            } else {
                false
            };
            if !scenario_matches && !declared_matches {
                return Err(McpError::invalid_request("the fix no longer has current confirmation or scenario evidence", None));
            }
        }
        let default_branch = self.git_backend.resolve_head(repo).await.map_err(git_error)?;
        if default_branch.as_deref() == Some(mr.source_branch.as_str()) || default_branch.is_none() {
            return Err(McpError::invalid_request("the fix requires a non-default source branch", None));
        }
        let head = self.resolve_branch_tip(repo, &mr.source_branch).await?;
        let target = self.resolve_branch_tip(repo, &mr.target_branch).await?;
        let base = self.git_backend.merge_base(repo, head.clone(), target.clone(), None).await.map_err(git_error)?;
        if head.as_str() != head_sha || base.as_str() != base_sha {
            return Err(McpError::invalid_request("the review head or merge base changed", None));
        }
        let tree = self.git_backend.write_tree_with_files(repo, head.clone(), &ops).await.map_err(git_error)?;
        if self.git_backend.diff_tree_paths(repo, head.clone(), tree.clone()).await.map_err(git_error)?.is_empty() {
            return Err(McpError::invalid_request("the fix contains no repository changes", None));
        }
        let signature = git::Signature { name: "AI Review".into(), email: "ai-review@platform.invalid".into() };
        let commit = self.git_backend.create_commit(
            repo, tree, std::slice::from_ref(&head), signature, &params.message,
        ).await.map_err(git_error)?;
        let update = auth::branch_protection::RefUpdate {
            old: head_sha.clone(), new: commit.to_string(), refname: source_ref.clone(),
        };
        let protection = auth::branch_protection::evaluate_ref_updates(
            self.branch_protection.as_ref(),
            self.git_backend.as_ref(),
            self.authorizer.as_ref(),
            &self.keycloak,
            repo,
            &claims.subject,
            std::slice::from_ref(&update),
            None,
        ).await.map_err(git_error)?;
        if let auth::branch_protection::RefUpdateDecision::Denied(rejection) = protection {
            return Err(McpError::invalid_request(format!("the source branch matches protected pattern {:?}", rejection.pattern), None));
        }
        sqlx::query("UPDATE ai_review_fix_attempt SET applied_commit = $2, applied_at = now() WHERE agent_run_id = $1")
            .bind(run_id).bind(commit.as_str()).execute(&mut *tx).await.map_err(db_error)?;
        metadata::outbox::record_repository_updated(
            &mut *tx, repo.as_uuid(), &source_ref, &head_sha, commit.as_str(),
        ).await.map_err(db_error)?;
        self.git_backend.update_ref_with_target_guard(repo, &source_ref, &head, &commit, &target_ref, &target)
            .await.map_err(git_error)?;
        tx.commit().await.map_err(db_error)?;
        let trace = ProvenanceMeta {
            agent_run_id: Some(run_id),
            agent_task_id: run.agent_task_id,
            repository_change_id: run.repository_change_id,
            merge_request_id: Some(mr.id),
            commit_sha: Some(commit.to_string()),
            previous_commit_sha: Some(head_sha),
            trace_policy_source,
            ..Default::default()
        };
        self.record_provenance(repo, &claims.subject, kind, TOOL, &source_ref, None, &trace).await;
        Ok(Json(ProposeFileChangeOutput {
            commit: commit.to_string(),
            branch: mr.source_branch,
            merge_request_id: Some(mr.id),
            merge_parent: None,
            resolved_paths: None,
            merged_paths: None,
            merged_path_count: None,
        }))
    }

    pub(crate) async fn run_required_acceptance_impl(&self, params: RunRequiredAcceptanceParams, parts: http::request::Parts) -> Result<Json<ValidateProposedChangeOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_tool(
            &claims,
            repo_id,
            Action::Write,
            "run_required_acceptance",
            None,
        )
        .await?;
        self.validate_agent_run(
            repo_id,
            params.agent_run_id,
            &claims.subject,
            claims.agent_scope.agent_run_id,
        )
        .await?;
        if let Some(agent_run_id) = params.agent_run_id {
            self.enforce_run_policy(
                agent_run_id,
                &claims.subject,
                "run_required_acceptance",
                &[],
                false,
                false,
                false,
            )
            .await?;
        }
        let sha = self.resolve_ref(repo_id, &params.r#ref).await?;
        let (commands, mut evidence) = self.resolve_required_acceptance_commands(
            repo_id,
            &sha,
            &params.spec_path,
            &params.capability_id,
            &params.requirement_id,
            &params.scenario_key,
            &params.verification_context,
        )
        .await?;
        let check_context = format!(
            "acceptance/{}/{}",
            evidence.scenario_key, evidence.verification_context
        );
        // EE-1 correction tasks 1.1/1.2 (REQ-UVE-004/005/006, design D-1/D-2):
        // when the general suite's trusted results cover every declared test on
        // this exact SHA, the acceptance evidence is formed from them and no
        // Job is reserved. With partial coverage only the missing tests are
        // executed; anything the plan holds back takes the physical path
        // unchanged (design D-4).
        let checks = acceptance_required_checks(&commands, &evidence);
        let coverage = self.reused_acceptance_coverage(repo_id, &sha, &commands, &evidence).await?;
        if let Some(full) = coverage.as_ref().and_then(|coverage| coverage.full.as_ref()) {
            return self.record_reused_acceptance(repo_id, sha, &check_context, &evidence, full, &claims.subject, kind, &ProvenanceMeta {
                model_id: params.model_id.clone(),
                session_id: Self::session_id_header(&parts),
                prompt_hash: params.prompt_hash.clone(),
                agent_run_id: params.agent_run_id,
                ..Default::default()
            }).await.map(Json);
        }
        let Some(coverage) = coverage else {
            // D-4: nothing test-based to plan — the physical path unchanged,
            // no workload deduplication.
            let meta = ProvenanceMeta {
                model_id: params.model_id.clone(),
                session_id: Self::session_id_header(&parts),
                prompt_hash: params.prompt_hash.clone(),
                agent_run_id: params.agent_run_id,
                ..Default::default()
            };
            if params.queue_only {
                return self.queue_required_acceptance(repo_id, &sha, &params.image, &claims.subject, &meta, commands, &check_context, evidence, None).await.map(Json);
            }
            return self.run_validation_with_commands(
                repo_id, sha, &params.image, &[], None, &claims.subject, kind, "run_required_acceptance",
                &meta, Some(commands), &check_context, Some(evidence), None,
            ).await.map(Json);
        };
        let missing = coverage.missing_identities;
        let held = coverage.held_identities;
        let (missing_commands, rerun_identities) = if !missing.is_empty() {
            commands_with_missing_identities(&commands, &missing)
        } else {
            (Vec::new(), Vec::new())
        };
        // Task 1.3 (D-3, REQ-UVE-007): the dispatch deduplicates on the
        // workload identity (SHA + identities + configuration), never on the
        // scenario key or check context — two scenario keys with the same
        // obligations share one physical execution.
        let idempotency_material = acceptance_workload_material(sha.as_str(), &missing, &checks);
        let meta = ProvenanceMeta {
            model_id: params.model_id.clone(),
            session_id: Self::session_id_header(&parts),
            prompt_hash: params.prompt_hash.clone(),
            agent_run_id: params.agent_run_id,
            ..Default::default()
        };
        if params.queue_only && !held.is_empty() {
            return Err(McpError::invalid_request(
                "some acceptance identities are already held; retry after their execution finishes",
                None,
            ));
        }
        if missing_commands.is_empty() {
            // Nothing free to run: every still-missing identity is held by an
            // active workload or awaits reconciliation. Durable ownership (D-3,
            // REQ-UVE-007): wait for the owner's trusted results; never take
            // over, never re-dispatch. Fail closed when nothing lands.
            return match self.await_reused_acceptance(repo_id, &sha, &commands, &evidence).await? {
                Some(full) => self.record_reused_acceptance(repo_id, sha, &check_context, &evidence, &full, &claims.subject, kind, &meta).await.map(Json),
                None => Err(McpError::invalid_request(
                    "required acceptance identities are held by other unfinished work or awaiting reconciliation and no execution is producing them; nothing was dispatched (fail-closed)",
                    None,
                )),
            };
        }
        let repo_uuid = repo_id.as_uuid().to_string();
        let workload_hashes = acceptance_workload_hashes(&repo_uuid, sha.as_str(), &checks, &missing);
        let intents = metadata::verification_identity::VerificationIntentRepository::new(self.db_pool.clone());
        for hash in &workload_hashes {
            let intent = intents.get(hash).await.map_err(|error| McpError::internal_error(error.to_string(), None))?;
            evidence.workloads.push((hash.clone(), intent.attempt));
        }
        if params.queue_only {
            return self.queue_required_acceptance(repo_id, &sha, &params.image, &claims.subject, &meta, missing_commands, &check_context, evidence, Some(&idempotency_material)).await.map(Json);
        }
        let mut run = self.run_validation_with_commands(
            repo_id,
            sha.clone(),
            &params.image,
            &[],
            None,
            &claims.subject,
            kind,
            "run_required_acceptance",
            &meta,
            Some(missing_commands),
            &check_context,
            Some(evidence.clone()),
            Some(idempotency_material.as_str()),
        )
        .await?;
        // A plain winner (ran every required identity itself) reports as
        // before. A deduplicated loser (it waited on the owner's execution) or
        // a partially held workload still owes its own check context the
        // reuse-backed evidence: wait for the held identities to land, then
        // record it; fail closed when they never do.
        if run.source_execution_ids.is_empty() && held.is_empty() {
            // The dispatch's workloads reached a terminal state: fenced CAS.
            metadata::verification_planner::VerificationPlanner::new(self.db_pool.clone())
                .transition_workloads(&workload_hashes, &["queued", "running"], if run.succeeded { "succeeded" } else { "failed" })
                .await;
            if !rerun_identities.is_empty() {
                run.logs = format!(
                    "{}\nnote: covered identit{} {} were re-run inside their shared declared invocation (trimming granularity is one invocation)",
                    run.logs,
                    if rerun_identities.len() == 1 { "y" } else { "ies" },
                    rerun_identities.join(", ")
                );
            }
            return Ok(Json(run));
        }
        match self.await_reused_acceptance(repo_id, &sha, &commands, &evidence).await? {
            Some(full) => self.record_reused_acceptance(repo_id, sha, &check_context, &evidence, &full, &claims.subject, kind, &meta).await.map(Json),
            None => Ok(Json(run)),
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn queue_required_acceptance(
        &self,
        repo_id: RepoId,
        sha: &common::Oid,
        image: &str,
        subject: &str,
        meta: &ProvenanceMeta,
        commands: Vec<ValidationCommand>,
        context: &str,
        evidence: AcceptanceEvidence,
        workload_key: Option<&str>,
    ) -> Result<ValidateProposedChangeOutput, McpError> {
        let task_id = evidence.task_id.clone();
        let reserved = self.reserve_validation_execution(
            repo_id, sha, image, &[], subject, meta, Some(commands), context,
            &Some(evidence), workload_key, false, false,
        ).await?;
        let execution = reserved.reservation.execution;
        Ok(ValidateProposedChangeOutput {
            execution_id: Some(execution.id),
            succeeded: false,
            outcome: execution.status,
            logs: String::new(),
            sandbox_profile: reserved.sandbox_profile,
            implementation_sha: Some(sha.to_string()),
            check_context: Some(context.to_owned()),
            evidence_url: Some(validation_target_url(repo_id, execution.id)),
            task_id: Some(task_id),
            reused_identities: Vec::new(),
            source_execution_ids: Vec::new(),
        })
    }

    /// The plan-backed reuse decision of `run_required_acceptance`: identities are the test
    /// filters of the scenario's declared test invocations, the execution configuration is the
    /// task command itself, and `VerificationPlanner` owns the durable intent and reservations.
    /// `None` when there is nothing test-based to plan or the plan holds something back (design
    /// D-4: the caller then runs the physical path unchanged).
    async fn reused_acceptance_coverage(
        &self,
        repo_id: RepoId,
        sha: &common::Oid,
        commands: &[ValidationCommand],
        evidence: &AcceptanceEvidence,
    ) -> Result<Option<metadata::verification_planner::AcceptanceCoverage>, McpError> {
        let checks = acceptance_required_checks(commands, evidence);
        if checks.is_empty() {
            return Ok(None);
        }
        let trusted = metadata::verification_reuse::trusted_executions_for_sha(&self.db_pool, repo_id.as_uuid(), sha.as_str())
            .await
            .map_err(|error| McpError::internal_error(format!("failed to read trusted verification results: {error}"), None))?;
        metadata::verification_planner::VerificationPlanner::new(self.db_pool.clone())
            .acceptance_coverage(
                &repo_id.as_uuid().to_string(),
                sha.as_str(),
                &checks,
                &trusted,
                &evidence.canonical_scenario_id,
                &evidence.scenario_fingerprint,
                metadata::verification_identity::RetryPolicy { max_attempts: 1 },
            )
            .await
            .map(|coverage| coverage.filter(|coverage| coverage.full.is_some() || !coverage.missing_identities.is_empty() || !coverage.held_identities.is_empty()))
            .map_err(|error| McpError::internal_error(format!("failed to plan acceptance coverage: {error}"), None))
    }

    /// Task 1.3 (D-3, REQ-UVE-007): bounded wait for a held workload's
    /// durable owner to land trusted results. `None` — nothing is executing
    /// them anymore or the deadline passed: the caller must not form
    /// positive evidence (fail-closed), only reconcile or run physically.
    async fn await_reused_acceptance(
        &self,
        repo_id: RepoId,
        sha: &common::Oid,
        commands: &[ValidationCommand],
        evidence: &AcceptanceEvidence,
    ) -> Result<Option<metadata::verification_planner::ReusableCoverage>, McpError> {
        let deadline = chrono::Utc::now()
            + chrono::Duration::seconds(crate::validation_deadline_seconds(std::env::var("APP_VALIDATION_DEADLINE_SECONDS").ok().as_deref()));
        loop {
            if let Some(coverage) = self.reused_acceptance_coverage(repo_id, sha, commands, evidence).await?
                && let Some(full) = coverage.full
            {
                return Ok(Some(full));
            }
            let active = metadata::PostgresValidationExecutionRepository::new(self.db_pool.clone())
                .active_for_commits(&[repo_id.as_uuid()], &[sha.to_string()])
                .await
                .map_err(|error| McpError::internal_error(format!("failed to read active validation executions: {error}"), None))?;
            if chrono::Utc::now() >= deadline {
                return Ok(None);
            }
            if active.is_empty() {
                // The last producer just went terminal: one final coverage
                // read, because the trusted results may have landed after the
                // check above (never fail closed on a race alone).
                if let Some(coverage) = self.reused_acceptance_coverage(repo_id, sha, commands, evidence).await?
                    && let Some(full) = coverage.full
                {
                    return Ok(Some(full));
                }
                return Ok(None);
            }
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
    }

    /// The success half of `run_required_acceptance` with no execution of its own: the same
    /// `acceptance/<scenario_key>/<context>` Check Run the physical path writes, bound to the
    /// same scenario identity, citing the suite executions it reuses — the Merge Gate verifies
    /// those citations against the server-internal records exactly as it does a run's own.
    #[allow(clippy::too_many_arguments)]
    async fn record_reused_acceptance(
        &self,
        repo_id: RepoId,
        sha: common::Oid,
        check_context: &str,
        evidence: &AcceptanceEvidence,
        coverage: &metadata::verification_planner::ReusableCoverage,
        subject: &str,
        kind: auth::pat::TokenKind,
        meta: &ProvenanceMeta,
    ) -> Result<ValidateProposedChangeOutput, McpError> {
        let source = coverage.source_execution_ids[0];
        let target_url = validation_target_url(repo_id, source);
        let details = serde_json::json!({
            "outcome": "completed",
            "implementation_sha": sha.to_string(),
            "requirement_id": evidence.requirement_id,
            "scenario_key": evidence.scenario_key,
            "canonical_scenario_id": evidence.canonical_scenario_id,
            "scenario_fingerprint": evidence.scenario_fingerprint,
            "verification_context": evidence.verification_context,
            "command": evidence.command,
            "task_id": evidence.task_id,
            "execution_id": source,
            "reused": true,
            "source_execution_ids": coverage.source_execution_ids,
            "reused_identities": coverage.reused_identities,
            "acceptance_projection": coverage.evidence,
        });
        if let Err(error) = self.check_runs.upsert_check_run(repo_id, &sha, check_context, CheckStatus::Completed, Some(CheckConclusion::Success), details, Some(&target_url), &[]).await {
            tracing::error!(%error, %repo_id, %sha, context = check_context, "failed to record the reused acceptance Check Run");
        }
        self.record_provenance(repo_id, subject, kind, "run_required_acceptance", sha.as_str(), Some("completed"), meta).await;
        Ok(ValidateProposedChangeOutput {
            execution_id: None,
            succeeded: true,
            outcome: "completed".into(),
            logs: format!("reused {} passed test identit{} from trusted suite execution(s) {} on {}; no Job was created\n", coverage.reused_identities.len(), if coverage.reused_identities.len() == 1 { "y" } else { "ies" }, coverage.source_execution_ids.iter().map(ToString::to_string).collect::<Vec<_>>().join(", "), sha),
            sandbox_profile: self.agent_run_sandbox_profile(meta.agent_run_id).await?,
            implementation_sha: Some(sha.to_string()),
            check_context: Some(check_context.to_owned()),
            evidence_url: Some(target_url),
            task_id: Some(evidence.task_id.clone()),
            reused_identities: coverage.reused_identities.clone(),
            source_execution_ids: coverage.source_execution_ids.clone(),
        })
    }

    pub(crate) async fn validate_proposed_change_impl(&self, params: ValidateProposedChangeParams, parts: http::request::Parts) -> Result<Json<ValidateProposedChangeOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        // NF-1 (`tasks/new_features_plan.md`): this ran an arbitrary
        // caller-supplied container image and command behind a bare
        // `Action::Read` check — bumped to `Action::Write`, the same
        // standing `git push` itself needs. Named honestly: on an
        // org-less repository this bump alone changes nothing today
        // (`Authorizer::enforce` returns `Decision::AllowedUnscoped` for
        // `Write` too) — the image allowlist and per-principal quota
        // below are what actually close the hole until a strict-mode
        // authorization flag (a later task) lands.
        // `agent-call-observability` REQ-AOBS-001: deliberately NOT
        // wrapped in `authorize_and_record` like its siblings -- this tool
        // already records its own real, synchronous outcome
        // ("completed"/"timed out"/"job failed") once the validation Job
        // actually finishes, later in this same function. Logging the
        // bare authorization success here too would leave two rows for
        // one call: an empty-outcome one from this line, and the real
        // one below -- worse, not more complete, information.
        self.authorize_tool(&claims, repo_id, Action::Write, "validate_proposed_change", None).await?;
        self.validate_agent_run(repo_id, params.agent_run_id, &claims.subject, claims.agent_scope.agent_run_id).await?;
        if let Some(agent_run_id) = params.agent_run_id {
            self.enforce_run_policy(agent_run_id, &claims.subject, "validate_proposed_change", &[], false, false, false).await?;
        }

        let sha = self.resolve_ref(repo_id, &params.r#ref).await?;
        let meta = ProvenanceMeta { model_id: params.model_id.clone(), session_id: Self::session_id_header(&parts), prompt_hash: params.prompt_hash.clone(), agent_run_id: params.agent_run_id, ..Default::default() };
        self.run_validation(repo_id, sha, &params.image, &params.command, params.timeout_seconds, &claims.subject, kind, "validate_proposed_change", &meta).await.map(Json)
    }

    /// The asynchronous start (durable-validation-runtime REQ-VAL-001/002): the same admission as `validate_proposed_change`, then the
    /// durable reservation and nothing more. The dispatcher runs the Job; the caller reads it by id.
    pub(crate) async fn start_validation_impl(&self, params: ValidateProposedChangeParams, parts: http::request::Parts) -> Result<Json<StartValidationOutput>, McpError> {
        let (claims, _kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_tool(&claims, repo_id, Action::Write, "start_validation", None).await?;
        self.validate_agent_run(repo_id, params.agent_run_id, &claims.subject, claims.agent_scope.agent_run_id).await?;
        if let Some(agent_run_id) = params.agent_run_id {
            self.enforce_run_policy(agent_run_id, &claims.subject, "start_validation", &[], false, false, false).await?;
        }
        let sha = self.resolve_ref(repo_id, &params.r#ref).await?;
        let meta = ProvenanceMeta { model_id: params.model_id.clone(), session_id: Self::session_id_header(&parts), prompt_hash: params.prompt_hash.clone(), agent_run_id: params.agent_run_id, ..Default::default() };
        let check_context = "agent/validate";
        let reserved = self
            .reserve_validation_execution(repo_id, &sha, &params.image, &params.command, &claims.subject, &meta, None, check_context, &None, None, false, false)
            .await?;
        let execution_id = reserved.reservation.execution.id;
        if reserved.reservation.created
            && let Err(error) = self.check_runs.upsert_check_run(
                repo_id, &sha, check_context, CheckStatus::Queued, None,
                serde_json::json!({"execution_id": execution_id, "stage": "queued"}),
                Some(&validation_target_url(repo_id, execution_id)), &[],
            ).await
        {
            tracing::warn!(%error, %execution_id, "failed to persist queued validation Check Run");
        }
        Ok(Json(StartValidationOutput {
            execution_id,
            implementation_sha: sha.to_string(),
            check_context: check_context.to_owned(),
            status: reserved.reservation.execution.status.clone(),
            created: reserved.reservation.created,
        }))
    }

    /// The start of a validation with no person or agent behind it: a push to a branch with an open merge request, in a repository
    /// whose administrator turned automatic validation on. The same admission as `start_validation` (image allowlist, tasks of
    /// `.platform/tasks.yaml`, durable reservation); nothing authenticates a caller, so the caller names the `subject` whose standing the
    /// sandbox credential carries (the merge request's author, as `verify_trigger` does) and an `idempotency_key` that is the same for a
    /// redelivered event, so a redelivery finds the execution it already started instead of starting a second one.
    /// At most [`AUTOMATIC_VALIDATION_MAX_ACTIVE`] of those run at once for one subject.
    pub async fn start_automatic_validation(
        &self,
        repo_id: RepoId,
        sha: common::Oid,
        image: &str,
        subject: &str,
        idempotency_key: &str,
    ) -> Result<AutomaticValidationStart, McpError> {
        self.queue_automatic_validation(repo_id, sha, image, subject, idempotency_key, "agent/validate", None).await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn start_review_validation(
        &self,
        repo_id: RepoId,
        sha: common::Oid,
        image: &str,
        subject: &str,
        review_run_id: Uuid,
        task_id: &str,
    ) -> Result<AutomaticValidationStart, McpError> {
        let path = ".platform/tasks.yaml";
        let manifest = self.git_backend.read_blob_at_path(repo_id, sha.clone(), path).await
            .map_err(|error| McpError::internal_error(error.to_string(), None))?
            .ok_or_else(|| McpError::invalid_request(format!("{path} is absent at {sha}"), None))?;
        let selected = spec::parse_repository_task_graph(&manifest)
            .and_then(|graph| graph.select(&[task_id]))
            .map_err(|error| McpError::invalid_request(format!("invalid {path}: {error}"), None))?;
        let key = format!("ai-review:{review_run_id}");
        let context = format!("ai-review/preflight/{review_run_id}/{task_id}");
        let commands = selected.into_iter().map(|task| {
            let mut command = repository_validation_command(task);
            command.contexts.clear();
            command
        }).collect();
        self.queue_automatic_validation(repo_id, sha, image, subject, &key, &context, Some(commands)).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn queue_automatic_validation(
        &self,
        repo_id: RepoId,
        sha: common::Oid,
        image: &str,
        subject: &str,
        idempotency_key: &str,
        check_context: &str,
        selected_commands: Option<Vec<ValidationCommand>>,
    ) -> Result<AutomaticValidationStart, McpError> {
        let meta = ProvenanceMeta { session_id: Some(idempotency_key.to_owned()), ..Default::default() };
        let reserved = self
            .reserve_validation_execution(repo_id, &sha, image, &[], subject, &meta, selected_commands, check_context, &None, None, false, true)
            .await?;
        let execution_id = reserved.reservation.execution.id;
        if reserved.reservation.created
            && let Err(error) = self.check_runs.upsert_check_run(
                repo_id, &sha, check_context, CheckStatus::Queued, None,
                serde_json::json!({"execution_id": execution_id, "stage": "queued"}),
                Some(&validation_target_url(repo_id, execution_id)), &[],
            ).await
        {
            tracing::warn!(%error, %execution_id, "failed to persist queued validation Check Run");
        }
        Ok(AutomaticValidationStart { execution_id, created: reserved.reservation.created })
    }

    pub(crate) async fn resolve_validation_commands(
        &self,
        repo_id: RepoId,
        sha: &common::Oid,
        legacy_command: &[String],
    ) -> Result<Vec<ValidationCommand>, McpError> {
        let tasks_path = ".platform/tasks.yaml";
        let declared = self
            .git_backend
            .read_blob_at_path(repo_id, sha.clone(), tasks_path)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to read {tasks_path}: {e}"), None))?;
        match declared {
            Some(bytes) => parse_validation_task_graph(&bytes)
                .map_err(|e| McpError::invalid_request(format!("invalid {tasks_path}: {e}"), None)),
            None if legacy_command.is_empty() => Err(McpError::invalid_request("command must not be empty", None)),
            None => Ok(vec![ValidationCommand { id: "legacy-verify".into(), task_type: "legacy".into(), command: legacy_command.to_vec(), contexts: Vec::new(), runner: None, services: Vec::new(), image: None }]),
        }
    }

    // Existing transaction composition keeps scope, version and actor parameters explicit.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn resolve_required_acceptance_commands(
        &self,
        repo_id: RepoId,
        sha: &common::Oid,
        spec_path: &str,
        capability_id: &str,
        requirement_id: &str,
        scenario_key: &str,
        verification_context: &str,
    ) -> Result<(Vec<ValidationCommand>, AcceptanceEvidence), McpError> {
        if !spec::is_valid_slug(capability_id)
            || !valid_acceptance_spec_path(spec_path, capability_id)
        {
            return Err(McpError::invalid_request(
                "spec_path must identify this capability's canonical spec or a change spec",
                None,
            ));
        }
        let spec_bytes = self
            .git_backend
            .read_blob_at_path(repo_id, sha.clone(), spec_path)
            .await
            .map_err(|error| {
                McpError::internal_error(format!("failed to read {spec_path}: {error}"), None)
            })?
            .ok_or_else(|| {
                McpError::invalid_request(
                    format!("specification {spec_path} does not exist at the requested commit"),
                    None,
                )
            })?;
        let spec_text = String::from_utf8(spec_bytes).map_err(|error| {
            McpError::invalid_request(format!("{spec_path} is not UTF-8: {error}"), None)
        })?;
        let capability = spec::parse(capability_id, &spec_text)
            .map_err(|error| McpError::invalid_request(format!("invalid {spec_path}: {error}"), None))?;
        let tasks_path = ".platform/tasks.yaml";
        let task_graph = self
            .git_backend
            .read_blob_at_path(repo_id, sha.clone(), tasks_path)
            .await
            .map_err(|error| {
                McpError::internal_error(format!("failed to read {tasks_path}: {error}"), None)
            })?
            .ok_or_else(|| {
                McpError::invalid_request(
                    format!("{tasks_path} does not exist at the requested commit"),
                    None,
                )
            })?;
        let execution = spec::select_scenario_tasks(
            &capability,
            &task_graph,
            sha.as_str(),
            requirement_id,
            scenario_key,
            verification_context,
        )
        .map_err(|error| McpError::invalid_request(error.to_string(), None))?;
        let task_id = execution
            .binding
            .task_id
            .clone()
            .ok_or_else(|| McpError::invalid_request("scenario has no resolved task", None))?;
        let allocation = crate::scenario_allocation(&self.db_pool, repo_id).await;
        let (canonical_scenario_id, scenario_fingerprint, command) = crate::acceptance_identity(
            &capability,
            &allocation,
            requirement_id,
            scenario_key,
            verification_context,
        )
        .ok_or_else(|| {
            McpError::invalid_request(
                format!("scenario {scenario_key} ({verification_context}) was not found in {spec_path} for identity recording"),
                None,
            )
        })?;
        let commands = execution
            .tasks
            .into_iter()
            .map(|task| ValidationCommand {
                id: task.id,
                task_type: task.task_type,
                command: task.command,
                contexts: task.contexts,
                runner: task.runner,
                services: task.services,
                image: task.image,
            })
            .collect();
        Ok((
            commands,
            AcceptanceEvidence {
                workloads: Vec::new(),
                requirement_id: requirement_id.to_string(),
                scenario_key: scenario_key.to_string(),
                verification_context: verification_context.to_string(),
                task_id,
                canonical_scenario_id,
                scenario_fingerprint,
                command,
            },
        ))
    }

    /// NF-24: the real allowlist-enforcement + job-running +
    /// outcome-recording logic `validate_proposed_change` itself uses,
    /// factored out so `apps/server`'s own automatic-trigger consumer
    /// (a real `merge-request-opened`/`merge-request-updated` event,
    /// wired to a repo-supplied `.platform/verify.yaml`) shares the
    /// *exact* same image-allowlist enforcement — never a second,
    /// hand-copied check that could drift from NF-1's own fail-closed
    /// one. `subject`/`kind`/`action` are explicit params rather than
    /// pulled from `Claims` — an automatically-triggered run has no
    /// caller to authenticate; `apps/server`'s own consumer decides
    /// whose (attenuated) standing the ephemeral sandbox credential
    /// should carry (its own doc names the real choice made there).
    #[allow(clippy::too_many_arguments)]
    pub async fn run_validation(
        &self,
        repo_id: RepoId,
        sha: common::Oid,
        image: &str,
        command: &[String],
        _timeout_seconds: Option<u64>,
        subject: &str,
        kind: auth::pat::TokenKind,
        action: &str,
        meta: &ProvenanceMeta,
    ) -> Result<ValidateProposedChangeOutput, McpError> {
        self.run_validation_with_commands(
            repo_id,
            sha,
            image,
            command,
            _timeout_seconds,
            subject,
            kind,
            action,
            meta,
            None,
            "agent/validate",
            None,
            None,
        )
        .await
    }

    /// The risk-policy sandbox profile recorded with the Agent Run behind a validation.
    pub(crate) async fn agent_run_sandbox_profile(&self, agent_run_id: Option<Uuid>) -> Result<String, McpError> {
        if let Some(agent_run_id) = agent_run_id {
            sqlx::query_scalar::<_, Option<String>>(
                "SELECT decision->>'sandbox_profile' FROM agent_run_policy_decision WHERE agent_run_id = $1",
            )
            .bind(agent_run_id)
            .fetch_optional(&self.db_pool)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to load Agent Run sandbox profile: {e}"), None))?
            .flatten()
            .ok_or_else(|| McpError::internal_error("Agent Run has no persisted sandbox profile", None))
        } else {
            Ok("isolated".to_string())
        }
    }

    /// Everything a validation needs before any Job exists: the image and service admission, the commands, the manifest and the
    /// durable reservation (REQ-VAL-001). Shared by the synchronous tools, which then run the Job inline, and by the asynchronous
    /// start, which leaves a `queued` execution for the dispatcher.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn reserve_validation_execution(
        &self,
        repo_id: RepoId,
        sha: &common::Oid,
        image: &str,
        command: &[String],
        subject: &str,
        meta: &ProvenanceMeta,
        selected_commands: Option<Vec<ValidationCommand>>,
        check_context: &str,
        acceptance: &Option<AcceptanceEvidence>,
        // Task 1.3 (D-3): when set, the reservation deduplicates on this
        // workload identity instead of `scope:check_context:sha`.
        idempotency_material: Option<&str>,
        hold_slot: bool,
        automatic: bool,
    ) -> Result<ReservedValidation, McpError> {
        let max_active_per_principal = validation_concurrency_limit(&self.db_pool, automatic).await;
        if !image_is_allowed(image, &self.image_allowlist) {
            return Err(McpError::invalid_request(format!("image {image:?} is not on the configured validation image allowlist"), None));
        }
        let sandbox_profile = self.agent_run_sandbox_profile(meta.agent_run_id).await?;
        // NF-1: refuse a second concurrent validation for this same principal before doing any real work (minting a credential).
        // Held by the caller for the rest of its call via RAII; the asynchronous start holds none, its limit is the durable quota.
        let validation_slot = if hold_slot {
            let max_in_flight = usize::try_from(max_active_per_principal).unwrap_or(1).max(1);
            Some(try_acquire_validation_slot(&self.validation_in_flight, subject, max_in_flight)
                .ok_or_else(|| McpError::invalid_request(format!("the principal already holds {max_in_flight} concurrent validations; wait for one to finish before starting another"), None))?)
        } else {
            None
        };
        let clone_url = self.git_clone_url(repo_id).await?;
        let commands = match selected_commands {
            Some(commands) => commands,
            None => self.resolve_validation_commands(repo_id, sha, command).await?,
        };
        // REQ-RBT-003: the repository declares each task's executor image.
        // When the selected tasks carry one, it routes the Job to its
        // declared environment (e.g. the e2e dev-stack image); the same
        // operator allowlist applies, so the declaration cannot widen
        // trust. One Job runs one environment: mixed declarations refuse.
        let image = declared_environment_image(&commands, image, &self.image_allowlist)
            .map_err(|reason| McpError::invalid_request(reason, None))?;

        // Resolve runner and service policy before any external side effect,
        // including minting an ephemeral clone credential (REQ-VAL-003/005).
        let runner = jenkins_runner::resolved_runner(&commands)?;
        let service_profiles = if commands.iter().any(|command| !command.services.is_empty()) {
            validation_services::ValidationServiceProfiles::from_env()
                .map_err(|error| McpError::invalid_request(error, None))?
        } else {
            validation_services::ValidationServiceProfiles::default()
        };
        let supported_local_profiles: &[&str] = if self.validation_job_runner.is_none() { &["postgres-vector"] } else { &[] };
        let services = validation_services::admit_service_profiles(&commands, &service_profiles, runner, supported_local_profiles)
            .map_err(|error| McpError::invalid_request(error, None))?;

        // EE-1 task 1.3 (D-3): a workload-deduplicated dispatch derives its
        // execution identity from the workload material itself, so two
        // principals with identical obligations converge on one record.
        let candidate_execution_id = match idempotency_material {
            Some(material) => {
                let digest = Sha256::digest(material.as_bytes());
                uuid::Builder::from_random_bytes(digest[..16].try_into().expect("sha256 digest is 32 bytes")).into_uuid()
            }
            None => Uuid::new_v4(),
        };
        let scope_key = meta.agent_run_id
            .map(|run_id| format!("run:{run_id}"))
            .or_else(|| meta.session_id.as_ref().map(|session_id| format!("session:{session_id}")))
            .unwrap_or_else(|| format!("attempt:{candidate_execution_id}"));
        let idempotency_material = idempotency_material
            .map(|material| material.to_owned())
            .unwrap_or_else(|| format!("{scope_key}:{check_context}:{}", sha.as_str()));
        let idempotency_digest = Sha256::digest(idempotency_material.as_bytes());
        let idempotency_key = format!(
            "validation-{}",
            idempotency_digest.iter().map(|byte| format!("{byte:02x}")).collect::<String>()
        );
        let manifest = serde_json::json!({
            "clone_url": clone_url,
            "image": image,
            "sandbox_profile": sandbox_profile,
            "runner": match runner { jenkins_runner::Runner::Local => "local", jenkins_runner::Runner::Jenkins => "jenkins" },
            "check_context": check_context,
            "commands": commands.iter().map(|command| serde_json::json!({
                "id": command.id,
                "task_type": command.task_type,
                "command": command.command,
                "contexts": command.contexts,
                "services": command.services,
                "runner": command.runner,
            })).collect::<Vec<_>>(),
            "services": services.iter().map(|service| serde_json::json!({
                "name": service.name,
                "image": service.image,
            })).collect::<Vec<_>>(),
            "acceptance": acceptance.as_ref().map(|evidence| serde_json::json!({
                "requirement_id": evidence.requirement_id,
                "scenario_key": evidence.scenario_key,
                "verification_context": evidence.verification_context,
                "task_id": evidence.task_id,
                "canonical_scenario_id": evidence.canonical_scenario_id,
                "scenario_fingerprint": evidence.scenario_fingerprint,
                "command": evidence.command,
            })),
            "acceptance_workloads": acceptance.as_ref().map(|evidence| &evidence.workloads),
        });
        let execution_repository = metadata::PostgresValidationExecutionRepository::new(self.db_pool.clone());
        let reservation = execution_repository.reserve(
            metadata::NewValidationExecution {
                id: candidate_execution_id,
                repo_id,
                subject: subject.to_owned(),
                agent_run_id: meta.agent_run_id,
                implementation_sha: sha.to_string(),
                manifest,
                idempotency_key,
                runner: match runner { jenkins_runner::Runner::Local => "local".into(), jenkins_runner::Runner::Jenkins => "jenkins".into() },
                deadline_at: Some(chrono::Utc::now() + chrono::Duration::seconds(validation_deadline_seconds(std::env::var("APP_VALIDATION_DEADLINE_SECONDS").ok().as_deref()))),
            },
            max_active_per_principal,
        ).await.map_err(|error| McpError::internal_error(format!("failed to reserve validation execution: {error}"), None))?;
        Ok(ReservedValidation { validation_slot, sandbox_profile, clone_url, commands, runner, services, reservation, execution_repository })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn run_validation_with_commands(
        &self,
        repo_id: RepoId,
        sha: common::Oid,
        image: &str,
        command: &[String],
        _timeout_seconds: Option<u64>,
        subject: &str,
        kind: auth::pat::TokenKind,
        action: &str,
        meta: &ProvenanceMeta,
        selected_commands: Option<Vec<ValidationCommand>>,
        check_context: &str,
        acceptance: Option<AcceptanceEvidence>,
        idempotency_material: Option<&str>,
    ) -> Result<ValidateProposedChangeOutput, McpError> {
        let ReservedValidation { validation_slot: _validation_slot, sandbox_profile, clone_url, commands, runner, services, reservation, execution_repository } =
            self.reserve_validation_execution(repo_id, &sha, image, command, subject, meta, selected_commands, check_context, &acceptance, idempotency_material, true, false).await?;
        let execution_id = reservation.execution.id;
        if !reservation.created {
            // Task 1.3 (D-3, REQ-UVE-007): an identical concurrent request
            // already owns this workload's execution — durable ownership, not
            // a second claim. Wait for it to reach a terminal state and
            // report the shared execution; the acceptance caller then binds
            // this request's own check context to the landed trusted results.
            let deadline = chrono::Utc::now()
                + chrono::Duration::seconds(crate::validation_deadline_seconds(std::env::var("APP_VALIDATION_DEADLINE_SECONDS").ok().as_deref()));
            let status = loop {
                let execution = execution_repository.get(execution_id).await
                    .map_err(|error| McpError::internal_error(format!("failed to read validation execution {execution_id}: {error}"), None))?;
                if matches!(execution.status.as_str(), "succeeded" | "failed" | "cancelled" | "timed_out") {
                    break execution.status;
                }
                if chrono::Utc::now() >= deadline {
                    break execution.status;
                }
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            };
            return Ok(ValidateProposedChangeOutput {
                execution_id: None,
                succeeded: status == "succeeded",
                outcome: status,
                logs: format!("deduplicated: an identical concurrent request owns execution {execution_id}; waited for it instead of a second Job\n"),
                sandbox_profile,
                implementation_sha: Some(sha.to_string()),
                check_context: Some(check_context.to_owned()),
                evidence_url: Some(validation_target_url(repo_id, execution_id)),
                task_id: acceptance.as_ref().map(|evidence| evidence.task_id.clone()),
                reused_identities: Vec::new(),
                source_execution_ids: vec![execution_id],
            });
        }
        let lease_seconds = validation_dispatcher_lease_seconds(&self.db_pool).await;
        let lease = execution_repository.claim(execution_id, lease_seconds.into()).await
            .map_err(|error| McpError::internal_error(format!("failed to claim validation execution: {error}"), None))?
            .ok_or_else(|| McpError::invalid_request(format!("validation execution {execution_id} could not be claimed because it is active, terminal, or waiting for the cluster-wide dispatch slot; a queued execution remains durable"), None))?;
        let lease_token = lease.lease_token;
        let target_url = validation_target_url(repo_id, execution_id);
        if reservation.created
            && let Err(error) = self.check_runs.upsert_check_run(
                repo_id, &sha, check_context, CheckStatus::Queued, None,
                serde_json::json!({"execution_id": execution_id, "stage": "queued"}),
                Some(&target_url), &[],
            ).await
        {
            tracing::warn!(%error, %execution_id, "failed to persist queued validation Check Run");
        }
        if let Err(error) = self.check_runs.upsert_check_run(
            repo_id, &sha, check_context, CheckStatus::InProgress, None,
            serde_json::json!({"execution_id": execution_id, "stage": "checkout"}),
            Some(&target_url), &[],
        ).await {
            tracing::warn!(%error, %execution_id, "failed to persist in-progress validation Check Run");
        }

        // A fresh, minutes-lived credential for this one job -- never
        // the caller's own longer-lived PAT, which would otherwise sit
        // readable in the Job's own spec/env for as long as the cluster
        // keeps the finished object around. NF-20: scoped to exactly
        // `repo_id` -- closes the over-grant a plain `create_agent` call
        // had here before (an unscoped agent PAT `verify`s to the same
        // subject as the caller's own real token, so it could reach
        // every repo that subject can reach, not just the one this job
        // is actually validating).
        let job_pat = auth::pat::create_agent_scoped(
            &self.db_pool,
            subject,
            "validate_proposed_change (ephemeral)",
            None,
            auth::pat::AgentScope { repo_ids: Some(vec![repo_id]), path_globs: None, tool_allowlist: None, agent_run_id: None , mcp_connections: None},
        )
        .await
        .map_err(|e| McpError::internal_error(format!("failed to mint an ephemeral credential: {e}"), None))?;

        let job_started_at = chrono::Utc::now();
        let mut result = match &self.validation_job_runner {
            Some(runner) => runner(sha.to_string(), image.to_owned(), commands.clone()).await,
            None => match runner {
                jenkins_runner::Runner::Local => {
                    self.run_validation_job(
                        repo_id,
                        execution_id,
                        lease_token,
                        &clone_url,
                        &job_pat.token,
                        sha.as_str(),
                        image,
                        &commands,
                        &sandbox_profile,
                        &services,
                    )
                    .await
                }
                jenkins_runner::Runner::Jenkins => {
                    let Some(config) = jenkins_runner::jenkins_runner_config_from_env() else {
                        return Err(McpError::invalid_request(
                            "task declares runner: jenkins, but APP_BUILD_TASK_JENKINS_BASE_URL/APP_BUILD_TASK_JENKINS_JOB are not configured",
                            None,
                        ));
                    };
                    jenkins_runner::run_validation_job_jenkins(&config, &reqwest::Client::new(), &clone_url, &job_pat.token, sha.as_str(), image, &commands).await
                }
            },
        };
        let job_finished_at = chrono::Utc::now();
        if runner == jenkins_runner::Runner::Jenkins || self.validation_job_runner.is_some() {
            let terminal_status = match &result {
                Ok(output) if output.succeeded => "succeeded",
                Ok(output) if output.outcome.contains("timed out") => "timed_out",
                Ok(_) | Err(_) => "failed",
            };
            let diagnostics = match &result {
                Ok(output) => output.logs.clone(),
                Err(error) => error.to_string(),
            };
            // EE-1 collection correction (REQ-UVE-001/002): trusted ingestion
            // is a property of every runner, not only the Kubernetes one —
            // the same platform-collected log becomes the same trusted
            // verification manifest (task 1.2). The complete log is also
            // durably stored: evidence ingestion and later diagnosis consume
            // the same bytes (this runner branch is platform code and emits
            // no credentials).
            if let Ok(output) = &result {
                if let Some(ingestion) = crate::verification_ingestion::ingest(execution_id, sha.as_str(), image, &output.logs, &commands) {
                    let row = metadata::VerificationManifestRow {
                        execution_id,
                        candidate_sha: sha.to_string(),
                        manifest: ingestion.manifest_json.clone(),
                        manifest_sha256: ingestion.manifest_sha256.clone(),
                        completeness: ingestion.completeness,
                        authenticity: ingestion.authenticity,
                        provenance: ingestion.provenance,
                        independence_residual: ingestion.independence_residual.clone(),
                    };
                    if let Err(error) = execution_repository.store_verification_manifest(&row).await {
                        tracing::warn!(error = %error, execution = %execution_id, "failed to store the verification manifest");
                    }
                }
                self.store_execution_log(repo_id, execution_id, &output.logs).await;
            }
            let diagnostics = truncate_validation_logs(diagnostics, Self::LOG_BYTE_LIMIT);
            if let Err(error) = execution_repository.finish(execution_id, lease_token, terminal_status, &diagnostics).await {
                tracing::error!(%error, %execution_id, "failed to persist non-Kubernetes validation terminal state");
            }
        }
        let target_url = validation_target_url(repo_id, execution_id);
        if let Ok(output) = &mut result {
            output.implementation_sha = Some(sha.to_string());
            output.check_context = Some(check_context.to_string());
            output.evidence_url = Some(target_url.clone());
            output.task_id = acceptance.as_ref().map(|evidence| evidence.task_id.clone());
        }

        if let Err(e) = auth::pat::revoke(&self.db_pool, job_pat.id, subject).await {
            tracing::warn!(error = %e, pat_id = %job_pat.id, "failed to revoke the ephemeral validation credential (it will still expire on its own)");
        }

        // Unlike the other three write-shaped tools, this one already
        // knows its own real outcome by the time it returns — recorded
        // directly, not left for a deferred update like theirs (see
        // `record_provenance`'s own doc for why that split is correct,
        // not an inconsistency).
        let outcome = match &result {
            Ok(output) => output.outcome.clone(),
            Err(e) => format!("error: {e}"),
        };
        self.record_provenance(repo_id, subject, kind, action, sha.as_str(), Some(&outcome), meta).await;

        // NF-6 (`tasks/new_features_plan.md`): the same `mr_status_check`
        // row `apps/server::check_runs::report_check_run`'s own inbound
        // REST route writes -- so branch protection and the Merge Gate
        // (`apps/server::merge_gate::aggregate_check_state`, a pure
        // function over whatever rows already exist) see this sandbox
        // result with zero changes to either. Best-effort, same
        // "the real action already happened" reasoning `record_provenance`
        // itself follows -- a write failure here doesn't undo a real
        // validation Job that already ran.
        // EE-1 task 1.3 (REQ-UVE-009/010, c06907bb correction): a completed
        // acceptance run is only a success when its declared test task
        // actually executed the expected tests. The platform refuses the
        // success itself — the Check Run turns into a failure with the
        // reason recorded; the execution record stays honest about what ran.
        let acceptance_refusal = match (&acceptance, &result) {
            (Some(evidence), Ok(output)) if outcome == "completed" => {
                crate::acceptance_verdict::acceptance_success_refusal(
                    &output.logs,
                    &evidence.task_id,
                    evidence.command.as_deref(),
                )
            }
            _ => None,
        };
        let (check_status, check_conclusion) = if acceptance_refusal.is_some() {
            (CheckStatus::Completed, CheckConclusion::Failure)
        } else {
            validation_outcome_to_check(&outcome)
        };
        let details = match &result {
            Ok(output) => {
                let mut details = serde_json::json!({
                    "outcome": outcome,
                    "sandbox_profile": output.sandbox_profile,
                    "logs": output.logs,
                    "implementation_sha": sha.to_string()
                });
                if let Some(evidence) = &acceptance {
                    details["requirement_id"] = serde_json::json!(evidence.requirement_id);
                    details["scenario_key"] = serde_json::json!(evidence.scenario_key);
                    details["canonical_scenario_id"] = serde_json::json!(evidence.canonical_scenario_id);
                    details["scenario_fingerprint"] = serde_json::json!(evidence.scenario_fingerprint);
                    details["verification_context"] = serde_json::json!(evidence.verification_context);
                    details["command"] = serde_json::json!(evidence.command);
                    details["task_id"] = serde_json::json!(evidence.task_id);
                }
                // CAG REQ-CAG-005 (design D6): the check details alone are forgeable by any
                // check-run writer; the execution id is what the gate verifies against the
                // server-internal validation_execution record.
                details["execution_id"] = serde_json::json!(execution_id);
                if let Some(reason) = &acceptance_refusal {
                    details["acceptance_refusal"] = serde_json::json!(reason);
                }
                details
            }
            Err(_) => serde_json::json!({
                "outcome": outcome,
                "implementation_sha": sha.to_string()
            }),
        };
        if let Err(e) = self.check_runs.upsert_check_run(repo_id, &sha, check_context, check_status, Some(check_conclusion), details, Some(&target_url), &[]).await {
            tracing::error!(error = %e, repo_id = %repo_id, sha = %sha, context = check_context, "failed to record the validation Check Run");
        }

        // REQ-RBT-002/REQ-RBT-005 (`repository-native-build-tasks` 2.1):
        // additive, per-task evidence alongside the one aggregate Check
        // Run above -- never in place of it.
        if let Ok(output) = &result {
            persist_validation_task_results(self.check_runs.as_ref(), repo_id, &sha, &clone_url, &commands, &output.logs, job_started_at, job_finished_at).await;
        }

        result
    }

    pub(crate) async fn propose_file_change_impl(&self, params: ProposeFileChangeParams, parts: http::request::Parts) -> Result<Json<ProposeFileChangeOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        let merge_parent = params.merge_parent.as_deref().filter(|parent| !parent.is_empty());
        // A merge with no conflict has nothing to resolve, so only a merge may take an empty `files`.
        if params.files.is_empty() && merge_parent.is_none() {
            return Err(McpError::invalid_request("files must not be empty", None));
        }
        // Two modes, exactly one: a fresh branch (`new_branch`), or a commit on top of the tip it expects on an existing one (`update_branch`).
        let update_branch = params.update_branch.as_deref().filter(|branch| !branch.is_empty());
        let target_branch = match (params.new_branch.is_empty(), update_branch) {
            (false, Some(_)) => return Err(McpError::invalid_request("new_branch and update_branch are mutually exclusive: give one", None)),
            (true, None) => return Err(McpError::invalid_request("new_branch must not be empty (or give update_branch with expected_old_sha)", None)),
            (false, None) => params.new_branch.as_str(),
            (true, Some(branch)) => branch,
        };
        if merge_parent.is_some() && update_branch.is_none() {
            return Err(McpError::invalid_request("merge_parent goes with update_branch only", None));
        }
        if params.files.is_empty() {
            self.authorize_tool(&claims, repo_id, Action::Write, "propose_file_change", None).await?;
        }
        for file in &params.files {
        self.authorize_tool(&claims, repo_id, Action::Write, "propose_file_change", Some(&file.path)).await?;
        }

        self.validate_agent_run(repo_id, params.agent_run_id, &claims.subject, claims.agent_scope.agent_run_id).await?;

        self.validate_artifact_trace(repo_id, params.repository_change_id, params.agent_task_id).await?;

        let trace_policy_source = self
            .enforce_agent_write_trace(repo_id, kind, params.agent_run_id, params.repository_change_id, params.agent_task_id)
            .await?;

        if let Some(agent_run_id) = params.agent_run_id {
            let (paths, contains_deletion, contains_binary, changes_permission_mode) = policy_file_facts(&params.files);
            let target_ref = Some(format!("refs/heads/{target_branch}"));
            self.enforce_run_policy_for_ref(
                agent_run_id,
                &claims.subject,
                "propose_file_change",
                &paths,
                contains_deletion,
                contains_binary,
                changes_permission_mode,
                target_ref.as_deref(),
            )
            .await?;
        }

        let ops = file_ops(&params.files)?;

        let zero = common::Oid::new("0".repeat(40)).expect("40 zero characters is valid hex");
        // The commit's parent and the ref's old value: the base the caller named and nothing (a fresh branch), or the tip it expects.
        let (base_oid, expected_old, own_mrs) = if let Some(branch) = update_branch {
            let Some(expected) = params.expected_old_sha.as_deref().filter(|sha| !sha.is_empty()) else {
                return Err(McpError::invalid_request("update_branch needs expected_old_sha: the tip the branch is expected to be at", None));
            };
            if !params.base_ref.is_empty() {
                return Err(McpError::invalid_request("base_ref does not go with update_branch: the commit is built on expected_old_sha", None));
            }
            let expected = common::Oid::new(expected.to_ascii_lowercase()).map_err(|_| McpError::invalid_request(format!("expected_old_sha {expected:?} is not a commit id"), None))?;
            let default_branch = self.git_backend.resolve_head(repo_id).await.map_err(|e| McpError::internal_error(format!("failed to resolve HEAD: {e}"), None))?;
            if default_branch.as_deref() == Some(branch) {
                return Err(McpError::invalid_request(format!("update_branch cannot name the default branch {branch:?}"), None));
            }
            let ref_name = format!("refs/heads/{branch}");
            let refs = self.git_backend.list_refs(repo_id).await.map_err(|e| McpError::internal_error(format!("failed to list refs: {e}"), None))?;
            let Some(current) = refs.iter().find(|r| r.name == ref_name) else {
                return Err(McpError::invalid_request(format!("branch {branch:?} not found"), None));
            };
            if current.target != expected {
                return Err(McpError::invalid_request(format!("branch {branch:?} is at {}, not at the expected {expected}; read its tip again", current.target), None));
            }
            // D2: only the branch of an open merge request of the caller's own.
            let open = self.merge_requests.find_open_by_source(repo_id, branch).await.map_err(|e| McpError::internal_error(format!("failed to look up the merge request of the branch: {e}"), None))?;
            if open.is_empty() {
                return Err(McpError::invalid_request(format!("branch {branch:?} has no open merge request; update_branch writes only the branch of an open merge request of the caller's"), None));
            }
            let own_mrs: Vec<MergeRequest> = open.into_iter().filter(|mr| mr.author_subject == claims.subject).collect();
            if own_mrs.is_empty() {
                return Err(McpError::invalid_request(format!("the open merge request of branch {branch:?} is of another author; update_branch writes only the branch of the caller's own"), None));
            }
            (expected.clone(), expected, own_mrs)
        } else {
            if params.expected_old_sha.as_deref().is_some_and(|sha| !sha.is_empty()) {
                return Err(McpError::invalid_request("expected_old_sha goes with update_branch only", None));
            }
            (self.resolve_ref(repo_id, &params.base_ref).await?, zero, Vec::new())
        };
        let previous_commit_sha = update_branch.map(|_| base_oid.to_string());
        // A merge builds its tree from the merge of the tip and the second parent, and takes both as parents; any other write builds on the base.
        let merge = match merge_parent {
            Some(merge_parent) => Some(self.plan_merge(repo_id, &base_oid, merge_parent, &own_mrs, &params.files, &ops).await?),
            None => None,
        };
        let (new_tree, parents) = match &merge {
            Some(merge) => (merge.tree.clone(), vec![base_oid.clone(), merge.parent.clone()]),
            None => {
                let tree = self
                    .git_backend
                    .write_tree_with_files(repo_id, base_oid.clone(), &ops)
                    .await
                    .map_err(|e| McpError::invalid_request(format!("failed to build the proposed tree: {e}"), None))?;
                (tree, vec![base_oid])
            }
        };
        let signature = git::Signature { name: params.author_name, email: params.author_email };
        let commit = self
            .git_backend
            .create_commit(repo_id, new_tree, &parents, signature, &params.message)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to create the proposed commit: {e}"), None))?;

        let ref_name = format!("refs/heads/{target_branch}");
        if update_branch.is_some() {
            // Creating a fresh branch cannot meet a protection rule's branch, moving an existing one can: the same check a delete gets.
            let update = auth::branch_protection::RefUpdate { old: expected_old.to_string(), new: commit.to_string(), refname: ref_name.clone() };
            match auth::branch_protection::evaluate_ref_updates(
                self.branch_protection.as_ref(),
                self.git_backend.as_ref(),
                self.authorizer.as_ref(),
                &self.keycloak,
                repo_id,
                &claims.subject,
                std::slice::from_ref(&update),
                None,
            )
            .await
            .map_err(|e| McpError::internal_error(format!("failed to evaluate branch protection: {e}"), None))?
            {
                auth::branch_protection::RefUpdateDecision::Allowed => {}
                auth::branch_protection::RefUpdateDecision::Denied(rejection) => {
                    return Err(McpError::invalid_request(
                        format!("branch protection: {} matches protected pattern {:?}; update_branch cannot write it", rejection.refname, rejection.pattern),
                        None,
                    ));
                }
            }
        }
        let old_sha = expected_old.to_string();
        self.git_backend.update_ref(repo_id, &ref_name, expected_old, commit.clone()).await.map_err(|e| {
            if update_branch.is_some() {
                McpError::invalid_request(format!("branch {target_branch:?} moved while the commit was built, nothing was written; read its tip again: {e}"), None)
            } else {
                McpError::invalid_request(format!("failed to create branch {target_branch:?} (it may already exist): {e}"), None)
            }
        })?;

        // `git update-ref` fires only the `reference-transaction` hook, which writes no outbox row, so without this the new head is
        // invisible to every push consumer (architecture/conformance, indexers, webhooks). A fresh branch carries the all-zero `old`
        // `post-receive` writes for a pushed new branch. Best-effort like `merge_one`: the ref is already moved, a caller retry would
        // only be refused, and the row's absence is a lag, not a lost write.
        if let Err(e) = metadata::outbox::record_repository_updated(&self.db_pool, repo_id.as_uuid(), &ref_name, &old_sha, commit.as_str()).await {
            tracing::error!(error = %e, repo_id = %repo_id, branch = %target_branch, "propose_file_change moved the branch but failed to record its push event");
        }

        let meta = ProvenanceMeta {
            model_id: params.model_id.clone(),
            session_id: Self::session_id_header(&parts),
            prompt_hash: params.prompt_hash.clone(),
            repository_change_id: params.repository_change_id,
            agent_task_id: params.agent_task_id,
            agent_run_id: params.agent_run_id,
            commit_sha: Some(commit.to_string()),
            previous_commit_sha,
            merge_parent_sha: merge.as_ref().map(|merge| merge.parent.to_string()),
            trace_policy_source,
            ..Default::default()
        };
        self.record_provenance(repo_id, &claims.subject, kind, "propose_file_change", target_branch, None, &meta).await;

        Ok(Json(ProposeFileChangeOutput {
            commit: commit.to_string(),
            branch: target_branch.to_owned(),
            merge_parent: merge.as_ref().map(|merge| merge.parent.to_string()),
            merge_request_id: merge.as_ref().map(|merge| merge.merge_request_id),
            merged_path_count: merge.as_ref().map(|merge| merge.merged_path_count),
            resolved_paths: merge.as_ref().map(|merge| merge.resolved_paths.clone()),
            merged_paths: merge.map(|merge| merge.merged_paths),
        }))
    }

    pub(crate) async fn delete_branch_impl(&self, params: DeleteBranchParams, parts: http::request::Parts) -> Result<Json<DeleteBranchOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_tool(&claims, repo_id, Action::Write, "delete_branch", None).await?;

        self.validate_agent_run(repo_id, params.agent_run_id, &claims.subject, claims.agent_scope.agent_run_id).await?;
        self.validate_artifact_trace(repo_id, params.repository_change_id, params.agent_task_id).await?;
        let trace_policy_source = self
            .enforce_agent_write_trace(repo_id, kind, params.agent_run_id, params.repository_change_id, params.agent_task_id)
            .await?;

        if params.branch.is_empty() {
            return Err(McpError::invalid_request("branch must not be empty", None));
        }
        let ref_name = format!("refs/heads/{}", params.branch);
        let refs = self.git_backend.list_refs(repo_id).await.map_err(|e| McpError::internal_error(format!("failed to list refs: {e}"), None))?;
        let Some(current) = refs.iter().find(|r| r.name == ref_name) else {
            return Err(McpError::invalid_request(format!("branch {:?} not found", params.branch), None));
        };
        let current_target = current.target.clone();

        // A branch an open merge request uses as its source or target is not
        // deletable: that would break the request. Merged/closed ones are free.
        let open = self.merge_requests.find_open_touching(repo_id, &params.branch).await
            .map_err(|e| McpError::internal_error(format!("failed to check open merge requests: {e}"), None))?;
        if let Some(mr) = open.first() {
            return Err(McpError::invalid_request(
                format!("branch {:?} is used by open merge request {}; close or merge it first", params.branch, mr.id),
                None,
            ));
        }

        let update = auth::branch_protection::RefUpdate { old: current_target.to_string(), new: "0".repeat(40), refname: ref_name.clone() };
        match auth::branch_protection::evaluate_ref_updates(
            self.branch_protection.as_ref(),
            self.git_backend.as_ref(),
            self.authorizer.as_ref(),
            &self.keycloak,
            repo_id,
            &claims.subject,
            std::slice::from_ref(&update),
            None,
        )
        .await
        .map_err(|e| McpError::internal_error(format!("failed to evaluate branch protection: {e}"), None))?
        {
            auth::branch_protection::RefUpdateDecision::Allowed => {}
            auth::branch_protection::RefUpdateDecision::Denied(rejection) => {
                return Err(McpError::invalid_request(
                    format!("branch protection: {} matches protected pattern {:?}; admin required", rejection.refname, rejection.pattern),
                    None,
                ));
            }
        }

        let zero = common::Oid::new("0".repeat(40)).expect("40 zero characters is valid hex");
        self.git_backend
            .update_ref(repo_id, &ref_name, current_target.clone(), zero)
            .await
            .map_err(|e| McpError::invalid_request(format!("failed to delete branch {:?} (it may have moved): {e}", params.branch), None))?;

        let meta = ProvenanceMeta {
            model_id: params.model_id.clone(),
            session_id: Self::session_id_header(&parts),
            prompt_hash: params.prompt_hash.clone(),
            repository_change_id: params.repository_change_id,
            agent_task_id: params.agent_task_id,
            agent_run_id: params.agent_run_id,
            trace_policy_source,
            ..Default::default()
        };
        self.record_provenance(repo_id, &claims.subject, kind, "delete_branch", &params.branch, None, &meta).await;

        Ok(Json(DeleteBranchOutput { branch: params.branch, deleted_commit: current_target.to_string() }))
    }

    /// Start the process-wide durable dispatcher once per server process.
    pub fn start_validation_dispatcher(&self) {
        static STARTED: AtomicBool = AtomicBool::new(false);
        if STARTED.swap(true, Ordering::AcqRel) {
            return;
        }
        let gateway = self.clone();
        tokio::spawn(async move {
            let repository = metadata::PostgresValidationExecutionRepository::new(gateway.db_pool.clone());
            let mut active = tokio::task::JoinSet::new();
            loop {
                while let Some(result) = active.try_join_next() {
                    if let Err(error) = result {
                        tracing::error!(%error, "durable validation dispatcher task panicked");
                    }
                }

                let lease_seconds = validation_dispatcher_lease_seconds(&gateway.db_pool).await;
                match repository.claim_next(lease_seconds.into()).await {
                    Ok(Some(lease)) => {
                        let gateway = gateway.clone();
                        active.spawn(async move {
                            if let Err(error) = gateway.dispatch_validation_execution(lease).await {
                                tracing::error!(%error, "durable validation dispatcher attempt failed; lease expiry permits reconciliation");
                            }
                        });
                    }
                    Ok(None) => {
                        if active.is_empty() {
                            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                        } else {
                            tokio::select! {
                                joined = active.join_next() => {
                                    if let Some(Err(error)) = joined {
                                        tracing::error!(%error, "durable validation dispatcher task panicked");
                                    }
                                }
                                _ = tokio::time::sleep(std::time::Duration::from_secs(2)) => {}
                            }
                        }
                    }
                    Err(error) => {
                        tracing::error!(%error, "durable validation dispatcher could not claim work");
                        if active.is_empty() {
                            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                        } else {
                            tokio::select! {
                                joined = active.join_next() => {
                                    if let Some(Err(error)) = joined {
                                        tracing::error!(%error, "durable validation dispatcher task panicked");
                                    }
                                }
                                _ = tokio::time::sleep(std::time::Duration::from_secs(5)) => {}
                            }
                        }
                    }
                }
            }
        });
    }

    pub(crate) async fn dispatch_validation_execution(
        &self,
        lease: metadata::ValidationExecutionLease,
    ) -> Result<(), McpError> {
        let manifest = lease.manifest;
        let get_string = |key: &str| manifest.get(key).and_then(serde_json::Value::as_str)
            .ok_or_else(|| McpError::internal_error(format!("validation execution manifest has no {key}"), None));
        let clone_url = get_string("clone_url")?.to_owned();
        let image = get_string("image")?.to_owned();
        let sandbox_profile = get_string("sandbox_profile")?.to_owned();
        let check_context = get_string("check_context")?.to_owned();
        let runner_name = get_string("runner")?;
        let commands: Vec<ValidationCommand> = serde_json::from_value(
            manifest.get("commands").cloned().ok_or_else(|| McpError::internal_error("validation execution manifest has no commands", None))?
        ).map_err(|error| McpError::internal_error(format!("invalid persisted validation commands: {error}"), None))?;
        let services: Vec<validation_services::ResolvedValidationService> = serde_json::from_value(
            manifest.get("services").cloned().ok_or_else(|| McpError::internal_error("validation execution manifest has no services", None))?
        ).map_err(|error| McpError::internal_error(format!("invalid persisted validation services: {error}"), None))?;
        let sha = common::Oid::new(lease.implementation_sha.clone())
            .map_err(|error| McpError::internal_error(format!("invalid persisted validation SHA: {error}"), None))?;
        if let Err(error) = self.check_runs.upsert_check_run(
            lease.repo_id,
            &sha,
            &check_context,
            CheckStatus::InProgress,
            None,
            serde_json::json!({"execution_id": lease.id, "stage": "dispatching", "implementation_sha": sha.to_string()}),
            Some(&validation_target_url(lease.repo_id, lease.id)),
            &[],
        ).await {
            tracing::error!(%error, execution_id = %lease.id, "failed to persist validation Check Run progress");
        }
        let job_pat = auth::pat::create_agent_scoped(
            &self.db_pool,
            &lease.subject,
            "validation dispatcher (ephemeral)",
            None,
            auth::pat::AgentScope { repo_ids: Some(vec![lease.repo_id]), path_globs: None, tool_allowlist: None, agent_run_id: None , mcp_connections: None},
        ).await.map_err(|error| McpError::internal_error(format!("failed to mint dispatcher clone credential: {error}"), None))?;
        let started_at = chrono::Utc::now();
        let result = match runner_name {
            "local" => self.run_validation_job(
                lease.repo_id, lease.id, lease.lease_token, &clone_url, &job_pat.token, sha.as_str(), &image, &commands,
                &sandbox_profile, &services,
            ).await,
            "jenkins" => {
                let Some(config) = jenkins_runner::jenkins_runner_config_from_env() else {
                    let _ = auth::pat::revoke(&self.db_pool, job_pat.id, &lease.subject).await;
                    return Err(McpError::internal_error("persisted Jenkins validation has no configured runner", None));
                };
                jenkins_runner::run_validation_job_jenkins(
                    &config, &reqwest::Client::new(), &clone_url, &job_pat.token, sha.as_str(), &image, &commands,
                ).await
            }
            other => {
                let _ = auth::pat::revoke(&self.db_pool, job_pat.id, &lease.subject).await;
                return Err(McpError::internal_error(format!("unsupported persisted validation runner {other:?}"), None));
            }
        };
        if let Err(error) = auth::pat::revoke(&self.db_pool, job_pat.id, &lease.subject).await {
            tracing::warn!(%error, pat_id = %job_pat.id, "failed to revoke dispatcher clone credential");
        }
        let output = match result {
            Ok(output) => output,
            Err(error) => {
                tracing::error!(%error, execution_id = %lease.id, "validation dispatcher execution failed");
                let execution_repository = metadata::PostgresValidationExecutionRepository::new(self.db_pool.clone());
                match execution_repository.get(lease.id).await {
                    Ok(execution) => {
                        let outcome = match execution.status.as_str() {
                            "failed" => Some("job failed"),
                            "timed_out" => Some("timed out"),
                            "cancelled" => Some("cancelled"),
                            _ => None,
                        };
                        if let Some(outcome) = outcome {
                            finish_queued_acceptance_workloads(&self.db_pool, &manifest, &execution.status).await?;
                            let (status, conclusion) = validation_outcome_to_check(outcome);
                            let details = serde_json::json!({
                                "execution_id": lease.id,
                                "outcome": outcome,
                                "implementation_sha": sha.to_string(),
                            });
                            if let Err(check_error) = self.check_runs.upsert_check_run(
                                lease.repo_id, &sha, &check_context, status, Some(conclusion), details,
                                Some(&validation_target_url(lease.repo_id, lease.id)), &[],
                            ).await {
                                tracing::error!(%check_error, execution_id = %lease.id, "failed to persist terminal validation Check Run");
                            }
                        }
                    }
                    Err(read_error) => tracing::error!(%read_error, execution_id = %lease.id, "failed to read validation execution after dispatcher error"),
                }
                return Err(error);
            }
        };
        if runner_name == "jenkins" {
            let status = if output.succeeded { "succeeded" } else { "failed" };
            let _ = metadata::PostgresValidationExecutionRepository::new(self.db_pool.clone())
                .finish(lease.id, lease.lease_token, status, &output.logs)
                .await;
        }
        let target_url = validation_target_url(lease.repo_id, lease.id);
        let (status, conclusion) = validation_outcome_to_check(&output.outcome);
        let mut details = serde_json::json!({
            "execution_id": lease.id,
            "outcome": output.outcome,
            "sandbox_profile": output.sandbox_profile,
            "logs": output.logs,
            "implementation_sha": sha.to_string(),
        });
        if let Some(acceptance) = manifest.get("acceptance") {
            bind_dispatched_acceptance(&mut details, acceptance);
        }
        if let Err(error) = self.check_runs.upsert_check_run(
            lease.repo_id, &sha, &check_context, status, Some(conclusion), details, Some(&target_url), &[],
        ).await {
            tracing::error!(%error, execution_id = %lease.id, "failed to persist terminal validation Check Run");
        }
        finish_queued_acceptance_workloads(
            &self.db_pool, &manifest, if output.succeeded { "succeeded" } else { "failed" },
        ).await?;
        // Review executions cannot replace canonical build-task or CI results on the same head.
        if !check_context.starts_with("ai-review/preflight/") {
            persist_validation_task_results(
                self.check_runs.as_ref(), lease.repo_id, &sha, &clone_url, &commands, &output.logs, started_at, chrono::Utc::now(),
            ).await;
        }
        Ok(())
    }
}

pub(super) async fn finish_queued_acceptance_workloads(
    pool: &sqlx::PgPool,
    manifest: &serde_json::Value,
    state: &str,
) -> Result<(), McpError> {
    if let Some(workloads) = manifest.get("acceptance_workloads").filter(|value| !value.is_null()) {
        let workloads: Vec<(String, i32)> = serde_json::from_value(workloads.clone())
            .map_err(|error| McpError::internal_error(error.to_string(), None))?;
        let intents = metadata::verification_identity::VerificationIntentRepository::new(pool.clone());
        for (hash, attempt) in workloads {
            intents.transition(&hash, &["planned", "queued", "running"], state, attempt).await
                .map_err(|error| McpError::internal_error(error.to_string(), None))?;
        }
    }
    Ok(())
}

fn bind_dispatched_acceptance(details: &mut serde_json::Value, acceptance: &serde_json::Value) {
    // Merge Gate reads the same flat binding written by synchronous acceptance.
    for key in [
        "requirement_id", "scenario_key", "canonical_scenario_id", "scenario_fingerprint",
        "verification_context", "command", "task_id",
    ] {
        if let Some(value) = acceptance.get(key) {
            details[key] = value.clone();
        }
    }
}

async fn validation_dispatcher_lease_seconds(pool: &sqlx::PgPool) -> i32 {
    metadata::DynSystemParams::new(pool.clone())
        .integer(
            metadata::VALIDATION_DISPATCHER_LEASE_SECONDS,
            metadata::VALIDATION_DISPATCHER_LEASE_DEFAULT_SECONDS,
        )
        .await
}

/// What `reserve_validation_execution` leaves behind: the durable reservation and what the Job will need.
/// How many automatic validations one subject may have active at once. Manual starts stay at one.
pub const AUTOMATIC_VALIDATION_MAX_ACTIVE: i32 = 3;

/// The operator-configured concurrency for validation executions, read on **every** reservation so a
/// change takes effect without a restart. The constants above are only the fallback when the setting
/// row (or the table) is absent; an invalid value falls back rather than removing the limit.
pub async fn validation_concurrency_limit(pool: &sqlx::PgPool, automatic: bool) -> i32 {
    let params = metadata::DynSystemParams::new(pool.clone());
    if automatic {
        params.integer(metadata::VALIDATION_AUTOMATIC_MAX_ACTIVE, AUTOMATIC_VALIDATION_MAX_ACTIVE).await
    } else {
        params.integer(metadata::VALIDATION_OPERATOR_MAX_ACTIVE, 1).await
    }
}

/// What [`AgentGateway::start_automatic_validation`] started: the execution, and whether this call created it (false for a redelivery).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AutomaticValidationStart {
    pub execution_id: Uuid,
    pub created: bool,
}

pub(crate) struct ReservedValidation {
    pub(crate) validation_slot: Option<InFlightGuard>,
    pub(crate) sandbox_profile: String,
    pub(crate) clone_url: String,
    pub(crate) commands: Vec<ValidationCommand>,
    pub(crate) runner: jenkins_runner::Runner,
    pub(crate) services: Vec<validation_services::ResolvedValidationService>,
    pub(crate) reservation: metadata::ValidationExecutionReservation,
    pub(crate) execution_repository: metadata::PostgresValidationExecutionRepository,
}

/// The required test identities of an acceptance scenario: every declared
/// cargo-test invocation of its task dependency closure, keyed by the task
/// command the execution record must declare for compatibility. Falls back to
/// the verify comment's declared command when no task invocation enumerates.
fn acceptance_required_checks(
    commands: &[ValidationCommand],
    evidence: &AcceptanceEvidence,
) -> Vec<metadata::verification_planner::RequiredCheck> {
    let mut checks: Vec<metadata::verification_planner::RequiredCheck> = Vec::new();
    for command in commands {
        let execution_config = serde_json::json!({ "command": command.command });
        for invocation in verification_results::enumeration_invocations(&command.command) {
            for identity in verification_results::declared_test_filters(&invocation) {
                if !checks.iter().any(|check| check.identity == identity && check.execution_config == execution_config) {
                    checks.push(metadata::verification_planner::RequiredCheck {
                        identity,
                        execution_config: execution_config.clone(),
                        declared_command: Some(invocation.clone()),
                    });
                }
            }
        }
    }
    if checks.is_empty()
        && let Some(declared) = evidence.command.as_deref().filter(|command| verification_results::is_cargo_test_command(command))
    {
        let execution_config = serde_json::json!({ "command": declared.split_whitespace().collect::<Vec<_>>() });
        for identity in verification_results::declared_test_filters(declared) {
            checks.push(metadata::verification_planner::RequiredCheck {
                identity,
                execution_config: execution_config.clone(),
                declared_command: Some(declared.to_owned()),
            });
        }
    }
    checks
}

/// Trim a scenario's task commands to the still-missing test identities:
/// covered tasks and covered `&&`-joined invocations of a compound task are
/// removed, missing invocations keep their order and shell wrapper, and
/// non-test dependency tasks stay with the missing workload. Also returns the
/// already-covered identities a kept command still re-runs because they
/// share one invocation with a missing one (the explicit invocation
/// granularity fact of the plan).
fn commands_with_missing_identities(commands: &[ValidationCommand], missing: &[String]) -> (Vec<ValidationCommand>, Vec<String>) {
    let missing: std::collections::HashSet<&str> = missing.iter().map(String::as_str).collect();
    let mut rerun = Vec::new();
    let mut kept = Vec::new();
    for command in commands {
        let mut command = command.clone();
        let invocations = verification_results::enumeration_invocations(&command.command);
        if invocations.is_empty() {
            kept.push(command);
            continue;
        }
        let missing_invocations: Vec<String> = invocations
            .iter()
            .filter(|invocation| {
                verification_results::declared_test_filters(invocation)
                    .iter()
                    .any(|identity| missing.contains(identity.as_str()))
            })
            .cloned()
            .collect();
        if missing_invocations.is_empty() {
            continue;
        }
        if missing_invocations.len() != invocations.len() {
            // One invocation names both covered and missing tests: the whole
            // command runs, so the covered identities run again with it.
            for invocation in &invocations {
                for identity in verification_results::declared_test_filters(invocation) {
                    if !missing.contains(identity.as_str()) && !rerun.contains(&identity) {
                        rerun.push(identity);
                    }
                }
            }
        }
        if missing_invocations.len() == invocations.len() {
            kept.push(command);
            continue;
        }
        if matches!(command.command.first().map(String::as_str), Some("sh") | Some("bash")) && command.command.len() >= 2 {
            let mut argv = command.command[..command.command.len() - 1].to_vec();
            argv.push(missing_invocations.join(" && "));
            command.command = argv;
            kept.push(command);
        } else {
            kept.push(command);
        }
    }
    (kept, rerun)
}

/// The workload identity behind one acceptance dispatch (D-3): candidate SHA
/// plus the sorted `(identity, execution-config-hash)` pairs of what will run.
/// Deliberately independent of scenario key, check context and caller scope:
/// identical obligations share one physical execution.
fn acceptance_workload_material(sha: &str, identities: &[String], checks: &[metadata::verification_planner::RequiredCheck]) -> String {
    let mut parts: Vec<String> = identities
        .iter()
        .map(|identity| {
            let config = checks
                .iter()
                .find(|check| check.identity == *identity)
                .map(|check| metadata::verification_identity::execution_config_hash(&check.execution_config))
                .unwrap_or_default();
            format!("{identity}:{config}")
        })
        .collect();
    parts.sort();
    format!("acceptance-workload:{sha}:{}", parts.join("|"))
}

/// The durable workload hashes of the identities a dispatch will run (D-3).
fn acceptance_workload_hashes(repo_id: &str, sha: &str, checks: &[metadata::verification_planner::RequiredCheck], identities: &[String]) -> Vec<String> {
    let mut groups: std::collections::BTreeMap<String, Vec<String>> = std::collections::BTreeMap::new();
    for identity in identities {
        if let Some(check) = checks.iter().find(|check| check.identity == *identity) {
            groups
                .entry(metadata::verification_identity::execution_config_hash(&check.execution_config))
                .or_default()
                .push(identity.clone());
        }
    }
    groups
        .into_iter()
        .map(|(config_hash, identities)| metadata::verification_identity::workload_identity_hash(repo_id, sha, &identities, &config_hash))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispatched_acceptance_binds_check_details_at_the_top_level() {
        let acceptance = serde_json::json!({
            "requirement_id": "REQ-TEST-001",
            "scenario_key": "key",
            "canonical_scenario_id": "scenario",
            "scenario_fingerprint": "fingerprint",
            "verification_context": "ci/check",
            "command": "cargo test check",
            "task_id": "check",
            "execution_id": "untrusted"
        });
        let mut details = serde_json::json!({"execution_id": "server-execution"});
        bind_dispatched_acceptance(&mut details, &acceptance);
        let mut expected = acceptance;
        expected["execution_id"] = serde_json::json!("server-execution");
        assert_eq!(details, expected);
    }

    /// The limit is a row, not a compile-time constant: the next reservation sees an operator's change.
    #[tokio::test]
    async fn validation_concurrency_is_read_from_the_dynamic_parameter() {
        let pool = test_support::ephemeral_db_pool().await;
        let params = metadata::DynSystemParams::new(pool.clone());
        params.set_checked(metadata::VALIDATION_OPERATOR_MAX_ACTIVE, serde_json::json!(2), "test").await.unwrap();
        params.set_checked(metadata::VALIDATION_AUTOMATIC_MAX_ACTIVE, serde_json::json!(4), "test").await.unwrap();
        assert_eq!(validation_concurrency_limit(&pool, false).await, 2);
        assert_eq!(validation_concurrency_limit(&pool, true).await, 4);

        sqlx::query("DELETE FROM dyn_system_param WHERE key = ANY($1)").bind(vec![metadata::VALIDATION_OPERATOR_MAX_ACTIVE, metadata::VALIDATION_AUTOMATIC_MAX_ACTIVE]).execute(&pool).await.unwrap();
        assert_eq!(validation_concurrency_limit(&pool, false).await, 1, "absent row falls back to the old operator limit");
        assert_eq!(validation_concurrency_limit(&pool, true).await, 3, "absent row falls back to the old automatic limit");
    }
}
