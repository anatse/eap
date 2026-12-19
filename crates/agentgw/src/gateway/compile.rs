//! Compile on request (context-fabric 3.1, REQ-CFB-001, REQ-CFB-002): the platform chooses the items of a task's pack.

use crate::context_compile::{query_text, selection_input};
use crate::context_reference::ReferenceSources;
use crate::context_search_lane::{SearchLane, compile, hit_key, search_lane};
use crate::context_code_map::{configured_code_map_bytes, place_code_map, read_code_map};
use crate::context_select::{digest, select, ItemKind, ItemSource, SelectedItem, Selection, Unavailable};
use crate::knowledge_store::{IndexKnowledgeStore, KnowledgeHit, KnowledgeKind, KnowledgeQuery, KnowledgeStore};
use crate::*;

/// The budget when the caller names none: what the worker has always shown a model (24 000 characters), as tokens.
pub const DEFAULT_COMPILE_BUDGET_TOKENS: u64 = 6_000;
/// The most a caller may ask for.
pub const MAX_COMPILE_BUDGET_TOKENS: u64 = 200_000;
/// Hits per index when the caller names no limit.
pub const DEFAULT_HITS_PER_KIND: i64 = 20;
const MAX_HITS_PER_KIND: i64 = 20;
const MAX_HIT_FILE_BYTES: usize = 64 * 1024;

const ALL_KINDS: [KnowledgeKind; 7] = [
    KnowledgeKind::Commits,
    KnowledgeKind::Files,
    KnowledgeKind::Code,
    KnowledgeKind::MergeRequests,
    KnowledgeKind::Specifications,
    KnowledgeKind::Architecture,
    KnowledgeKind::Decisions,
];

