//! The reference merge request of a context A/B sample run (context-ab-eval 2.2, REQ-CAB-002).
//!
//! A sample task is a closed task from history, so the index already holds the merge request that solved it, its commits
//! and the files it added. A run flagged with that merge request (`agent_run.reference_merge_request_id`) must not be shown
//! them by the compiled pack. The exclusion is decided by the SOURCE of an item (merge request id, commit sha, path), never
//! by its title or text (REQ-CAB-002).

use std::collections::HashSet;

use sqlx::PgPool;
use uuid::Uuid;

use crate::knowledge_store::KnowledgeHit;

/// What the reference merge request put in the repository.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReferenceSources {
    /// The merge request itself.
    pub merge_request_id: Uuid,
    /// Every commit of the merge request: the commits of its branch and the merge commit.
    pub commits: HashSet<String>,
    /// Paths that did not exist at the base of the merge request: added, or the new name of a rename or copy. A path that
    /// existed before the merge request stays visible, as it was before the task began.
    pub new_paths: HashSet<String>,
}

impl ReferenceSources {
    /// True when `hit` comes from the reference merge request.
    pub fn excludes(&self, hit: &KnowledgeHit) -> bool {
        match hit {
            KnowledgeHit::Commit(commit) => self.commits.contains(&commit.sha),
            KnowledgeHit::File(file) => self.new_paths.contains(&file.path),
            KnowledgeHit::Code(code) => self.new_paths.contains(&code.path),
            KnowledgeHit::MergeRequest(mr) => mr.mr_id == self.merge_request_id,
            KnowledgeHit::Decision(decision) => {
                decision.mr_id == Some(self.merge_request_id) || decision.commit_sha.as_ref().is_some_and(|sha| self.commits.contains(sha))
            }
            // Requirements and architecture elements are projections of the specification, not items of the merge request.
            KnowledgeHit::Specification(_) | KnowledgeHit::Architecture(_) => false,
        }
    }
}

/// Why a merge request cannot be the reference of a run.
pub fn reference_error(reason: &str) -> String {
    format!("reference_merge_request_id: {reason}")
}

/// The merge request must be merged, and merged into the repository of the run: only then are its base and its commits known.
pub async fn check_reference_merge_request(pool: &PgPool, repo_id: Uuid, merge_request_id: Uuid) -> Result<(), String> {
    let row: Option<(Uuid, String, Option<String>)> = sqlx::query_as("SELECT target_repo_id, status, merge_commit_oid FROM merge_request WHERE id = $1")
        .bind(merge_request_id).fetch_optional(pool).await.map_err(|e| format!("failed to read the reference merge request: {e}"))?;
    match row {
        None => Err(reference_error("no such merge request")),
        Some((target, _, _)) if target != repo_id => Err(reference_error("the merge request is not in the repository of the run")),
        Some((_, status, merge_commit)) if status != "merged" || merge_commit.is_none() => Err(reference_error("the merge request is not merged")),
        Some(_) => Ok(()),
    }
}

/// Pins the reference on a run that exists.
pub async fn pin_reference_merge_request(pool: &PgPool, run_id: Uuid, merge_request_id: Uuid) -> Result<(), String> {
    sqlx::query("UPDATE agent_run SET reference_merge_request_id = $1 WHERE id = $2")
        .bind(merge_request_id).bind(run_id).execute(pool).await
        .map(|_| ()).map_err(|e| format!("failed to pin the reference merge request on the run: {e}"))
}
