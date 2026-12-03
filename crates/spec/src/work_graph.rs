//! The graph of a change as one compact answer (REQ-ENC-001).
//!
//! A change on several repositories is read today by one call per repository, and every call carries the full text of
//! every task. This reads the whole graph at once: one entry per package (a `tasks.md` line and the task adopted from it),
//! one entry per dependency edge, and nothing whose size depends on how long a description is. A package in a repository
//! the caller may not read is left out and counted, so the answer does not tell what the repository holds.

use crate::{parse_task_line, SpecStore};
use common::{Error, RepoId, Result};
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

/// The longest summary of a package, in characters.
pub const WORK_PACKAGE_SUMMARY_CHARS: usize = 120;

#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct WorkGraph {
    pub slug: String,
    /// The version of the graph as it is now: 1 for a change adopted before graph versions existed and for one never changed
    /// after its adoption.
    pub graph_version: i32,
    pub packages: Vec<WorkPackageNode>,
    pub edges: Vec<WorkGraphEdge>,
    /// Packages left out because their repository is not readable by the caller.
    pub hidden_packages: usize,
}

#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct WorkPackageNode {
    /// The number of the `tasks.md` line the package comes from.
    pub number: Option<String>,
    /// The adopted task; absent for a line no repository has adopted yet.
    pub task_id: Option<Uuid>,
    pub repo_id: Option<Uuid>,
    /// `repository.path` of the package's repository.
    pub repository: Option<String>,
    /// The task status, or `not_adopted` for a line without a task.
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<String>,
    /// The graph version the task was created from (a task that predates versions reads as 1); absent for a line without a task.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub graph_version: Option<i32>,
    /// The start of the line's description, at most [`WORK_PACKAGE_SUMMARY_CHARS`] characters.
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct WorkGraphEdge {
    pub blocked: Uuid,
    pub blocking: Uuid,
    pub blocked_number: Option<String>,
    pub blocking_number: Option<String>,
}

type PackageRow = (Option<String>, String, Option<Uuid>, Option<Uuid>, Option<String>, Option<String>, Option<String>, Option<i32>);

impl SpecStore {
    /// The graph of one change, or `None` when the System has no such change. `readable` holds the repositories the caller
    /// may read; packages of any other repository are counted in `hidden_packages` and left out together with their edges.
    pub async fn work_graph(&self, system_id: Uuid, slug: &str, readable: &HashSet<RepoId>) -> Result<Option<WorkGraph>> {
        let change_id: Option<Uuid> = sqlx::query_scalar("SELECT id FROM spec_change WHERE system_id = $1 AND slug = $2")
            .bind(system_id)
            .bind(slug)
            .fetch_optional(self.pool())
            .await
            .map_err(|e| Error::Other(format!("failed to read spec change {slug:?}: {e}")))?;
        let Some(change_id) = change_id else {
            return Ok(None);
        };
        // The first version is implicit: only the versions after it are rows (db/changelogs/0215).
        let graph_version: i32 = sqlx::query_scalar("SELECT COALESCE(MAX(version), 1) FROM work_graph_version WHERE spec_change_id = $1")
            .bind(change_id)
            .fetch_one(self.pool())
            .await
            .map_err(|e| Error::Other(format!("failed to read the graph version of change {slug:?}: {e}")))?;
        let rows: Vec<PackageRow> = sqlx::query_as(
            "SELECT sct.number, sct.text, t.id, t.repo_id, r.path, t.status, t.blocked_reason, t.graph_version \
             FROM spec_change c \
             JOIN spec_change_task sct ON sct.spec_change_id = c.id \
             LEFT JOIN agent_task t ON t.spec_change_task_id = sct.id \
             LEFT JOIN repository r ON r.id = t.repo_id \
             WHERE c.system_id = $1 AND c.slug = $2 \
             ORDER BY sct.position, t.created_at, t.id",
        )
        .bind(system_id)
        .bind(slug)
        .fetch_all(self.pool())
        .await
        .map_err(|e| Error::Other(format!("failed to read the packages of change {slug:?}: {e}")))?;

        let mut packages = Vec::with_capacity(rows.len());
        let mut hidden_packages = 0;
        let mut numbers: BTreeMap<Uuid, Option<String>> = BTreeMap::new();
        for (number, text, task_id, repo_id, repository, status, blocked_reason, task_graph_version) in rows {
            if let Some(repo) = repo_id
                && !readable.contains(&RepoId::new(repo))
            {
                hidden_packages += 1;
                continue;
            }
            if let Some(task_id) = task_id {
                numbers.insert(task_id, number.clone());
            }
            packages.push(WorkPackageNode {
                number,
                task_id,
                repo_id,
                repository,
                graph_version: task_id.map(|_| task_graph_version.unwrap_or(1)),
                status: status.unwrap_or_else(|| "not_adopted".to_owned()),
                blocked_reason,
                summary: summary_of(&text),
            });
        }

        let edge_rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
            "SELECT d.blocked_task_id, d.blocking_task_id FROM agent_task_dependency d \
             JOIN agent_task a ON a.id = d.blocked_task_id JOIN spec_change_task s1 ON s1.id = a.spec_change_task_id \
             JOIN agent_task b ON b.id = d.blocking_task_id JOIN spec_change_task s2 ON s2.id = b.spec_change_task_id \
             JOIN spec_change c ON c.id = s1.spec_change_id AND c.id = s2.spec_change_id \
             WHERE c.system_id = $1 AND c.slug = $2 ORDER BY d.blocked_task_id, d.blocking_task_id",
        )
        .bind(system_id)
        .bind(slug)
        .fetch_all(self.pool())
        .await
        .map_err(|e| Error::Other(format!("failed to read the dependencies of change {slug:?}: {e}")))?;
        let edges = edge_rows
            .into_iter()
            .filter(|(blocked, blocking)| numbers.contains_key(blocked) && numbers.contains_key(blocking))
            .map(|(blocked, blocking)| WorkGraphEdge { blocked, blocking, blocked_number: numbers[&blocked].clone(), blocking_number: numbers[&blocking].clone() })
            .collect();
        Ok(Some(WorkGraph { slug: slug.to_owned(), graph_version, packages, edges, hidden_packages }))
    }
}

/// The description of a line without its metadata group, cut to [`WORK_PACKAGE_SUMMARY_CHARS`] characters.
fn summary_of(text: &str) -> String {
    let description = parse_task_line(text).description;
    let mut chars = description.trim().chars();
    let head: String = chars.by_ref().take(WORK_PACKAGE_SUMMARY_CHARS).collect();
    if chars.next().is_some() { format!("{head}…") } else { head }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_description_is_cut_and_a_short_one_is_kept() {
        assert_eq!(summary_of("Build the model (Sonnet; REQ-X-001)"), "Build the model");
        let long = format!("{} (Sonnet; REQ-X-001)", "я".repeat(500));
        let cut = summary_of(&long);
        assert_eq!(cut.chars().count(), WORK_PACKAGE_SUMMARY_CHARS + 1, "the characters, not the bytes, are counted; one more for the ellipsis");
        assert!(cut.ends_with('…'));
    }
}
