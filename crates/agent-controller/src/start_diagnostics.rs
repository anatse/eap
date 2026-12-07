//! Bounded facts about managed startup. These describe observations, never lifecycle commands.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StartDiagnosticCode {
    CatalogUnavailable,
    BindingInvalid,
    RepositoryLookupFailed,
    NoEligibleProfile,
    SelectionPersistenceFailed,
    ProcessUnavailable,
    ReservationFailed,
    CapacityWait,
    ProfileMismatch,
    LeaseUnavailable,
    ClaimConflict,
    ReleaseHeld,
    TaskReadFailed,
    RunPreparationFailed,
    RunBindingFailed,
    TraceMissing,
    JobSpecInvalid,
    WorkerUrlMissing,
    KubernetesUnavailable,
    CheckoutUnavailable,
    ModelSecretFailed,
    PullSecretFailed,
    GrantLost,
    JobSubmitUnknown,
    JobSubmitRejected,
    JobLookupFailed,
    JobBindingFailed,
    JobConfirmed,
    WorkerStartPending,
    WorkerStartFailed,
    WorkerFailed,
    WorkerOutcomeMissing,
    CallbackFailed,
    RetryProfileUnavailable,
    RetryPreparationFailed,
    ProviderLimit,
}

impl StartDiagnosticCode {
    /// Stable machine-readable stage, retry policy and next action. No upstream error text or credentials.
    pub fn guidance(self) -> (&'static str, bool, &'static str) {
        use StartDiagnosticCode::*;
        match self {
            CatalogUnavailable | BindingInvalid | ProcessUnavailable | TraceMissing | JobSpecInvalid | WorkerUrlMissing =>
                ("configuration", false, "fix_configuration"),
            RepositoryLookupFailed | SelectionPersistenceFailed => ("selection", true, "retry_lookup"),
            NoEligibleProfile | ProfileMismatch => ("selection", false, "inspect_profiles"),
            CapacityWait | LeaseUnavailable => ("capacity", true, "wait"),
            ReservationFailed => ("reserve", true, "reconcile"),
            ClaimConflict => ("reserve", false, "inspect_owner"),
            ReleaseHeld => ("release", false, "owner_release"),
            TaskReadFailed | RunPreparationFailed => ("run", true, "reconcile"),
            RunBindingFailed => ("run", false, "reconcile"),
            ModelSecretFailed | GrantLost => ("secret", false, "inspect_credentials"),
            PullSecretFailed => ("image", false, "inspect_credentials"),
            KubernetesUnavailable => ("infrastructure", true, "retry_lookup"),
            CheckoutUnavailable => ("checkout", true, "retry_lookup"),
            JobSubmitUnknown | JobBindingFailed => ("job_submit", false, "lookup_operation"),
            JobSubmitRejected => ("job_submit", false, "inspect_infrastructure"),
            JobLookupFailed => ("job_lookup", true, "retry_lookup"),
            JobConfirmed | WorkerStartPending => ("worker_start", true, "inspect_worker"),
            WorkerStartFailed => ("worker_start", false, "inspect_worker"),
            WorkerFailed => ("worker", false, "inspect_worker"),
            WorkerOutcomeMissing => ("callback", false, "inspect_worker"),
            CallbackFailed => ("callback", true, "reconcile"),
            RetryProfileUnavailable => ("retry", false, "inspect_profiles"),
            RetryPreparationFailed => ("retry", true, "reconcile"),
            ProviderLimit => ("provider_limit", true, "wait_until_retry"),
        }
    }
}

/// Identifiers are verified against durable task/run/intent/retry bindings by the server.
/// Observed time, progress, catalog pins and retry time are read there, never supplied by a model.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StartDiagnosticRequest {
    pub operation_key: String,
    pub code: StartDiagnosticCode,
    pub run_id: Option<String>,
}
