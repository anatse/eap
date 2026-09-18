//! Vendor-neutral contracts at the provider and agent-harness boundaries.

use async_trait::async_trait;
pub use common::{Error, Result};

mod deployment;
pub use deployment::{DeploymentAdapter, DeploymentCapabilities, DeploymentOperation, DeploymentOperationRef, DeploymentRequest, DeploymentState};
mod observability;
pub use observability::{redact_sensitive, ObservabilityAdapter, ObservabilityEvidence, ObservabilityEvent, ObservabilityQuery, ObservabilitySnapshot};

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
pub struct HarnessExecution { pub id: ExternalId, pub state: HarnessExecutionState, pub output: Option<String> }
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HarnessExecutionState { Queued, Running, Succeeded, Failed, Cancelled, Unknown(String) }

#[async_trait]
pub trait GitProviderAdapter: Send + Sync {
    fn name(&self) -> &str;
    async fn get_repository(&self, id: &ExternalId) -> Result<ProviderRepository>;
    async fn get_change(&self, repository: &ProviderRepository, id: &ExternalId) -> Result<ProviderChange>;
}
#[async_trait]
pub trait AgentHarnessAdapter: Send + Sync {
    fn name(&self) -> &str;
    async fn start(&self, invocation: HarnessInvocation) -> Result<HarnessExecution>;
    async fn get_execution(&self, id: &ExternalId) -> Result<HarnessExecution>;
    async fn cancel(&self, id: &ExternalId) -> Result<HarnessExecution>;
}
