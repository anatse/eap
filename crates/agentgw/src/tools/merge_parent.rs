//! `propose-onto-existing-branch` 2.1 (REQ-PEB-003): the merge commit of `propose_file_change` with `merge_parent`. The platform merges the
//! branch tip and the second parent itself (`git merge-tree`), the caller's `files` resolve exactly the conflicting paths, and the
//! commit has the two parents. `propose_file_change_impl` calls [`AgentGateway::plan_merge`] and commits the tree it returns.

use crate::*;
use std::collections::BTreeSet;

/// A refusal carries the conflict marker blocks of each text path, up to this many bytes per path and per reply. Past the limit it names the
/// path only, so a conflict in a large file is resolved by a diff of the block instead of a rewrite of the file.
const MARKER_BYTES_PER_PATH: usize = 8 * 1024;
const MARKER_BYTES_PER_REPLY: usize = 32 * 1024;
const MERGED_PATHS_CAP: usize = 200;

/// What the merge decided, before any ref moves: the second parent, the tree to commit and the paths for the reply.
pub(crate) struct MergePlan {
    pub parent: common::Oid,
    pub merge_request_id: Uuid,
    pub tree: common::Oid,
    pub resolved_paths: Vec<String>,
    pub merged_paths: Vec<String>,
    pub merged_path_count: usize,
}

/// The blocks from a marker line of `ours` to the matching marker line of `theirs`. The labels are the full oids `merge_trees` passed to
/// `git merge-tree`, so a fixture that merely contains `<<<<<<< ours` is not a marker.
fn marker_blocks(text: &str, ours: &str, theirs: &str) -> Vec<String> {
    let (open, close) = (format!("<<<<<<< {ours}"), format!(">>>>>>> {theirs}"));
    let mut blocks = Vec::new();
    let mut current: Option<String> = None;
    for line in text.split_inclusive('\n') {
        if current.is_none() && line.starts_with(&open) {
            current = Some(String::new());
        }
        if let Some(block) = current.as_mut() {
            block.push_str(line);
            if line.starts_with(&close) {
                blocks.extend(current.take());
            }
        }
    }
    blocks.extend(current);
    blocks
}

fn has_marker(text: &str, ours: &str, theirs: &str) -> bool {
    let (open, close) = (format!("<<<<<<< {ours}"), format!(">>>>>>> {theirs}"));
    text.lines().any(|line| line.starts_with(&open) || line.starts_with(&close))
}

impl AgentGateway {
    /// The text of `path` in `tree`, when it is there and is UTF-8.
    async fn text_at(&self, repo_id: RepoId, tree: &common::Oid, path: &str) -> Result<Option<String>, McpError> {
        let bytes = self
            .git_backend
            .read_blob_at_path(repo_id, tree.clone(), path)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to read {path:?} of the merge: {e}"), None))?;
        Ok(bytes.and_then(|bytes| String::from_utf8(bytes).ok()))
    }

    /// The marker blocks of the conflicting `paths` as they stand in `tree`, within the per-path and per-reply limits.
    async fn marker_data(&self, repo_id: RepoId, tree: &common::Oid, paths: &[String], ours: &str, theirs: &str) -> Result<serde_json::Value, McpError> {
        let mut budget = MARKER_BYTES_PER_REPLY;
        let mut entries = Vec::new();
        for path in paths {
            let mut blocks = Vec::new();
            if let Some(text) = self.text_at(repo_id, tree, path).await? {
                let mut path_budget = budget.min(MARKER_BYTES_PER_PATH);
                for block in marker_blocks(&text, ours, theirs) {
                    if block.len() > path_budget {
                        break;
                    }
                    path_budget -= block.len();
                    budget -= block.len();
                    blocks.push(block);
                }
            }
            entries.push(serde_json::json!({ "path": path, "marker_blocks": blocks }));
        }
        Ok(serde_json::Value::Array(entries))
    }