impl AgentGateway {
    /// The compiled pack of one task of an adopted change, for the caller `claims`. Nothing is stored: the answer is the
    /// manifest (digests, sources, reasons, estimates) and, beside it, the text of every item the manifest lists, so that
    /// whoever shows a model the pack shows exactly the items the manifest records.
    pub async fn compile_context_for_task(&self, claims: &Claims, repo_id: RepoId, task_id: Uuid, budget_tokens: Option<u64>, hits_per_kind: Option<i64>) -> Result<CompiledContextOutput, McpError> {
        // The legacy arm of the context comparison (context-ab-eval REQ-CAB-001): the run's own pack is the context, so the worker
        // gets a refusal that names the arm, and writes that text in the run journal. Only a run's own token is bound to a run.
        let mut reference_merge_request: Option<Uuid> = None;
        if let Some(run_id) = claims.agent_scope.agent_run_id {
            let run: Option<(String, Option<Uuid>)> = sqlx::query_as("SELECT context_mode, reference_merge_request_id FROM agent_run WHERE id = $1").bind(run_id).fetch_optional(&self.db_pool).await
                .map_err(|e| McpError::internal_error(format!("failed to read the context settings of the run: {e}"), None))?;
            if let Some((mode, reference)) = run {
                if mode == "legacy" {
                    return Err(McpError::invalid_request("context_mode=legacy: the deployment of this run is on the legacy arm of the context comparison, so the platform does not compile its context pack", None));
                }
                reference_merge_request = reference;
            }
        }
        let budget = budget_tokens.unwrap_or(DEFAULT_COMPILE_BUDGET_TOKENS);
        if budget == 0 || budget > MAX_COMPILE_BUDGET_TOKENS {
            return Err(McpError::invalid_params(format!("budget_tokens must be between 1 and {MAX_COMPILE_BUDGET_TOKENS}"), None));
        }
        let limit = hits_per_kind.unwrap_or(DEFAULT_HITS_PER_KIND);
        if !(0..=MAX_HITS_PER_KIND).contains(&limit) {
            return Err(McpError::invalid_params(format!("hits_per_kind must be between 0 and {MAX_HITS_PER_KIND}"), None));
        }
        let task = self.agent_tasks.get(task_id).await.map_err(|_| McpError::invalid_request("task was not found in this repository", None))?;
        if task.repo_id != repo_id {
            return Err(McpError::invalid_request("task was not found in this repository", None));
        }
        // A task of an adopted change is compiled from the change; any other task (an ad-hoc one under the operations
        // change, or none) from its own title and description (CF-D13).
        let adopted: Option<(Uuid, Uuid)> = match task.repository_change_id {
            Some(repository_change_id) => sqlx::query_as("SELECT change.system_id, change.id FROM repository_change rc JOIN spec_change change ON change.id = rc.spec_change_id WHERE rc.id = $1 AND rc.repo_id = $2")
                .bind(repository_change_id).bind(repo_id.as_uuid()).fetch_optional(&self.db_pool).await
                .map_err(|e| McpError::internal_error(format!("failed to resolve the task's change: {e}"), None))?,
            None => None,
        };
        // What the platform reads for the task, once: no run is bound to a compilation, so the nil run has no earlier attempt.
        let material = match adopted {
            Some((system_id, spec_change_id)) => self.build_multi_context_pack(repo_id, Uuid::nil(), system_id, spec_change_id, None, Some(task_id), claims, &[]).await?.manifest,
            None => self.ad_hoc_material(claims, repo_id, &task).await?,
        };
        let input = selection_input(&material, task_id).ok_or_else(|| McpError::invalid_request("the task is not a readable participant in the authoritative change snapshot", None))?;
        let mut linked = select(&input);
        // The code map (locate-economy 2.1, REQ-CFB-006): read at the commit this pack records as its source, within the
        // paths the caller may read. A map that cannot be built is named, not hidden, and does not stop the pack.
        if let Some(source_sha) = material.pointer("/repository/source_sha").and_then(serde_json::Value::as_str).and_then(|sha| common::Oid::new(sha.to_owned()).ok()) {
            let task_text = format!("{}\n{}", input.task.title, input.task.description);
            match read_code_map(self.git_backend.as_ref(), repo_id, &source_sha, claims.agent_scope.path_globs.as_deref(), &task_text, configured_code_map_bytes()).await {
                Ok(map) if !map.text.is_empty() => place_code_map(&mut linked.items, SelectedItem {
                    kind: ItemKind::CodeMap,
                    key: "code_map".to_owned(),
                    reason: map.reason,
                    source: ItemSource { repository_id: repo_id.as_uuid(), version: Some(source_sha.as_str().to_owned()), locator: "code_map".to_owned() },
                    digest: digest(&map.text),
                    content: map.text,
                    full_tokens: None,
                }),
                Ok(map) => linked.unavailable.push(Unavailable { key: "code_map".to_owned(), reason: map.reason }),
                Err(reason) => linked.unavailable.push(Unavailable { key: "code_map".to_owned(), reason }),
            }
        }

        let mut lane_unavailable: Vec<Unavailable> = Vec::new();
        let mut hit_contents = HashMap::new();
        let mut answer = crate::knowledge_store::KnowledgeAnswer { hits: Vec::new() };
        let pinned_sources = execution_sources(&material);
        if limit > 0 {
            let repo_ids: Vec<RepoId> = material.pointer("/scope/repositories").and_then(serde_json::Value::as_array).into_iter().flatten()
                .filter_map(|id| id.as_str().and_then(|id| Uuid::parse_str(id).ok())).map(RepoId::new).collect();
            let store = IndexKnowledgeStore::new(self.embedder.clone(), self.vector_index.clone(), self.authorizer.clone());
            let query = KnowledgeQuery { text: query_text(&input.task), repo_ids, kinds: ALL_KINDS.to_vec(), limit, include_tests: false };
            match store.query(claims, &query).await {
                Ok(found) => answer = found,
                // The links still make a pack; the missing search is named, not hidden.
                Err(error) => lane_unavailable.push(Unavailable { key: "search".to_owned(), reason: error.to_string() }),
            }
            // A sample run leaves out its reference sources before omissions are recorded, so their identities are not disclosed.
            if let Some(merge_request_id) = reference_merge_request {
                let sources = self.reference_sources(merge_request_id).await?;
                answer.hits.retain(|hit| !sources.excludes(hit));
            }
            let mut compatible = Vec::with_capacity(answer.hits.len());
            for hit in answer.hits.drain(..) {
                if self.hit_matches_execution_source(&hit, &pinned_sources).await {
                    compatible.push(hit);
                } else {
                    lane_unavailable.push(Unavailable {
                        key: hit_key(&hit),
                        reason: "indexed result does not match an execution participant's pinned source".to_owned(),
                    });
                }
            }
            answer.hits = compatible;
            for hit in &answer.hits {
                if let Some(text) = self.hit_text(hit, &pinned_sources).await? {
                    hit_contents.insert(hit_key(hit), text);
                }
            }
        }
        let mut lane = search_lane(&answer, &query_text(&input.task), &hit_contents, &linked);
        lane.unavailable.extend(lane_unavailable);

        let body = serde_json::json!({
            "task_id": task_id,
            "repository": material["repository"],
            "scope": material["scope"],
        });
        let (manifest, contents) = self.compile_context_material(body, &linked, lane, budget)?;
        Ok(CompiledContextOutput { task_id, manifest, contents })
    }

    /// Fits authoritative material and optional retrieval into the standard v3 manifest.
    pub(crate) fn compile_context_material(
        &self,
        body: serde_json::Value,
        linked: &Selection,
        lane: SearchLane,
        budget: u64,
    ) -> Result<(serde_json::Value, std::collections::BTreeMap<String, String>), McpError> {
        let (fitted, unavailable) = compile(linked, lane, budget);
        let manifest = crate::context_manifest::apply(body, &fitted, &unavailable, self.embedder.model_id())
            .map_err(|e| McpError::internal_error(e.to_string(), None))?;
        let contents = fitted.included.into_iter().map(|placed| (placed.item.key, placed.item.content)).collect();
        Ok((manifest, contents))
    }

