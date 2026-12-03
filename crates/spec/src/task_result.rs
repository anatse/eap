//! Normalized repository task result and its durable persistence
//! (`repository-native-build-tasks`, task 1.2, REQ-RBT-005).
//!
//! No new table: a result is stored exactly like any other check result
//! already is, through `metadata::CheckRunRepository::upsert_check_run`
//! (`(repo_id, sha, context)`, Postgres, durable). That table already
//! answers this task's own trap -- "не потерять commit SHA и причину
//! пропуска при удалении ephemeral Job" -- by construction: a check run
//! is a row the ephemeral Job never owned, readable through the
//! existing check-run API with no live Job required.
//!
//! **Two context families, not one.** A task's own `contexts`
//! (`crates::task_graph::RepositoryTask::contexts`) are an OpenSpec
//! scenario's declared verification key (`bind_scenario_tasks`'s own
//! join), and a task need not declare any. A result is still persisted
//! under its own stable [`canonical_context`] regardless -- otherwise a
//! build/test/lint/package task with no scenario binding would have
//! nowhere durable to land, exactly the loss this task's trap names.
//! Declared `contexts`, when present, get the *same* details written a
//! second time so `bind_scenario_tasks`' existing lookup keeps working
//! unchanged.

use crate::RepositoryTask;
use common::{Oid, RepoId};
use metadata::{CheckConclusion, CheckRun, CheckRunRepository, CheckStatus};

type Result<T, E = RepositoryTaskResultError> = std::result::Result<T, E>;

/// A small, hand-authored amount of log text is useful context; an
/// unbounded one is a resource-bounds problem the same way
/// `crates/architecture::parser`'s own file-size ceiling is -- a
/// tripwire, not a real ceiling a legitimate build log would ever
/// brush up against in full (only the tail is kept, like
/// `apps/agent-controller::worker::truncate`'s own evidence capture).
pub const MAX_LOGS_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryTaskArtifact {
    pub name: String,
    pub link: Option<String>,
    pub absent_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryTaskResultError(pub String);

impl std::fmt::Display for RepositoryTaskResultError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for RepositoryTaskResultError {}

impl RepositoryTaskArtifact {
    /// REQ-RBT-005: "Артефакты MUST иметь устойчивые ссылки или явную
    /// причину отсутствия" -- exactly one of the two, never both and
    /// never neither, so a caller can never read a silent `None` as "no
    /// opinion" instead of an actual recorded reason.
    pub fn new(name: impl Into<String>, link: Option<String>, absent_reason: Option<String>) -> Result<Self, RepositoryTaskResultError> {
        let name = name.into();
        if name.trim().is_empty() {
            return Err(RepositoryTaskResultError("artifact name must not be empty".into()));
        }
        match (&link, &absent_reason) {
            (Some(link), None) if !link.trim().is_empty() => {}
            (None, Some(reason)) if !reason.trim().is_empty() => {}
            _ => {
                return Err(RepositoryTaskResultError(format!(
                    "artifact {name:?} must declare exactly one of a non-empty link or a non-empty absent_reason"
                )))
            }
        }
        Ok(Self { name, link, absent_reason })
    }
}

/// `repository`/`commit_sha` are carried inside the stored `details` even
/// though `upsert_check_run`'s own `(repo_id, sha, ...)` key already
/// identifies them -- REQ-RBT-005 asks the *result itself* to be
/// self-describing, not only locatable by its storage key, so a reader
/// of the raw `details` JSON (an export, a future non-check-run reader)
/// never has to reconstruct identity from context it was not given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryTaskResult {
    pub repository: String,
    pub commit_sha: String,
    pub task_id: String,
    pub runner: Option<String>,
    pub started_at: chrono::DateTime<chrono::Utc>,
    pub finished_at: chrono::DateTime<chrono::Utc>,
    pub status: CheckStatus,
    pub conclusion: Option<CheckConclusion>,
    pub logs: String,
    pub artifacts: Vec<RepositoryTaskArtifact>,
}

