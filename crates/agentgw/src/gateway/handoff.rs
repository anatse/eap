//! What a failed attempt left behind, measured by the platform for the attempt that continues it
//! (`managed-retry-handoff` REQ-ACI-034, design D2).
//!
//! The files and the diff come from the last published checkpoint of the parent run, read back from the blob store and verified against
//! their digests, and the base they are compared with comes from git. Nothing in them is what the worker says about itself: from
//! `failure.data` only the stage, the reason and the tail of the last reply are taken, as words to quote.

use crate::*;

/// Files listed in a handoff; the rest are counted as cut.
const MAX_FILES: usize = 50;
/// Bytes of unified diff kept; the size before the cut is reported.
const MAX_DIFF_BYTES: usize = 8 * 1024;
/// Characters of the worker's last reply kept.
const MAX_REPLY_TAIL_CHARS: usize = 1_000;
/// A file larger than this is listed but not diffed: the diff would be cut to the first lines of it anyway.
const MAX_DIFFED_FILE_BYTES: u64 = 256 * 1024;

/// The longest prefix of `text` that is at most `max_bytes` and ends at a character boundary.
fn cut_at_boundary(text: &str, max_bytes: usize) -> &str {
    let mut end = max_bytes.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// The unified diff of one file against its base. `old` is `None` for a file the base does not have.
fn file_diff(path: &str, old: Option<&[u8]>, new: Option<&[u8]>) -> String {
    let (Ok(old_text), Ok(new_text)) = (std::str::from_utf8(old.unwrap_or_default()), std::str::from_utf8(new.unwrap_or_default())) else {
        return format!("Binary file {path} differs\n");
    };
    let old_name = if old.is_some() { format!("a/{path}") } else { "/dev/null".to_owned() };
    let new_name = if new.is_some() { format!("b/{path}") } else { "/dev/null".to_owned() };
    similar::TextDiff::from_lines(old_text, new_text).unified_diff().context_radius(3).header(&old_name, &new_name).to_string()
}

impl AgentGateway {
    /// The handoff of the parent run `parent`, which ended with `failure`; `None` when there is nothing to hand over. A checkpoint
    /// whose artifacts do not verify is left out (with a warning) and the words of the failure still go: the lesson does not depend
    /// on the files, and a file that fails its digest must not be quoted.
    pub(crate) async fn handoff_of(&self, parent: Uuid, failure: &metadata::AgentRunFailure) -> Result<Option<serde_json::Value>, McpError> {
        let data = &failure.data;
        let word = |key: &str| data.get(key).and_then(serde_json::Value::as_str).map(str::to_owned);
        let checkpoint = self.checkpoints.list_for_run(parent).await.map_err(Self::map_agent_run_error)?
            .into_iter()
            .filter(|checkpoint| checkpoint.state == metadata::CheckpointState::Published && checkpoint.expires_at > chrono::Utc::now())
            .max_by_key(|checkpoint| checkpoint.created_at);
        let (files, diff, files_cut) = match checkpoint {
            Some(checkpoint) => match self.checkpoint_changes(parent, checkpoint).await {
                Ok(measured) => measured,
                Err(error) => {
                    tracing::warn!(run_id = %parent, error = %error.message, "handoff: the checkpoint of the previous attempt could not be read; its files are left out");
                    (Vec::new(), String::new(), false)
                }
            },
            None => (Vec::new(), String::new(), false),
        };
        let (stage, reason, reply_tail) = (word("stage"), word("reason"), word("reply_tail"));
        if files.is_empty() && diff.is_empty() && stage.is_none() && reason.is_none() && reply_tail.is_none() {
            return Ok(None);
        }
        let mut handoff = serde_json::json!({ "stage": stage, "reason": reason, "reply_tail": reply_tail, "files": files, "diff": diff });
        // Mask the whole text before it is cut: a secret that straddled the cut would otherwise survive in two halves. The platform
        // masks with what the parent run holds, so the evidence of a run is masked the same way whoever builds the pack that quotes it.
        self.run_secret_masker.mask_for_run(parent, &mut handoff).await
            .map_err(|error| McpError::internal_error(format!("failed to mask the handoff of the previous attempt: {error}"), None))?;
        let diff = handoff["diff"].as_str().unwrap_or_default().to_owned();
        let diff_cut = diff.len() > MAX_DIFF_BYTES;
        let tail = handoff["reply_tail"].as_str().map(|tail| tail.chars().take(MAX_REPLY_TAIL_CHARS).collect::<String>());
        handoff["reply_tail"] = serde_json::json!(tail);
        handoff["diff"] = serde_json::json!(cut_at_boundary(&diff, MAX_DIFF_BYTES));
        handoff["truncated"] = serde_json::json!({ "files": files_cut, "diff": diff_cut, "original_bytes": diff_cut.then_some(diff.len()) });
        handoff["discarded"] = serde_json::json!([]);
        Ok(Some(handoff))
    }

    /// The files a checkpoint holds, their status against the base it was taken on, and the unified diff of them. The files are the
    /// artifacts of the checkpoint and nothing else.
    async fn checkpoint_changes(&self, run_id: Uuid, checkpoint: metadata::Checkpoint) -> Result<(Vec<serde_json::Value>, String, bool), McpError> {
        let repo_id = self.agent_runs.get(run_id).await.map_err(Self::map_agent_run_error)?.repo_id;
        let base = checkpoint.manifest["repository"]["source_sha"].as_str().and_then(|sha| common::Oid::new(sha.to_owned()).ok());
        let files_cut = checkpoint.artifacts.len() > MAX_FILES;
        let mut files = Vec::new();
        let mut diff = String::new();
        for artifact in checkpoint.artifacts.into_iter().take(MAX_FILES) {
            let new = if artifact.is_deleted { None } else {
                Some(storage::read_verified(&*self.blob_store, &artifact.blob_key, &artifact.sha256, artifact.size_bytes as u64, 8 * 1024 * 1024).await
                    .map_err(|error| McpError::internal_error(format!("checkpoint artifact {} failed integrity check: {error}", artifact.path), None))?)
            };
            let old = match &base {
                Some(base) => self.git_backend.read_blob_at_path(repo_id, base.clone(), &artifact.path).await
                    .map_err(|error| McpError::internal_error(format!("failed to read {} at the checkpoint base: {error}", artifact.path), None))?,
                None => None,
            };
            let status = if artifact.is_deleted { "D" } else if old.is_some() { "M" } else { "A" };
            files.push(serde_json::json!({ "path": artifact.path, "status": status, "bytes": artifact.size_bytes }));
            if artifact.size_bytes as u64 > MAX_DIFFED_FILE_BYTES || old.as_ref().is_some_and(|old| old.len() as u64 > MAX_DIFFED_FILE_BYTES) {
                diff.push_str(&format!("File {} is too large for the diff\n", artifact.path));
            } else {
                diff.push_str(&file_diff(&artifact.path, old.as_deref(), new.as_deref()));
            }
        }
        Ok((files, diff, files_cut))
    }
}
