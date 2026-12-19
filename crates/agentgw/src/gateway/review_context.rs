//! The standard Context Pack for all Agent Runs of a managed MR review.

use crate::context_search_lane::SearchLane;
use crate::context_select::{ItemKind, ItemSource, SelectedItem, Selection, digest};
use crate::*;
use metadata::AgentRunPathPolicyRepository as _;
use serde_json::{Value, json};

const MAX_REVIEW_CONTEXT_BYTES: usize = 160 * 1024;
const REVIEW_BUDGET_TOKENS: u64 = 40_000;
const MAX_REVIEW_FILE_BYTES: usize = 24 * 1024;

#[derive(sqlx::FromRow)]
struct ReviewContextSource {
    id: Uuid,
    mr_id: Uuid,
    head_sha: String,
    base_sha: String,
    source_repo_id: Uuid,
    source_branch: String,
    title: String,
    description: String,
    review_language: String,
    context_manifest: Option<Value>,
    coverage: Option<Value>,
    context_blocker: Option<String>,
}

#[derive(sqlx::FromRow, Serialize)]
struct ReviewChange {
    repository_change_id: Uuid,
    spec_change_id: Option<Uuid>,
    system_id: Option<Uuid>,
    task_id: Option<Uuid>,
    task_title: Option<String>,
    task_description: Option<String>,
}

fn read_error(error: impl std::fmt::Display) -> McpError {
    McpError::internal_error(format!("failed to read review context: {error}"), None)
}

