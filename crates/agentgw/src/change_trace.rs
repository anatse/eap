//! The trace of one System change, read once for every surface.
//!
//! The MCP tool `get_change_trace` and the REST read-model
//! `GET /systems/{id}/spec/trace` both call [`read_change_trace`]: there is
//! one reading of "requirement deltas -> repository changes -> adopted tasks
//! -> provenance", not two copies that drift (spec-reading-view 2.3, D3-A).
//! The caller has already decided the caller may read the System; what this
//! function adds is the per-repository read filter, so a repository the
//! caller cannot read never shows up in the trace.

use crate::{AgentTaskOutput, ChangeTraceArtifactOutput, ChangeTraceRepositoryOutput, GetChangeTraceOutput, SpecChangeDeltaOutput};
use auth::authz::{Action, Authorizer, Resource};
use auth::Claims;
use metadata::AgentTaskRepository;
use sqlx::PgPool;
use uuid::Uuid;

/// What the trace is read from. Borrowed, so the gateway and the server pass
/// their own handles without cloning them.
pub struct ChangeTraceSource<'a> {
    pub spec: &'a spec::SpecStore,
    pub agent_tasks: &'a dyn AgentTaskRepository,
    pub authorizer: &'a dyn Authorizer,
    pub db_pool: &'a PgPool,
}

/// `Ok(None)` when no such change exists in the System.
pub async fn read_change_trace(source: &ChangeTraceSource<'_>, claims: &Claims, system_id: Uuid, slug: &str) -> Result<Option<GetChangeTraceOutput>, common::Error> {
    let Some(change) = source.spec.get_change(system_id, slug).await? else {
        return Ok(None);
    };
    let repository_changes = source.spec.list_repository_changes(system_id, slug).await?;

    let mut repositories = Vec::new();
    for repository_change in repository_changes {
        if source.authorizer.enforce(claims, Resource::Repository(repository_change.repo_id), Action::Read).await.is_err() {
            continue;
        }
        let tasks = source
            .agent_tasks
            .list_for_repo(repository_change.repo_id, None)
            .await?
            .into_iter()
            .filter(|task| task.repository_change_id == Some(repository_change.id))
            .map(AgentTaskOutput::from)
            .collect();
        let artifacts: Vec<ChangeTraceArtifactOutput> = sqlx::query_as(
            "SELECT action, resource_ref, subject, token_kind, created_at, repository_change_id, agent_task_id, commit_sha, previous_commit_sha, merge_parent_sha, merge_request_id \
             FROM agent_provenance WHERE repository_change_id = $1 ORDER BY created_at",
        )
        .bind(repository_change.id)
        .fetch_all(source.db_pool)
        .await
        .map_err(|e| common::Error::Other(format!("failed to read agent trace artifacts: {e}")))?;
        repositories.push(ChangeTraceRepositoryOutput {
            repo_id: repository_change.repo_id.as_uuid(),
            repository_change_id: repository_change.id,
            status: repository_change.status.as_str().to_string(),
            tasks,
            artifacts,
        });
    }

    Ok(Some(GetChangeTraceOutput {
        system_id,
        slug: change.slug,
        requirements: change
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
        correction: change.correction,
        source_sha: change.created_from_sha,
        repositories,
    }))
}
