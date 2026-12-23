//! REST surface for immutable Agent Run checkpoints (agent-work-continuity 2.1).
//!
//! The database row is published only after every non-deleted artifact has
//! been written to the configured BlobStore and its size has been checked.
//! Object keys are generated from the checkpoint UUID and digest; user paths
//! never become storage paths.

use crate::{authn, events, outbox, state::AppState};
use auth::authz::{Action, Resource};
use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use base64::Engine;
use bytes::Bytes;
use common::{Error, Oid, RepoId};
use futures::stream;
use git::{FileMode, FileOp};
use metadata::{Checkpoint, CheckpointArtifact, CheckpointState, NewCheckpoint};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, time::Duration};
use uuid::Uuid;

/// Operator-tunable bounds of a checkpoint and its continuation pack. The
/// defaults are the values these limits had when they were constants; the
/// server config (`APP_CHECKPOINT_*`) overrides them without a rebuild.
#[derive(Clone, Debug)]
pub struct CheckpointLimits {
    /// `APP_CHECKPOINT_MAX_ARTIFACTS` — artifacts in one checkpoint. Default 256.
    pub max_artifacts: usize,
    /// `APP_CHECKPOINT_MAX_ARTIFACT_BYTES` — bytes of one artifact. Default
    /// 8388608 (8 MiB).
    pub max_artifact_bytes: u64,
    /// `APP_CHECKPOINT_MAX_TOTAL_BYTES` — bytes of all artifacts in one
    /// checkpoint. Default 67108864 (64 MiB).
    pub max_checkpoint_bytes: u64,
    /// `APP_CHECKPOINT_DOWNLOAD_URL_TTL_SECONDS` — lifetime of an artifact
    /// download URL. Default 900 (15 minutes).
    pub download_url_ttl: Duration,
    /// `APP_CHECKPOINT_RETENTION_DAYS` — how long a checkpoint stays
    /// recoverable. Default 30.
    pub retention_days: i64,
    /// `APP_CONTINUATION_PACK_MAX_BYTES` — size cap of the continuation
    /// context pack. Default 32768 (32 KiB).
    pub max_continuation_pack_bytes: usize,
}