impl AgentGateway {
    pub(crate) async fn review_context_pack(
        &self,
        run: &metadata::AgentRun,
        claims: &Claims,
    ) -> Result<Option<metadata::NewContextPack>, McpError> {
        let Some(task_id) = run.agent_task_id else {
            return Ok(None);
        };
        let source: Option<ReviewContextSource> = sqlx::query_as(
            "SELECT r.id, r.mr_id, r.head_sha, r.base_sha, mr.source_repo_id, mr.source_branch,
                    COALESCE(r.mr_snapshot->>'title', mr.title) AS title,
                    COALESCE(r.mr_snapshot->>'description', mr.description) AS description,
                    COALESCE(r.mr_snapshot->>'language', 'en') AS review_language,
                    r.context_manifest, r.mr_snapshot->'coverage' AS coverage, r.context_blocker
             FROM ai_review_process_task pt
             JOIN ai_review_run r ON r.id = pt.review_run_id
             JOIN merge_request mr ON mr.id = r.mr_id
             WHERE pt.agent_task_id = $1 AND r.repo_id = $2 AND mr.target_repo_id = r.repo_id",
        )
        .bind(task_id).bind(run.repo_id.as_uuid()).fetch_optional(&self.db_pool).await.map_err(read_error)?;
        let Some(source) = source else {
            let awaiting_binding: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM agent_task WHERE id = $1 AND author_subject = 'ai-review'
                     AND skill_tags && ARRAY['reviewer', 'supervisor'])",
            )
            .bind(task_id).fetch_one(&self.db_pool).await.map_err(read_error)?;
            return if awaiting_binding {
                Err(McpError::invalid_request(
                    "the task's managed review binding is missing",
                    None,
                ))
            } else {
                Ok(None)
            };
        };
        if let Some(deployment_id) = run.deployment_catalog_entity_id {
            metadata::ai_review_policy::resolve_deployment(
                &self.db_pool,
                run.repo_id,
                &deployment_id.to_string(),
                if run.gateway_mode == "off" {
                    run.deployment_version
                } else {
                    None
                },
            )
            .await
            .map_err(|error| {
                McpError::invalid_request(format!("review data policy blocked: {error}"), None)
            })?;
        } else if run.harness == "managed" {
            return Err(McpError::invalid_request(
                "review data policy blocked: the run has no organization deployment",
                None,
            ));
        }
        // A single immutable pack is shared across stages. A narrower grant cannot receive a
        // filtered variant of a pack already created by a different reviewer.
        if claims.agent_scope.path_globs.is_some() {
            return Err(McpError::invalid_request(
                "the shared review Context Pack requires repository-wide read access",
                None,
            ));
        }
        self.authorize_review_repo(claims, RepoId::new(source.source_repo_id))
            .await?;
        if let Some(reason) = source.context_blocker {
            return Err(McpError::invalid_request(reason, None));
        }
        let manifest = if let Some(manifest) = &source.context_manifest {
            manifest.clone()
        } else {
            // A concurrent worker may build at the same time. Only the first decision is kept,
            // and every worker uses the stored result, including the worker that lost the race.
            let candidate = self
                .compile_review_context(run.repo_id, run.id, &source, claims)
                .await?;
            let (manifest, blocker): (Option<Value>, Option<String>) = match candidate {
                Ok(manifest) => (Some(manifest), None),
                Err(reason) => (None, Some(format!("review context blocked: {reason}"))),
            };
            let result: (Option<Value>, Option<String>) = sqlx::query_as(
                "UPDATE ai_review_run
                 SET context_manifest = CASE WHEN context_blocker IS NULL THEN COALESCE(context_manifest, $2) ELSE NULL END,
                     context_blocker = CASE WHEN context_manifest IS NULL THEN COALESCE(context_blocker, $3) ELSE NULL END
                 WHERE id = $1 RETURNING context_manifest, context_blocker",
            )
            .bind(source.id).bind(manifest).bind(blocker).fetch_one(&self.db_pool).await.map_err(read_error)?;
            match result {
                (Some(manifest), None) => manifest,
                (None, Some(reason)) => return Err(McpError::invalid_request(reason, None)),
                _ => {
                    return Err(read_error(
                        "the shared review Context Pack was not recorded",
                    ));
                }
            }
        };
        self.authorize_review_manifest(claims, &manifest).await?;
        let manifest_hash = Self::context_manifest_hash(&manifest)?;
        Ok(Some(metadata::NewContextPack {
            id: Uuid::new_v4(),
            run_id: run.id,
            repo_id: run.repo_id,
            source_sha: source.head_sha,
            manifest,
            manifest_hash,
        }))
    }

    pub(crate) async fn authorize_review_manifest(
        &self,
        claims: &Claims,
        manifest: &Value,
    ) -> Result<(), McpError> {
        let review = &manifest["authoritative"]["review"];
        if !review.is_object() {
            return Ok(());
        }
        if claims.agent_scope.path_globs.is_some() {
            return Err(McpError::invalid_request(
                "the shared review Context Pack requires repository-wide read access",
                None,
            ));
        }
        for id in [
            &review["source"]["source_repository_id"],
            &review["change"]["repository_id"],
            &review["active_requirements"]["repository_id"],
        ]
        .into_iter()
        .filter_map(Value::as_str)
        {
            self.authorize_review_repo(
                claims,
                RepoId::new(Uuid::parse_str(id).map_err(read_error)?),
            )
            .await?;
        }
        Ok(())
    }

    async fn authorize_review_repo(
        &self,
        claims: &Claims,
        repo_id: RepoId,
    ) -> Result<(), McpError> {
        self.authorizer
            .enforce(claims, Resource::Repository(repo_id), Action::Read)
            .await
            .map(|_| ())
            .map_err(|_| {
                McpError::invalid_request(
                    "the review grant cannot read a source repository of this Context Pack",
                    None,
                )
            })
    }

    async fn compile_review_context(
        &self,
        repo_id: RepoId,
        run_id: Uuid,
        input: &ReviewContextSource,
        claims: &Claims,
    ) -> Result<Result<Value, String>, McpError> {
        let review = match self.read_review_material(repo_id, run_id, input, claims).await? {
            Ok(review) => review,
            Err(reason) => return Ok(Err(reason)),
        };
        let content =
            String::from_utf8(metadata::canonical_json_bytes(&review)).map_err(read_error)?;
        if content.len() > MAX_REVIEW_CONTEXT_BYTES {
            return Ok(Err(
                "the Context Pack exceeds the review input budget".into()
            ));
        }
        // The base evidence is all-or-none. Optional lookups occur through the run's read grant.
        let linked = Selection {
            items: vec![SelectedItem {
                kind: ItemKind::ReviewContext,
                key: "review".into(),
                reason: "required evidence for the pinned merge request".into(),
                source: ItemSource {
                    repository_id: repo_id.as_uuid(),
                    version: Some(input.head_sha.clone()),
                    locator: format!("merge_request:{}", input.mr_id),
                },
                digest: digest(&content),
                content,
                full_tokens: None,
            }],
            unavailable: Vec::new(),
        };
        let repository = json!({
            "id": repo_id.as_uuid(), "source_sha": input.head_sha, "source_ref": input.source_branch,
        });
        let body = json!({
            "repository": repository,
            "scope": { "kind": "review", "repositories": [repo_id.as_uuid()] },
            "authoritative": { "repositories": [{ "repository": repository }] },
        });
        let (mut manifest, contents) = self.compile_context_material(
            body,
            &linked,
            SearchLane::default(),
            REVIEW_BUDGET_TOKENS,
        )?;
        let Some(content) = contents.get("review") else {
            return Ok(Err(
                "the required review context exceeds the compiler token budget".into(),
            ));
        };
        manifest["authoritative"]["review"] = serde_json::from_str(content).map_err(read_error)?;
        Ok(Ok(manifest))
    }

    async fn read_review_material(
        &self,
        repo_id: RepoId,
        run_id: Uuid,
        input: &ReviewContextSource,
        claims: &Claims,
    ) -> Result<Result<Value, String>, McpError> {
        let base = common::Oid::new(input.base_sha.clone()).map_err(read_error)?;
        let head = common::Oid::new(input.head_sha.clone()).map_err(read_error)?;
        // The coding grant's default write scope does not define review coverage.
        let policy = metadata::PostgresAgentRunPathPolicyRepository::new(self.db_pool.clone())
            .resolve_for(repo_id, &["*".to_owned()])
            .await
            .map_err(read_error)?;
        let allowed_path_globs = policy.allowed_path_globs;
        let path_policy_source = policy.source.as_str();
        let diff = self
            .git_backend
            .diff_tree(
                repo_id,
                base.clone(),
                head.clone(),
                git::DiffBudget::new(262_144),
            )
            .await
            .map_err(read_error)?;
        let source_repo = RepoId::new(input.source_repo_id);
        let mut files = Vec::new();
        let mut selected_diff_files = Vec::new();
        let mut omitted_paths = Vec::new();
        let mut omitted_count = 0usize;
        let mut truncated_count = 0usize;
        let mut remaining_bytes = MAX_REVIEW_DIFF_BYTES;
        let mut ordered_files: Vec<_> = diff.files.iter().collect();
        ordered_files.sort_by(|left, right| {
            review_file_priority(&left.path)
                .cmp(&review_file_priority(&right.path))
                .then_with(|| left.path.cmp(&right.path))
        });
        for file in ordered_files {
            let old_path = match &file.kind {
                git::ChangeKind::Renamed { from, .. } | git::ChangeKind::Copied { from, .. } => {
                    from
                }
                _ => &file.path,
            };
            if !review_diff_file_is_included(file, old_path, &allowed_path_globs)
            {
                omitted_count += 1;
                if omitted_paths.len() < 20 {
                    omitted_paths.push(file.path.clone());
                }
                continue;
            }
            if file.truncated {
                truncated_count += 1;
                if omitted_paths.len() < 20 {
                    omitted_paths.push(file.path.clone());
                }
            }
            let code = if file.truncated {
                Value::Null
            } else if file.new_oid.is_some() {
                self.review_file(source_repo, &head, &file.path).await?
            } else {
                self.review_file(repo_id, &base, old_path).await?
            };
            let hunks: Vec<Value> = file.hunks.iter().map(|hunk| {
                use std::fmt::Write as _;
                let mut lines = String::new();
                let mut new_line = hunk.new_start;
                for line in &hunk.lines {
                    let sign = match line.kind {
                        git::DiffLineKind::Added => "+",
                        git::DiffLineKind::Removed => "-",
                        git::DiffLineKind::Context => " ",
                    };
                    if line.kind == git::DiffLineKind::Removed {
                        let _ = writeln!(lines, "      {sign}{}", line.content);
                    } else {
                        let _ = writeln!(lines, "{new_line:>5} {sign}{}", line.content);
                        new_line += 1;
                    }
                }
                json!({ "old_start": hunk.old_start, "new_start": hunk.new_start, "diff": lines })
            }).collect();
            let file_value = json!({
                "path": file.path, "old_path": old_path, "binary": false, "hunks": hunks,
                "diff_truncated": file.truncated, "code": code,
                "old_oid": file.old_oid.as_ref().map(ToString::to_string),
                "new_oid": file.new_oid.as_ref().map(ToString::to_string),
            });
            let file_bytes = serde_json::to_vec(&file_value).map_err(read_error)?.len();
            if file_bytes > remaining_bytes {
                omitted_count += 1;
                if omitted_paths.len() < 20 {
                    omitted_paths.push(file.path.clone());
                }
                continue;
            }
            remaining_bytes -= file_bytes;
            selected_diff_files.push(file.clone());
            files.push(file_value);
        }
        let diff_complete = !diff.truncated && omitted_count == 0 && truncated_count == 0;
        let review_diff = git::TreeDiff {
            files: selected_diff_files,
            truncated: !diff_complete,
        };
        let diff_coverage = json!({
            "complete": diff_complete,
            "included_files": files.len(),
            "omitted_files": omitted_count,
            "truncated_files": truncated_count,
            "omitted_path_samples": omitted_paths,
            "path_policy_source": path_policy_source,
        });
        let provenance: Option<ReviewChange> = sqlx::query_as(
            "SELECT rc.id AS repository_change_id, sc.id AS spec_change_id, sc.system_id,
                    task.id AS task_id, task.title AS task_title, task.description AS task_description
             FROM agent_provenance p
             JOIN repository_change rc ON rc.id = p.repository_change_id AND rc.repo_id = $2
             LEFT JOIN spec_change sc ON sc.id = rc.spec_change_id
             LEFT JOIN agent_task task ON task.id = p.agent_task_id AND task.repo_id = rc.repo_id
             WHERE p.merge_request_id = $1 ORDER BY p.created_at DESC, p.id DESC LIMIT 1",
        )
        .bind(input.mr_id).bind(repo_id.as_uuid()).fetch_optional(&self.db_pool).await.map_err(read_error)?;
        let mut architecture = self.review_file(repo_id, &base, "ARCHITECTURE.md").await?;
        let checks = self
            .review_file(source_repo, &head, ".platform/tasks.yaml")
            .await?;
        let check_runs: Vec<(String, String, Option<String>)> = sqlx::query_as(
            "SELECT context, status, conclusion FROM mr_status_check WHERE repo_id = $1 AND sha = $2
             AND (context NOT LIKE 'ai-review/preflight/%' OR starts_with(context, $3)) ORDER BY context",
        )
        .bind(repo_id.as_uuid()).bind(&input.head_sha)
        .bind(format!("ai-review/preflight/{}/", input.id))
        .fetch_all(&self.db_pool).await.map_err(read_error)?;
        let check_runs: Vec<Value> = check_runs.into_iter().map(|(context, status, conclusion)| {
            json!({ "context": context, "status": status, "conclusion": conclusion })
        }).collect();
        let mut requirements = Value::Null;
        let mut change = Value::Null;
        let goals = if let Some((system_id, change_id)) = provenance
            .as_ref()
            .and_then(|p| p.system_id.zip(p.spec_change_id))
        {
            change = self.change_material(system_id, change_id, run_id, claims).await?;
            if change["reason"] == "acl_or_path_scope" {
                return Err(McpError::invalid_request(
                    "the review grant cannot read the linked change",
                    None,
                ));
            }
            if change["available"] != true {
                return Ok(Err(
                    "the linked change has no readable approved proposal or adoption snapshot"
                        .into(),
                ));
            }
            let change_files = change["files"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default();
            if !change_files.iter().any(|file| {
                file["path"]
                    .as_str()
                    .is_some_and(|path| path.contains("/specs/"))
                    && read_content(file).is_some()
            }) {
                return Ok(Err("the linked change has no accepted specification".into()));
            }
            if read_content(&architecture).is_none()
                && let Some(design) = change_files.iter().find(|file| {
                    file["path"]
                        .as_str()
                        .is_some_and(|path| path.ends_with("/design.md"))
                        && read_content(file).is_some()
                })
            {
                architecture = design.clone();
            }
            if read_content(&architecture).is_none() {
                return Ok(Err("the linked change has no architecture or design".into()));
            }
            let Some(goals) = change_files
                .iter()
                .find(|file| {
                    file["path"]
                        .as_str()
                        .is_some_and(|path| path.ends_with("/proposal.md"))
                })
                .and_then(read_content)
                .and_then(proposal_goals)
            else {
                return Ok(Err(
                    "the linked change has no goals in its approved proposal".into(),
                ));
            };
            goals.to_owned()
        } else {
            requirements = self
                .review_requirements(
                    repo_id,
                    &review_diff,
                    &input.description,
                    provenance.as_ref(),
                    claims,
                )
                .await?;
            let goals = self
                .review_file(repo_id, &base, "BUSINESS_GOALS.md")
                .await?;
            let goals = proposal_goals(&input.description)
                .or_else(|| read_content(&goals))
                .unwrap_or_default();
            if requirements.is_null() && goals.is_empty() {
                return Ok(Err(
                    "the ad-hoc merge request has no active requirement or recorded business goal"
                        .into(),
                ));
            }
            goals.to_owned()
        };
        Ok(Ok(json!({
            "identity": format!("review:{}", input.id),
            "source": { "repository_id": repo_id.as_uuid(), "source_sha": input.head_sha, "source_repository_id": source_repo.as_uuid(), "base_sha": input.base_sha },
            "merge_request": { "id": input.mr_id, "title": input.title, "description": input.description },
            "language": input.review_language,
            "files": files, "diff_coverage": diff_coverage, "change": change, "provenance": provenance, "architecture": architecture,
            "business_goals": goals, "active_requirements": requirements,
            "repository_checks": { "tasks": checks, "runs": check_runs, "review_coverage": input.coverage },
        })))
    }

    async fn review_file(
        &self,
        repo_id: RepoId,
        sha: &common::Oid,
        path: &str,
    ) -> Result<Value, McpError> {
        let bytes = self
            .git_backend
            .read_blob_at_path(repo_id, sha.clone(), path)
            .await
            .map_err(read_error)?;
        Ok(match bytes {
            Some(bytes) => json!({
                "path": path, "source_sha": sha.as_str(), "repository_id": repo_id.as_uuid(),
                "content": String::from_utf8_lossy(&bytes[..bytes.len().min(MAX_REVIEW_FILE_BYTES)]),
                "truncated": bytes.len() > MAX_REVIEW_FILE_BYTES,
            }),
            None => Value::Null,
        })
    }

    async fn review_requirements(
        &self,
        repo_id: RepoId,
        diff: &git::TreeDiff,
        description: &str,
        provenance: Option<&ReviewChange>,
        claims: &Claims,
    ) -> Result<Value, McpError> {
        let Some(stored) = self
            .spec
            .resolve_specs_for(repo_id)
            .await
            .map_err(read_error)?
        else {
            return Ok(Value::Null);
        };
        self.authorize_review_repo(claims, stored.source_repo_id)
            .await?;
        if let Some(system_id) = stored.system_id
            && !self
                .can_serialize_system_spec(claims, system_id, stored.source_repo_id)
                .await
        {
            return Err(McpError::invalid_request(
                "the review grant cannot read the system requirements",
                None,
            ));
        }
        let text = format!(
            "{description}\n{}",
            provenance
                .and_then(|p| p.task_description.as_deref())
                .unwrap_or_default()
        );
        let cited = crate::edit_scope::requirement_ids(&text);
        let capabilities: Vec<Value> = stored.capabilities.iter().filter_map(|capability| {
            let spec_path = format!("openspec/specs/{}/spec.md", capability.id);
            let changed_spec = diff.files.iter().any(|file| file.path == spec_path);
            let requirements: Vec<_> = capability.requirements.iter().filter(|requirement| {
                changed_spec || cited.iter().any(|id| id == requirement.id.as_str()) || requirement.text.lines()
                    .filter_map(|line| line.trim().strip_prefix("Source:").or_else(|| line.trim().strip_prefix("Источник:")))
                    .flat_map(|line| line.split(','))
                    .filter_map(|source| source.trim().strip_prefix("file:"))
                    .any(|path| diff.files.iter().any(|file| file.path == path.trim()))
            }).collect();
            (!requirements.is_empty()).then(|| json!({
                "id": capability.id, "path": spec_path, "purpose": capability.purpose, "requirements": requirements,
            }))
        }).collect();
        Ok(if capabilities.is_empty() {
            Value::Null
        } else {
            json!({
                "repository_id": stored.source_repo_id.as_uuid(), "source_sha": stored.source_sha, "capabilities": capabilities,
            })
        })
    }
}

