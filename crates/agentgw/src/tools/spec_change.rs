//! The bodies of the tools about spec changes, product processes, change sets and requirement ids, and their helpers. The tool
//! methods in `lib.rs` keep their attributes and signatures and call these.

use sha2::Digest;

use crate::*;

impl AgentGateway {
    pub(crate) async fn allocate_requirement_ids_impl(&self, params: AllocateRequirementIdsParams, parts: http::request::Parts) -> Result<Json<AllocateRequirementIdsOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let system_id = match (params.system_id, params.repo_id) {
            (Some(system_id), _) => OrgId::new(system_id),
            (None, Some(repo_id)) => {
                let memberships = self
                    .system_repositories
                    .list_for_repo(RepoId::new(repo_id))
                    .await
                    .map_err(|e| McpError::internal_error(format!("failed to resolve the repository's System: {e}"), None))?;
                memberships.into_iter().next().map(|membership| membership.system_id).ok_or_else(|| McpError::invalid_request("this repository belongs to no System: call ensure_system_for_repository first", None))?
            }
            (None, None) => return Err(McpError::invalid_request("give system_id, or repo_id to have its System looked up", None)),
        };

        let org = self
            .organizations
            .get_organization(system_id)
            .await
            .map_err(|e| McpError::invalid_request(format!("failed to resolve system_id {system_id}: {e}"), None))?;
        if org.kind != OrgKind::System {
            return Err(McpError::invalid_request(
                format!("org {system_id} is not a System (kind = {}) -- requirement ids only allocate for a SYSTEM node", org.kind.as_str()),
                None,
            ));
        }

        spec::validate_allocation_prefix(&params.prefix).map_err(|message| McpError::invalid_request(message, None))?;
        let count = spec::validate_allocation_count(params.count).map_err(|message| McpError::invalid_request(message, None))?;

