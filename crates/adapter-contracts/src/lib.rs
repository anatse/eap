//! Vendor-neutral contracts at the model-provider, deployment, observability and agent-runtime boundaries.

pub use async_trait::async_trait;
pub use common::{Error, RepoId, Result};

mod agent_runtime;
pub use agent_runtime::{
    AgentRuntime, ModelCallAdmission, ModelCallDenial, ModelCallFailure, ModelCallGate, ModelCallOutcome, ModelCallRequest, RuntimeEvent, RuntimeEventEnvelope, RuntimeReadiness, RuntimeUsage, SessionCheckpoint, SessionId, SessionOutcome, SessionStart, SessionState, StopReason,
    AGENT_RUNTIME_CONTRACT_VERSION, CHECKPOINT_FORMAT_VERSION,
};

/// The contract suite every `AgentRuntime` implementation passes (REQ-ART-003). Enabled by implementations in their dev-dependencies.
#[cfg(feature = "contract-suite")]
pub mod contract_suite;

mod deployment;
pub use deployment::{verify_deployed_versions, DeploymentAdapter, DeploymentCapabilities, DeploymentOperation, DeploymentOperationRef, DeploymentRequest, DeploymentState, DeploymentVerification, VersionDifference};
mod observability;
pub use observability::{redact_sensitive, ObservabilityAdapter, ObservabilityEvidence, ObservabilityEvent, ObservabilityQuery, ObservabilitySnapshot};
mod openai_compatible;
pub use openai_compatible::{classify_http_status, ModelAdapter, ModelErrorKind, ModelEvent, ModelFunctionCall, ModelFunctionDefinition, ModelMessage, ModelReadiness, ModelRequest, ModelRole, ModelStream, ModelStreamOptions, ModelTool, ModelToolCall, ModelToolChoice, ModelToolChoiceFunction, ModelUsage, OpenAiCompatibleModelAdapter, OpenAiModelConfig, RawModelBody, RawModelResponse};