    /// What the reference merge request of a sample run put in the repository: its commits and the paths it created. The base
    /// is the merge base of the two parents of the merge commit, so changes that reached the target branch meanwhile are not
    /// counted as the merge request's.
    async fn reference_sources(&self, merge_request_id: Uuid) -> Result<ReferenceSources, McpError> {
        let internal = |what: &str, e: &dyn std::fmt::Display| McpError::internal_error(format!("reference merge request: failed to {what}: {e}"), None);
        let mr = self.merge_requests.get(merge_request_id).await.map_err(|e| internal("read it", &e))?;
        let merge_commit = mr.merge_commit_oid.clone().ok_or_else(|| McpError::internal_error("reference merge request is not merged", None))?;
        let (target_tip, source_tip) = self.mr_diff_tips(mr.target_repo_id, &mr, merge_request_id).await?;
        let base = self.git_backend.merge_base(mr.target_repo_id, target_tip, source_tip.clone(), None).await.map_err(|e| internal("find its base", &e))?;
        let mut commits: std::collections::HashSet<String> = self.git_backend.commit_log(mr.target_repo_id, Some(base.clone()), source_tip.clone()).await
            .map_err(|e| internal("list its commits", &e))?.into_iter().map(|commit| commit.oid.as_str().to_owned()).collect();
        commits.insert(merge_commit.as_str().to_owned());
        let new_paths = self.git_backend.diff_tree_paths(mr.target_repo_id, base, source_tip).await.map_err(|e| internal("list its paths", &e))?.into_iter()
            .filter(|change| matches!(change.kind, git::ChangeKind::Added | git::ChangeKind::Renamed { .. } | git::ChangeKind::Copied { .. }))
            .map(|change| change.path).collect();
        Ok(ReferenceSources { merge_request_id, commits, new_paths })
    }

    /// The material of a task that has no adopted change, in the shape `selection_input` reads from the material of an
    /// adopted one (CF-D13): the task's own title and description, its dependencies, the files its text names read at the
    /// tip of the default branch (the tip is recorded as their version), and a change that is said to be missing.
    async fn ad_hoc_material(&self, claims: &Claims, repo_id: RepoId, task: &metadata::AgentTask) -> Result<serde_json::Value, McpError> {
        self.authorizer.enforce(claims, Resource::Repository(repo_id), Action::Read).await
            .map_err(|_| McpError::invalid_request("task was not found in this repository", None))?;
        let source_ref = self.git_backend.resolve_head(repo_id).await
            .map_err(|e| McpError::internal_error(format!("failed to resolve context source ref: {e}"), None))?
            .ok_or_else(|| McpError::invalid_request("this repository has no commits yet (HEAD is unborn)", None))?;
        let source_sha = self.resolve_ref(repo_id, &source_ref).await?.as_str().to_owned();
        type Dep = (Uuid, String, String, Option<String>);
        let dependencies: Vec<Dep> = sqlx::query_as("SELECT dep.id, dep.title, dep.status, mr.merge_commit_oid FROM agent_task_dependency link JOIN agent_task dep ON dep.id = link.blocking_task_id LEFT JOIN merge_request mr ON mr.id = dep.merge_request_id WHERE link.blocked_task_id = $1 ORDER BY dep.created_at ASC, dep.id ASC")
            .bind(task.id).fetch_all(&self.db_pool).await
            .map_err(|e| McpError::internal_error(format!("failed to read task dependencies: {e}"), None))?;
        let edit_scope = self.edit_scope(repo_id, &source_sha, &format!("{}\n{}", task.title, task.description), &serde_json::json!({}), claims).await?;
        Ok(serde_json::json!({
            "repository": { "id": repo_id.as_uuid(), "source_ref": source_ref, "source_sha": source_sha },
            "scope": { "kind": "task", "repositories": [repo_id.as_uuid()], "paths": claims.agent_scope.path_globs, "tools": claims.agent_scope.tool_allowlist },
            "authoritative": {
                "repositories": [{
                    "repository": { "id": repo_id.as_uuid(), "source_ref": source_ref, "source_sha": source_sha },
                    "tasks": [{
                        "id": task.id, "title": task.title, "description": task.description, "status": task.status.as_str(),
                        "dependencies": dependencies.into_iter().map(|d| serde_json::json!({ "task_id": d.0, "title": d.1, "status": d.2, "merge_commit": d.3 })).collect::<Vec<_>>(),
                    }],
                }],
                "change": { "available": false, "reason": "the task has no adopted change" },
                "edit_scope": edit_scope,
            },
        }))
    }