const MAX_REVIEW_DIFF_BYTES: usize = 96 * 1024;

fn review_diff_file_is_included(
    file: &git::FileChange,
    old_path: &str,
    allowed_path_globs: &[String],
) -> bool {
    !file.is_binary
        && review_path_is_included(&file.path, allowed_path_globs)
        && review_path_is_included(old_path, allowed_path_globs)
}

fn review_path_is_included(path: &str, allowed_path_globs: &[String]) -> bool {
    const EXCLUDED_DIRECTORIES: &[&str] = &[
        "vendor", "third_party", "node_modules", "target", "dist", "build", "generated", "gen",
    ];
    const GENERATED_SUFFIXES: &[&str] = &[
        ".generated.rs", ".generated.ts", ".generated.tsx", ".pb.go", ".min.js", ".min.css", ".map",
    ];
    let mut segments = path.split('/');
    let filename = segments.next_back().unwrap_or(path);
    !git::has_binary_extension(path)
        && !segments.any(|segment| EXCLUDED_DIRECTORIES.contains(&segment))
        && !matches!(filename, "Cargo.lock" | "package-lock.json" | "yarn.lock" | "pnpm-lock.yaml")
        && !GENERATED_SUFFIXES.iter().any(|suffix| filename.ends_with(suffix))
        && allowed_path_globs.iter().any(|glob| git::glob::glob_covers_path(glob, path))
}

