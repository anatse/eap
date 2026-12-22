//! Running the validation Job of a proposed change.

use crate::*;

impl AgentGateway {
    /// Phase 7, 7F: resolves `repo_id`'s own real, addressable clone
    /// URL -- the org-qualified path (`ARCHITECTURE.md`'s own
    /// "acme/platform/backend" shape, org path dot-joined ancestor
    /// slugs with `.` replaced by `/`) when the repo belongs to an org,
    /// its plain path otherwise. `apps/server::git_http::resolve_repository`
    /// only ever resolves address -> id, never the reverse -- this is
    /// the reverse direction `validate_proposed_change`'s own real need
    /// requires, so it's answered here rather than exposed as new
    /// public surface on `MetadataRepository` for one caller.
    pub(crate) async fn git_clone_url(&self, repo_id: RepoId) -> Result<String, McpError> {
        let repo = self.metadata.get_repository(repo_id).await.map_err(|e| McpError::internal_error(format!("failed to resolve the repository: {e}"), None))?;
        let address = match repo.org_id {
            Some(org_id) => {
                let org = self
                    .organizations
                    .get_organization(common::OrgId::new(org_id))
                    .await
                    .map_err(|e| McpError::internal_error(format!("failed to resolve the owning organization: {e}"), None))?;
                format!("{}/{}", org.path.replace('.', "/"), repo.path)
            }
            None => repo.path.to_string(),
        };
        Ok(format!("{}/{}.git", self.git_clone_base_url.trim_end_matches('/'), address))
    }

