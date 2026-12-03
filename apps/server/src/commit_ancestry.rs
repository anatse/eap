//! The server's answer to `spec::CommitAncestry` (review-approval-covers-ancestors EVR-D2, EVR-D4): "is this commit contained in that one",
//! over `GitBackend::merge_base`, the same reduction `crates/git` documents for its own ancestry checks: `merge_base(a, b) == a`.
use common::{Oid, RepoId};
use git::GitBackend;
use std::sync::Arc;

pub(crate) struct GitCommitAncestry {
    git: Arc<dyn GitBackend>,
}

impl GitCommitAncestry {
    pub(crate) fn new(git: Arc<dyn GitBackend>) -> Self {
        Self { git }
    }
}

#[async_trait::async_trait]
impl spec::CommitAncestry for GitCommitAncestry {
    /// A pair git cannot answer (a missing object, unrelated histories, a failed process) is "not an ancestor": the gate decides against
    /// the requirement and the failure is logged, not hidden (EVR-D4).
    async fn is_ancestor_or_equal(&self, repo_id: RepoId, ancestor: &str, descendant: &str) -> bool {
        if ancestor.eq_ignore_ascii_case(descendant) {
            return true;
        }
        let (Ok(ancestor_oid), Ok(descendant_oid)) = (Oid::new(ancestor), Oid::new(descendant)) else {
            tracing::warn!(%repo_id, ancestor, descendant, "commit ancestry asked about a value that is not an object id; treated as not an ancestor");
            return false;
        };
        match self.git.merge_base(repo_id, ancestor_oid, descendant_oid, None).await {
            Ok(base) => base.as_str().eq_ignore_ascii_case(ancestor),
            Err(error) => {
                tracing::warn!(%error, %repo_id, ancestor, descendant, "merge-base failed while asking about commit ancestry; treated as not an ancestor");
                false
            }
        }
    }
}
