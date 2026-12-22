//! The bodies of the tools about build info, repositories, capabilities, requirements and the working agreement, and their helpers. The tool
//! methods in `lib.rs` keep their attributes and signatures and call these.

use crate::*;

impl AgentGateway {
    pub(crate) async fn consolidation_preview_on_line(
        &self,
        repo_id: RepoId,
        system_id: Uuid,
        line_key: &str,
    ) -> Result<(spec::ConsolidationPreview, String, String), McpError> {
        let spec_repo = self.system_repositories.list_for_system(common::OrgId::new(system_id)).await
            .map_err(|e| McpError::internal_error(format!("failed to resolve System repositories: {e}"), None))?
            .into_iter().find(|membership| membership.role == metadata::SystemRepositoryRole::Spec)
            .map(|membership| membership.repo_id)
            .ok_or_else(|| McpError::invalid_request("this System has no SPEC repository", None))?;
        let local_binding = self.spec.current_line_binding(system_id, line_key, repo_id).await
            .map_err(|e| McpError::internal_error(format!("failed to resolve participant line binding: {e}"), None))?
            .ok_or_else(|| McpError::invalid_request(format!("repository {repo_id} has no binding for selected line {line_key:?}"), None))?;
        let system_binding = self.spec.current_line_binding(system_id, line_key, spec_repo).await
            .map_err(|e| McpError::internal_error(format!("failed to resolve SPEC line binding: {e}"), None))?
            .ok_or_else(|| McpError::invalid_request(format!("SPEC repository {spec_repo} has no binding for selected line {line_key:?}"), None))?;
        for (repo, binding) in [(repo_id, &local_binding), (spec_repo, &system_binding)] {
            if binding.continuity != "CONTINUOUS" {
                return Err(McpError::invalid_request(format!("repository {repo} has a {} binding for selected line {line_key:?}", binding.continuity), None));
            }
            if !binding.ref_name.starts_with("refs/heads/") || binding.ref_name.len() == "refs/heads/".len() {
                return Err(McpError::invalid_request(format!("repository {repo} has an invalid target ref in selected line binding"), None));
            }
        }
        let local_sha = self.resolve_ref(repo_id, &local_binding.ref_name).await?;
        if local_binding.observed_sha.as_deref() != Some(local_sha.as_str()) {
            return Err(McpError::invalid_request(format!("participant binding for {line_key:?} is stale; refresh its observed target before consolidation"), None));
        }
        let system_sha = self.resolve_ref(spec_repo, &system_binding.ref_name).await?;
        if system_binding.observed_sha.as_deref() != Some(system_sha.as_str()) {
            return Err(McpError::invalid_request(format!("SPEC binding for {line_key:?} is stale; refresh its observed target before consolidation"), None));
        }
        let local = self.spec_capabilities_at(repo_id, local_sha.clone()).await?;
        let system = self.spec_capabilities_at(spec_repo, system_sha.clone()).await?;
        let preview = self.spec.consolidation_preview_from_sources(system_id, Some(spec_repo), local_sha.to_string(), Some(system_sha.to_string()), &local, &system).await
            .map_err(|e| McpError::invalid_request(format!("failed to compare selected line specifications: {e}"), None))?;
        Ok((preview, local_binding.ref_name, system_binding.ref_name))
    }

    pub(crate) async fn spec_capabilities_at(&self, repo_id: RepoId, sha: common::Oid) -> Result<Vec<spec::Capability>, McpError> {
        let entries = self.git_backend.list_tree(repo_id, sha.clone(), "openspec/specs").await
            .map_err(|e| McpError::internal_error(format!("failed to read selected OpenSpec tree: {e}"), None))?
            .ok_or_else(|| McpError::invalid_request(format!("repository {repo_id} has no openspec/specs directory at {sha}"), None))?;
        let mut capabilities = Vec::new();
        for entry in entries.into_iter().filter(|entry| entry.is_dir) {
            let path = format!("openspec/specs/{}/spec.md", entry.name);
            let Some(bytes) = self.git_backend.read_blob_at_path(repo_id, sha.clone(), &path).await
                .map_err(|e| McpError::internal_error(format!("failed to read {path}: {e}"), None))? else { continue };
            let content = String::from_utf8(bytes).map_err(|_| McpError::invalid_request(format!("{path} is not valid UTF-8"), None))?;
            capabilities.push(spec::parse(&entry.name, &content).map_err(|e| McpError::invalid_request(format!("{path}: {e}"), None))?);
        }
        spec::check_unique_ids(&capabilities).map_err(|e| McpError::invalid_request(format!("duplicate requirement ids: {e:?}"), None))?;
        Ok(capabilities)
    }