impl RepositoryTaskResult {
    // Every argument is a distinct, required field of the normalized REQ-RBT-005
    // result; splitting into a builder would trade this one obvious call shape
    // for a multi-step one with no fewer required facts to supply.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        repository: impl Into<String>,
        commit_sha: impl Into<String>,
        task_id: impl Into<String>,
        runner: Option<String>,
        started_at: chrono::DateTime<chrono::Utc>,
        finished_at: chrono::DateTime<chrono::Utc>,
        status: CheckStatus,
        conclusion: Option<CheckConclusion>,
        logs: impl Into<String>,
        artifacts: Vec<RepositoryTaskArtifact>,
    ) -> Result<Self, RepositoryTaskResultError> {
        let repository = repository.into();
        let commit_sha = commit_sha.into();
        let task_id = task_id.into();
        if repository.trim().is_empty() {
            return Err(RepositoryTaskResultError("repository must not be empty".into()));
        }
        if !valid_sha(&commit_sha) {
            return Err(RepositoryTaskResultError("commit_sha must be a full hexadecimal object id".into()));
        }
        if task_id.trim().is_empty() {
            return Err(RepositoryTaskResultError("task_id must not be empty".into()));
        }
        if finished_at < started_at {
            return Err(RepositoryTaskResultError("finished_at must not precede started_at".into()));
        }
        if status == CheckStatus::Completed && conclusion.is_none() {
            return Err(RepositoryTaskResultError("a completed result must carry a conclusion".into()));
        }
        Ok(Self {
            repository,
            commit_sha,
            task_id,
            runner,
            started_at,
            finished_at,
            status,
            conclusion,
            logs: truncate_logs(logs.into()),
            artifacts,
        })
    }

    fn details(&self) -> serde_json::Value {
        serde_json::json!({
            "repository": self.repository,
            "commit_sha": self.commit_sha,
            "task_id": self.task_id,
            "runner": self.runner,
            "started_at": self.started_at.to_rfc3339(),
            "finished_at": self.finished_at.to_rfc3339(),
            "logs": self.logs,
            "artifacts": self.artifacts.iter().map(|artifact| serde_json::json!({
                "name": artifact.name,
                "link": artifact.link,
                "absent_reason": artifact.absent_reason,
            })).collect::<Vec<_>>(),
        })
    }

    fn target_url(&self) -> Option<String> {
        self.artifacts.iter().find_map(|artifact| artifact.link.clone())
    }
}

/// The stable context every task result is persisted under, independent
/// of whatever OpenSpec scenario `contexts` the task also declares (see
/// this module's own doc for why both are written).
pub fn canonical_context(task_id: &str) -> String {
    format!("build-task/{task_id}")
}

/// Persists one result under its canonical context and, additionally,
/// under each of `task.contexts` -- the same details both places, so a
/// caller reading by task identity and a caller reading by declared
/// scenario verification context both see the one real result, never two
/// diverging copies.
pub async fn persist_task_result(
    check_runs: &dyn CheckRunRepository,
    repo_id: RepoId,
    sha: &Oid,
    task: &RepositoryTask,
    result: &RepositoryTaskResult,
) -> common::Result<Vec<CheckRun>> {
    persist_task_result_for_contexts(check_runs, repo_id, sha, &task.id, &task.contexts, result).await
}

/// The same persistence `persist_task_result` does, for a caller that
/// only has a task's id and its declared scenario contexts on hand (not
/// a full `RepositoryTask`) -- `crates/agentgw`'s own `ValidationCommand`
/// is exactly that shape.
pub async fn persist_task_result_for_contexts(
    check_runs: &dyn CheckRunRepository,
    repo_id: RepoId,
    sha: &Oid,
    task_id: &str,
    task_contexts: &[String],
    result: &RepositoryTaskResult,
) -> common::Result<Vec<CheckRun>> {
    let details = result.details();
    let target_url = result.target_url();
    let mut contexts = vec![canonical_context(task_id)];
    contexts.extend(task_contexts.iter().cloned());
    contexts.sort();
    contexts.dedup();
    let mut written = Vec::with_capacity(contexts.len());
    for context in contexts {
        written.push(
            check_runs
                .upsert_check_run(repo_id, sha, &context, result.status, result.conclusion, details.clone(), target_url.as_deref(), &[])
                .await?,
        );
    }
    Ok(written)
}

fn truncate_logs(logs: String) -> String {
    if logs.len() <= MAX_LOGS_BYTES {
        return logs;
    }
    // A char boundary, not a byte count: cutting a multi-byte UTF-8
    // sequence in half would panic on the slice below.
    let mut cut = logs.len() - MAX_LOGS_BYTES;
    while cut < logs.len() && !logs.is_char_boundary(cut) {
        cut += 1;
    }
    format!("[... truncated to the last {MAX_LOGS_BYTES} bytes ...]\n{}", &logs[cut..])
}