    /// The text of a hit that has none of its own: a file is read at the participant's pinned source, a commit
    /// is its message. `None` when it cannot be read, and then the hit is named as unavailable.
    async fn hit_text(&self, hit: &KnowledgeHit, sources: &[(Uuid, common::Oid)]) -> Result<Option<String>, McpError> {
        match hit {
            KnowledgeHit::File(file) => {
                let Some((_, source_sha)) = sources.iter().find(|(id, _)| *id == file.repo_id.as_uuid()) else { return Ok(None) };
                let blob = self.git_backend.read_blob_at_path(file.repo_id, source_sha.clone(), &file.path).await
                    .map_err(|e| McpError::internal_error(format!("failed to read {}: {e}", file.path), None))?;
                Ok(blob.map(|bytes| String::from_utf8_lossy(&bytes[..bytes.len().min(MAX_HIT_FILE_BYTES)]).into_owned()))
            }
            KnowledgeHit::Commit(commit) => {
                let Ok(sha) = common::Oid::new(commit.sha.clone()) else { return Ok(None) };
                let bundle = self.rationale_graph.rationale_for_commit(commit.repo_id, &sha).await
                    .map_err(|e| McpError::internal_error(format!("failed to read commit {}: {e}", commit.sha), None))?;
                Ok(bundle.commit.map(|indexed| indexed.message))
            }
            _ => Ok(None),
        }
    }

    async fn hit_matches_execution_source(&self, hit: &KnowledgeHit, sources: &[(Uuid, common::Oid)]) -> bool {
        let Some((_, source_sha)) = sources.iter().find(|(id, _)| *id == hit.repo_id().as_uuid()) else { return false };
        match hit {
            KnowledgeHit::File(file) => self.indexed_blob_matches(file.repo_id, source_sha, &file.path, &file.blob_oid).await,
            KnowledgeHit::Code(code) => self.indexed_blob_matches(code.repo_id, source_sha, &code.path, &code.blob_oid).await,
            KnowledgeHit::Commit(commit) => self.commit_is_in_source(commit.repo_id, &commit.sha, source_sha).await,
            KnowledgeHit::Specification(indexed) => indexed.source_sha == source_sha.as_str(),
            KnowledgeHit::Architecture(indexed) => indexed.source_sha == source_sha.as_str(),
            KnowledgeHit::Decision(decision) => match decision.commit_sha.as_deref() {
                Some(sha) => self.commit_is_in_source(decision.repo_id, sha, source_sha).await,
                None => false,
            },
            // The MR projection does not identify its target participant ref, so its source SHA cannot prove compatibility.
            KnowledgeHit::MergeRequest(_) => false,
        }
    }

    async fn indexed_blob_matches(&self, repo_id: RepoId, source_sha: &common::Oid, path: &str, indexed_oid: &str) -> bool {
        let (parent, name) = path.rsplit_once('/').map_or(("", path), |(parent, name)| (parent, name));
        let Ok(Some(entries)) = self.git_backend.list_tree(repo_id, source_sha.clone(), parent).await else { return false };
        entries.iter().any(|entry| entry.name == name && !entry.is_dir && !entry.is_submodule && entry.oid.as_str() == indexed_oid)
    }

    async fn commit_is_in_source(&self, repo_id: RepoId, commit: &str, source_sha: &common::Oid) -> bool {
        let Ok(commit) = common::Oid::new(commit.to_owned()) else { return false };
        self.git_backend.merge_base(repo_id, commit.clone(), source_sha.clone(), None).await.is_ok_and(|base| base == commit)
    }

    pub(crate) async fn compile_context_pack_impl(&self, params: CompileContextPackParams, parts: http::request::Parts) -> Result<Json<CompiledContextOutput>, McpError> {
        let (claims, kind) = self.authenticate_with_kind(&parts).await?;
        let repo_id = RepoId::new(params.repo_id);
        self.authorize_and_record(&parts, &claims, kind, ToolCall { repo_id, action: Action::Read, tool: "compile_context_pack", path: None, resource_ref: "" }).await?;
        self.compile_context_for_task(&claims, repo_id, params.agent_task_id, params.budget_tokens, params.hits_per_kind).await.map(Json)
    }
}

fn execution_sources(material: &serde_json::Value) -> Vec<(Uuid, common::Oid)> {
    material.pointer("/authoritative/repositories").and_then(serde_json::Value::as_array).into_iter().flatten()
        .filter_map(|entry| {
            let id = entry.pointer("/repository/id")?.as_str().and_then(|id| Uuid::parse_str(id).ok())?;
            let sha = entry.pointer("/repository/source_sha")?.as_str()?;
            Some((id, common::Oid::new(sha.to_owned()).ok()?))
        }).collect()
}