        let members = self
            .system_repositories
            .list_for_system(system_id)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to list this System's repositories: {e}"), None))?;
        let Some(spec_repo) = members.iter().find(|m| m.role == SystemRepositoryRole::Spec) else {
            return Err(McpError::invalid_request(
                format!("System {system_id} has no spec repository (system_repository role=SPEC) to allocate requirement ids into -- call ensure_system_for_repository first"),
                None,
            ));
        };
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id: spec_repo.repo_id, action: Action::Write, tool: "allocate_requirement_ids", path: None, resource_ref: &params.prefix }).await?;

        let ids = self
            .spec
            .allocate_requirement_ids(system_id.as_uuid(), &params.prefix, count)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to allocate requirement ids: {e}"), None))?;

        Ok(Json(AllocateRequirementIdsOutput { ids }))
    }

    /// spec-consolidation REQ-SCN-002: generate a draft change in the System's
    /// SPEC repository from the participant's own spec tree. A human action:
    /// the generated MR is a normal reviewable OpenSpec change, and the person
    /// who merges it is the one approving the new System requirement text.
    ///
    /// Collisions block generation: the platform does not decide which wording
    /// becomes the System's. Identical requirements are skipped, requirements
    /// without an allocated id get one in this System.
    pub(crate) async fn start_spec_consolidation_impl(&self, params: StartSpecConsolidationParams, parts: http::request::Parts) -> Result<Json<StartSpecConsolidationOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        if kind != auth::pat::TokenKind::Human {
            return Err(McpError::invalid_request("spec consolidation is a human action: the generated change and its review are a person's call", None));
        }
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "start_spec_consolidation", path: None, resource_ref: "" }).await?;
        let memberships = self
            .system_repositories
            .list_for_repo(repo_id)
            .await
            .map_err(|e| McpError::invalid_request(format!("failed to resolve this repository's Systems: {e}"), None))?;
        if memberships.iter().any(|membership| membership.role == SystemRepositoryRole::Spec) {
            return Err(McpError::invalid_request("this repository is a System's SPEC repository; its projection is already the System's specification", None));
        }
        let system_ids: Vec<Uuid> = memberships.iter().map(|membership| membership.system_id.as_uuid()).collect();
        let system_id = match system_ids.as_slice() {
            [] => return Err(McpError::invalid_request("this repository is not a participant of any System, so its own spec tree is already its specification", None)),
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
        let spec_repo = self
            .system_repositories
            .list_for_system(OrgId::new(system_id))
            .await
            .map_err(|e| McpError::internal_error(format!("failed to list this System's repositories: {e}"), None))?
            .into_iter()
            .find(|membership| membership.role == SystemRepositoryRole::Spec)
            .map(|membership| membership.repo_id)
            .ok_or_else(|| McpError::invalid_request("this System has no SPEC repository to consolidate into", None))?;
        self.authorize_tool(&claims, spec_repo, Action::Write, "start_spec_consolidation", None).await?;

        let _ref_lock = metadata::ref_lock::acquire_many(&self.db_pool, &[repo_id.as_uuid(), spec_repo.as_uuid()]).await
            .map_err(|e| McpError::internal_error(format!("failed to lock consolidation source refs: {e}"), None))?;
        let (preview, local, local_source_ref, system_source_ref) = if let Some(line_ref) = params.line_ref.as_deref() {
            if !line_ref.starts_with("refs/heads/") || line_ref.len() == "refs/heads/".len() {
                return Err(McpError::invalid_request("line_ref must be a full refs/heads/... name", None));
            }
            let (preview, local_ref, system_ref) = self.consolidation_preview_on_line(repo_id, system_id, line_ref).await?;
            let sha = common::Oid::new(preview.local_source_sha.clone()).map_err(|_| McpError::invalid_request("selected participant source is not a valid Git SHA", None))?;
            let local = self.spec_capabilities_at(repo_id, sha).await?;
            (preview, local, Some(local_ref), Some(system_ref))
        } else {
            let preview = self.spec.consolidation_preview(repo_id, system_id).await
                .map_err(|e| McpError::invalid_request(format!("failed to build the consolidation preview: {e}"), None))?
                .ok_or_else(|| McpError::invalid_request("this repository has no own openspec/specs/ project to transfer", None))?;
            let local = self.spec.get_specs(repo_id).await
                .map_err(|e| McpError::internal_error(format!("failed to read the repository's own spec tree: {e}"), None))?
                .ok_or_else(|| McpError::invalid_request("this repository has no own openspec/specs/ project to transfer", None))?;
            (preview, local.capabilities, None, None)
        };
        if !preview.collisions.is_empty() {
            let listed: Vec<String> = preview
                .collisions
                .iter()
                .map(|collision| format!("{}: {}", collision.capability_key, collision.detail))
                .collect();
            return Err(McpError::invalid_request(
                format!("resolve these collisions in the System's specification before generating a change: {}", listed.join("; ")),
                None,
            ));
        }
        if preview.new_capabilities.is_empty() && preview.new_requirements.is_empty() {
            return Err(McpError::invalid_request("nothing to consolidate: the System already has every requirement of this repository", None));
        }
        // Idempotency before any allocation: a second call for the same source
        // commit must not burn ids or create a second change.
        let repository = self.metadata.get_repository(repo_id).await.map_err(|e| McpError::internal_error(format!("failed to read the repository path: {e}"), None))?;
        let slug = consolidation_slug(&repository.path.to_string(), &preview.local_source_sha, params.line_ref.as_deref(), preview.system_source_sha.as_deref());
        let branch = format!("agent/spec-consolidation/{slug}");
        let target_branch = if let Some(target_ref) = system_source_ref.as_deref() {
            target_ref.strip_prefix("refs/heads/").ok_or_else(|| McpError::internal_error("selected SPEC ref is not a branch", None))?.to_owned()
        } else {
            self.git_backend.resolve_head(spec_repo).await.map_err(|e| McpError::internal_error(format!("failed to resolve the SPEC default branch: {e}"), None))?
                .ok_or_else(|| McpError::invalid_request("the System's SPEC repository has no default branch", None))?
                .trim_start_matches("refs/heads/").to_owned()
        };
        let existing: Option<Uuid> = sqlx::query_scalar("SELECT id FROM merge_request WHERE source_repo_id = $1 AND source_branch = $2 AND target_branch = $3 ORDER BY created_at DESC LIMIT 1")
            .bind(spec_repo.as_uuid())
            .bind(&branch)
            .bind(&target_branch)
            .fetch_optional(&self.db_pool)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to look for an existing consolidation merge request: {e}"), None))?;
        if let Some(existing) = existing {
            return Err(McpError::invalid_request(format!("a consolidation draft for this source commit already exists: merge request {existing}"), None));
        }

        // Allocate the ids the System does not already know. Issued ids are
        // reused as they are; provisional keys never are.
        let mut assigned: HashMap<(String, String), String> = HashMap::new();
        let mut by_prefix: HashMap<String, Vec<(String, String)>> = HashMap::new();
        for requirement in &preview.new_requirements {
            if requirement.id_issued {
                assigned.insert((requirement.capability_key.clone(), requirement.requirement_key.clone()), requirement.requirement_key.clone());
            } else {
                by_prefix
                    .entry(consolidation_prefix(&requirement.capability_key))
                    .or_default()
                    .push((requirement.capability_key.clone(), requirement.requirement_key.clone()));
            }
        }
        let mut allocations = Vec::new();
        let mut prefixes: Vec<(String, Vec<(String, String)>)> = by_prefix.into_iter().collect();
        prefixes.sort_by(|left, right| left.0.cmp(&right.0));
        for (prefix, requirements) in prefixes {
            let mut remaining = requirements.as_slice();
            while !remaining.is_empty() {
                let take = remaining.len().min(spec::MAX_ALLOCATION_COUNT as usize);
                let ids = self
                    .spec
                    .allocate_requirement_ids(system_id, &prefix, take as i64)
                    .await
                    .map_err(|e| McpError::internal_error(format!("failed to allocate requirement ids: {e}"), None))?;
                for (id, (capability_key, from_key)) in ids.into_iter().zip(remaining.iter()) {
                    assigned.insert((capability_key.clone(), from_key.clone()), id.clone());
                    allocations.push(SpecConsolidationAllocation { capability_key: capability_key.clone(), from_key: from_key.clone(), to_key: id });
                }
                remaining = &remaining[take..];
            }
        }

        let new_capabilities: HashSet<&str> = preview.new_capabilities.iter().map(|capability| capability.key.as_str()).collect();
        let new_requirements: HashSet<(String, String)> = preview.new_requirements.iter().map(|requirement| (requirement.capability_key.clone(), requirement.requirement_key.clone())).collect();
        let mut files: Vec<(String, Vec<u8>)> = Vec::new();
        let mut added_capabilities = Vec::new();
        let mut added_requirements = 0usize;
        for capability in &local {
            let take_all = new_capabilities.contains(capability.id.as_str());
            let requirements: Vec<&spec::Requirement> = capability
                .requirements
                .iter()
                .filter(|requirement| take_all || new_requirements.contains(&(capability.id.clone(), requirement.id.as_str().to_owned())))
                .collect();
            if requirements.is_empty() {
                continue;
            }
            if take_all {
                added_capabilities.push(capability.id.clone());
            }
            let mut text = String::from("## ADDED Requirements\n\n");
            for requirement in requirements {
                let new_id = assigned
                    .get(&(capability.id.clone(), requirement.id.as_str().to_owned()))
                    .ok_or_else(|| McpError::internal_error("a consolidated requirement has no allocated id", None))?;
                text.push_str(&format!("### Requirement: {}\n<!-- id: {new_id} -->\n{}\n", requirement.name, requirement.text.trim_end()));
                for scenario in &requirement.scenarios {
                    text.push_str(&format!("\n#### Scenario: {}\n{}\n", scenario.name, scenario.text.trim_end()));
                }
                text.push('\n');
                added_requirements += 1;
            }
            files.push((format!("openspec/changes/{slug}/specs/{}/spec.md", capability.id), text.into_bytes()));
        }
        let mapping: Vec<String> = allocations
            .iter()
            .map(|allocation| format!("| `{}` / `{}` | `{}` |", allocation.capability_key, allocation.from_key, allocation.to_key))
            .collect();
        let proposal = format!(
            "# Перенос спецификации `{}` в систему\n\n## Почему\n\nРепозиторий пришёл в систему со своей `openspec/specs/`, но в системе она не используется: спецификацию системы ведёт её SPEC-репозиторий (REQ-AGENT-SDD-021). Этот change переносит требования, которых в системе ещё нет.\n\n## Что меняется\n\n- новых capability: {}\n- требований: {}\n\n## Источник\n\n- repository: `{}`\n- ref: `{}`\n- commit: `{}`\n- System SPEC ref: `{}`\n- System SPEC commit: `{}`\n\nКоллизий с выбранной версией системной спецификации нет. Требования, совпавшие с системными, не переносятся. После вливания локальную `openspec/specs/` этого репозитория можно удалить обычным коммитом.\n",
            repository.path.as_str(),
            added_capabilities.len(),
            added_requirements,
            repository.path.as_str(),
            local_source_ref.as_deref().unwrap_or("(legacy projection)"),
            preview.local_source_sha,
            system_source_ref.as_deref().unwrap_or(target_branch.as_str()),
            preview.system_source_sha.as_deref().unwrap_or("(not available)"),
        );
        files.push((format!("openspec/changes/{slug}/proposal.md"), proposal.into_bytes()));
        let design = format!(
            "# Design: перенос спецификации `{}`\n\nИсточник — `{}` на коммите `{}`; целевая проекция SPEC — `{}` на коммите `{}`.\n\n## Выделенные id\n\n| capability / старый ключ | новый id |\n| --- | --- |\n{}\n\nИдентификаторы выделены в пространстве системы (`allocate_requirement_ids`); уже выделенные id переиспользованы. Ни одна строка не изменила текст требования: коллизии блокируют генерацию.\n",
            repository.path.as_str(),
            local_source_ref.as_deref().unwrap_or("legacy projection"),
            preview.local_source_sha,
            system_source_ref.as_deref().unwrap_or(target_branch.as_str()),
            preview.system_source_sha.as_deref().unwrap_or("not available"),
            if mapping.is_empty() { "| — | — |".to_string() } else { mapping.join("\n") },
        );
        files.push((format!("openspec/changes/{slug}/design.md"), design.into_bytes()));

        let parent = self.resolve_ref(spec_repo, system_source_ref.as_deref().unwrap_or("")).await?;
        let operations: Vec<git::FileOp> = files
            .iter()
            .map(|(path, content)| git::FileOp::Write { path: path.clone(), mode: git::FileMode::Regular, content: content.clone() })
            .collect();
        let tree = self
            .git_backend
            .write_tree_with_files(spec_repo, parent.clone(), &operations)
            .await
            .map_err(|e| McpError::invalid_request(format!("failed to build the consolidation tree: {e}"), None))?;
        let signature = git::Signature { name: claims.subject.clone(), email: format!("{}@platform.invalid", claims.subject) };
        let commit = self
            .git_backend
            .create_commit(spec_repo, tree, std::slice::from_ref(&parent), signature, &format!("spec consolidation from {}", repository.path.as_str()))
            .await
            .map_err(|e| McpError::internal_error(format!("failed to create the consolidation commit: {e}"), None))?;
        self.git_backend
            .update_ref(spec_repo, &format!("refs/heads/{branch}"), common::Oid::new("0".repeat(40)).expect("40 zero characters is valid hex"), commit.clone())
            .await
            .map_err(|e| McpError::invalid_request(format!("failed to create branch {branch:?}: {e}"), None))?;
        let title = format!("Перенести спецификацию {} в систему", repository.path.as_str());
        let description = format!(
            "Сгенерировано из собственной openspec/specs репозитория {} на коммите {}.\n\nНовых capability: {}; требований: {}.",
            repository.path.as_str(),
            preview.local_source_sha,
            added_capabilities.len(),
            added_requirements
        );
        let mr = self
            .open_one_merge_request(
                &claims,
                kind,
                "start_spec_consolidation",
                OpenMergeRequestSpec { repo_id: spec_repo, source_branch: &branch, target_branch: Some(&target_branch), stacked_on_mr_id: None, title: &title, description: &description, tags: &[], change_intent: None, is_draft: true },
                ProvenanceMeta::default(),
            )
            .await?;
        Ok(Json(StartSpecConsolidationOutput {
            system_id,
            change_slug: slug,
            branch,
            target_ref: system_source_ref.unwrap_or_else(|| format!("refs/heads/{target_branch}")),
            local_source_sha: preview.local_source_sha,
            system_source_sha: preview.system_source_sha,
            commit: commit.to_string(),
            merge_request_id: mr.id,
            allocations,
            added_capabilities,
            added_requirements,
        }))
    }

    /// spec-export REQ-EXP-001: write a one-time snapshot of the System's
    /// current specification into a participant repository as a branch and a
    /// draft MR. It exists for the moment the repository leaves the System: its
    /// own `openspec/specs/` is then what remains, and this gives a person the
    /// System's last word to review instead of a silently stale local copy.
    ///
    /// Human-only, never merges, never changes the System, and never removes
    /// the repository from it.
    pub(crate) async fn export_system_spec_impl(&self, params: ExportSystemSpecParams, parts: http::request::Parts) -> Result<Json<ExportSystemSpecOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        if kind != auth::pat::TokenKind::Human {
            return Err(McpError::invalid_request("spec export is a human action: the exported snapshot and its review are a person's call", None));
        }
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Write, tool: "export_system_spec", path: None, resource_ref: "" }).await?;
        let memberships = self
            .system_repositories
            .list_for_repo(repo_id)
            .await
            .map_err(|e| McpError::invalid_request(format!("failed to resolve this repository's Systems: {e}"), None))?;
        if memberships.iter().any(|membership| membership.role == SystemRepositoryRole::Spec) {
            return Err(McpError::invalid_request("this repository is a System's SPEC repository; its projection is already the System's specification", None));
        }
        let system_ids: Vec<Uuid> = memberships.iter().map(|membership| membership.system_id.as_uuid()).collect();
        let system_id = match system_ids.as_slice() {
            [] => return Err(McpError::invalid_request("this repository is not a participant of any System, so it has no System specification to export", None)),
            [only] => *only,
            several => {
                return Err(McpError::invalid_request(
                    format!(
                        "repository {repo_id} participates in {} Systems ({}); name the System to export instead of having one guessed",
                        several.len(),
                        several.iter().map(|id| id.to_string()).collect::<Vec<_>>().join(", ")
                    ),
                    None,
                ))
            }
        };
        let spec_repo = self
            .system_repositories
            .list_for_system(OrgId::new(system_id))
            .await
            .map_err(|e| McpError::internal_error(format!("failed to list this System's repositories: {e}"), None))?
            .into_iter()
            .find(|membership| membership.role == SystemRepositoryRole::Spec)
            .map(|membership| membership.repo_id)
            .ok_or_else(|| McpError::invalid_request("this System has no SPEC repository to export from", None))?;
        let system = self
            .spec
            .get_specs(spec_repo)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to read the System's specification: {e}"), None))?
            .ok_or_else(|| McpError::invalid_request("the System has no imported specification to export yet", None))?;
        if system.capabilities.is_empty() {
            return Err(McpError::invalid_request("the System's specification has no capabilities to export", None));
        }
        let branch = format!("agent/spec-export/{}-{}", &system_id.simple().to_string()[..8], &system.source_sha[..system.source_sha.len().min(8)]);
        let existing: Option<Uuid> = sqlx::query_scalar("SELECT id FROM merge_request WHERE source_repo_id = $1 AND source_branch = $2 ORDER BY created_at DESC LIMIT 1")
            .bind(repo_id.as_uuid())
            .bind(&branch)
            .fetch_optional(&self.db_pool)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to look for an existing export merge request: {e}"), None))?;
        if let Some(existing) = existing {
            return Err(McpError::invalid_request(format!("a spec export for this System revision already exists: merge request {existing}"), None));
        }
        let capabilities: Vec<String> = system.capabilities.iter().map(|capability| capability.id.clone()).collect();
        let operations: Vec<git::FileOp> = system
            .capabilities
            .iter()
            .map(|capability| git::FileOp::Write { path: format!("openspec/specs/{}/spec.md", capability.id), mode: git::FileMode::Regular, content: spec::render(capability).into_bytes() })
            .collect();
        let parent = self.resolve_ref(repo_id, "").await?;
        let tree = self
            .git_backend
            .write_tree_with_files(repo_id, parent.clone(), &operations)
            .await
            .map_err(|e| McpError::invalid_request(format!("failed to build the export tree: {e}"), None))?;
        let signature = git::Signature { name: claims.subject.clone(), email: format!("{}@platform.invalid", claims.subject) };
        let commit = self
            .git_backend
            .create_commit(repo_id, tree, std::slice::from_ref(&parent), signature, &format!("spec export: the System's specification at {}", system.source_sha))
            .await
            .map_err(|e| McpError::internal_error(format!("failed to create the export commit: {e}"), None))?;
        self.git_backend
            .update_ref(repo_id, &format!("refs/heads/{branch}"), common::Oid::new("0".repeat(40)).expect("40 zero characters is valid hex"), commit.clone())
            .await
            .map_err(|e| McpError::invalid_request(format!("failed to create branch {branch:?}: {e}"), None))?;
        let title = "Экспорт спецификации системы".to_string();
        let description = format!(
            "Одноразовый срез спецификации системы `{system_id}` на коммите `{}`.\n\nCapability: {}.\n\nЭто не живая синхронизация: репозиторий получает снимок на момент выхода из системы. Вливание — решение человека.",
            system.source_sha,
            capabilities.join(", ")
        );
        let mr = self
            .open_one_merge_request(
                &claims,
                kind,
                "export_system_spec",
                OpenMergeRequestSpec { repo_id, source_branch: &branch, target_branch: None, stacked_on_mr_id: None, title: &title, description: &description, tags: &[], change_intent: None, is_draft: true },
                ProvenanceMeta::default(),
            )
            .await?;
        Ok(Json(ExportSystemSpecOutput { system_id, source_sha: system.source_sha, branch, commit: commit.to_string(), merge_request_id: mr.id, capabilities }))
    }

    pub(crate) async fn open_change_set_impl(&self, params: OpenChangeSetParams, parts: http::request::Parts) -> Result<Json<OpenChangeSetOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        if params.title.is_empty() {
            return Err(McpError::invalid_request("title must not be empty", None));
        }

        type WorkspaceIdentity = (Uuid, String, String, Uuid, Option<Uuid>);
        let (system_id, slug, historical_state, line_id, active_target): WorkspaceIdentity =
            sqlx::query_as("SELECT w.system_id, c.slug, c.historical_target_state, c.line_id, c.active_target_line_id FROM agent_workspace w JOIN spec_change c ON c.id = w.spec_change_id WHERE w.id = $1")
                .bind(params.workspace_id)
                .fetch_optional(&self.db_pool)
                .await
                .map_err(|e| McpError::internal_error(format!("failed to resolve workspace: {e}"), None))?
                .ok_or_else(|| McpError::invalid_request(format!("no workspace {} exists", params.workspace_id), None))?;
        self.authorize_system_tool(&claims, system_id, Action::Write, "open_change_set").await?;
        if (historical_state == "UNCERTAIN" && active_target != Some(line_id)) || active_target.is_some_and(|target| target != line_id) {
            return Err(McpError::invalid_request("opening merge requests is blocked until the change target is owner-confirmed for this workflow line", None));
        }

        self.validate_agent_run_for_system(system_id, params.agent_run_id, &claims.subject, claims.agent_scope.agent_run_id).await?;
        if let Some(agent_run_id) = params.agent_run_id {
            self.enforce_run_policy(agent_run_id, &claims.subject, "open_change_set", &[], false, false, false).await?;
        }

        // A base set must belong to the same System: stacking across Systems
        // is meaningless coordination and would let a caller with standing on
        // one System name merge requests in another.
        let base_merge_requests: HashMap<Uuid, Uuid> = match params.stacked_on_workspace_id {
            Some(base_id) => {
                let base_system: Option<Uuid> = sqlx::query_scalar("SELECT system_id FROM agent_workspace WHERE id = $1")
                    .bind(base_id)
                    .fetch_optional(&self.db_pool)
                    .await
                    .map_err(|e| McpError::internal_error(format!("failed to resolve the base workspace: {e}"), None))?;
                match base_system {
                    None => return Err(McpError::invalid_request(format!("no workspace {base_id} exists to stack on"), None)),
                    Some(other) if other != system_id => {
                        return Err(McpError::invalid_request(format!("workspace {base_id} belongs to a different System and cannot be a base for this set"), None))
                    }
                    Some(_) => {}
                }
                sqlx::query_as::<_, (Uuid, Uuid)>("SELECT repo_id, merge_request_id FROM agent_workspace_repository WHERE workspace_id = $1 AND merge_request_id IS NOT NULL")
                    .bind(base_id)
                    .fetch_all(&self.db_pool)
                    .await
                    .map_err(|e| McpError::internal_error(format!("failed to read the base set's merge requests: {e}"), None))?
                    .into_iter()
                    .collect()
            }
            None => HashMap::new(),
        };

        type MemberRow = (Uuid, Uuid, String, String, Option<Uuid>);
        let members: Vec<MemberRow> = sqlx::query_as(
            "SELECT repo_id, repository_change_id, branch_name, status, merge_request_id \
             FROM agent_workspace_repository WHERE workspace_id = $1 ORDER BY repo_id",
        )
        .bind(params.workspace_id)
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| McpError::internal_error(format!("failed to read workspace repositories: {e}"), None))?;
        if members.is_empty() {
            return Err(McpError::invalid_request("this workspace has no repositories to open merge requests in", None));
        }

        for (repo_id_raw, _repository_change_id, branch_name, branch_status, existing_mr) in &members {
            // Idempotent: this workspace already recorded a merge request for
            // this repository, so return it rather than opening a second.
            if existing_mr.is_some() {
                continue;
            }
            let repo_id = RepoId::new(*repo_id_raw);
            if branch_status != "CREATED" {
                self.record_change_set_failure(params.workspace_id, repo_id, &format!("no merge request opened: this repository's workspace branch was never created (branch status {branch_status})")).await?;
                continue;
            }
            let stacked_on_mr_id = match params.stacked_on_workspace_id {
                Some(base_id) => match base_merge_requests.get(repo_id_raw) {
                    Some(mr_id) => Some(*mr_id),
                    None => {
                        self.record_change_set_failure(params.workspace_id, repo_id, &format!("no merge request opened: base workspace {base_id} has no merge request in this repository to stack on")).await?;
                        continue;
                    }
                },
                None => None,
            };
            if let Err(error) = self.authorize_tool(&claims, repo_id, Action::Write, "open_change_set", None).await {
                self.record_change_set_failure(params.workspace_id, repo_id, &error.to_string()).await?;
                continue;
            }
            let meta = ProvenanceMeta {
                model_id: params.model_id.clone(),
                session_id: Self::session_id_header(&parts),
                prompt_hash: params.prompt_hash.clone(),
                agent_run_id: params.agent_run_id,
                ..Default::default()
            };
            let spec = OpenMergeRequestSpec {
                repo_id,
                source_branch: branch_name,
                target_branch: None,
                stacked_on_mr_id,
                title: &params.title,
                description: &params.description,
                tags: &[],
                change_intent: None,
                is_draft: params.is_draft,
            };
            match self.open_one_merge_request(&claims, kind, "open_change_set", spec, meta).await {
                Ok(mr) => {
                    sqlx::query("UPDATE agent_workspace_repository SET merge_request_id = $3, mr_status = 'OPENED', mr_error = NULL, updated_at = now() WHERE workspace_id = $1 AND repo_id = $2")
                        .bind(params.workspace_id)
                        .bind(repo_id.as_uuid())
                        .bind(mr.id)
                        .execute(&self.db_pool)
                        .await
                        .map_err(|e| McpError::internal_error(format!("merge request {} was opened but could not be recorded: {e}", mr.id), None))?;
                }
                Err(error) => self.record_change_set_failure(params.workspace_id, repo_id, &error.to_string()).await?,
            }
        }

        self.read_change_set_output(params.workspace_id, system_id, slug).await.map(Json)
    }

    pub(crate) async fn record_change_set_failure(&self, workspace_id: Uuid, repo_id: RepoId, error: &str) -> Result<(), McpError> {
        sqlx::query("UPDATE agent_workspace_repository SET mr_status = 'FAILED', mr_error = $3, updated_at = now() WHERE workspace_id = $1 AND repo_id = $2")
            .bind(workspace_id)
            .bind(repo_id.as_uuid())
            .bind(error)
            .execute(&self.db_pool)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to record a change-set failure: {e}"), None))?;
        Ok(())
    }

    /// The set's own status is **computed here, never stored** (`design.md`
    /// Р4): `agent_workspace.status` means branch creation, a different
    /// lifecycle entirely (Р3), and a second stored status would be one more
    /// thing able to disagree with the merge requests themselves.
    pub(crate) async fn read_change_set_output(&self, workspace_id: Uuid, system_id: Uuid, slug: String) -> Result<OpenChangeSetOutput, McpError> {
        type MemberRow = (Uuid, Uuid, String, Option<Uuid>, Option<String>, Option<String>);
        let rows: Vec<MemberRow> = sqlx::query_as(
            "SELECT repo_id, repository_change_id, branch_name, merge_request_id, mr_status, mr_error \
             FROM agent_workspace_repository WHERE workspace_id = $1 ORDER BY repo_id",
        )
        .bind(workspace_id)
        .fetch_all(&self.db_pool)
        .await
        .map_err(|e| McpError::internal_error(format!("failed to read the change set: {e}"), None))?;

        let statuses: Vec<&str> = rows.iter().map(|row| row.4.as_deref().unwrap_or("PENDING")).collect();
        let status = if statuses.iter().all(|value| *value == "OPENED") {
            "READY"
        } else if statuses.iter().all(|value| *value == "FAILED") {
            "FAILED"
        } else {
            "PARTIAL"
        };
        Ok(OpenChangeSetOutput {
            workspace_id,
            system_id,
            slug,
            status: status.to_string(),
            repositories: rows
                .into_iter()
                .map(|(repo_id, repository_change_id, branch_name, merge_request_id, mr_status, mr_error)| ChangeSetRepositoryOutput {
                    repo_id,
                    repository_change_id,
                    branch_name,
                    merge_request_id,
                    mr_status,
                    mr_error,
                })
                .collect(),
        })
    }

    pub(crate) async fn list_spec_changes_impl(&self, params: ListSpecChangesParams, parts: http::request::Parts) -> Result<Json<ListSpecChangesOutput>, McpError> {
        let claims = self.authenticate(&parts).await?;
        self.authorize_system_tool(&claims, params.system_id, Action::Read, "list_spec_changes").await?;
        let changes = self
            .spec
            .get_changes_for_line(params.system_id, params.line_key.as_deref().unwrap_or("legacy"))
            .await
            .map_err(|e| McpError::internal_error(format!("failed to list spec changes: {e}"), None))?;
        Ok(Json(ListSpecChangesOutput {
            changes: changes
                .into_iter()
                .map(|change| SpecChangeSummaryOutput {
                    slug: change.slug,
                    title: change.title,
                    created_from_sha: change.created_from_sha,
                    archived_at: change.archived_at,
                    delta_count: change.delta_count,
                    task_count: change.task_count,
                })
                .collect(),
        }))
    }

    pub(crate) async fn spec_change_snapshot_inputs(
        &self,
        params: &SpecChangeSnapshotParams,
        parts: &http::request::Parts,
        claims: &auth::Claims,
        kind: auth::pat::TokenKind,
        action: Action,
        tool: &'static str,
    ) -> Result<Vec<spec::ChangeSnapshotInput>, McpError> {
        let line_key = params.line_key.as_deref().unwrap_or("legacy");
        if line_key != "legacy" && line_key != "main" && (!line_key.starts_with("refs/heads/") || line_key.len() == "refs/heads/".len()) {
            return Err(McpError::invalid_request("line_key must be main, legacy, or a full refs/heads/... name", None));
        }
        let members = self.system_repositories.list_for_system(OrgId::new(params.system_id)).await
            .map_err(|error| McpError::internal_error(format!("failed to list System repositories: {error}"), None))?;
        if !members.iter().any(|member| member.role == SystemRepositoryRole::Spec) {
            return Err(McpError::invalid_request("System has no SPEC repository to snapshot", None));
        }
        let targets = self.spec.list_snapshot_targets(params.system_id, line_key, &params.slug).await
            .map_err(|error| McpError::invalid_request(format!("failed to resolve snapshot scope: {error}"), None))?;
        let mut inputs = Vec::with_capacity(targets.len());
        for repo_id in targets {
            self.authorize_and_record(parts, claims, kind, ToolCall { repo_id, action, tool, path: None, resource_ref: &params.slug }).await?;
            let target_ref = if line_key.starts_with("refs/heads/") {
                line_key.to_owned()
            } else {
                let branch = self.git_backend.resolve_head(repo_id).await
                    .map_err(|error| McpError::internal_error(format!("failed to resolve repository default branch: {error}"), None))?
                    .ok_or_else(|| McpError::invalid_request(format!("repository {repo_id} has no committed default branch"), None))?;
                if branch.starts_with("refs/heads/") { branch } else { format!("refs/heads/{}", branch.trim_start_matches("refs/heads/")) }
            };
            let sha = self.git_backend.list_refs(repo_id).await
                .map_err(|error| McpError::internal_error(format!("failed to resolve selected branch: {error}"), None))?
                .into_iter().find(|reference| reference.name == target_ref).map(|reference| reference.target)
                .ok_or_else(|| McpError::invalid_request(format!("selected branch {target_ref:?} does not exist in repository {repo_id}"), None))?;
            let sources = self.resolve_snapshot_sources(repo_id, &sha, &target_ref, &params.slug, parts, claims, kind, tool).await?;
            inputs.push(spec::ChangeSnapshotInput { repo_id, base_sha: sha.to_string(), target_ref, sources });
        }
        Ok(inputs)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn resolve_snapshot_sources(
        &self,
        declaring_repo_id: RepoId,
        declaring_sha: &common::Oid,
        declaring_ref: &str,
        slug: &str,
        parts: &http::request::Parts,
        claims: &auth::Claims,
        kind: auth::pat::TokenKind,
        tool: &'static str,
    ) -> Result<Vec<spec::ChangeSnapshotSourceInput>, McpError> {
        let bytes = self.git_backend.read_blob_at_path(declaring_repo_id, declaring_sha.clone(), "architecture.yaml").await
                    .map_err(|error| McpError::internal_error(format!("failed to read architecture.yaml for snapshot: {error}"), None))?;
                let Some(bytes) = bytes else { return Ok(Vec::new()); };
                let content = std::str::from_utf8(&bytes).map_err(|error| McpError::invalid_request(format!("architecture.yaml is not valid UTF-8: {error}"), None))?;
                let model = architecture::parse(content).map_err(|error| McpError::invalid_request(format!("architecture.yaml cannot pin snapshot sources: {error}"), None))?;
                let source_org_id = self.metadata.get_repository(declaring_repo_id).await
            .map_err(|error| McpError::internal_error(format!("failed to resolve architecture repository organization: {error}"), None))?.org_id;
        let mut sources = Vec::new();
                for environment in &model.environments {
                    for (layer_index, source) in environment.sources.iter().enumerate() {
                    let source_repo_id = match &source.repo {
                        Some(path) => {
                            let path = common::RepoPath::new(path).map_err(|error| McpError::invalid_request(format!("invalid architecture source repository path: {error}"), None))?;
                            self.metadata.resolve_path(path, source_org_id).await
                                .map_err(|error| McpError::invalid_request(format!("failed to resolve architecture source repository: {error}"), None))?
                        }
                        None => declaring_repo_id,
                    };
                    if source_repo_id != declaring_repo_id {
                        self.authorize_and_record(parts, claims, kind, ToolCall { repo_id: source_repo_id, action: Action::Read, tool, path: None, resource_ref: slug }).await?;
                    }
                    let refs = self.git_backend.list_refs(source_repo_id).await
                        .map_err(|error| McpError::internal_error(format!("failed to list architecture source refs: {error}"), None))?;
                    let (source_ref, source_sha) = match &source.git_ref {
                        Some(requested) => {
                            let candidates = [format!("refs/heads/{requested}"), format!("refs/tags/{requested}"), requested.to_owned()];
                            if let Some(found) = candidates.iter().find_map(|candidate| refs.iter().find(|reference| &reference.name == candidate)) {
                                (found.name.clone(), found.target.clone())
                            } else {
                                let sha = common::Oid::new(requested.clone()).map_err(|_| McpError::invalid_request(format!("architecture source ref {requested:?} does not exist"), None))?;
                                (format!("sha:{sha}"), sha)
                            }
                        }
                        None if source_repo_id == declaring_repo_id => (declaring_ref.to_owned(), declaring_sha.clone()),
                        None => {
                            let head = self.git_backend.resolve_head(source_repo_id).await
                                .map_err(|error| McpError::internal_error(format!("failed to resolve architecture source default branch: {error}"), None))?
                                .ok_or_else(|| McpError::invalid_request(format!("architecture source repository {source_repo_id} has no default branch"), None))?;
                            let branch = if head.starts_with("refs/heads/") { head } else { format!("refs/heads/{}", head.trim_start_matches("refs/heads/")) };
                            let found = refs.iter().find(|reference| reference.name == branch)
                                .ok_or_else(|| McpError::invalid_request(format!("architecture source ref {branch:?} disappeared while snapshotting"), None))?;
                            (found.name.clone(), found.target.clone())
                        }
                    };
                    sources.push(spec::ChangeSnapshotSourceInput { environment_name: environment.name.clone(), layer_index: layer_index as i32, path: source.path.clone(), repo_id: source_repo_id, source_ref, sha: source_sha.to_string() });
                    }
                }
                sources.sort_by(|a, b| (&a.environment_name, a.layer_index, &a.path, a.repo_id.to_string(), &a.source_ref, &a.sha).cmp(&(&b.environment_name, b.layer_index, &b.path, b.repo_id.to_string(), &b.source_ref, &b.sha)));
                Ok(sources)
    }

    pub(crate) async fn preview_spec_change_snapshot_impl(&self, params: SpecChangeSnapshotParams, parts: http::request::Parts) -> Result<Json<serde_json::Value>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let inputs = self.spec_change_snapshot_inputs(&params, &parts, &claims, kind, Action::Read, "preview_spec_change_snapshot").await?;
        Ok(Json(serde_json::json!({
            "slug": params.slug,
            "line_key": params.line_key.as_deref().unwrap_or("legacy"),
            "targets": inputs.into_iter().map(|input| serde_json::json!({
                "repo_id": input.repo_id.as_uuid(), "ref": input.target_ref, "sha": input.base_sha, "sources": input.sources.iter().map(|source| serde_json::json!({"environment": source.environment_name, "layer_index": source.layer_index, "path": source.path, "repo_id": source.repo_id.as_uuid(), "ref": source.source_ref, "sha": source.sha})).collect::<Vec<_>>()
            })).collect::<Vec<_>>()
        })))
    }

    pub(crate) async fn create_spec_change_snapshot_impl(&self, params: SpecChangeSnapshotParams, parts: http::request::Parts) -> Result<Json<serde_json::Value>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let line_key = params.line_key.as_deref().unwrap_or("legacy");
        let inputs = self.spec_change_snapshot_inputs(&params, &parts, &claims, kind, Action::Write, "create_spec_change_snapshot").await?;
        let snapshots = self.spec.create_change_snapshot(params.system_id, line_key, &params.slug, &inputs).await
            .map_err(|error| McpError::invalid_request(format!("failed to save immutable change snapshot: {error}"), None))?;
        Ok(Json(serde_json::json!({"snapshots": snapshots.into_iter().map(|snapshot| serde_json::json!({
            "spec_change_id": snapshot.spec_change_id,
            "repo_id": snapshot.repo_id.as_uuid(),
            "base_sha": snapshot.base_sha,
            "target_ref": snapshot.target_ref,
            "binding_generation_id": snapshot.binding_generation_id,
            "taken_at": snapshot.taken_at,
        })).collect::<Vec<_>>()})))
    }

    pub(crate) async fn list_product_process_executions_impl(&self, params: ListProductProcessExecutionsParams, parts: http::request::Parts) -> Result<Json<serde_json::Value>, McpError> {
        let claims = self.authenticate(&parts).await?;
        self.check_tool_allowed(&claims, "list_product_process_executions")?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorizer
            .enforce(&claims, Resource::Repository(repo_id), Action::Read)
            .await
            .map_err(|_| McpError::invalid_request("repository change is not readable", None))?;
        let executions = self
            .spec
            .list_product_process_executions(repo_id, params.repository_change_id)
            .await
            .map_err(|error| McpError::internal_error(format!("failed to list product-process executions: {error}"), None))?;
        Ok(Json(serde_json::json!({"executions": executions})))
    }

    /// `release-why-allowed` (REQ-RWA-004): the answer REST gives at `/repos/{id}/changes/{change_id}/release-explanation`.
    pub(crate) async fn explain_change_release_impl(&self, params: ExplainChangeReleaseParams, parts: http::request::Parts) -> Result<Json<serde_json::Value>, McpError> {
        let claims = self.authenticate(&parts).await?;
        self.check_tool_allowed(&claims, "explain_change_release")?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorizer
            .enforce(&claims, Resource::Repository(repo_id), Action::Read)
            .await
            .map_err(|_| McpError::invalid_request("repository change is not readable", None))?;
        // `i64` like the other `limit` parameters: a client that types an `integer` schema sends it as a number.
        let limit = params.limit.map(|limit| usize::try_from(limit).unwrap_or(0));
        let explanation = self
            .spec
            .explain_change_release(repo_id, params.repository_change_id, limit)
            .await
            .map_err(|error| match error {
                common::Error::NotFound(_) => McpError::invalid_params("repository change not found", None),
                common::Error::InvalidInput(message) => McpError::invalid_params(message, None),
                other => McpError::internal_error(format!("failed to explain the release of the change: {other}"), None),
            })?;
        serde_json::to_value(explanation).map(Json).map_err(|error| McpError::internal_error(format!("failed to encode the explanation: {error}"), None))
    }

    pub(crate) async fn list_product_process_definitions_impl(&self, params: ListProductProcessDefinitionsParams, parts: http::request::Parts) -> Result<Json<serde_json::Value>, McpError> {
        let claims = self.authenticate(&parts).await?;
        self.check_tool_allowed(&claims, "list_product_process_definitions")?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorizer
            .enforce(&claims, Resource::Repository(repo_id), Action::Read)
            .await
            .map_err(|_| McpError::invalid_request("repository is not readable", None))?;
        let definitions = self
            .spec
            .get_process_definitions(repo_id)
            .await
            .map_err(|error| McpError::internal_error(format!("failed to list product-process definitions: {error}"), None))?;
        Ok(Json(serde_json::json!({"definitions": definitions})))
    }

    pub(crate) async fn start_product_process_execution_impl(&self, params: StartProductProcessExecutionParams, parts: http::request::Parts) -> Result<Json<serde_json::Value>, McpError> {
        let claims = self.authenticate(&parts).await?;
        self.check_tool_allowed(&claims, "start_product_process_execution")?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorizer
            .enforce(&claims, Resource::Repository(repo_id), Action::Write)
            .await
            .map_err(|_| McpError::invalid_request("repository change is not writable", None))?;
        let started = match (params.session_id, params.source_conversation_session_id, params.source_sha.as_deref(), params.instruction.as_deref()) {
            (Some(session_id), None, Some(source_sha), Some(instruction)) => self.spec.start_git_discovery_execution(
                repo_id, params.repository_change_id, &params.process_slug, &params.idempotency_key,
                Some(session_id), None, source_sha, instruction, &claims.subject,
            ).await,
            (None, source_session_id, Some(source_sha), Some(instruction)) => self.spec.start_git_discovery_execution(
                repo_id, params.repository_change_id, &params.process_slug, &params.idempotency_key,
                None, source_session_id, source_sha, instruction, &claims.subject,
            ).await,
            (None, None, None, None) => self.spec.start_product_process_execution(
                repo_id, params.repository_change_id, &params.process_slug, &params.idempotency_key, &claims.subject,
            ).await,
            _ => Err(common::Error::InvalidInput("Git Discovery Start needs one source context, source_sha and instruction together".into())),
        };
        let (execution, created) = started.map_err(Self::map_conversation_error)?;
        Ok(Json(serde_json::json!({"execution": execution, "created": created})))
    }

    pub(crate) async fn command_product_process_execution_impl(&self, params: ProductProcessExecutionCommandParams, parts: http::request::Parts) -> Result<Json<serde_json::Value>, McpError> {
        let claims = self.authenticate(&parts).await?;
        self.check_tool_allowed(&claims, "command_product_process_execution")?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Write).await
            .map_err(|_| McpError::invalid_request("repository change is not writable", None))?;
        let execution = self.spec.command_product_process_execution(
            repo_id, params.repository_change_id, params.execution_id, &params.action,
            &params.idempotency_key, params.expected_revision, &params.reason, &claims.subject,
        ).await.map_err(Self::map_conversation_error)?;
        Ok(Json(serde_json::json!({"execution": execution})))
    }

    pub(crate) async fn link_task_to_product_process_execution_impl(&self, params: LinkTaskToProductProcessExecutionParams, parts: http::request::Parts) -> Result<Json<serde_json::Value>, McpError> {
        let claims = self.authenticate(&parts).await?;
        self.check_tool_allowed(&claims, "link_task_to_product_process_execution")?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Write).await
            .map_err(|_| McpError::invalid_request("repository task is not writable", None))?;
        let mut tx = self.db_pool.begin().await.map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let row: Option<(Option<Uuid>, Option<Uuid>, Uuid, String)> = sqlx::query_as(
            "SELECT t.repository_change_id, t.product_process_execution_id, e.repository_change_id, e.status
               FROM agent_task t JOIN product_process_execution e ON e.id = $2 AND e.repo_id = $3
              WHERE t.id = $1 AND t.repo_id = $3 FOR UPDATE OF t FOR SHARE OF e",
        ).bind(params.task_id).bind(params.execution_id).bind(repo_id.as_uuid()).fetch_optional(&mut *tx).await
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let Some((task_change, existing, execution_change, execution_status)) = row else { return Err(McpError::invalid_request("task or execution not found", None)); };
        if execution_status != "active" { return Err(McpError::invalid_request("tasks cannot be linked while the execution is pausing or paused", None)); }
        if task_change.is_none() || task_change != Some(execution_change) { return Err(McpError::invalid_request("task and execution must belong to the same repository change", None)); }
        if existing.is_some_and(|id| id != params.execution_id) { return Err(McpError::invalid_request("task is already linked to another execution", None)); }
        let active: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM agent_run WHERE agent_task_id = $1 AND status IN ('created','running'))")
            .bind(params.task_id).fetch_one(&mut *tx).await.map_err(|e| McpError::internal_error(e.to_string(), None))?;
        if active { return Err(McpError::invalid_request("task with an active Agent Run cannot be linked", None)); }
        sqlx::query("UPDATE agent_task SET product_process_execution_id = $2, updated_at = now() WHERE id = $1")
            .bind(params.task_id).bind(params.execution_id).execute(&mut *tx).await.map_err(|e| McpError::internal_error(e.to_string(), None))?;
        tx.commit().await.map_err(|e| McpError::internal_error(e.to_string(), None))?;
        Ok(Json(serde_json::json!({"task_id": params.task_id, "execution_id": params.execution_id})))
    }

    pub(crate) async fn get_spec_change_impl(&self, params: GetSpecChangeParams, parts: http::request::Parts) -> Result<Json<GetSpecChangeOutput>, McpError> {
        let claims = self.authenticate(&parts).await?;
        self.authorize_system_tool(&claims, params.system_id, Action::Read, "get_spec_change").await?;
        let line_key = params.line_key.as_deref().unwrap_or("legacy");
        let change = self
            .spec
            .get_change_for_line(params.system_id, line_key, &params.slug)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to read spec change: {e}"), None))?
            .ok_or_else(|| McpError::invalid_request(format!("no spec change {:?} exists", params.slug), None))?;
        let repository_changes = self
            .spec
            .list_repository_changes_for_line(params.system_id, line_key, &params.slug)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to read repository change scope: {e}"), None))?;
        let mut lifecycle = Vec::with_capacity(repository_changes.len());
        for row in repository_changes {
            lifecycle.push(
                self.spec
                    .reconcile_repository_change_for_line(params.system_id, line_key, &params.slug, row.repo_id)
                    .await
                    .map_err(|e| McpError::internal_error(format!("failed to reconcile repository change: {e}"), None))?,
            );
        }
        let snapshots = self
            .spec
            .list_change_snapshots_for_line(params.system_id, line_key, &params.slug)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to read change snapshots: {e}"), None))?;
        Ok(Json(GetSpecChangeOutput {
            slug: change.slug,
            title: change.title,
            proposal: change.proposal,
            created_from_sha: change.created_from_sha,
            archived_at: change.archived_at,
            deltas: change
                .deltas
                .into_iter()
                .map(|delta| SpecChangeDeltaOutput {
                    capability_key: delta.capability_key,
                    requirement_key: delta.requirement_key,
                    operation: format!("{:?}", delta.operation).to_uppercase(),
                    name: delta.name,
                    text: delta.text,
                })
                .collect(),
            tasks: change
                .tasks
                .into_iter()
                .map(SpecChangeTaskOutput::from)
                .collect(),
            scope: lifecycle.iter().map(|progress| progress.repository_change.repo_id.as_uuid()).collect(),
            repository_changes: lifecycle
                .into_iter()
                .map(|progress| {
                    let blockers = lifecycle_blockers(&progress);
                    let repository_change = progress.repository_change;
                    RepositoryChangeOutput {
                    id: repository_change.id,
                    spec_change_id: repository_change.spec_change_id,
                    repo_id: repository_change.repo_id.as_uuid(),
                    status: repository_change.status.as_str().to_string(),
                    task_count: progress.task_count,
                    completed_task_count: progress.completed_task_count,
                    artifact_count: progress.artifact_count,
                    verified_artifact_count: progress.verified_artifact_count,
                    merge_request_count: progress.merge_request_count,
                    merged_merge_request_count: progress.merged_merge_request_count,
                    blockers,
                    }
                })
                .collect(),
            snapshots: snapshots
                .into_iter()
                .map(|snapshot| ChangeSnapshotOutput {
                    spec_change_id: snapshot.spec_change_id,
                    repo_id: snapshot.repo_id.as_uuid(),
                    base_sha: snapshot.base_sha,
                    target_ref: snapshot.target_ref,
                    binding_generation_id: snapshot.binding_generation_id,
                    taken_at: snapshot.taken_at,
                })
                .collect(),
        }))
    }

    pub(crate) async fn confirm_spec_change_target_impl(&self, params: ConfirmSpecChangeTargetParams, parts: http::request::Parts) -> Result<Json<serde_json::Value>, McpError> {
        let claims = self.authenticate(&parts).await?;
        self.authorize_system_tool(&claims, params.system_id, Action::Admin, "confirm_spec_change_target").await?;
        let decision = params.decision.as_deref().unwrap_or("new_generation");
        if params.reason.trim().is_empty() || (params.line_key != "main" && !params.line_key.starts_with("refs/heads/")) || !matches!(decision, "restore" | "new_generation") {
            return Err(McpError::invalid_request("target confirmation needs a reason, main or a full refs/heads/... line, and decision restore or new_generation", None));
        }
        let change = self.spec.get_change(params.system_id, &params.slug).await
            .map_err(|e| McpError::internal_error(format!("failed to read spec change: {e}"), None))?
            .ok_or_else(|| McpError::invalid_request(format!("no legacy spec change {:?} exists", params.slug), None))?;
        let snapshots = self.spec.list_change_snapshots(params.system_id, &params.slug).await
            .map_err(|e| McpError::internal_error(format!("failed to read immutable change snapshots: {e}"), None))?;
        // D-02: without a snapshot, the recorded change scope is the base the
        // owner confirms from; only the source repository carries a known SHA.
        let scope: Vec<RepoId> = if snapshots.is_empty() {
            let scope = self.spec.change_scope(params.system_id, &params.slug).await
                .map_err(|e| McpError::internal_error(format!("failed to read the change scope: {e}"), None))?;
            if scope.is_empty() {
                return Err(McpError::invalid_request("owner confirmation requires at least one repository in the change scope", None));
            }
            scope
        } else {
            snapshots.iter().map(|snapshot| snapshot.repo_id).collect()
        };
        for repo_id in &scope {
            self.authorizer.enforce(&claims, Resource::Repository(*repo_id), Action::Write).await
                .map_err(|_| McpError::invalid_request("target repository is not writable", None))?;
        }
        let repo_ids: Vec<Uuid> = scope.iter().map(|repo_id| repo_id.as_uuid()).collect();
        let _ref_lock = metadata::ref_lock::acquire_many(&self.db_pool, &repo_ids).await
            .map_err(|e| McpError::internal_error(format!("failed to lock target refs: {e}"), None))?;
        let mut decisions = Vec::with_capacity(scope.len());
        let mut restorations = Vec::with_capacity(scope.len());
        for repo_id in scope {
            let target_ref = if params.line_key.starts_with("refs/heads/") {
                params.line_key.clone()
            } else {
                let branch = self.git_backend.resolve_head(repo_id).await
                    .map_err(|e| McpError::internal_error(format!("failed to resolve target repository default branch: {e}"), None))?
                    .ok_or_else(|| McpError::invalid_request(format!("repository {repo_id} has no default branch"), None))?;
                if branch.starts_with("refs/heads/") { branch } else { format!("refs/heads/{}", branch.trim_start_matches("refs/heads/")) }
            };
            let tip = self.git_backend.list_refs(repo_id).await
                .map_err(|e| McpError::internal_error(format!("failed to resolve target repository ref: {e}"), None))?
                .into_iter().find(|reference| reference.name == target_ref)
                .map(|reference| reference.target)
                .ok_or_else(|| McpError::invalid_request(format!("target branch {target_ref:?} does not exist in repository {repo_id}"), None))?;
            let base_sha = snapshots.iter().find(|snapshot| snapshot.repo_id == repo_id).map(|snapshot| snapshot.base_sha.clone())
                .or_else(|| (repo_id == change.source_repo_id).then(|| change.created_from_sha.clone()));
            if let Some(base_sha) = base_sha {
                let base = common::Oid::new(base_sha).map_err(|_| McpError::invalid_request("known base has no verifiable Git SHA", None))?;
                match self.git_backend.merge_base(repo_id, base.clone(), tip.clone(), None).await {
                    Ok(merge_base) if merge_base == base => {},
                    _ => return Err(McpError::invalid_request(format!("target {target_ref} is not a fast-forward continuation of repository {repo_id}'s known base"), None)),
                }
            }
            if decision == "restore" {
                let binding: Option<(Uuid, String, Option<String>)> = sqlx::query_as(
                    "SELECT binding.id, binding.ref_name, binding.observed_sha FROM system_line_binding_generation binding JOIN system_line line ON line.id = binding.line_id WHERE line.system_id = $1 AND line.line_key = $2 AND binding.repo_id = $3 AND binding.is_current",
                ).bind(params.system_id).bind(&params.line_key).bind(repo_id.as_uuid()).fetch_optional(&self.db_pool).await
                    .map_err(|e| McpError::internal_error(format!("failed to inspect target generation for restoration: {e}"), None))?;
                let Some((generation_id, bound_ref, Some(previous_sha))) = binding else {
                    return Err(McpError::invalid_request(format!("repository {repo_id} has no observed generation to restore"), None));
                };
                if bound_ref != target_ref {
                    return Err(McpError::invalid_request(format!("current generation in repository {repo_id} is bound to {bound_ref}, not {target_ref}"), None));
                }
                let previous = common::Oid::new(previous_sha.clone()).map_err(|_| McpError::invalid_request("observed target has no valid Git SHA", None))?;
                match self.git_backend.merge_base(repo_id, previous.clone(), tip.clone(), None).await {
                    Ok(merge_base) if merge_base == previous => {}
                    _ => return Err(McpError::invalid_request(format!("target {target_ref} is not a fast-forward continuation of the observed generation in repository {repo_id}"), None)),
                }
                restorations.push(spec::BindingRestoreDecisionInput {
                    target: spec::FutureTargetDecisionInput { repo_id, target_ref: target_ref.clone(), observed_sha: tip.to_string() },
                    generation_id,
                    expected_observed_sha: previous_sha,
                });
            }
            decisions.push(spec::FutureTargetDecisionInput { repo_id, target_ref, observed_sha: tip.to_string() });
        }
        for (repo_id, branch) in self.spec.list_change_merge_request_targets(params.system_id, &params.slug).await
            .map_err(|e| McpError::internal_error(format!("failed to read historical merge-request targets: {e}"), None))? {
            let expected_ref = if branch.starts_with("refs/heads/") { branch } else { format!("refs/heads/{branch}") };
            if !decisions.iter().any(|target| target.repo_id == repo_id && target.target_ref == expected_ref) {
                return Err(McpError::invalid_request(format!("saved merge requests target a different branch in repository {repo_id}; this change cannot be retargeted automatically"), None));
            }
        }
        if decision == "restore" {
            self.spec.restore_binding_generation(params.system_id, &params.slug, &params.line_key, &claims.subject, &params.reason, &restorations).await
        } else {
            self.spec.confirm_future_target(params.system_id, &params.slug, &params.line_key, &claims.subject, &params.reason, &decisions).await
        }.map_err(|e| McpError::invalid_request(format!("future target was not confirmed: {e}"), None))?;
        Ok(Json(serde_json::json!({"slug": params.slug, "line_key": params.line_key, "decision": decision, "targets": decisions.into_iter().map(|target| serde_json::json!({"repo_id": target.repo_id.as_uuid(), "ref": target.target_ref, "sha": target.observed_sha})).collect::<Vec<_>>()})))
    }

    pub(crate) async fn get_change_trace_impl(&self, params: GetChangeTraceParams, parts: http::request::Parts) -> Result<Json<GetChangeTraceOutput>, McpError> {
        let claims = self.authenticate(&parts).await?;
        self.authorize_system_tool(&claims, params.system_id, Action::Read, "get_change_trace").await?;

        let source = crate::change_trace::ChangeTraceSource { spec: &self.spec, agent_tasks: self.agent_tasks.as_ref(), authorizer: self.authorizer.as_ref(), db_pool: &self.db_pool };
        crate::change_trace::read_change_trace(&source, &claims, params.system_id, &params.slug)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to read the change trace: {e}"), None))?
            .map(Json)
            .ok_or_else(|| McpError::invalid_request(format!("no spec change {:?} exists", params.slug), None))
    }

    /// The borrowed handles the shared adoption service reads and applies against — the
    /// same struct REST passes, so the two surfaces cannot disagree (REQ-MAR-003, D3).
    fn adoption_source(&self) -> crate::adoption::AdoptionSourceCtx<'_> {
        crate::adoption::AdoptionSourceCtx {
            spec: &self.spec,
            metadata: self.metadata.as_ref(),
            agent_tasks: self.agent_tasks.as_ref(),
            merge_requests: self.merge_requests.as_ref(),
            git_backend: self.git_backend.as_ref(),
            db_pool: &self.db_pool,
        }
    }

    pub(crate) async fn adopt_spec_change_impl(&self, params: AdoptSpecChangeParams, parts: http::request::Parts) -> Result<Json<AdoptSpecChangeOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        self.authorize_system_tool(&claims, params.system_id, Action::Write, "adopt_spec_change").await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "adopt_spec_change", path: None, resource_ref: "" }).await?;

        let applied = crate::adoption::apply_adoption(&self.adoption_source(), &claims.subject, params.system_id, &params.slug, repo_id, Some(crate::adoption::AdoptionApplyPin { pinned_commit: params.pinned_commit }))
            .await
            .map_err(Self::map_task_error)?;
        Ok(Json(AdoptSpecChangeOutput {
            repo_id: applied.repository_change.repo_id.as_uuid(),
            repository_change_id: applied.repository_change.id,
            repository_change_status: applied.repository_change.status.as_str().to_string(),
            tasks: applied.tasks.into_iter().map(Into::into).collect(),
        }))
    }

    pub(crate) async fn preview_spec_change_adoption_impl(&self, params: PreviewSpecChangeAdoptionParams, parts: http::request::Parts) -> Result<Json<crate::adoption::AdoptionPreview>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        self.authorize_system_tool(&claims, params.system_id, Action::Read, "preview_spec_change_adoption").await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "preview_spec_change_adoption", path: None, resource_ref: "" }).await?;

        let preview = crate::adoption::preview_adoption(&self.adoption_source(), params.system_id, &params.slug, repo_id).await.map_err(Self::map_task_error)?;
        Ok(Json(preview))
    }

    pub(crate) async fn ensure_operations_change_impl(&self, params: EnsureOperationsChangeParams, parts: http::request::Parts) -> Result<Json<EnsureOperationsChangeOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Write, tool: "ensure_operations_change", path: None, resource_ref: "" }).await?;
        let operations = self
            .spec
            .ensure_operations_change(repo_id)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to ensure the operations change: {e}"), None))?;
        Ok(Json(EnsureOperationsChangeOutput { repo_id: params.repo_id, repository_change_id: operations.id }))
    }

    pub(crate) async fn list_change_tasks_impl(&self, params: ListChangeTasksParams, parts: http::request::Parts) -> Result<Json<ListChangeTasksOutput>, McpError> {
        let claims = self.authenticate(&parts).await?;
        self.authorize_system_tool(&claims, params.system_id, Action::Read, "list_change_tasks").await?;
        let repository_changes = self
            .spec
            .list_repository_changes(params.system_id, &params.slug)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to read repository change scope: {e}"), None))?;
        let change = self
            .spec
            .get_change(params.system_id, &params.slug)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to read spec change: {e}"), None))?;
        let mut repositories = Vec::new();
        for repository_change in repository_changes {
            if self.authorizer.enforce(&claims, Resource::Repository(repository_change.repo_id), Action::Read).await.is_err() {
                continue;
            }
            let tasks = self
                .agent_tasks
                .list_for_repo(repository_change.repo_id, None)
                .await
                .map_err(Self::map_task_error)?
                .into_iter()
                .filter(|task| task.repository_change_id == Some(repository_change.id))
                .map(|task| {
                    let line = task.spec_change_task_id.and_then(|id| change.as_ref()?.task(id));
                    let (number, fields) = (line.and_then(|l| l.number.clone()), line.map(|l| l.fields.clone()));
                    ChangeTaskOutput { task: task.into(), number, fields }
                })
                .collect();
            repositories.push(ChangeRepositoryTasksOutput {
                repo_id: repository_change.repo_id.as_uuid(),
                repository_change_id: repository_change.id,
                repository_change_status: repository_change.status.as_str().to_string(),
                tasks,
            });
        }
        Ok(Json(ListChangeTasksOutput { slug: params.slug, repositories }))
    }

    pub(crate) async fn get_work_graph_impl(&self, params: GetWorkGraphParams, parts: http::request::Parts) -> Result<Json<spec::WorkGraph>, McpError> {
        let claims = self.authenticate(&parts).await?;
        self.authorize_system_tool(&claims, params.system_id, Action::Read, "get_work_graph").await?;
        let repository_changes = self
            .spec
            .list_repository_changes(params.system_id, &params.slug)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to read repository change scope: {e}"), None))?;
        let mut readable = std::collections::HashSet::new();
        for repository_change in repository_changes {
            if self.authorizer.enforce(&claims, Resource::Repository(repository_change.repo_id), Action::Read).await.is_ok() {
                readable.insert(repository_change.repo_id);
            }
        }
        match self.spec.work_graph(params.system_id, &params.slug, &readable).await {
            Ok(Some(graph)) => Ok(Json(graph)),
            Ok(None) => Err(McpError::invalid_request(format!("no change {:?} in this System", params.slug), None)),
            Err(e) => Err(McpError::internal_error(format!("failed to read the graph of change {:?}: {e}", params.slug), None)),
        }
    }

    /// REQ-MRO-001, REQ-MRO-002: the merge requests of a change as one set read from the trace its tasks left. The same members as the REST route (they
    /// come from the same `SpecStore::traced_merge_requests`) and the same readiness (`spec::change_set::readiness`). The platform does not merge
    /// a set through this surface: the merge is a person's.
    pub(crate) async fn get_change_set_impl(&self, params: GetChangeSetParams, parts: http::request::Parts) -> Result<Json<GetChangeSetOutput>, McpError> {
        let claims = self.authenticate(&parts).await?;
        self.authorize_system_tool(&claims, params.system_id, Action::Read, "get_change_set").await?;
        let repositories = match self.spec.traced_merge_requests(params.system_id, &params.slug).await {
            Ok(Some(repositories)) => repositories,
            Ok(None) => return Err(McpError::invalid_request(format!("no change {:?} in this System", params.slug), None)),
            Err(e) => return Err(McpError::internal_error(format!("failed to read the merge requests of change {:?}: {e}", params.slug), None)),
        };
        let mut members = Vec::new();
        let mut facts = Vec::new();
        let mut omitted_repositories = 0usize;
        for repository in repositories {
            let (repository_change_id, repo_id) = (repository.repository_change_id, repository.repo_id);
            if self.authorizer.enforce(&claims, Resource::Repository(RepoId::new(repo_id)), Action::Read).await.is_err() {
                omitted_repositories += 1;
                continue;
            }
            let mut live = false;
            for merge_request in repository.merge_requests {
                live |= merge_request.status != "closed";
                // An open merge request is judged by the gate, the one `get_merge_request` reports; a merged or closed one needs no verdict.
                let mut is_draft = false;
                let gate = if matches!(merge_request.status.as_str(), "merged" | "closed") {
                    None
                } else {
                    Some(match self.merge_requests.get(merge_request.id).await {
                        Ok(mr) => {
                            is_draft = mr.is_draft;
                            match self.evaluate_merge_gate(&mr).await {
                                Ok(decision) => spec::change_set::GateVerdict { allowed: decision.allowed, reasons: decision.reasons },
                                Err(e) => spec::change_set::GateVerdict { allowed: false, reasons: vec![format!("the merge gate could not be evaluated: {e}")] },
                            }
                        }
                        Err(e) => spec::change_set::GateVerdict { allowed: false, reasons: vec![format!("this repository's merge request could not be read: {e}")] },
                    })
                };
                facts.push(spec::change_set::SetMember { repo_id, merge_request_id: Some(merge_request.id), merge_request_status: Some(merge_request.status.clone()), is_draft, gate });
                members.push(ChangeSetMemberOutput { repo_id, repository_change_id, merge_request_id: merge_request.id, merge_request_status: merge_request.status, target_branch: merge_request.target_branch });
            }
            // A repository with no merge request that is still alive has not landed yet, and the set says so.
            if !live {
                facts.push(spec::change_set::SetMember { repo_id, merge_request_id: None, merge_request_status: None, is_draft: false, gate: None });
            }
        }
        let (readiness, outstanding) = spec::change_set::readiness(&facts, spec::change_set::ClosedMergeRequest::Ignored);
        let outstanding = outstanding.into_iter().map(|entry| ChangeSetOutstandingOutput { repo_id: entry.repo_id, state: entry.state, reasons: entry.reasons }).collect();
        Ok(Json(GetChangeSetOutput { slug: params.slug, readiness, members, outstanding, omitted_repositories }))
    }

    pub(crate) async fn ensure_system_for_repository_impl(&self, params: EnsureSystemForRepositoryParams, parts: http::request::Parts) -> Result<Json<EnsureSystemForRepositoryOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Admin, tool: "ensure_system_for_repository", path: None, resource_ref: "" }).await?;
        let parent_org_id = params.parent_org_id.map(OrgId::new);
        if let Some(parent_org_id) = parent_org_id {
            self.authorizer.enforce(&claims, Resource::Organization(parent_org_id), Action::Admin).await.map_err(|e| {
                McpError::invalid_request(format!("parent_org_id {parent_org_id}: {e} -- creating a System under an existing org needs admin on that org, the same rule POST /orgs itself uses for a sub-org"), None)
            })?;
        }

        let existing = self
            .system_repositories
            .list_for_repo(repo_id)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to check existing System membership: {e}"), None))?;
        if let Some(membership) = existing.iter().find(|m| m.role == SystemRepositoryRole::Spec).or_else(|| existing.first()) {
            let org = self
                .organizations
                .get_organization(membership.system_id)
                .await
                .map_err(|e| McpError::internal_error(format!("failed to resolve existing System: {e}"), None))?;
            return Ok(Json(EnsureSystemForRepositoryOutput {
                system_id: membership.system_id.as_uuid(),
                system_slug: org.slug.as_str().to_string(),
                created: false,
                authoring_notes: SPEC_AUTHORING_NOTES.to_string(),
            }));
        }

        let repo = self
            .metadata
            .get_repository(repo_id)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to resolve repository: {e}"), None))?;
        let default_slug: String = repo.path.as_str().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
        let slug = OrgSlug::new(params.system_slug.unwrap_or_else(|| format!("{default_slug}_spec")))
            .map_err(|e| McpError::invalid_request(format!("invalid system_slug: {e}"), None))?;
        let name = params.system_name.unwrap_or_else(|| format!("{} System", repo.path));

        let system_id = OrgId::generate();
        let org = self
            .organizations
            .create_organization(system_id, parent_org_id, &name, slug)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to create System: {e}"), None))?;

        // The bootstrap grant -- mirrors `orgs::create_org`'s own "only a
        // *root* org needs one" rule exactly: a sub-org under
        // `parent_org_id` already inherits the caller's standing from
        // whatever ancestor binding satisfied the `Admin` check above
        // (casbin's most-specific-wins ancestry, `ARCHITECTURE.md` §4.4a),
        // so granting Owner again here would be redundant, and for a root
        // org it is the only thing that keeps a freshly created System
        // from being one no one -- including its creator -- can do
        // anything in.
        if parent_org_id.is_none()
            && let Err(e) = self.role_bindings.create_binding(Uuid::new_v4(), system_id, &claims.subject, Role::Owner, Effect::Allow).await
        {
            tracing::error!(error = %e, system_id = %system_id, subject = %claims.subject, "created a System but failed to grant its creator Owner");
            return Err(McpError::internal_error(format!("created the System but failed to grant ownership: {e}"), None));
        }
        if let Err(e) = self.authorizer.invalidate(&org.path).await {
            tracing::error!(error = %e, org_path = %org.path, "failed to invalidate this node's authorization cache after creating a System");
        }

        self.organizations
            .update_project_fields(system_id, OrgKind::System, None)
            .await
            .map_err(|e| McpError::internal_error(format!("created the System but failed to mark it as kind SYSTEM: {e}"), None))?;
        self.system_repositories
            .add(system_id, repo_id, SystemRepositoryRole::Spec)
            .await
            .map_err(|e| McpError::internal_error(format!("created the System but failed to register the repository into it: {e}"), None))?;

        Ok(Json(EnsureSystemForRepositoryOutput {
            system_id: system_id.as_uuid(),
            system_slug: org.slug.as_str().to_string(),
            created: true,
            authoring_notes: SPEC_AUTHORING_NOTES.to_string(),
        }))
    }
}