fn valid_sha(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use std::sync::Mutex;

    fn sha() -> String {
        "a".repeat(40)
    }

    fn task(id: &str, contexts: &[&str]) -> RepositoryTask {
        RepositoryTask {
            id: id.into(),
            task_type: "build".into(),
            depends_on: Vec::new(),
            command: vec!["make".into(), "build-ci".into()],
            runner: None,
            contexts: contexts.iter().map(|s| s.to_string()).collect(),
            services: Vec::new(),
            toolchain: None,
            image: None,
            network: None,
            cache: None,
            artifacts: Vec::new(),
            paths: Vec::new(),
            filter: None,
            list: Vec::new(),
        }
    }

    fn result(status: CheckStatus, conclusion: Option<CheckConclusion>) -> RepositoryTaskResult {
        let now = chrono::Utc::now();
        RepositoryTaskResult::new("acme/widgets", sha(), "build", Some("cargo".into()), now, now, status, conclusion, "a few lines of real log output", Vec::new()).expect("valid result")
    }

    #[test]
    fn an_artifact_needs_exactly_one_of_link_or_absent_reason() {
        assert!(RepositoryTaskArtifact::new("bin", Some("https://example/bin".into()), None).is_ok());
        assert!(RepositoryTaskArtifact::new("bin", None, Some("build failed before artifact stage".into())).is_ok());
        assert!(RepositoryTaskArtifact::new("bin", None, None).is_err());
        assert!(RepositoryTaskArtifact::new("bin", Some("https://example/bin".into()), Some("also this".into())).is_err());
    }

    #[test]
    fn a_completed_result_requires_a_conclusion() {
        let now = chrono::Utc::now();
        let error = RepositoryTaskResult::new("acme/widgets", sha(), "build", None, now, now, CheckStatus::Completed, None, "", Vec::new()).unwrap_err();
        assert!(error.0.contains("conclusion"), "{error}");
    }

    #[test]
    fn finished_before_started_is_rejected() {
        let now = chrono::Utc::now();
        let earlier = now - chrono::Duration::seconds(5);
        let error = RepositoryTaskResult::new("acme/widgets", sha(), "build", None, now, earlier, CheckStatus::InProgress, None, "", Vec::new()).unwrap_err();
        assert!(error.0.contains("finished_at"), "{error}");
    }

    #[test]
    fn an_invalid_commit_sha_is_rejected() {
        let now = chrono::Utc::now();
        let error = RepositoryTaskResult::new("acme/widgets", "not-a-sha", "build", None, now, now, CheckStatus::InProgress, None, "", Vec::new()).unwrap_err();
        assert!(error.0.contains("commit_sha"), "{error}");
    }

    #[test]
    fn logs_beyond_the_bound_keep_only_the_tail() {
        let now = chrono::Utc::now();
        let huge = "x".repeat(MAX_LOGS_BYTES + 100);
        let result = RepositoryTaskResult::new("acme/widgets", sha(), "build", None, now, now, CheckStatus::InProgress, None, huge, Vec::new()).unwrap();
        assert!(result.logs.len() < MAX_LOGS_BYTES + 100);
        assert!(result.logs.contains("truncated"));
    }

    #[derive(Default)]
    struct RecordingCheckRuns {
        calls: Mutex<Vec<(String, CheckStatus, Option<CheckConclusion>)>>,
    }

    #[async_trait]
    impl CheckRunRepository for RecordingCheckRuns {
        async fn upsert_check_run(
            &self,
            repo_id: RepoId,
            sha: &Oid,
            context: &str,
            status: CheckStatus,
            conclusion: Option<CheckConclusion>,
            details: serde_json::Value,
            target_url: Option<&str>,
            _annotations: &[metadata::NewAnnotation],
        ) -> common::Result<CheckRun> {
            self.calls.lock().unwrap().push((context.to_owned(), status, conclusion));
            Ok(CheckRun {
                id: uuid::Uuid::new_v4(),
                repo_id,
                sha: sha.clone(),
                context: context.to_owned(),
                status,
                conclusion,
                details,
                target_url: target_url.map(str::to_owned),
                annotations: Vec::new(),
                created_at: chrono::Utc::now(),
                updated_at: chrono::Utc::now(),
            })
        }

        async fn list_check_runs(&self, _repo_id: RepoId, _sha: &Oid) -> common::Result<Vec<CheckRun>> {
            Ok(Vec::new())
        }

        async fn list_check_runs_by_context_prefix(&self, _repo_id: RepoId, _prefix: &str) -> common::Result<Vec<CheckRun>> {
            Ok(Vec::new())
        }
    }

    #[tokio::test]
    async fn a_task_with_no_declared_context_is_still_persisted_under_its_own_canonical_one() {
        let check_runs = RecordingCheckRuns::default();
        let task = task("build", &[]);
        let result = result(CheckStatus::Completed, Some(CheckConclusion::Success));
        let written = persist_task_result(&check_runs, RepoId::generate(), &Oid::new(sha()).unwrap(), &task, &result).await.unwrap();
        assert_eq!(written.len(), 1);
        assert_eq!(check_runs.calls.lock().unwrap()[0].0, "build-task/build");
    }

    #[tokio::test]
    async fn a_declared_scenario_context_is_written_alongside_the_canonical_one_with_the_same_outcome() {
        let check_runs = RecordingCheckRuns::default();
        let task = task("build", &["ci/scenario/answer"]);
        let result = result(CheckStatus::Completed, Some(CheckConclusion::Failure));
        let written = persist_task_result(&check_runs, RepoId::generate(), &Oid::new(sha()).unwrap(), &task, &result).await.unwrap();
        let contexts: Vec<_> = check_runs.calls.lock().unwrap().iter().map(|(context, _, _)| context.clone()).collect();
        assert_eq!(contexts, vec!["build-task/build".to_string(), "ci/scenario/answer".to_string()]);
        assert!(written.iter().all(|run| run.conclusion == Some(CheckConclusion::Failure)));
    }
}