impl Default for CheckpointLimits {
    fn default() -> Self {
        Self {
            max_artifacts: 256,
            max_artifact_bytes: 8 * 1024 * 1024,
            max_checkpoint_bytes: 64 * 1024 * 1024,
            download_url_ttl: Duration::from_secs(15 * 60),
            retention_days: 30,
            max_continuation_pack_bytes: 32 * 1024,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct CreateCheckpointRequest {
    pub task_id: Uuid,
    #[serde(default)]
    pub workspace_id: Option<Uuid>,
    #[serde(default)]
    pub context_pack_id: Option<Uuid>,
    pub schema_version: i32,
    pub manifest: serde_json::Value,
    #[serde(default)]
    pub artifacts: Vec<ArtifactRequest>,
}

#[derive(Debug, Deserialize)]
pub struct ArtifactRequest {
    pub path: String,
    #[serde(default)]
    pub content_base64: Option<String>,
    #[serde(default = "default_file_mode")]
    pub file_mode: i32,
    #[serde(default)]
    pub is_deleted: bool,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub content_type: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct CheckpointResponse {
    pub id: Uuid,
    pub run_id: Uuid,
    pub task_id: Uuid,
    pub workspace_id: Option<Uuid>,
    pub context_pack_id: Option<Uuid>,
    pub schema_version: i32,
    pub state: &'static str,
    pub manifest: serde_json::Value,
    pub manifest_hash: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub expires_at: chrono::DateTime<chrono::Utc>,
    pub artifacts: Vec<ArtifactResponse>,
}

#[derive(Debug, Serialize)]
pub struct ArtifactResponse {
    pub path: String,
    pub sha256: String,
    pub size_bytes: i64,
    pub file_mode: i32,
    pub is_deleted: bool,
    pub required: bool,
    pub content_type: Option<String>,
    pub download_url: Option<String>,
    pub integrity: &'static str,
}

fn default_file_mode() -> i32 {
    0o100644
}

fn digest_hex(digest: impl AsRef<[u8]>) -> String {
    digest
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn error_response(error: Error) -> Response {
    match error {
        Error::NotFound(message) => (StatusCode::NOT_FOUND, message).into_response(),
        Error::InvalidInput(message) => (StatusCode::BAD_REQUEST, message).into_response(),
        Error::Conflict(message) => (StatusCode::CONFLICT, message).into_response(),
        Error::Forbidden(_) => (StatusCode::FORBIDDEN, "not allowed").into_response(),
        other => {
            tracing::error!(error = %other, "checkpoint API request failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal error").into_response()
        }
    }
}

#[allow(clippy::result_large_err)]
async fn authorize(
    state: &AppState,
    headers: &HeaderMap,
    repo_id: RepoId,
    action: Action,
) -> Result<auth::Claims, Response> {
    let claims = authn::authenticate(state, headers).await?;
    state
        .authorizer
        .enforce(&claims, Resource::Repository(repo_id), action)
        .await
        .map_err(authn::forbidden)?;
    Ok(claims)
}

async fn owned_run(
    state: &AppState,
    repo_id: RepoId,
    run_id: Uuid,
    subject: Option<&str>,
) -> Result<metadata::AgentRun, Error> {
    let run = state.agent_runs.get(run_id).await?;
    if run.repo_id != repo_id {
        return Err(Error::NotFound(format!("agent run {run_id}")));
    }
    if let Some(subject) = subject
        && run.subject != subject
    {
        return Err(Error::Forbidden(
            "agent run belongs to another subject".to_string(),
        ));
    }
    Ok(run)
}

fn validate_path(path: &str) -> Result<(), Error> {
    if path.is_empty()
        || path.starts_with('/')
        || path.contains('\\')
        || path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(Error::InvalidInput(format!(
            "invalid checkpoint artifact path: {path}"
        )));
    }
    Ok(())
}

fn state_name(state: &CheckpointState) -> &'static str {
    match state {
        CheckpointState::Pending => "PENDING",
        CheckpointState::Published => "PUBLISHED",
        CheckpointState::Corrupt => "CORRUPT",
        CheckpointState::Expired => "EXPIRED",
    }
}

async fn response(state: &AppState, checkpoint: Checkpoint) -> Result<CheckpointResponse, Error> {
    let mut artifacts = Vec::with_capacity(checkpoint.artifacts.len());
    for artifact in checkpoint.artifacts {
        let (download_url, integrity) = if artifact.is_deleted {
            (None, "not_applicable")
        } else if checkpoint.expires_at <= chrono::Utc::now() {
            (None, "expired")
        } else {
            storage::read_verified(&*state.blob_store, &artifact.blob_key, &artifact.sha256, artifact.size_bytes as u64, state.checkpoint_limits.max_artifact_bytes)
                .await
                .map_err(|error| Error::Conflict(format!("checkpoint artifact {} failed integrity check: {error}", artifact.path)))?;
            let download_url = state
                .blob_store
                .presign_get(&artifact.blob_key, state.checkpoint_limits.download_url_ttl)
                .await
                .ok()
                .map(|url| url.to_string());
            (download_url, "verified")
        };
        artifacts.push(ArtifactResponse {
            path: artifact.path,
            sha256: artifact.sha256,
            size_bytes: artifact.size_bytes,
            file_mode: artifact.file_mode,
            is_deleted: artifact.is_deleted,
            required: artifact.required,
            content_type: artifact.content_type,
            download_url,
            integrity,
        });
    }
    Ok(CheckpointResponse {
        id: checkpoint.id,
        run_id: checkpoint.run_id,
        task_id: checkpoint.task_id,
        workspace_id: checkpoint.workspace_id,
        context_pack_id: checkpoint.context_pack_id,
        schema_version: checkpoint.schema_version,
        state: state_name(&checkpoint.state),
        manifest: checkpoint.manifest,
        manifest_hash: checkpoint.manifest_hash,
        created_at: checkpoint.created_at,
        expires_at: checkpoint.expires_at,
        artifacts,
    })
}

fn continuation_pack_hash(manifest: &serde_json::Value, max_bytes: usize) -> Result<String, Error> {
    let bytes = metadata::canonical_json_bytes(manifest);
    if bytes.len() > max_bytes {
        return Err(Error::Conflict("continuation context pack exceeds its bounded size".to_string()));
    }
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    Ok(digest_hex(hasher.finalize()))
}

pub async fn create_checkpoint(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((repo, run_id)): Path<(Uuid, Uuid)>,
    Json(request): Json<CreateCheckpointRequest>,
) -> Response {
    let repo_id = RepoId::new(repo);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await {
        Ok(claims) => claims,
        Err(response) => return response,
    };
    let run = match owned_run(&state, repo_id, run_id, Some(&claims.subject)).await {
        Ok(run) => run,
        Err(error) => return error_response(error),
    };
    if let Some(bound_run_id) = claims.agent_scope.agent_run_id
        && bound_run_id != run_id
    {
        return error_response(Error::Forbidden("credential is bound to another Agent Run".to_string()));
    }
    if claims.agent_scope.agent_run_id == Some(run_id)
        && matches!(sqlx::query_scalar::<_, bool>("SELECT active FROM agent_run_fence WHERE run_id = $1").bind(run_id).fetch_optional(&state.db_pool).await, Ok(Some(false)))
    {
        return error_response(Error::Conflict("Agent Run ownership epoch has been fenced off".to_string()));
    }
    if run.agent_task_id != Some(request.task_id) {
        return error_response(Error::InvalidInput(
            "checkpoint task_id must match the Agent Run task".to_string(),
        ));
    }
    if request.artifacts.len() > state.checkpoint_limits.max_artifacts {
        return error_response(Error::InvalidInput(format!(
            "checkpoint has more than {} artifacts",
            state.checkpoint_limits.max_artifacts
        )));
    }
    let checkpoint_id = Uuid::new_v4();
    let mut artifacts = Vec::with_capacity(request.artifacts.len());
    let mut uploaded: Vec<String> = Vec::new();
    let mut paths = HashSet::with_capacity(request.artifacts.len());
    let mut total_bytes = 0_usize;
    for item in request.artifacts {
        if let Err(error) = validate_path(&item.path) {
            return error_response(error);
        }
        if !paths.insert(item.path.clone()) {
            return error_response(Error::InvalidInput(format!("duplicate checkpoint artifact path: {}", item.path)));
        }
        let bytes = if item.is_deleted {
            Vec::new()
        } else {
            let Some(encoded) = item.content_base64 else {
                return error_response(Error::InvalidInput(format!(
                    "artifact {} has no content",
                    item.path
                )));
            };
            match base64::engine::general_purpose::STANDARD.decode(encoded) {
                Ok(bytes) if (bytes.len() as u64) <= state.checkpoint_limits.max_artifact_bytes => bytes,
                Ok(_) => {
                    return error_response(Error::InvalidInput(format!(
                        "artifact {} exceeds the size limit",
                        item.path
                    )));
                }
                Err(_) => {
                    return error_response(Error::InvalidInput(format!(
                        "artifact {} has invalid base64",
                        item.path
                    )));
                }
            }
        };
        let artifact_size = bytes.len() as u64;
        total_bytes = total_bytes.saturating_add(artifact_size as usize);
        if (total_bytes as u64) > state.checkpoint_limits.max_checkpoint_bytes {
            for key in uploaded { let _ = state.blob_store.delete(&key).await; }
            return error_response(Error::InvalidInput(format!("checkpoint exceeds the total size limit of {} bytes", state.checkpoint_limits.max_checkpoint_bytes)));
        }
        let digest = digest_hex(Sha256::digest(&bytes));
        let blob_key = format!("agent-checkpoints/{checkpoint_id}/{digest}");
        if !item.is_deleted {
            let stream = Box::pin(stream::once(async move {
                Ok::<Bytes, std::io::Error>(Bytes::from(bytes))
            })) as storage::ByteStream;
            if let Err(error) = state.blob_store.put_stream(&blob_key, stream).await {
                for key in uploaded {
                    let _ = state.blob_store.delete(&key).await;
                }
                return error_response(error);
            }
            match state.blob_store.stat(&blob_key).await {
                Ok(meta) if meta.size == artifact_size => {}
                Ok(_) => {
                    let _ = state.blob_store.delete(&blob_key).await;
                    for key in uploaded {
                        let _ = state.blob_store.delete(&key).await;
                    }
                    return error_response(Error::Conflict(
                        "checkpoint artifact size changed during upload".to_string(),
                    ));
                }
                Err(error) => {
                    let _ = state.blob_store.delete(&blob_key).await;
                    for key in uploaded {
                        let _ = state.blob_store.delete(&key).await;
                    }
                    return error_response(error);
                }
            }
            uploaded.push(blob_key.clone());
        }
        artifacts.push(CheckpointArtifact {
            path: item.path,
            blob_key,
            sha256: digest,
            size_bytes: artifact_size as i64,
            file_mode: item.file_mode,
            is_deleted: item.is_deleted,
            required: item.required,
            content_type: item.content_type,
        });
    }
    // Size is filled from the object store below; this keeps the metadata row
    // authoritative even when a backend applies content transformations.
    for artifact in &mut artifacts {
        if !artifact.is_deleted {
            artifact.size_bytes = match state.blob_store.stat(&artifact.blob_key).await {
                Ok(meta) => meta.size as i64,
                Err(error) => return error_response(error),
            };
        }
    }
    let manifest_bytes = metadata::canonical_json_bytes(&request.manifest);
    let manifest_hash = digest_hex(Sha256::digest(manifest_bytes));
    let checkpoint = match state
        .checkpoints
        .create(NewCheckpoint {
            id: checkpoint_id,
            run_id,
            task_id: request.task_id,
            workspace_id: request.workspace_id,
            context_pack_id: request.context_pack_id,
            schema_version: request.schema_version,
            state: CheckpointState::Published,
            manifest: request.manifest,
            manifest_hash,
            expires_at: chrono::Utc::now() + chrono::Duration::days(state.checkpoint_limits.retention_days),
            artifacts,
        })
        .await
    {
        Ok(checkpoint) => checkpoint,
        Err(error) => {
            for key in uploaded {
                let _ = state.blob_store.delete(&key).await;
            }
            return error_response(error);
        }
    };
    match response(&state, checkpoint).await {
        Ok(body) => (StatusCode::CREATED, Json(body)).into_response(),
        Err(error) => error_response(error),
    }
}

pub async fn get_checkpoint(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((repo, run_id, checkpoint_id)): Path<(Uuid, Uuid, Uuid)>,
) -> Response {
    let repo_id = RepoId::new(repo);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    if let Err(error) = owned_run(&state, repo_id, run_id, None).await {
        return error_response(error);
    }
    match state.checkpoints.get(checkpoint_id).await {
        Ok(checkpoint) if checkpoint.run_id == run_id => match response(&state, checkpoint).await {
            Ok(body) => Json(body).into_response(),
            Err(error) => error_response(error),
        },
        Ok(_) => error_response(Error::NotFound(format!("checkpoint {checkpoint_id}"))),
        Err(error) => error_response(error),
    }
}

pub async fn list_checkpoints(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((repo, run_id)): Path<(Uuid, Uuid)>,
) -> Response {
    let repo_id = RepoId::new(repo);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Read).await {
        return response;
    }
    if let Err(error) = owned_run(&state, repo_id, run_id, None).await {
        return error_response(error);
    }
    match state.checkpoints.list_for_run(run_id).await {
        Ok(checkpoints) => {
            let mut body = Vec::with_capacity(checkpoints.len());
            for checkpoint in checkpoints {
                match response(&state, checkpoint).await {
                    Ok(checkpoint) => body.push(checkpoint),
                    Err(error) => return error_response(error),
                }
            }
            Json(body).into_response()
        }
        Err(error) => error_response(error),
    }
}

/// Atomically transfers an open task to a new run after verifying the whole
/// checkpoint. The old run's grant is revoked only after the transaction has
/// committed; a failed transfer therefore leaves the task and old owner
/// unchanged.
pub async fn resume_checkpoint(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((repo, old_run_id, checkpoint_id)): Path<(Uuid, Uuid, Uuid)>,
) -> Response {
    let repo_id = RepoId::new(repo);
    let claims = match authorize(&state, &headers, repo_id, Action::Write).await { Ok(claims) => claims, Err(response) => return response };
    let organization_id = match repository_organization(&state, repo_id).await { Ok(organization_id) => organization_id, Err(error) => return error_response(error) };
    let old_run = match owned_run(&state, repo_id, old_run_id, None).await { Ok(run) => run, Err(error) => return error_response(error) };
    match sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT 1 FROM pslc_workflow_attempt WHERE agent_run_id = $1)")
        .bind(old_run_id).fetch_one(&state.db_pool).await
    {
        Ok(false) => {}
        Ok(true) => return error_response(Error::Conflict("PSLC continuations require a reserved workflow attempt".into())),
        Err(error) => return error_response(Error::Other(error.to_string())),
    }
    let Some(repository_change_id) = old_run.repository_change_id else {
        return error_response(Error::Conflict("checkpoint run has no repository_change_id for a traceable continuation".to_string()));
    };
    let checkpoint = match state.checkpoints.get(checkpoint_id).await { Ok(checkpoint) => checkpoint, Err(error) => return error_response(error) };
    if checkpoint.run_id != old_run_id { return error_response(Error::InvalidInput("checkpoint does not belong to the requested Agent Run".to_string())); }
    if checkpoint.expires_at <= chrono::Utc::now() { return error_response(Error::Conflict("checkpoint retention period has expired".to_string())); }
    let task_prompt = match checkpoint.manifest.get("task_prompt").and_then(serde_json::Value::as_str).filter(|value| !value.trim().is_empty()) {
        Some(task_prompt) => task_prompt.to_owned(),
        None => return error_response(Error::Conflict("checkpoint has no task_prompt for a cold continuation".to_string())),
    };
    for artifact in &checkpoint.artifacts {
        if !valid_path_for_resume(&artifact.path) { return error_response(Error::InvalidInput(format!("checkpoint contains an unsafe path: {}", artifact.path))); }
        if !artifact.is_deleted
            && let Err(error) = storage::read_verified(&*state.blob_store, &artifact.blob_key, &artifact.sha256, artifact.size_bytes as u64, state.checkpoint_limits.max_artifact_bytes).await
        {
            return error_response(Error::Conflict(format!("checkpoint is not recoverable: {error}")));
        }
    }
    let base_sha = checkpoint
        .manifest
        .pointer("/repository/source_sha")
        .and_then(serde_json::Value::as_str)
        .or_else(|| checkpoint.manifest.get("source_sha").and_then(serde_json::Value::as_str))
        .map(str::to_owned);
    let base_sha = match base_sha {
        Some(base_sha) => base_sha,
        None => {
            let Some(head_branch) = state.git_backend.resolve_head(repo_id).await.ok().flatten() else {
                return error_response(Error::Conflict("checkpoint has no repository source_sha and repository HEAD is unavailable".to_string()));
            };
            let refs = match state.git_backend.list_refs(repo_id).await {
                Ok(refs) => refs,
                Err(error) => return error_response(Error::Other(format!("failed to inspect repository refs: {error}"))),
            };
            match refs.iter().find(|reference| reference.name == format!("refs/heads/{head_branch}")) {
                Some(reference) => reference.target.to_string(),
                None => return error_response(Error::Conflict("checkpoint source branch no longer exists".to_string())),
            }
        }
    };
    let base_oid = match Oid::new(base_sha.clone()) {
        Ok(oid) => oid,
        Err(_) => return error_response(Error::InvalidInput("checkpoint repository source_sha is not a valid commit SHA".to_string())),
    };
    let mut operations = Vec::with_capacity(checkpoint.artifacts.len());
    for artifact in &checkpoint.artifacts {
        if artifact.is_deleted {
            operations.push(FileOp::Delete { path: artifact.path.clone() });
            continue;
        }
        let content = match storage::read_verified(&*state.blob_store, &artifact.blob_key, &artifact.sha256, artifact.size_bytes as u64, state.checkpoint_limits.max_artifact_bytes).await {
            Ok(content) => content,
            Err(error) => return error_response(Error::Conflict(format!("checkpoint is not recoverable: {error}"))),
        };
        let mode = match artifact.file_mode {
            0o100755 => FileMode::Executable,
            0o120000 => FileMode::Symlink,
            _ => FileMode::Regular,
        };
        operations.push(FileOp::Write { path: artifact.path.clone(), mode, content: content.to_vec() });
    }
    let restored_tree = match state.git_backend.write_tree_with_files(repo_id, base_oid.clone(), &operations).await {
        Ok(tree) => tree,
        Err(error) => return error_response(Error::Conflict(format!("checkpoint cannot be applied to repository source: {error}"))),
    };
    let restored_commit = match state.git_backend.create_commit(
        repo_id,
        restored_tree,
        std::slice::from_ref(&base_oid),
        git::Signature { name: "agent-continuation".to_string(), email: "agent-continuation@localhost".to_string() },
        &format!("Restore checkpoint {checkpoint_id}"),
    ).await {
        Ok(commit) => commit,
        Err(error) => return error_response(Error::Other(format!("failed to create restored workspace commit: {error}"))),
    };
    let task_id = checkpoint.task_id;
    // Found live proving REQ-AWC-010 end to end: a task a crashed run was
    // actively holding stays `in_progress` under that dead run's own
    // subject -- nothing reverts it to `open` on its own (no liveness
    // detector exists for that yet). Requiring `status = 'open'` below
    // meant resume_checkpoint could recover the checkpoint's *files* but
    // could never reclaim the *task* itself without a human first calling
    // `release_task` -- defeating REQ-AWC-002's "atomic ownership
    // transfer, not a pair of release/claim calls" for exactly the crash
    // case this endpoint exists for. Reclaiming from `in_progress` too is
    // safe here specifically because `task_id` is always the checkpoint's
    // own `task_id`, already checked against the *old* run's
    // `agent_task_id` at `create_checkpoint` time -- this can only ever
    // be the run being recovered's own task, never another run's.
    let new_run_id = Uuid::new_v4();
    let restore_branch = format!("agent/continuation/{new_run_id}");
    let restore_ref = format!("refs/heads/{restore_branch}");
    let grant = match auth::pat::create_agent_scoped(
        &state.db_pool,
        &claims.subject,
        &format!("continuation-{new_run_id}"),
        Some(chrono::Utc::now() + chrono::Duration::seconds(state.agent_run_grant_ttl_seconds)),
        agentgw::pilot_continuation_scope(repo_id, &claims.agent_scope),
    ).await {
        Ok(grant) => grant,
        Err(error) => return error_response(error),
    };
    let mut tx = match state.db_pool.begin().await { Ok(tx) => tx, Err(error) => { let _ = auth::pat::revoke(&state.db_pool, grant.id, &claims.subject).await; return error_response(Error::Other(error.to_string())); } };
    // Serializes concurrent resumes of one task: without it, two racers both
    // compute the same `max(epoch) + 1` below and the loser hit
    // `agent_run_fence_task_id_epoch_key` (a 500) instead of losing the
    // `ON CONFLICT (run_id)` check with a 409.
    if let Err(error) = sqlx::query("SELECT id FROM agent_task WHERE id = $1 FOR UPDATE").bind(task_id).fetch_optional(&mut *tx).await {
        let _ = tx.rollback().await; let _ = auth::pat::revoke(&state.db_pool, grant.id, &claims.subject).await; return error_response(Error::Other(error.to_string()));
    }
    // Ordered before the task claim below, and its own row count is the
    // exclusivity gate for *this* checkpoint/old-run pair -- not the task
    // claim. `status IN ('open', 'in_progress')` alone can't tell two
    // concurrent resumes of the *same* checkpoint apart from a legitimate
    // crash-reclaim: once the first resume flips the task to
    // `in_progress`, it still matches that same `IN (...)` for a second,
    // racing resume (found live: this file's own
    // `checkpoint_http_route_enforces_real_acl_and_rejects_traversal`
    // test, "a second continuation must not create a second owner",
    // caught it -- 201/201 instead of 201/409). `ON CONFLICT (run_id) DO
    // NOTHING` makes this insert itself the atomic single-winner check:
    // the first resume to reach it is the only one whose row is ever
    // inserted, and every later one for the same `old_run_id` gets 0 rows
    // affected, regardless of the task's own status.
    let fence_inserted = sqlx::query("INSERT INTO agent_run_fence (run_id, task_id, epoch, active) VALUES ($1, $2, COALESCE((SELECT max(epoch) + 1 FROM agent_run_fence WHERE task_id = $2), 1), false) ON CONFLICT (run_id) DO NOTHING")
        .bind(old_run_id)
        .bind(task_id)
        .execute(&mut *tx)
        .await;
    match fence_inserted {
        Ok(result) if result.rows_affected() == 1 => {}
        Ok(_) => {
            let _ = tx.rollback().await;
            let _ = auth::pat::revoke(&state.db_pool, grant.id, &claims.subject).await;
            // A managed recovery can arrive after an operator already resumed
            // this checkpoint through the external resume route. The first
            // resume has already created the continuation and revoked the old
            // run's grant, so the controller must be given that continuation
            // (with a fresh grant) instead of a bare conflict; otherwise the
            // recovery event ends with an orphan run and no Kubernetes Job.
            match existing_continuation_payload(&state, repo_id, old_run_id, task_id, checkpoint_id, &checkpoint, &claims).await {
                Ok(Some(payload)) => return (StatusCode::CONFLICT, Json(payload)).into_response(),
                Ok(None) => {}
                Err(error) => return error_response(error),
            }
            return error_response(Error::Conflict("this checkpoint has already been resumed by another continuation".to_string()));
        }
        Err(error) => { let _ = tx.rollback().await; let _ = auth::pat::revoke(&state.db_pool, grant.id, &claims.subject).await; return error_response(Error::Other(error.to_string())); }
    }
    let task_updated = sqlx::query("UPDATE agent_task SET status = 'in_progress', claimed_by = $2, claimed_at = now(), updated_at = now() WHERE id = $1 AND repo_id = $3 AND status IN ('open', 'in_progress') AND NOT EXISTS (SELECT 1 FROM agent_task_dependency d JOIN agent_task blocker ON blocker.id = d.blocking_task_id WHERE d.blocked_task_id = agent_task.id AND blocker.status NOT IN ('done'))")
        .bind(task_id).bind(&claims.subject).bind(repo_id.as_uuid()).execute(&mut *tx).await;
    match task_updated {
        Ok(result) if result.rows_affected() == 1 => {},
        Ok(_) => { let _ = tx.rollback().await; let _ = auth::pat::revoke(&state.db_pool, grant.id, &claims.subject).await; return error_response(Error::Conflict("task is no longer available for continuation".to_string())); }
        Err(error) => { let _ = tx.rollback().await; let _ = auth::pat::revoke(&state.db_pool, grant.id, &claims.subject).await; return error_response(Error::Other(error.to_string())); }
    }
    let next_epoch: i64 = match sqlx::query_scalar("SELECT COALESCE(max(epoch), 0) + 1 FROM agent_run_fence WHERE task_id = $1")
        .bind(task_id)
        .fetch_one(&mut *tx)
        .await
    {
        Ok(epoch) => epoch,
        Err(error) => { let _ = tx.rollback().await; let _ = auth::pat::revoke(&state.db_pool, grant.id, &claims.subject).await; return error_response(Error::Other(error.to_string())); }
    };
    if let Err(error) = sqlx::query("UPDATE agent_run_fence SET active = false WHERE task_id = $1")
        .bind(task_id)
        .execute(&mut *tx)
        .await
    { let _ = tx.rollback().await; let _ = auth::pat::revoke(&state.db_pool, grant.id, &claims.subject).await; return error_response(Error::Other(error.to_string())); }
    // The continuation is the same task under the same pinned model binding:
    // inheriting it keeps the worker's gateway URL and mode, whereas the column
    // defaults (shadow, no deployment) make the controller refuse the Job.
    let inserted = sqlx::query("INSERT INTO agent_run (id, repo_id, system_id, spec_change_id, agent_task_id, repository_change_id, parent_run_id, subject, token_kind, harness, provider, model_id, profile_id, profile_version, gateway_mode, deployment_catalog_entity_id) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'agent', 'continuation', $9, $10, $11, $12, $13, $14)")
        .bind(new_run_id).bind(repo_id.as_uuid()).bind(old_run.system_id).bind(old_run.spec_change_id).bind(task_id).bind(repository_change_id).bind(old_run_id).bind(&claims.subject).bind(&old_run.provider).bind(&old_run.model_id).bind(&old_run.profile_id).bind(old_run.profile_version).bind(&old_run.gateway_mode).bind(old_run.deployment_catalog_entity_id).execute(&mut *tx).await;
    if let Err(error) = inserted { let _ = tx.rollback().await; let _ = auth::pat::revoke(&state.db_pool, grant.id, &claims.subject).await; return error_response(Error::Other(error.to_string())); }
    // REQ-ECI-004 / REQ-MAR-021: the continuation keeps the exact execution
    // configuration of the run it resumes -- deployment slug and version,
    // credential binding, context mode and advisor pins -- instead of leaving
    // them NULL for the new run to resolve from a newer catalog version.
    if let Err(error) = sqlx::query(
        "UPDATE agent_run SET deployment_id = old.deployment_id, deployment_version = old.deployment_version, \
                model_secret_store = old.model_secret_store, model_secret_name = old.model_secret_name, \
                model_secret_version = old.model_secret_version, context_mode = old.context_mode, \
                advisor_deployment_catalog_entity_id = old.advisor_deployment_catalog_entity_id, \
                advisor_deployment_version = old.advisor_deployment_version \
           FROM agent_run old WHERE agent_run.id = $1 AND old.id = $2",
    )
    .bind(new_run_id)
    .bind(old_run_id)
    .execute(&mut *tx)
    .await
    { let _ = tx.rollback().await; let _ = auth::pat::revoke(&state.db_pool, grant.id, &claims.subject).await; return error_response(Error::Other(error.to_string())); }
    // REQ-MAR-021: once the continuation Run exists, the parent's durable
    // projection says so. Only an approval-triggered recovery has the prior
    // approval_continuation event; a lost-Job recovery stays unchanged.
    if let Err(error) = sqlx::query(
        "INSERT INTO agent_run_event (run_id, seq, event, data) \
         SELECT $1, COALESCE(MAX(seq), 0) + 1, 'approval_continuation', \
                jsonb_build_object('status', 'started', 'continuation_run_id', $2::text, 'checkpoint_id', $3::text) \
           FROM agent_run_event WHERE run_id = $1 \
            AND EXISTS (SELECT 1 FROM agent_run_event WHERE run_id = $1 AND event = 'approval_continuation')",
    )
    .bind(old_run_id)
    .bind(new_run_id)
    .bind(checkpoint_id)
    .execute(&mut *tx)
    .await
    { let _ = tx.rollback().await; let _ = auth::pat::revoke(&state.db_pool, grant.id, &claims.subject).await; return error_response(Error::Other(error.to_string())); }
    // The continuation is the same operation under the same immutable risk
    // boundary. Without the parent's persisted baseline the worker's first
    // policy-checked tool call fails closed with "no persisted risk policy
    // decision", so the resumed Job cannot write anything.
    if let Err(error) = sqlx::query("INSERT INTO agent_run_policy_decision (id, agent_run_id, policy_version, risk_class, facts, decision) SELECT gen_random_uuid(), $1, policy_version, risk_class, facts, decision FROM agent_run_policy_decision WHERE agent_run_id = $2")
        .bind(new_run_id)
        .bind(old_run_id)
        .execute(&mut *tx)
        .await
    { let _ = tx.rollback().await; let _ = auth::pat::revoke(&state.db_pool, grant.id, &claims.subject).await; return error_response(Error::Other(error.to_string())); }
    if let Err(error) = sqlx::query("INSERT INTO agent_run_fence (run_id, task_id, epoch, active) VALUES ($1, $2, $3, true)")
        .bind(new_run_id)
        .bind(task_id)
        .bind(next_epoch)
        .execute(&mut *tx)
        .await
    { let _ = tx.rollback().await; let _ = auth::pat::revoke(&state.db_pool, grant.id, &claims.subject).await; return error_response(Error::Other(error.to_string())); }
    let bound = sqlx::query("UPDATE personal_access_token SET agent_run_id = $3 WHERE id = $1 AND subject = $2 AND agent_run_id IS NULL")
        .bind(grant.id).bind(&claims.subject).bind(new_run_id).execute(&mut *tx).await;
    match bound {
        Ok(result) if result.rows_affected() == 1 => {},
        Ok(_) => { let _ = tx.rollback().await; let _ = auth::pat::revoke(&state.db_pool, grant.id, &claims.subject).await; return error_response(Error::Conflict("continuation grant could not be bound to the new run".to_string())); }
        Err(error) => { let _ = tx.rollback().await; let _ = auth::pat::revoke(&state.db_pool, grant.id, &claims.subject).await; return error_response(Error::Other(error.to_string())); }
    }
    if let Err(error) = sqlx::query("UPDATE agent_run SET grant_id = $2, updated_at = now() WHERE id = $1").bind(new_run_id).bind(grant.id).execute(&mut *tx).await {
        let _ = tx.rollback().await; let _ = auth::pat::revoke(&state.db_pool, grant.id, &claims.subject).await; return error_response(Error::Other(error.to_string()));
    }
    let continuation_manifest = serde_json::json!({
        "schema_version": 1,
        "kind": "continuation",
        "run_id": new_run_id,
        "parent_run_id": old_run_id,
        "task_id": task_id,
        "checkpoint_id": checkpoint_id,
        "repository_change_id": repository_change_id,
        "repository": { "id": repo_id.as_uuid(), "source_sha": restored_commit.to_string() },
        "workspace": { "branch": restore_branch, "ref": restore_ref, "base_sha": base_sha, "commit_sha": restored_commit.to_string() },
        "progress": checkpoint.manifest.get("progress").cloned().unwrap_or_else(|| serde_json::json!({})),
        "next_step": checkpoint.manifest.get("next_step").cloned().unwrap_or_else(|| serde_json::json!("inspect continuation pack and resume from the first unconfirmed step")),
        "blockers": checkpoint.manifest.get("blockers").cloned().unwrap_or_else(|| serde_json::json!([])),
        "scope": { "repositories": [repo_id.as_uuid()], "tools": agentgw::pilot_continuation_scope(repo_id, &claims.agent_scope).tool_allowlist },
        "limitations": ["mandatory state only; load additional history through bounded reads", "credentials are reissued by current policy and are never stored in the pack"]
    });
    let continuation_manifest_hash = match continuation_pack_hash(&continuation_manifest, state.checkpoint_limits.max_continuation_pack_bytes) {
        Ok(hash) => hash,
        Err(error) => { let _ = tx.rollback().await; let _ = auth::pat::revoke(&state.db_pool, grant.id, &claims.subject).await; return error_response(error); }
    };
    let continuation_pack_id = Uuid::new_v4();
    if let Err(error) = sqlx::query("INSERT INTO context_pack (id, run_id, repo_id, source_sha, manifest, manifest_hash) VALUES ($1, $2, $3, $4, $5, $6)")
        .bind(continuation_pack_id).bind(new_run_id).bind(repo_id.as_uuid()).bind(restored_commit.to_string()).bind(&continuation_manifest).bind(&continuation_manifest_hash).execute(&mut *tx).await {
        let _ = tx.rollback().await; let _ = auth::pat::revoke(&state.db_pool, grant.id, &claims.subject).await; return error_response(Error::Other(format!("failed to create continuation context pack: {error}")));
    }
    if let Err(error) = sqlx::query("UPDATE agent_run SET context_pack_id = $2, updated_at = now() WHERE id = $1").bind(new_run_id).bind(continuation_pack_id).execute(&mut *tx).await {
        let _ = tx.rollback().await; let _ = auth::pat::revoke(&state.db_pool, grant.id, &claims.subject).await; return error_response(Error::Other(format!("failed to link continuation context pack: {error}")));
    }
    if let Err(error) = tx.commit().await { let _ = auth::pat::revoke(&state.db_pool, grant.id, &claims.subject).await; return error_response(Error::Other(error.to_string())); }
    let zero = Oid::new("0".repeat(40)).expect("zero oid is valid");
    if let Err(error) = state.git_backend.update_ref(repo_id, &restore_ref, zero, restored_commit.clone()).await {
        tracing::error!(error = %error, run_id = %new_run_id, branch = %restore_branch, "continuation claim succeeded but restored workspace ref could not be published");
        return error_response(Error::Other(format!("continuation workspace could not be published: {error}")));
    }
    if let Some(old_grant_id) = old_run.grant_id { let _ = auth::pat::revoke(&state.db_pool, old_grant_id, &old_run.subject).await; }
    (StatusCode::CREATED, Json(serde_json::json!({ "repo_id": repo_id.as_uuid(), "organization_id": organization_id, "run_id": new_run_id, "parent_run_id": old_run_id, "task_id": task_id, "repository_change_id": repository_change_id, "task_prompt": task_prompt, "profile_id": old_run.profile_id, "profile_version": old_run.profile_version, "fencing_epoch": next_epoch, "checkpoint_id": checkpoint_id, "context_pack_id": continuation_pack_id, "grant_id": grant.id, "grant_token": grant.token, "workspace": { "branch": restore_branch, "ref": restore_ref, "base_sha": base_sha, "commit_sha": restored_commit.to_string() } }))).into_response()
}

/// The continuation a previous resume already created, with a fresh grant for
/// the controller. Used only when the resume fence says this checkpoint was
/// already claimed: a concurrent loser has no child yet and keeps the plain
/// conflict, while a retry after a completed external resume gets the child.
#[derive(sqlx::FromRow)]
struct ExistingContinuation {
    id: Uuid,
    repository_change_id: Option<Uuid>,
    context_pack_id: Option<Uuid>,
    profile_id: Option<String>,
    profile_version: Option<i32>,
    workspace: Option<serde_json::Value>,
    grant_id: Option<Uuid>,
}

async fn existing_continuation_payload(
    state: &AppState,
    repo_id: RepoId,
    old_run_id: Uuid,
    task_id: Uuid,
    checkpoint_id: Uuid,
    checkpoint: &Checkpoint,
    claims: &auth::Claims,
) -> Result<Option<serde_json::Value>, Error> {
    let row: Option<ExistingContinuation> = sqlx::query_as(
        "SELECT run.id AS id, run.repository_change_id AS repository_change_id,
                run.context_pack_id AS context_pack_id, run.profile_id AS profile_id,
                run.profile_version AS profile_version, pack.manifest->'workspace' AS workspace,
                run.grant_id AS grant_id
           FROM agent_run run
           JOIN context_pack pack ON pack.id = run.context_pack_id
          WHERE run.parent_run_id = $1
            AND run.agent_task_id = $2
            AND run.harness = 'continuation'
            AND run.status = 'created'
          ORDER BY run.created_at DESC
          LIMIT 1",
    )
    .bind(old_run_id)
    .bind(task_id)
    .fetch_optional(&state.db_pool)
    .await
    .map_err(|error| Error::Other(format!("failed to load the existing continuation: {error}")))?;
    let Some(ExistingContinuation {
        id: child_run_id,
        repository_change_id: Some(repository_change_id),
        context_pack_id: Some(context_pack_id),
        profile_id,
        profile_version,
        workspace: Some(workspace),
        grant_id: previous_grant,
    }) = row
    else {
        return Ok(None);
    };
    let Some(task_prompt) = checkpoint.manifest.get("task_prompt").and_then(serde_json::Value::as_str) else {
        return Ok(None);
    };
    let organization_id = repository_organization(state, repo_id).await?;
    let fencing_epoch: i64 = sqlx::query_scalar("SELECT COALESCE(max(epoch), 1) FROM agent_run_fence WHERE run_id = $1")
        .bind(child_run_id)
        .fetch_one(&state.db_pool)
        .await
        .map_err(|error| Error::Other(format!("failed to read the continuation fence: {error}")))?;
    let grant = auth::pat::create_agent_scoped(
        &state.db_pool,
        &claims.subject,
        &format!("continuation-{child_run_id}"),
        Some(chrono::Utc::now() + chrono::Duration::seconds(state.agent_run_grant_ttl_seconds)),
        agentgw::pilot_continuation_scope(repo_id, &claims.agent_scope),
    )
    .await?;
    let bound = sqlx::query("UPDATE personal_access_token SET agent_run_id = $3 WHERE id = $1 AND subject = $2 AND agent_run_id IS NULL")
        .bind(grant.id)
        .bind(&claims.subject)
        .bind(child_run_id)
        .execute(&state.db_pool)
        .await;
    match bound {
        Ok(result) if result.rows_affected() == 1 => {}
        Ok(_) => {
            let _ = auth::pat::revoke(&state.db_pool, grant.id, &claims.subject).await;
            return Err(Error::Conflict("the existing continuation grant could not be bound".to_string()));
        }
        Err(error) => {
            let _ = auth::pat::revoke(&state.db_pool, grant.id, &claims.subject).await;
            return Err(Error::Other(error.to_string()));
        }
    }
    if let Err(error) = sqlx::query("UPDATE agent_run SET grant_id = $2, updated_at = now() WHERE id = $1")
        .bind(child_run_id)
        .bind(grant.id)
        .execute(&state.db_pool)
        .await
    {
        let _ = auth::pat::revoke(&state.db_pool, grant.id, &claims.subject).await;
        return Err(Error::Other(error.to_string()));
    }
    if let Some(previous) = previous_grant {
        let _ = auth::pat::revoke(&state.db_pool, previous, &claims.subject).await;
    }
    Ok(Some(serde_json::json!({
        "repo_id": repo_id.as_uuid(),
        "organization_id": organization_id,
        "run_id": child_run_id,
        "parent_run_id": old_run_id,
        "task_id": task_id,
        "repository_change_id": repository_change_id,
        "task_prompt": task_prompt,
        "profile_id": profile_id,
        "profile_version": profile_version,
        "checkpoint_id": checkpoint_id,
        "context_pack_id": context_pack_id,
        "fencing_epoch": fencing_epoch,
        "grant_id": grant.id,
        "grant_token": grant.token,
        "workspace": workspace,
        "already_resumed": true,
    })))
}

/// Publishes a durable recovery request. The controller consumes this signal
/// and calls the atomic resume boundary; this endpoint deliberately does not
/// resume inline, so the external worker remains the owner of that lifecycle.
pub async fn request_recovery(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((repo, run_id, checkpoint_id)): Path<(Uuid, Uuid, Uuid)>,
) -> Response {
    let repo_id = RepoId::new(repo);
    if let Err(response) = authorize(&state, &headers, repo_id, Action::Write).await {
        return response;
    }
    if let Err(error) = owned_run(&state, repo_id, run_id, None).await {
        return error_response(error);
    }
    let checkpoint = match state.checkpoints.get(checkpoint_id).await {
        Ok(checkpoint) => checkpoint,
        Err(error) => return error_response(error),
    };
    if checkpoint.run_id != run_id {
        return error_response(Error::InvalidInput(
            "checkpoint does not belong to the requested Agent Run".to_string(),
        ));
    }
    if checkpoint.state != CheckpointState::Published {
        return error_response(Error::Conflict(
            "checkpoint is not published and cannot be recovered".to_string(),
        ));
    }
    if checkpoint.expires_at <= chrono::Utc::now() {
        return error_response(Error::Conflict(
            "checkpoint retention period has expired".to_string(),
        ));
    }
    let event = events::AgentCheckpointRecovery {
        repo_id: repo_id.to_string(),
        run_id: run_id.to_string(),
        checkpoint_id: checkpoint_id.to_string(),
    };
    let payload = match serde_json::to_value(event) {
        Ok(payload) => payload,
        Err(error) => return error_response(Error::Other(error.to_string())),
    };
    if let Err(error) = outbox::record_event(
        &state.db_pool,
        repo_id.as_uuid(),
        events::AGENT_CHECKPOINT_RECOVERY_TOPIC,
        &format!("{run_id}:{checkpoint_id}"),
        &payload,
    )
    .await
    {
        return error_response(Error::Other(error.to_string()));
    }
    (
        StatusCode::ACCEPTED,
        Json(serde_json::json!({
            "status": "recovery_requested",
            "repo_id": repo_id.as_uuid(),
            "run_id": run_id,
            "checkpoint_id": checkpoint_id,
        })),
    )
        .into_response()
}

/// The controller's recovery dispatch checks a runtime's organization scope
/// before its repository assignment, so the resume payload must carry both the
/// repository and the organization it belongs to.
async fn repository_organization(state: &AppState, repo_id: RepoId) -> Result<Option<Uuid>, Error> {
    sqlx::query_scalar("SELECT org_id FROM repository WHERE id = $1")
        .bind(repo_id.as_uuid())
        .fetch_one(&state.db_pool)
        .await
        .map_err(|error| Error::Other(format!("failed to read the repository organization: {error}")))
}

fn valid_path_for_resume(path: &str) -> bool {
    !path.is_empty() && !path.starts_with('/') && !path.contains('\\') && path.split('/').all(|part| !part.is_empty() && part != "." && part != "..")
}

#[cfg(test)]
mod tests {
    use super::continuation_pack_hash;

    /// The continuation pack is stored as JSONB and verified by a hash taken before storing: key order must not matter.
    #[test]
    // Test fixtures deliberately assert by panicking.
    #[allow(clippy::unwrap_used)]
    fn the_continuation_pack_hash_does_not_depend_on_key_order() {
        let written: serde_json::Value = serde_json::from_str(r#"{"scope":{"zeta":1,"alpha":2},"schema_version":2,"a":[{"y":1,"x":2}]}"#).unwrap();
        let stored: serde_json::Value = serde_json::from_str(r#"{"a":[{"x":2,"y":1}],"schema_version":2,"scope":{"alpha":2,"zeta":1}}"#).unwrap();
        assert_eq!(continuation_pack_hash(&written, 32 * 1024).unwrap(), continuation_pack_hash(&stored, 32 * 1024).unwrap());
    }
}