    async fn specs_on_line(
        &self,
        claims: &auth::Claims,
        repo_id: RepoId,
        line_ref: &str,
        tool: &str,
    ) -> Result<(RepoId, common::Oid, Vec<spec::Capability>), McpError> {
        let memberships = self
            .system_repositories
            .list_for_repo(repo_id)
            .await
            .map_err(|e| {
                McpError::internal_error(format!("failed to resolve System membership: {e}"), None)
            })?;
        let mut systems = memberships
            .iter()
            .map(|m| m.system_id.as_uuid())
            .collect::<Vec<_>>();
        systems.sort_unstable();
        systems.dedup();
        let source_repo_id = match systems.as_slice() {
            [] => repo_id,
            [system_id] => {
                self.authorize_system_tool(claims, *system_id, Action::Read, tool)
                    .await?;
                self.system_repositories
                    .list_for_system(common::OrgId::new(*system_id))
                    .await
                    .map_err(|e| {
                        McpError::internal_error(
                            format!("failed to resolve System repositories: {e}"),
                            None,
                        )
                    })?
                    .into_iter()
                    .find(|m| m.role == metadata::SystemRepositoryRole::Spec)
                    .map(|m| m.repo_id)
                    .ok_or_else(|| {
                        McpError::invalid_request("System has no SPEC repository", None)
                    })?
            }
            _ => {
                return Err(McpError::invalid_request(
                    "repository belongs to multiple Systems; selected spec source is ambiguous",
                    None,
                ));
            }
        };
        if !line_ref.starts_with("refs/heads/") || line_ref.len() == "refs/heads/".len() {
            return Err(McpError::invalid_request(
                "line ref must be a full refs/heads/... name",
                None,
            ));
        }
        let refs = self
            .git_backend
            .list_refs(source_repo_id)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to list refs: {e}"), None))?;
        let sha = refs
            .into_iter()
            .find(|item| item.name == line_ref)
            .map(|item| item.target)
            .ok_or_else(|| McpError::invalid_request("selected branch does not exist", None))?;
        let entries = self
            .git_backend
            .list_tree(source_repo_id, sha.clone(), "openspec/specs")
            .await
            .map_err(|e| {
                McpError::internal_error(
                    format!("failed to read selected OpenSpec tree: {e}"),
                    None,
                )
            })?
            .ok_or_else(|| {
                McpError::invalid_request("selected branch has no openspec/specs directory", None)
            })?;
        let mut capabilities = Vec::new();
        for entry in entries.into_iter().filter(|entry| entry.is_dir) {
            let path = format!("openspec/specs/{}/spec.md", entry.name);
            let Some(bytes) = self
                .git_backend
                .read_blob_at_path(source_repo_id, sha.clone(), &path)
                .await
                .map_err(|e| {
                    McpError::internal_error(format!("failed to read {path}: {e}"), None)
                })?
            else {
                continue;
            };
            let content = String::from_utf8(bytes).map_err(|_| {
                McpError::invalid_request(format!("{path} is not valid UTF-8"), None)
            })?;
            capabilities.push(
                spec::parse(&entry.name, &content)
                    .map_err(|e| McpError::invalid_request(format!("{path}: {e}"), None))?,
            );
        }
        spec::check_unique_ids(&capabilities).map_err(|e| {
            McpError::invalid_request(format!("duplicate requirement ids: {e:?}"), None)
        })?;
        Ok((source_repo_id, sha, capabilities))
    }


    pub(crate) async fn get_backend_build_info_impl(&self, GetBackendBuildInfoParams {}: GetBackendBuildInfoParams, parts: http::request::Parts) -> Result<Json<BackendBuildInfo>, McpError> {
        let claims = self.authenticate(&parts).await?;
        self.check_tool_allowed(&claims, "get_backend_build_info")?;
        Ok(Json(backend_build_info()))
    }

    pub(crate) async fn list_repositories_impl(&self, ListRepositoriesParams {}: ListRepositoriesParams, parts: http::request::Parts) -> Result<Json<ListRepositoriesOutput>, McpError> {
        let claims = self.authenticate(&parts).await?;
        self.check_tool_allowed(&claims, "list_repositories")?;

        let ids = self
            .metadata
            .list_all_repository_ids()
            .await
            .map_err(|e| McpError::internal_error(format!("failed to list repositories: {e}"), None))?;

        let mut repositories = Vec::new();
        for id in ids {
            if self.authorizer.enforce(&claims, Resource::Repository(id), Action::Read).await.is_err() {
                continue;
            }
            match self.metadata.get_repository(id).await {
                Ok(repo) => repositories.push(RepositorySummary { id: id.as_uuid(), path: repo.path.to_string() }),
                // Same "listed a moment ago, gone since -- skip it, don't
                // fail the whole listing" race `list_repos` itself accepts.
                Err(_) => continue,
            }
        }

        Ok(Json(ListRepositoriesOutput { repositories }))
    }