fn review_file_priority(path: &str) -> u8 {
    if path.split('/').any(|segment| matches!(segment, "tests" | "test" | "__tests__")) {
        1
    } else if path.ends_with(".md") || path.ends_with(".rst") {
        2
    } else {
        0
    }
}

fn read_content(file: &Value) -> Option<&str> {
    file["content"]
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

fn proposal_goals(proposal: &str) -> Option<&str> {
    let is_heading = |line: &str| {
        matches!(
            line.trim_start_matches('#').trim().to_lowercase().as_str(),
            "why"
                | "goal"
                | "goals"
                | "business goal"
                | "business goals"
                | "зачем"
                | "цель"
                | "цели"
                | "бизнес-цель"
                | "бизнес-цели"
        )
    };
    let mut start = 0;
    let mut offset = 0;
    for line in proposal.split_inclusive('\n') {
        if start > 0 && line.starts_with('#') {
            return Some(proposal[start..offset].trim()).filter(|s| !s.is_empty());
        }
        offset += line.len();
        if line.starts_with('#') && is_heading(line) {
            start = offset;
        }
    }
    Some(proposal.get(start..)?.trim()).filter(|s| start > 0 && !s.is_empty())
}

#[cfg(test)]
mod review_diff_policy_tests {
    use super::{review_diff_file_is_included, review_file_priority, review_path_is_included};
    use common::{Oid, RepoId};
    use git::{DiffBudget, FileMode, FileOp, GitBackend, GitBinaryBackend, Signature};
    use storage::LocalFilesystemRepositoryStorage;

    #[test]
    fn vendored_generated_binary_like_and_lock_paths_are_excluded() {
        let allow_all = vec!["*".to_owned()];
        for path in [
            "vendor/lib/src.rs",
            "crates/app/third_party/lib.rs",
            "web/node_modules/pkg/index.ts",
            "target/generated.rs",
            "src/client.generated.ts",
            "src/types.pb.go",
            "web/app.min.js",
            "web/app.js.map",
            "Cargo.lock",
        ] {
            assert!(!review_path_is_included(path, &allow_all), "{path} must be omitted");
        }
        assert!(review_path_is_included("crates/server/src/lib.rs", &allow_all));
        assert!(review_path_is_included("openspec/changes/example/specs/code-review/spec.md", &allow_all));
    }

    #[tokio::test]
    async fn real_git_diff_applies_path_policy_and_fallback_exclusions() {
        let root = tempfile::tempdir().unwrap();
        let backend = GitBinaryBackend::new(LocalFilesystemRepositoryStorage::new(root.path()));
        let repo_id = RepoId::generate();
        backend.create_repo(repo_id).await.unwrap();

        let base_tree = backend
            .write_tree_with_files(
                repo_id,
                Oid::new(git::EMPTY_TREE_OID.to_owned()).unwrap(),
                &[
                    FileOp::Write {
                        path: "src/service.rs".into(),
                        mode: FileMode::Regular,
                        content: b"fn before() {}\\n".to_vec(),
                    },
                    FileOp::Write {
                        path: "src/generated/client.generated.rs".into(),
                        mode: FileMode::Regular,
                        content: b"fn old_generated() {}\\n".to_vec(),
                    },
                ],
            )
            .await
            .unwrap();
        let author = Signature {
            name: "review-context-test".into(),
            email: "review-context-test@example.invalid".into(),
        };
        let base = backend
            .create_commit(repo_id, base_tree, &[], author.clone(), "base")
            .await
            .unwrap();
        let head_tree = backend
            .write_tree_with_files(
                repo_id,
                base.clone(),
                &[
                    FileOp::Write {
                        path: "src/service.rs".into(),
                        mode: FileMode::Regular,
                        content: b"fn after() {}\\n".to_vec(),
                    },
                    FileOp::Write {
                        path: "src/generated/client.generated.rs".into(),
                        mode: FileMode::Regular,
                        content: b"fn new_generated() {}\\n".to_vec(),
                    },
                    FileOp::Write {
                        path: "vendor/lib.rs".into(),
                        mode: FileMode::Regular,
                        content: b"pub fn vendored() {}\\n".to_vec(),
                    },
                    FileOp::Write {
                        path: "docs/guide.md".into(),
                        mode: FileMode::Regular,
                        content: b"documentation\\n".to_vec(),
                    },
                    FileOp::Write {
                        path: "data/payload.bin".into(),
                        mode: FileMode::Regular,
                        content: vec![0, 1, 2, 255],
                    },
                ],
            )
            .await
            .unwrap();
        let head = backend
            .create_commit(repo_id, head_tree, std::slice::from_ref(&base), author, "review changes")
            .await
            .unwrap();
        let diff = backend
            .diff_tree(repo_id, base, head, DiffBudget::new(262_144))
            .await
            .unwrap();

        let policy = vec!["src/**".to_owned()];
        let included: Vec<_> = diff
            .files
            .iter()
            .filter(|file| review_diff_file_is_included(file, &file.path, &policy))
            .map(|file| file.path.as_str())
            .collect();
        assert_eq!(included, ["src/service.rs"]);
        assert_eq!(diff.files.len() - included.len(), 4);
    }

    #[test]
    fn source_files_precede_tests_and_documentation_within_the_diff_budget() {
        assert!(review_file_priority("src/review.rs") < review_file_priority("tests/review.rs"));
        assert!(review_file_priority("tests/review.rs") < review_file_priority("README.md"));
        assert_eq!(review_file_priority("src/review.rs"), review_file_priority("src/review.ts"));
    }
}
