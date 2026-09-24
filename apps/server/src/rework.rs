//! Durable rework task creation for failed verification.
//!
//! One failure observation is identified by a stable fingerprint.  Repeated
//! check-run delivery therefore returns the existing task, while a new source
//! SHA creates a new attempt.  This module never retries the external side
//! effect; it only records bounded evidence for an agent to inspect.

use crate::state::AppState;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use common::{Error, Oid, RepoId};
use metadata::{AgentTask, AgentTaskPriority, CheckConclusion, CheckRun};
use sha2::{Digest, Sha256};
use uuid::Uuid;

const MAX_EVIDENCE_BYTES: usize = 32 * 1024;

fn bounded_evidence(check: &CheckRun) -> serde_json::Value {
    let full = serde_json::json!({
        "check_id": check.id,
        "context": check.context,
        "summary": check.details.get("summary"),
        "details": check.details,
        "target_url": check.target_url,
        "annotations": check.annotations.iter().map(|annotation| serde_json::json!({
            "file": annotation.file_path,
            "line": annotation.line,
            "message": annotation.message,
        })).collect::<Vec<_>>(),
    });
    let encoded = serde_json::to_vec(&full).expect("JSON evidence is serializable");
    if encoded.len() <= MAX_EVIDENCE_BYTES {
        return full;
    }
    serde_json::json!({
        "check_id": check.id,
        "context": check.context,
        "summary": check.details.get("summary").and_then(serde_json::Value::as_str).unwrap_or("failure evidence exceeded the storage limit"),
        "target_url": check.target_url,
        "truncated": true,
        "original_bytes": encoded.len(),
    })
}

/// Ensures one rework task for a failed check.  `None` means the check is not
/// a failure.  The returned task is the existing task on a duplicate.
pub async fn ensure_for_check(state: &AppState, repo_id: RepoId, sha: &Oid, check: &CheckRun) -> Result<Option<AgentTask>, Error> {
    if check.status != metadata::CheckStatus::Completed || check.conclusion != Some(CheckConclusion::Failure) {
        return Ok(None);
    }
    let source_ref = check.id.to_string();
    let fingerprint_input = format!("check:{repo_id}:{sha}:{}:{source_ref}", check.context);
    let fingerprint = format!("sha256:{}", URL_SAFE_NO_PAD.encode(Sha256::digest(fingerprint_input.as_bytes())));
    let evidence = bounded_evidence(check);
    let title = format!("Rework: {} on {}", check.context, sha);
    let description = format!("Исправить failure проверки {} для commit {}. Evidence сохранён в agent_rework_task; повторять внешний side effect вслепую нельзя.", check.context, sha);
    let mut tx = state.db_pool.begin().await.map_err(|error| Error::Other(format!("failed to begin rework task transaction: {error}")))?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))").bind(&fingerprint).execute(&mut *tx).await.map_err(|error| Error::Other(format!("failed to serialize rework task creation: {error}")))?;
    if let Some((task_id,)) = sqlx::query_as::<_, (Uuid,)>("SELECT task_id FROM agent_rework_task WHERE fingerprint = $1").bind(&fingerprint).fetch_optional(&mut *tx).await.map_err(|error| Error::Other(format!("failed to inspect rework task: {error}")))? {
        tx.commit().await.map_err(|error| Error::Other(format!("failed to commit duplicate rework lookup: {error}")))?;
        return state.agent_tasks.get(task_id).await.map(Some);
    }
    let task_id = Uuid::new_v4();
    sqlx::query("INSERT INTO agent_task (id, repo_id, title, description, priority, author_subject, task_kind) VALUES ($1, $2, $3, $4, $5, $6, 'rework')")
        .bind(task_id).bind(repo_id.as_uuid()).bind(&title).bind(&description).bind(AgentTaskPriority::High.as_str()).bind("system:verification")
        .execute(&mut *tx).await.map_err(|error| Error::Other(format!("failed to create rework task: {error}")))?;
    sqlx::query("INSERT INTO agent_rework_task (task_id, repo_id, fingerprint, source_kind, source_ref, source_sha, context, evidence) VALUES ($1, $2, $3, 'check', $4, $5, $6, $7)")
        .bind(task_id).bind(repo_id.as_uuid()).bind(&fingerprint).bind(source_ref).bind(sha.as_str()).bind(&check.context).bind(&evidence)
        .execute(&mut *tx).await.map_err(|error| Error::Other(format!("failed to persist rework evidence: {error}")))?;
    tx.commit().await.map_err(|error| Error::Other(format!("failed to commit rework task: {error}")))?;
    state.agent_tasks.get(task_id).await.map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evidence_is_bounded_and_explicitly_marked_when_truncated() {
        let check = CheckRun {
            id: Uuid::new_v4(), repo_id: RepoId::generate(), sha: Oid::new("a".repeat(40)).unwrap(),
            context: "cargo/test".into(), status: metadata::CheckStatus::Completed,
            conclusion: Some(CheckConclusion::Failure), details: serde_json::json!({"summary": "x", "log": "x".repeat(100_000)}),
            target_url: None, annotations: vec![], created_at: chrono::Utc::now(), updated_at: chrono::Utc::now(),
        };
        let evidence = bounded_evidence(&check);
        assert_eq!(evidence["truncated"], true);
        assert!(serde_json::to_vec(&evidence).unwrap().len() < MAX_EVIDENCE_BYTES);
    }
}