/// A capability key as a requirement-id prefix: `^[A-Z][A-Z0-9]*$`, at most
/// `MAX_ALLOCATION_PREFIX_LEN`. Prefixes may collide across capabilities; the
/// per-prefix counter still makes every id unique.
fn consolidation_prefix(capability: &str) -> String {
    let mut prefix: String = capability.chars().filter(|character| character.is_ascii_alphanumeric()).map(|character| character.to_ascii_uppercase()).collect();
    if prefix.is_empty() {
        prefix = "SPEC".to_string();
    }
    if !prefix.starts_with(|character: char| character.is_ascii_alphabetic()) {
        prefix.insert(0, 'C');
    }
    prefix.truncate(spec::MAX_ALLOCATION_PREFIX_LEN);
    prefix
}

/// Keep a source revision and each selected line as separate reviewable changes.
fn consolidation_slug(path: &str, source_sha: &str, line_ref: Option<&str>, system_source_sha: Option<&str>) -> String {
    let mut body: String = path
        .chars()
        .map(|character| if character.is_ascii_alphanumeric() { character.to_ascii_lowercase() } else { '-' })
        .collect();
    while body.contains("--") {
        body = body.replace("--", "-");
    }
    let body = body.trim_matches('-');
    let short = &source_sha[..source_sha.len().min(8)];
    let line: Option<String> = line_ref.map(|line| {
        let mut normalized: String = line.chars().map(|character| if character.is_ascii_alphanumeric() { character.to_ascii_lowercase() } else { '-' }).collect();
        while normalized.contains("--") { normalized = normalized.replace("--", "-"); }
        let readable: String = normalized.trim_matches('-').chars().take(12).collect();
        let digest: String = sha2::Sha256::digest(line.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect();
        format!("{readable}-{}", &digest[..8])
    });
    let system_short = system_source_sha.map(|sha| &sha[..sha.len().min(8)]);
    let suffix = match (line.as_deref(), system_short) {
        (Some(line), Some(system_sha)) => format!("-{line}-{short}-{system_sha}"),
        _ => format!("-{short}"),
    };
    let room = 64usize.saturating_sub("consolidate-".len() + suffix.len());
    let body = if body.len() > room { &body[..room] } else { body };
    format!("consolidate-{}{}", body.trim_matches('-'), suffix)
}
