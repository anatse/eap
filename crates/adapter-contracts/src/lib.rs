//! Vendor-neutral contracts at the provider and agent-harness boundaries.

use async_trait::async_trait;
pub use common::{Error, Result};

mod deployment;
pub use deployment::{verify_deployed_versions, DeploymentAdapter, DeploymentCapabilities, DeploymentOperation, DeploymentOperationRef, DeploymentRequest, DeploymentState, DeploymentVerification, VersionDifference};
mod observability;
pub use observability::{redact_sensitive, ObservabilityAdapter, ObservabilityEvidence, ObservabilityEvent, ObservabilityQuery, ObservabilitySnapshot};
mod openai_compatible;
pub use openai_compatible::{classify_http_status, ModelAdapter, ModelErrorKind, ModelEvent, ModelFunctionCall, ModelFunctionDefinition, ModelMessage, ModelReadiness, ModelRequest, ModelRole, ModelStream, ModelStreamOptions, ModelTool, ModelToolCall, ModelToolChoice, ModelToolChoiceFunction, ModelUsage, OpenAiCompatibleModelAdapter, OpenAiModelConfig};

/// Version of the platform-owned harness event protocol.
pub const AGENT_HARNESS_PROTOCOL_VERSION: u16 = 1;

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ExternalId(String);
impl ExternalId {
    pub fn new(value: impl Into<String>) -> Option<Self> { let value = value.into(); (!value.trim().is_empty()).then_some(Self(value)) }
    pub fn as_str(&self) -> &str { &self.0 }
}
impl AsRef<str> for ExternalId { fn as_ref(&self) -> &str { self.as_str() } }

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProviderRepository { pub id: ExternalId, pub name: String, pub web_url: Option<String> }
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProviderChange { pub id: ExternalId, pub repository_id: ExternalId, pub title: String, pub state: ProviderChangeState }
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProviderChangeState { Open, Closed, Merged, Unknown(String) }
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HarnessInvocation { pub repository: ProviderRepository, pub change: Option<ProviderChange>, pub prompt: String }

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HarnessStartRequest {
    pub protocol_version: u16,
    pub invocation: HarnessInvocation,
    pub profile_id: String,
    pub profile_version: u32,
    pub allowed_tools: Vec<String>,
    pub deadline_seconds: u64,
}

impl HarnessStartRequest {
    pub fn validate(&self) -> Result<()> {
        if self.protocol_version != AGENT_HARNESS_PROTOCOL_VERSION {
            return Err(Error::InvalidInput(format!("unsupported harness protocol version {}", self.protocol_version)));
        }
        if self.profile_id.trim().is_empty() || self.profile_version == 0 {
            return Err(Error::InvalidInput("harness profile identity must be present".to_owned()));
        }
        if self.deadline_seconds == 0 {
            return Err(Error::InvalidInput("harness deadline must be positive".to_owned()));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HarnessReadiness {
    Ready { protocol_version: u16 },
    NotReady { reason: String },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HarnessExecutionState { Queued, Running, Succeeded, Failed, Cancelled, Unknown(String) }

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HarnessExecution { pub id: ExternalId, pub state: HarnessExecutionState, pub output: Option<String> }

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HarnessUsage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub reported_cost_micros: Option<u64>,
    pub source: Option<String>,
}

impl Default for HarnessUsage {
    fn default() -> Self {
        Self { input_tokens: None, output_tokens: None, reported_cost_micros: None, source: None }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HarnessTerminalOutcome {
    Succeeded,
    Failed { reason: String },
    Cancelled,
    TimedOut,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HarnessEvent {
    Started { execution_id: ExternalId },
    ModelOutput { text: String },
    ToolCall { name: String, phase: String },
    Usage(HarnessUsage),
    CheckpointRequested { reason: String },
    CheckpointAcknowledged { checkpoint_id: ExternalId },
    CancelRequested,
    Terminal { outcome: HarnessTerminalOutcome },
}

/// Adapter events are observations and requests at the harness boundary; the
/// platform remains the source of truth for task/run state and policy.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HarnessEventEnvelope {
    pub protocol_version: u16,
    pub sequence: u64,
    pub event: HarnessEvent,
}

#[async_trait]
pub trait GitProviderAdapter: Send + Sync {
    fn name(&self) -> &str;
    async fn get_repository(&self, id: &ExternalId) -> Result<ProviderRepository>;
    async fn get_change(&self, repository: &ProviderRepository, id: &ExternalId) -> Result<ProviderChange>;
}

#[async_trait]
pub trait AgentHarnessAdapter: Send + Sync {
    fn name(&self) -> &str;
    async fn readiness(&self) -> Result<HarnessReadiness>;
    async fn start(&self, request: HarnessStartRequest) -> Result<HarnessExecution>;
    async fn get_execution(&self, id: &ExternalId) -> Result<HarnessExecution>;
    async fn events(&self, id: &ExternalId, after_sequence: u64) -> Result<Vec<HarnessEventEnvelope>>;
    async fn acknowledge_checkpoint(&self, id: &ExternalId, checkpoint_id: &ExternalId) -> Result<()>;
    async fn cancel(&self, id: &ExternalId) -> Result<HarnessExecution>;
}

#[cfg(test)]
mod harness_contract_tests {
    use super::*;

    #[test]
    fn start_request_rejects_unknown_protocol_and_missing_budget() {
        let request = HarnessStartRequest {
            protocol_version: AGENT_HARNESS_PROTOCOL_VERSION + 1,
            invocation: HarnessInvocation {
                repository: ProviderRepository { id: ExternalId::new("repo").unwrap(), name: "repo".into(), web_url: None },
                change: None,
                prompt: "run".into(),
            },
            profile_id: "profile".into(),
            profile_version: 1,
            allowed_tools: vec!["mcp".into()],
            deadline_seconds: 0,
        };
        assert!(request.validate().is_err());
    }

    #[test]
    fn missing_usage_is_unknown_not_zero() {
        let usage = HarnessUsage::default();
        assert_eq!(usage.input_tokens, None);
        assert_eq!(usage.output_tokens, None);
        assert_eq!(usage.source, None);
    }

    #[test]
    fn terminal_event_carries_outcome_without_changing_platform_state() {
        let event = HarnessEventEnvelope {
            protocol_version: AGENT_HARNESS_PROTOCOL_VERSION,
            sequence: 7,
            event: HarnessEvent::Terminal { outcome: HarnessTerminalOutcome::Cancelled },
        };
        assert_eq!(event.protocol_version, 1);
        assert!(matches!(event.event, HarnessEvent::Terminal { outcome: HarnessTerminalOutcome::Cancelled }));
    }
}
