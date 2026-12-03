//! Parameters and answers of the tools that read a validation execution (durable-validation-runtime REQ-VAL-002).

use crate::*;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ListValidationExecutionsParams {
    pub repo_id: Uuid,
    /// At most this many executions, newest first (default 20, at most 200).
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct GetValidationExecutionParams {
    pub repo_id: Uuid,
    pub execution_id: Uuid,
    /// At most this many bytes of the log (default 16384, from 1024 to 65536). The task markers of a cut part and the end of the log stay.
    #[serde(default)]
    pub max_bytes: Option<usize>,
}

/// The state of one execution: what stage it is in, which task runs now, and when it started and ended. A client that stopped
/// waiting reads the same answer here; a timeout of the client is not a failure of the Job.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ValidationExecutionItem {
    pub execution_id: Uuid,
    pub implementation_sha: String,
    pub agent_run_id: Option<Uuid>,
    pub runner: String,
    /// `queued`, `preparing`, `running`, `cancelling`, `succeeded`, `failed`, `cancelled` or `timed_out`.
    pub status: String,
    /// `queued`, `checkout`, `service_preflight`, `running` or `terminal`.
    pub stage: String,
    pub current_task_id: Option<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub started_at: Option<chrono::DateTime<chrono::Utc>>,
    pub finished_at: Option<chrono::DateTime<chrono::Utc>>,
    pub deadline_at: Option<chrono::DateTime<chrono::Utc>>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ListValidationExecutionsOutput {
    pub executions: Vec<ValidationExecutionItem>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct GetValidationExecutionOutput {
    #[serde(flatten)]
    pub execution: ValidationExecutionItem,
    /// The stored log, bounded and with credentials masked. Empty while the execution runs; present after it ends, also after the pod is gone.
    pub logs: String,
    /// True when the middle of the log was cut; the task markers of the cut part stay.
    pub logs_truncated: bool,
}

/// The answer of `start_validation`: the execution exists and is durable before any Job does; read its progress with
/// `get_validation_execution`.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct StartValidationOutput {
    pub execution_id: Uuid,
    pub implementation_sha: String,
    pub check_context: String,
    /// `queued` right after start; the dispatcher takes it from there, whatever the client does.
    pub status: String,
    /// False when the same call in the same session or run found its execution already started.
    pub created: bool,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CancelValidationParams {
    pub repo_id: Uuid,
    pub execution_id: Uuid,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct CancelValidationOutput {
    pub execution_id: Uuid,
    /// `cancelled`: it ended. `cancelling`: its dispatcher is stopping the Job. Any other value is the status it had already ended with.
    pub status: String,
}