    /// Checks `merge_parent` against D7 and D9, merges it into `tip`, requires `files` to be exactly the conflicting paths (D6) and the result
    /// to carry no marker of this merge (D8). `own_mrs` are the caller's open merge requests of the branch.
    pub(crate) async fn plan_merge(
        &self,
        repo_id: RepoId,
        tip: &common::Oid,
        merge_parent: &str,
        own_mrs: &[MergeRequest],
        files: &[FileChangeParam],
        ops: &[git::FileOp],
    ) -> Result<MergePlan, McpError> {
        let parent = self.resolve_ref(repo_id, merge_parent).await?;

        // D7: the second parent is a commit the target of the branch's merge request already contains, so the merge brings in nothing the
        // target does not hold. A merge request from a fork is refused for good.
        let in_repo: Vec<&MergeRequest> = own_mrs.iter().filter(|mr| mr.target_repo_id == repo_id && mr.source_repo_id == repo_id).collect();
        if in_repo.is_empty() {
            return Err(McpError::invalid_request("merge_parent is refused for the branch of a merge request from a fork: the merge request must target this repository", None));
        }
        let refs = self.git_backend.list_refs(repo_id).await.map_err(|e| McpError::internal_error(format!("failed to list refs: {e}"), None))?;
        let mut merge_request_id = None;
        for mr in &in_repo {
            let Some(target) = refs.iter().find(|r| r.name == format!("refs/heads/{}", mr.target_branch)) else { continue };
            // An error here is a commit the repository does not have, or one with no history in common: not reachable either way.
            if let Ok(base) = self.git_backend.merge_base(repo_id, parent.clone(), target.target.clone(), None).await
                && base == parent
            {
                merge_request_id = Some(mr.id);
                break;
            }
        }
        let Some(merge_request_id) = merge_request_id else {
            return Err(McpError::invalid_request(
                format!("merge_parent {parent} is not in the history of the target branch of the open merge request of this branch; merge_parent takes a commit the target already contains"),
                None,
            ));
        };

        // D9: the degenerate shapes of the graph.
        let base = self
            .git_backend
            .merge_base(repo_id, tip.clone(), parent.clone(), None)
            .await
            .map_err(|_| McpError::invalid_request(format!("the branch tip {tip} and merge_parent {parent} have no common history; there is nothing to merge"), None))?;
        if base == parent {
            return Err(McpError::invalid_request(format!("the branch already contains merge_parent {parent}; a merge would change nothing"), None));
        }
        if base == *tip {
            return Err(McpError::invalid_request(format!("the branch tip {tip} is an ancestor of merge_parent {parent}: the branch has nothing the target lacks"), None));
        }

        let merged = self
            .git_backend
            .merge_trees(repo_id, base, tip.clone(), parent.clone(), git::MergeStrategy::Ort)
            .await
            .map_err(|e| McpError::internal_error(format!("failed to merge merge_parent into the branch: {e}"), None))?;

        // D6: `files` is exactly the conflicting paths. A path the merge took from merge_parent without a conflict is not for `files`: a full
        // write of it would silently undo the target's change.
        let conflicts: BTreeSet<String> = merged.conflicts.iter().cloned().collect();
        let given: BTreeSet<String> = files.iter().map(|file| file.path.clone()).collect();
        let unresolved: Vec<String> = conflicts.difference(&given).cloned().collect();
        let extra: Vec<String> = given.difference(&conflicts).cloned().collect();
        if !unresolved.is_empty() || !extra.is_empty() {
            let mut reasons = Vec::new();
            if !unresolved.is_empty() {
                reasons.push(format!("not resolved in files: {}", unresolved.join(", ")));
            }
            if !extra.is_empty() {
                reasons.push(format!("not conflicting, remove from files: {}", extra.join(", ")));
            }
            let data = serde_json::json!({
                "merge_parent": parent.to_string(),
                "unresolved": self.marker_data(repo_id, &merged.tree, &unresolved, tip.as_str(), parent.as_str()).await?,
                "extra": extra,
            });
            return Err(McpError::invalid_request(
                format!("merge_parent {parent} conflicts with the branch at {} path(s) and files must name exactly those paths; {}", conflicts.len(), reasons.join("; ")),
                Some(data),
            ));
        }

        let tree = self
            .git_backend
            .write_tree_with_files(repo_id, merged.tree, ops)
            .await
            .map_err(|e| McpError::invalid_request(format!("failed to build the resolved tree: {e}"), None))?;

        // D8: a resolution that keeps a marker of this merge is not a resolution. The labels are the two oids, so text that merely looks like
        // a marker passes.
        let mut left = Vec::new();
        for path in &conflicts {
            if self.text_at(repo_id, &tree, path).await?.is_some_and(|text| has_marker(&text, tip.as_str(), parent.as_str())) {
                left.push(path.clone());
            }
        }
        if !left.is_empty() {
            let data = serde_json::json!({
                "merge_parent": parent.to_string(),
                "unresolved": self.marker_data(repo_id, &tree, &left, tip.as_str(), parent.as_str()).await?,
            });
            return Err(McpError::invalid_request(format!("the resolution of {} still holds merge markers of this merge", left.join(", ")), Some(data)));
        }

        let brought: Vec<String> = self
            .git_backend
            .diff_tree_paths(repo_id, tip.clone(), tree.clone())
            .await
            .map_err(|e| McpError::internal_error(format!("failed to list the merged paths: {e}"), None))?
            .into_iter()
            .map(|change| change.path)
            .filter(|path| !given.contains(path))
            .collect();
        let merged_path_count = brought.len();
        Ok(MergePlan {
            parent,
            merge_request_id,
            tree,
            resolved_paths: files.iter().map(|file| file.path.clone()).collect(),
            merged_paths: brought.into_iter().take(MERGED_PATHS_CAP).collect(),
            merged_path_count,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OURS: &str = "1111111111111111111111111111111111111111";
    const THEIRS: &str = "2222222222222222222222222222222222222222";

    #[test]
    fn a_marker_is_a_line_with_the_oid_label_not_a_line_that_looks_like_one() {
        let conflicted = format!("a\n<<<<<<< {OURS}\nmine\n=======\ntheirs\n>>>>>>> {THEIRS}\nb\n");
        assert!(has_marker(&conflicted, OURS, THEIRS));
        assert_eq!(marker_blocks(&conflicted, OURS, THEIRS), vec![format!("<<<<<<< {OURS}\nmine\n=======\ntheirs\n>>>>>>> {THEIRS}\n")]);
        let fixture = "<<<<<<< ours\n=======\n>>>>>>> theirs\n";
        assert!(!has_marker(fixture, OURS, THEIRS));
        assert!(marker_blocks(fixture, OURS, THEIRS).is_empty());
    }
}