    pub(crate) async fn get_tool_skills_impl(&self, params: GetToolSkillsParams, parts: http::request::Parts) -> Result<Json<GetToolSkillsOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "get_tool_skills", path: None, resource_ref: "" }).await?;
        let registry = Self::registered_tool_names();
        let skills = tool_skills::skills_for(&registry, &params.tools, &params.omit_params)
            .into_iter()
            .map(|skill| ToolSkillCard { tool: skill.tool, summary: skill.summary, use_when: skill.use_when, not_for: skill.not_for, required: skill.required, optional: skill.optional, example_arguments: skill.example_arguments })
            .collect();
        Ok(Json(GetToolSkillsOutput { skills }))
    }

    pub(crate) async fn list_capabilities_impl(
        &self,
        params: ListCapabilitiesParams,
        parts: http::request::Parts,
    ) -> Result<Json<ListCapabilitiesOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(
            &parts,
            &claims,
            kind,
            ToolCall {
                repo_id,
                action: Action::Read,
                tool: "list_capabilities",
                path: None,
                resource_ref: "",
            },
        )
        .await?;
        if let Some(line_ref) = params.line_ref.as_deref() {
            let (source_repo_id, sha, capabilities) = self
                .specs_on_line(&claims, repo_id, line_ref, "list_capabilities")
                .await?;
            return Ok(Json(ListCapabilitiesOutput {
                system_id: None,
                source_repo_id: source_repo_id.as_uuid(),
                resolution: "own".to_owned(),
                requested_repo_has_own_projection: false,
                source_sha: sha.to_string(),
                line_ref: Some(line_ref.to_owned()),
                last_good_sha: None,
                parse_error: None,
                system_registration_out_of_date: false,
                capabilities: capabilities
                    .into_iter()
                    .map(|capability| CapabilitySummary {
                        key: capability.id,
                        title: capability.title,
                        purpose: capability.purpose,
                        requirement_count: capability.requirements.len(),
                    })
                    .collect(),
            }));
        }
        // Task 1.6: an implementation repository resolves to its System's own
        // specification, so an agent never has to know where the specs live.
        // Shared with the REST routes through the store (REQ-AGENT-SDD-021).
        let stored = self
            .spec
            .resolve_specs_for(repo_id)
            .await
            .map_err(|e| {
                McpError::invalid_request(
                    format!("failed to resolve the spec projection: {e}"),
                    None,
                )
            })?
            .ok_or_else(|| {
                McpError::invalid_request(
                    "neither this repository nor its System has a projected OpenSpec tree",
                    None,
                )
            })?;
        let capabilities = stored
            .capabilities
            .into_iter()
            .map(|capability| CapabilitySummary {
                key: capability.id,
                title: capability.title,
                purpose: capability.purpose,
                requirement_count: capability.requirements.len(),
            })
            .collect();
        Ok(Json(ListCapabilitiesOutput {
            system_id: stored.system_id,
            source_repo_id: stored.source_repo_id.as_uuid(),
            resolution: stored.resolution.as_str().to_string(),
            requested_repo_has_own_projection: stored.requested_repo_has_own_projection,
            source_sha: stored.source_sha,
            line_ref: None,
            last_good_sha: stored.last_good_sha,
            parse_error: stored.parse_error,
            system_registration_out_of_date: stored.system_registration_out_of_date,
            capabilities,
        }))
    }

    /// spec-consolidation: read-only preview of moving this repository's own
    /// `openspec/specs/` into its System. Same rules as the REST route: one
    /// System, the repository is not its SPEC member, nothing is written.
    pub(crate) async fn preview_spec_consolidation_impl(&self, params: ConsolidationPreviewParams, parts: http::request::Parts) -> Result<Json<ConsolidationPreviewOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "preview_spec_consolidation", path: None, resource_ref: "" }).await?;
        let memberships = self
            .system_repositories
            .list_for_repo(repo_id)
            .await
            .map_err(|e| McpError::invalid_request(format!("failed to resolve this repository's Systems: {e}"), None))?;
        if memberships.iter().any(|membership| membership.role == metadata::SystemRepositoryRole::Spec) {
            return Err(McpError::invalid_request("this repository is a System's SPEC repository; its projection is already the System's specification", None));
        }
        let system_ids: Vec<Uuid> = memberships.iter().map(|membership| membership.system_id.as_uuid()).collect();
        let system_id = match system_ids.as_slice() {
            [] => {
                return Err(McpError::invalid_request(
                    "this repository is not a participant of any System, so its own spec tree is already its specification",
                    None,
                ))
            }
            [only] => *only,
            several => {
                return Err(McpError::invalid_request(
                    format!(
                        "repository {repo_id} participates in {} Systems ({}); name the System to migrate into instead of having one guessed",
                        several.len(),
                        several.iter().map(|id| id.to_string()).collect::<Vec<_>>().join(", ")
                    ),
                    None,
                ))
            }
        };
        let (preview, local_source_ref, system_source_ref) = if let Some(line_ref) = params.line_ref.as_deref() {
            if !line_ref.starts_with("refs/heads/") || line_ref.len() == "refs/heads/".len() {
                return Err(McpError::invalid_request("line_ref must be a full refs/heads/... name", None));
            }
            let (preview, local_ref, system_ref) = self.consolidation_preview_on_line(repo_id, system_id, line_ref).await?;
            (preview, Some(local_ref), Some(system_ref))
        } else {
            let preview = self.spec.consolidation_preview(repo_id, system_id).await
                .map_err(|e| McpError::invalid_request(format!("failed to build the consolidation preview: {e}"), None))?
                .ok_or_else(|| McpError::invalid_request("this repository has no own openspec/specs/ project to transfer", None))?;
            (preview, None, None)
        };
        let collisions = preview
            .collisions
            .into_iter()
            .map(|collision| ConsolidationCollisionOutput {
                capability_key: collision.capability_key,
                requirement_key: collision.requirement_key,
                kind: match collision.kind {
                    spec::ConsolidationCollisionKind::CapabilityMetadataDiffers => "capability_metadata_differs",
                    spec::ConsolidationCollisionKind::RequirementTextDiffers => "requirement_text_differs",
                }
                .to_owned(),
                detail: collision.detail,
            })
            .collect();
        Ok(Json(ConsolidationPreviewOutput {
            system_id: preview.system_id,
            spec_repo_id: preview.spec_repo_id.map(|id| id.as_uuid()),
            local_source_sha: preview.local_source_sha,
            system_source_sha: preview.system_source_sha,
            line_ref: params.line_ref,
            local_source_ref,
            system_source_ref,
            new_capabilities: preview
                .new_capabilities
                .into_iter()
                .map(|capability| ConsolidationCapabilityOutput { key: capability.key, title: capability.title, requirement_count: capability.requirement_count })
                .collect(),
            new_requirements: preview
                .new_requirements
                .into_iter()
                .map(|requirement| ConsolidationRequirementOutput {
                    capability_key: requirement.capability_key,
                    requirement_key: requirement.requirement_key,
                    name: requirement.name,
                    stable: requirement.stable,
                    id_issued: requirement.id_issued,
                })
                .collect(),
            identical_requirements: preview.identical_requirements,
            collisions,
        }))
    }

    pub(crate) async fn get_requirement_impl(
        &self,
        params: GetRequirementParams,
        parts: http::request::Parts,
    ) -> Result<Json<GetRequirementOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(
            &parts,
            &claims,
            kind,
            ToolCall {
                repo_id,
                action: Action::Read,
                tool: "get_requirement",
                path: None,
                resource_ref: "",
            },
        )
        .await?;
        if let Some(line_ref) = params.line_ref.as_deref() {
            let (source_repo_id, sha, capabilities) = self
                .specs_on_line(&claims, repo_id, line_ref, "get_requirement")
                .await?;
            let found = capabilities.iter().find_map(|capability| {
                capability
                    .requirements
                    .iter()
                    .find(|requirement| requirement.id.as_str() == params.requirement_key)
                    .map(|requirement| (capability, requirement))
            });
            let Some((capability, requirement)) = found else {
                return Err(McpError::invalid_request(
                    format!(
                        "no requirement {:?} exists on selected branch",
                        params.requirement_key
                    ),
                    None,
                ));
            };
            return Ok(Json(GetRequirementOutput {
                requirement: RequirementOutput {
                    id: requirement.id.as_str().to_owned(),
                    is_stable: requirement.id.is_stable(),
                    name: requirement.name.clone(),
                    text: requirement.text.clone(),
                    scenarios: requirement
                        .scenarios
                        .iter()
                        .map(|scenario| ScenarioOutput {
                            name: scenario.name.clone(),
                            text: scenario.text.clone(),
                        })
                        .collect(),
                    capability_key: capability.id.clone(),
                },
                source_repo_id: Some(source_repo_id.as_uuid()),
                source_sha: Some(sha.to_string()),
                line_ref: Some(line_ref.to_owned()),
            }));
        }
        // Task 1.6: an implementation repository resolves to its System's own
        // specification, so an agent never has to know where the specs live.
        // Shared with the REST routes through the store (REQ-AGENT-SDD-021).
        let stored = self
            .spec
            .resolve_specs_for(repo_id)
            .await
            .map_err(|e| {
                McpError::invalid_request(
                    format!("failed to resolve the spec projection: {e}"),
                    None,
                )
            })?
            .ok_or_else(|| {
                McpError::invalid_request(
                    "neither this repository nor its System has a projected OpenSpec tree",
                    None,
                )
            })?;
        let found = stored.capabilities.iter().find_map(|capability| {
            capability
                .requirements
                .iter()
                .find(|requirement| requirement.id.as_str() == params.requirement_key)
                .map(|requirement| (capability.id.as_str(), requirement))
        });
        let Some((capability_key, requirement)) = found else {
            return Err(McpError::invalid_request(
                format!(
                    "no requirement {:?} exists in the current projection",
                    params.requirement_key
                ),
                None,
            ));
        };
        self.note_run_sources(
            &claims,
            "get_requirement",
            "requirement",
            vec![requirement.id.as_str().to_string()],
        )
        .await;
        Ok(Json(GetRequirementOutput {
            requirement: RequirementOutput {
                id: requirement.id.as_str().to_string(),
                is_stable: requirement.id.is_stable(),
                name: requirement.name.clone(),
                text: requirement.text.clone(),
                scenarios: requirement
                    .scenarios
                    .iter()
                    .map(|scenario| ScenarioOutput {
                        name: scenario.name.clone(),
                        text: scenario.text.clone(),
                    })
                    .collect(),
                capability_key: capability_key.to_string(),
            },
            source_repo_id: Some(stored.source_repo_id.as_uuid()),
            source_sha: None,
            line_ref: None,
        }))
    }

    pub(crate) async fn get_working_agreement_impl(&self, params: GetWorkingAgreementParams, parts: http::request::Parts) -> Result<Json<GetWorkingAgreementOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "get_working_agreement", path: Some("openspec/config.yaml"), resource_ref: "" }).await?;

        let oid = self.resolve_ref(repo_id, &params.r#ref).await?;
        let blob = self.git_backend.read_blob_at_path(repo_id, oid, "openspec/config.yaml").await.map_err(|e| McpError::internal_error(format!("failed to read openspec/config.yaml: {e}"), None))?;
        // No file at all is the same "nothing declared" case as a file
        // present but empty -- both parse to the same
        // `WorkingAgreementConfig::default()` (spec::config's own doc).
        let config = match blob {
            Some(bytes) => {
                let text = String::from_utf8(bytes).map_err(|_| McpError::invalid_request("openspec/config.yaml is not valid UTF-8", None))?;
                spec::parse_config(&text).map_err(|e| McpError::invalid_request(format!("openspec/config.yaml is malformed: {e}"), None))?
            }
            None => spec::WorkingAgreementConfig::default(),
        };

        let working_agreement = metadata::PostgresWorkingAgreementDeclarationRepository::new(self.db_pool.clone());
        let layers = working_agreement_layers(config, &working_agreement, repo_id)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to resolve the platform-side working agreement: {e}"), None))?;
        // The one place this shape is assembled -- shared verbatim with
        // `GET /repos/{id}/working-agreement` so the tool and the route
        // cannot word the same answer two ways (REQ-AGENT-SDD-032).
        let resolved = spec::resolve_agreement_layered(&layers, params.artifact_type.as_deref());

        Ok(Json(GetWorkingAgreementOutput {
            repo_id: params.repo_id,
            context_source: resolved.context_provenance.map(WorkingAgreementProvenance::from),
            context: resolved.context,
            rule: resolved.rule.map(|rule| WorkingAgreementRuleOutput { artifact_type: rule.artifact_type, text: rule.text, source: rule.provenance.into() }),
            available_artifact_types: resolved
                .available_artifact_types
                .into_iter()
                .map(|t| WorkingAgreementArtifactTypeOutput { artifact_type: t.artifact_type, source: t.provenance.into() })
                .collect(),
            has_agreement: resolved.has_agreement,
            incomplete_reason: resolved.incomplete_reason,
        }))
    }
}