    /// The real namespace `k8s/ci-job-template.yaml` was already
    /// designed against (P4-4) — reused here rather than inventing a
    /// second one, since "which namespace holds ephemeral validation
    /// work" is a fact about the cluster, not about which component
    /// happens to submit into it.
    pub(crate) const VALIDATION_NAMESPACE: &'static str = "ci-jobs";
    /// A real, bounded cap on how much of a validation container's own
    /// combined stdout/stderr this tool ever returns — an agent gets
    /// enough to see *why* a build/test failed, not an unbounded log
    /// dump back through MCP.
    pub(crate) const LOG_BYTE_LIMIT: usize = VALIDATION_LOG_BYTE_LIMIT;
    pub(crate) fn runtime_class_for_sandbox_profile(profile: &str, kata_runtime_class: Option<&str>) -> Result<Option<String>, String> {
        match profile {
            "isolated" => Ok(kata_runtime_class.map(str::to_string)),
            "isolated-human-gated" => kata_runtime_class
                .map(str::to_string)
                .ok_or_else(|| "sandbox profile isolated-human-gated requires a configured Kata RuntimeClass".to_string())
                .map(Some),
            other => Err(format!("unknown sandbox profile {other:?}")),
        }
    }
    /// Runs `command` against `sha`, checked out fresh inside a real,
    /// ephemeral Kubernetes `Job` in [`Self::VALIDATION_NAMESPACE`].
    /// Always attempts cleanup (the Job and its Pods) before returning,
    /// success or failure alike.
    ///
    /// NF-2 (`tasks/new_features_plan.md`): this used to create
    /// [`Self::VALIDATION_NAMESPACE`] itself if absent — a real,
    /// found-live security gap: any `NetworkPolicy` an operator applied
    /// to that namespace was trivially bypassable by deleting the
    /// namespace and letting the next call recreate it bare, policy-free.
    /// A missing namespace is now a loud, clear operator error instead —
    /// `k8s/ci-jobs-networkpolicy.yaml` (namespace + a default-deny-egress
    /// `NetworkPolicy` in one manifest, so they can't be applied apart)
    /// is the one real way this namespace comes to exist now.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn run_validation_job(
        &self,
        repo_id: RepoId,
        execution_id: Uuid,
        lease_token: Uuid,
        clone_url: &str,
        pat_token: &str,
        sha: &str,
        image: &str,
        commands: &[ValidationCommand],
        sandbox_profile: &str,
        services: &[validation_services::ResolvedValidationService],
    ) -> Result<ValidateProposedChangeOutput, McpError> {
        let client = kube::Client::try_default()
            .await
            .map_err(|e| McpError::internal_error(format!("no reachable Kubernetes cluster: {e}"), None))?;

        if !services.is_empty() {
            let version = client.apiserver_version().await
                .map_err(|error| McpError::internal_error(format!("failed to check native sidecar support: {error}"), None))?;
            validation_services::require_native_sidecars(&version.major, &version.minor)
                .map_err(|error| McpError::invalid_request(error, None))?;
        }

        let namespaces: Api<k8s_openapi::api::core::v1::Namespace> = Api::all(client.clone());
        if namespaces
            .get_opt(Self::VALIDATION_NAMESPACE)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to check the validation namespace: {e}"), None))?
            .is_none()
        {
            return Err(McpError::internal_error(
                format!(
                    "the {:?} namespace does not exist -- apply k8s/ci-jobs-networkpolicy.yaml before running a validation \
                     (this tool no longer creates the namespace itself: a namespace an operator can delete-and-have-silently-\
                     recreated can never be trusted to keep its own NetworkPolicy)",
                    Self::VALIDATION_NAMESPACE
                ),
                None,
            ));
        }

        let job_name = metadata::validation_job_name(execution_id);
        let parameter = metadata::dyn_system_param_definition(metadata::VALIDATION_BUILD_PROFILES)
            .ok_or_else(|| McpError::internal_error("validation build profiles parameter is not registered", None))?;
        let profiles_value = metadata::DynSystemParams::new(self.db_pool.clone()).value_of(parameter).await;
        let profiles = validation_build_profiles::parse(profiles_value.as_str().unwrap_or(""))
            .map_err(|error| McpError::internal_error(error, None))?;
        let job = build_validation_job(ValidationJobSpec {
            job_name: &job_name,
            repo_id: repo_id.as_uuid(),
            build_profile: profiles.get(image),
            clone_url,
            pat_token,
            sha,
            image,
            commands,
            sandbox_profile,
            kata_runtime_class: self.kata_runtime_class.as_deref(),
            services,
        })?;

        let jobs: Api<Job> = Api::namespaced(client.clone(), Self::VALIDATION_NAMESPACE);
        let execution_repository = metadata::PostgresValidationExecutionRepository::new(self.db_pool.clone());
        // A takeover after a restart: if the earlier dispatcher created the Job and it is gone now, end the execution as failed with a
        // reason instead of creating a second Job that would hide the loss.
        let recorded_job_name = execution_repository.recorded_job_name(execution_id).await
            .map_err(|error| McpError::internal_error(format!("failed to read the recorded validation Job: {error}"), None))?;
        if recorded_job_name.is_some() {
            let existing = jobs.get_opt(&job_name).await
                .map_err(|error| McpError::internal_error(format!("failed to look up the recorded validation Job: {error}"), None))?;
            if job_lost_before_takeover(recorded_job_name.as_deref(), existing.is_some()) {
                let logs = "[platform]\nThe Job of this execution existed before the server restarted and is gone now (removed from outside or cleaned up); no result exists and no second Job was created.".to_string();
                if !execution_repository.finish(execution_id, lease_token, "failed", &logs).await
                    .map_err(|error| McpError::internal_error(format!("failed to persist terminal validation diagnostics: {error}"), None))?
                {
                    return Err(McpError::invalid_request("validation dispatcher lease was lost before terminal persistence", None));
                }
                return Ok(ValidateProposedChangeOutput {
                    execution_id: None,
                    succeeded: false,
                    outcome: "job missing".to_string(),
                    logs,
                    sandbox_profile: sandbox_profile.to_string(),
                    implementation_sha: None,
                    check_context: None,
                    evidence_url: None,
                    task_id: None,
                    reused_identities: Vec::new(),
                    source_execution_ids: Vec::new(),
                });
            }
        }
        let job_record = match jobs.create(&PostParams::default(), &job).await {
            Ok(created) => created,
            Err(create_error) => {
                let existing = jobs.get_opt(&job_name).await.map_err(|lookup_error| {
                    McpError::internal_error(
                        format!("validation Job create response was lost and identity lookup failed: {lookup_error}"),
                        None,
                    )
                })?;
                recover_validation_job_after_create_error(existing, execution_id, sha)
                    .ok_or_else(|| McpError::internal_error(
                        format!("failed to create validation Job and no matching execution Job exists: {create_error}"),
                        None,
                    ))?
            }
        };
        let job_uid = job_record.metadata.uid;
        if !execution_repository.record_job_identity(execution_id, lease_token, &job_name, job_uid.as_deref())
            .await
            .map_err(|error| McpError::internal_error(format!("failed to persist validation Job identity: {error}"), None))?
        {
            return Err(McpError::invalid_request("validation execution lease was lost after Job creation", None));
        }
        let mut last_lease_renewal = std::time::Instant::now();
        let mut last_cancel_check = std::time::Instant::now();
        // The deadline the execution was reserved with; a failed read leaves it unenforced rather than ending a healthy run.
        let deadline_at = match execution_repository.get(execution_id).await {
            Ok(execution) => execution.deadline_at,
            Err(error) => {
                tracing::warn!(%error, %execution_id, "could not read the deadline of a validation execution; it is not enforced for this run");
                None
            }
        };

        let startup_started = std::time::Instant::now();
        let mut service_preflight_ready = services.is_empty();
        let outcome = loop {
            let current = match jobs.get(&job_name).await {
                Ok(j) => j,
                Err(e) if is_job_missing(&e) => break "job missing",
                Err(e) => {
                    return Err(McpError::internal_error(
                        format!("failed to poll validation Job {job_name}; durable identity is retained for reconciliation: {e}"),
                        None,
                    ));
                }
            };
            let status = current.status.unwrap_or_default();
            if status.succeeded.unwrap_or(0) > 0 {
                break "completed";
            }
            if status.failed.unwrap_or(0) > 0 {
                break "job failed";
            }
            // durable-validation-runtime 2.4: a person asked to stop it. Everything after the loop (logs, terminal record, Job delete)
            // runs as for any other end, so the Job is really gone before the execution says `cancelled`.
            if last_cancel_check.elapsed() >= std::time::Duration::from_secs(2) {
                last_cancel_check = std::time::Instant::now();
                match execution_repository.cancel_requested(execution_id).await {
                    Ok(true) => break "cancelled",
                    Ok(false) => {}
                    Err(error) => tracing::warn!(%error, %execution_id, "could not read the cancel mark of a validation execution; it is read again"),
                }
            }
            // durable-validation-runtime REQ-VAL-004: past its deadline the platform ends the run itself, the Job is deleted below and the
            // outcome is `timed_out`, distinguishable from a test that failed.
            if validation_deadline_passed(deadline_at, chrono::Utc::now()) {
                break "timed out";
            }
            if last_lease_renewal.elapsed() >= std::time::Duration::from_secs(15) {
                let stage = if service_preflight_ready { "running" } else { "service_preflight" };
                let status = if service_preflight_ready { "running" } else { "preparing" };
                // The log so far and the task that runs now, so a person watching the page sees the Job move. A failed read costs one
                // tick of detail, never the lease.
                let (diagnostics, current_task) = if service_preflight_ready {
                    let pods: Api<Pod> = Api::namespaced(client.clone(), Self::VALIDATION_NAMESPACE);
                    match live_validation_log(&pods, &job_name).await {
                        Some(logs) => live_validation_progress(logs, pat_token, clone_url),
                        None => (String::new(), None),
                    }
                } else {
                    (String::new(), None)
                };
                let renewed = execution_repository.update_progress(
                    execution_id, lease_token, status, stage, current_task.as_deref(), &diagnostics, 90,
                ).await.map_err(|error| McpError::internal_error(format!("failed to renew validation dispatcher lease: {error}"), None))?;
                if !renewed {
                    return Err(McpError::invalid_request("validation dispatcher lease was lost while the Job is active", None));
                }
                last_lease_renewal = std::time::Instant::now();
            }
            if !service_preflight_ready {
                let pods: Api<Pod> = Api::namespaced(client.clone(), Self::VALIDATION_NAMESPACE);
                if let Ok(list) = pods.list(&kube::api::ListParams::default().labels(&format!("job-name={job_name}"))).await {
                    service_preflight_ready = list.items.iter().any(|pod| pod.status.as_ref()
                        .and_then(|status| status.init_container_statuses.as_ref())
                        .is_some_and(|statuses| statuses.iter().any(|container| container.name == "service-preflight"
                            && container.state.as_ref().and_then(|state| state.terminated.as_ref()).is_some_and(|state| state.exit_code == 0))));
                }
                if !service_preflight_ready && startup_started.elapsed().as_secs() >= validation_services::SERVICE_STARTUP_TIMEOUT_SECONDS {
                    break "service preflight timed out";
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        };

        let pods: Api<Pod> = Api::namespaced(client, Self::VALIDATION_NAMESPACE);
        let (logs, pod_status) = match pods.list(&kube::api::ListParams::default().labels(&format!("job-name={job_name}"))).await {
            Ok(list) => match list.items.first().and_then(|p| p.metadata.name.clone()) {
                Some(pod_name) => {
                    let pod = list.items.first().expect("pod name came from the first pod");
                    let mut chunks = Vec::new();
                    let mut containers = vec!["checkout", "validate"];
                    if !services.is_empty() {
                        containers.splice(0..0, ["postgres-vector", "service-preflight"]);
                    }
                    for container in containers {
                        let result = pods
                            .logs(
                                &pod_name,
                                &LogParams {
                                    container: Some(container.to_string()),
                                    previous: false,
                                    ..Default::default()
                                },
                            )
                            .await;
                        chunks.push(match result {
                            Ok(output) => format!("[{container}]\n{output}"),
                            Err(error) => format!("[{container}] (failed to fetch logs: {error})"),
                        });
                    }
                    let status = pod
                        .status
                        .as_ref()
                        .and_then(|status| serde_json::to_string_pretty(status).ok())
                        .unwrap_or_else(|| "(pod status unavailable)".to_string());
                    (chunks.join("\n"), status)
                }
                None => ("(no pod found for this job)".to_string(), "(pod status unavailable)".to_string()),
            },
            Err(e) => (format!("(failed to list pods for this job: {e})"), "(pod status unavailable)".to_string()),
        };
        let reason = match outcome {
            "timed out" => "\n[platform]\nThe execution passed its deadline; the platform stopped the Job.",
            "job missing" => "\n[platform]\nThe Job disappeared while the execution was active (removed from outside or cleaned up); no result exists.",
            _ => "",
        };
        let logs = format!("{logs}{reason}\n[pod-status]\n{pod_status}");
        let logs = logs.replace(pat_token, "[REDACTED]").replace(clone_url, "[REDACTED]");
        // EE-1 collection correction (REQ-UVE-001/002): the complete
        // secret-masked output is durably stored before any truncation —
        // evidence ingestion and later diagnosis always see the same bytes.
        // Storage failure degrades to a warning: the validation outcome and
        // the bounded diagnostics path below are unaffected.
        self.store_execution_log(repo_id, execution_id, &logs).await;
        // EE-1 task 1.2: trusted ingestion — build the verification manifest
        // from the platform-collected log (before truncation), bind it to the
        // execution record. Storage failure degrades to a warning: the text
        // evidence path below is unaffected.
        if let Some(ingestion) = verification_ingestion::ingest(execution_id, sha, image, &logs, commands) {
            let row = VerificationManifestRow {
                execution_id,
                candidate_sha: sha.to_string(),
                manifest: ingestion.manifest_json.clone(),
                manifest_sha256: ingestion.manifest_sha256.clone(),
                completeness: ingestion.completeness,
                authenticity: ingestion.authenticity,
                provenance: ingestion.provenance,
                independence_residual: ingestion.independence_residual.clone(),
            };
            match execution_repository.store_verification_manifest(&row).await {
                Ok(outcome) => {
                    tracing::info!(execution = %execution_id, ?outcome, completeness = ingestion.completeness, provenance = ingestion.provenance, authenticity = ingestion.authenticity, "verification manifest ingested")
                }
                Err(error) => {
                    tracing::warn!(error = %error, execution = %execution_id, "failed to store the verification manifest")
                }
            }
        }
        let truncated_logs = truncate_validation_logs(logs, Self::LOG_BYTE_LIMIT);
        let terminal_status = match outcome {
            "completed" => "succeeded",
            "timed out" | "service preflight timed out" => "timed_out",
            "cancelled" => "cancelled",
            _ => "failed",
        };
        if !execution_repository.finish(execution_id, lease_token, terminal_status, &truncated_logs)
            .await
            .map_err(|error| McpError::internal_error(format!("failed to persist terminal validation diagnostics: {error}"), None))?
        {
            return Err(McpError::invalid_request("validation dispatcher lease was lost before terminal persistence", None));
        }

        if let Err(e) = jobs.delete(&job_name, &DeleteParams::background()).await {
            tracing::warn!(error = %e, job_name, "failed to delete the finished validation Job (ttlSecondsAfterFinished will still clean it up)");
        }

        Ok(ValidateProposedChangeOutput {
            execution_id: None,
            succeeded: outcome == "completed",
            outcome: outcome.to_string(),
            logs: truncated_logs,
            sandbox_profile: sandbox_profile.to_string(),
            implementation_sha: None,
            check_context: None,
            evidence_url: None,
            task_id: None,
            reused_identities: Vec::new(),
            source_execution_ids: Vec::new(),
        })
    }

    /// EE-1 collection correction: durably store the complete collected
    /// output of one execution in BlobStore and bind it to the execution
    /// record. Separation of concerns by design — evidence ingestion consumes
    /// the same bytes in memory, the row's diagnostics stay bounded and are
    /// display-only, and this binding is the durable, digest-verified copy.
    /// Best-effort: a storage failure never changes the validation outcome.
    pub(crate) async fn store_execution_log(&self, repo_id: RepoId, execution_id: Uuid, logs: &str) {
        if logs.is_empty() {
            return;
        }
        let key = format!("validation-logs/{repo_id}/{execution_id}.log");
        let digest = sha2::Sha256::digest(logs.as_bytes());
        let sha256: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        let size = logs.len() as i64;
        let bytes = Bytes::from(logs.as_bytes().to_vec());
        let body = Box::pin(stream::once(async move { Ok::<Bytes, std::io::Error>(bytes) })) as storage::ByteStream;
        if let Err(error) = self.blob_store.put_stream(&key, body).await {
            tracing::warn!(%error, %execution_id, "failed to store the full validation log blob");
            return;
        }
        let stored = match self.blob_store.stat(&key).await {
            Ok(meta) => meta,
            Err(error) => {
                tracing::warn!(%error, %execution_id, "failed to stat the stored validation log blob");
                let _ = self.blob_store.delete(&key).await;
                return;
            }
        };
        if stored.size != logs.len() as u64 {
            tracing::warn!(%execution_id, expected = logs.len(), actual = stored.size, "stored validation log blob size mismatch; removing it");
            let _ = self.blob_store.delete(&key).await;
            return;
        }
        if let Err(error) = metadata::PostgresValidationExecutionRepository::new(self.db_pool.clone())
            .attach_execution_log(execution_id, &key, &sha256, size)
            .await
        {
            tracing::warn!(%error, %execution_id, "failed to bind the validation log blob to the execution record");
            let _ = self.blob_store.delete(&key).await;
        }
    }
}

/// The log of the `validate` container of the Job's pod so far; `None` while there is no pod or no log to read yet.
async fn live_validation_log(pods: &Api<Pod>, job_name: &str) -> Option<String> {
    let list = pods.list(&kube::api::ListParams::default().labels(&format!("job-name={job_name}"))).await.ok()?;
    let pod_name = list.items.first()?.metadata.name.clone()?;
    pods.logs(&pod_name, &LogParams { container: Some("validate".to_string()), previous: false, ..Default::default() }).await.ok()
}
