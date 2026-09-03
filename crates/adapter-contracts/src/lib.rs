//! Vendor-neutral contracts at the provider and agent-harness boundaries.

use async_trait::async_trait;

pub use common::{Error, Result};

/// An opaque identifier assigned by an external provider or harness.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ExternalId(String);

impl ExternalId {
    /// Creates an identifier when the supplied value is not blank.
    pub fn new(value: impl Into<String>) -> Option<Self> {
        let value = value.into();
        (!value.trim().is_empty()).then_some(Self(value))
    }

    /// Returns the external value for use at an adapter boundary.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for ExternalId {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

/// A repository as represented by a source-control provider.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProviderRepository {
    pub id: ExternalId,
    pub name: String,
    pub web_url: Option<String>,
}

/// A change, such as a pull request or merge request, from a provider.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProviderChange {
    pub id: ExternalId,
    pub repository_id: ExternalId,
    pub title: String,
    pub state: ProviderChangeState,
}

/// Provider-neutral lifecycle states for a change.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProviderChangeState {
    Open,
    Closed,
    Merged,
    Unknown(String),
}

/// The work passed to an external agent harness.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HarnessInvocation {
    pub repository: ProviderRepository,
    pub change: Option<ProviderChange>,
    pub prompt: String,
}

/// An execution reported by an external agent harness.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HarnessExecution {
    pub id: ExternalId,
    pub state: HarnessExecutionState,
    pub output: Option<String>,
}

/// Provider-neutral lifecycle states for a harness execution.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HarnessExecutionState {
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
    Unknown(String),
}

/// Boundary contract for reading repository and change information.
#[async_trait]
pub trait GitProviderAdapter: Send + Sync {
    fn name(&self) -> &str;

    async fn get_repository(&self, id: &ExternalId) -> Result<ProviderRepository>;

    async fn get_change(
        &self,
        repository: &ProviderRepository,
        id: &ExternalId,
    ) -> Result<ProviderChange>;
}

/// Boundary contract for starting and controlling agent-harness executions.
#[async_trait]
pub trait AgentHarnessAdapter: Send + Sync {
    fn name(&self) -> &str;

    async fn start(&self, invocation: HarnessInvocation) -> Result<HarnessExecution>;

    async fn get_execution(&self, id: &ExternalId) -> Result<HarnessExecution>;

    async fn cancel(&self, id: &ExternalId) -> Result<HarnessExecution>;
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeProvider;

    #[async_trait]
    impl GitProviderAdapter for FakeProvider {
        fn name(&self) -> &str {
            "fake-provider"
        }

        async fn get_repository(&self, id: &ExternalId) -> Result<ProviderRepository> {
            Ok(ProviderRepository {
                id: id.clone(),
                name: "example/project".to_owned(),
                web_url: Some("https://provider.invalid/example/project".to_owned()),
            })
        }

        async fn get_change(
            &self,
            repository: &ProviderRepository,
            id: &ExternalId,
        ) -> Result<ProviderChange> {
            Ok(ProviderChange {
                id: id.clone(),
                repository_id: repository.id.clone(),
                title: "Improve adapter boundary".to_owned(),
                state: ProviderChangeState::Open,
            })
        }
    }

    struct FakeHarness;

    #[async_trait]
    impl AgentHarnessAdapter for FakeHarness {
        fn name(&self) -> &str {
            "fake-harness"
        }

        async fn start(&self, _invocation: HarnessInvocation) -> Result<HarnessExecution> {
            Ok(HarnessExecution {
                id: ExternalId::new("execution-1").expect("fixture id is non-empty"),
                state: HarnessExecutionState::Queued,
                output: None,
            })
        }

        async fn get_execution(&self, id: &ExternalId) -> Result<HarnessExecution> {
            Ok(HarnessExecution {
                id: id.clone(),
                state: HarnessExecutionState::Running,
                output: None,
            })
        }

        async fn cancel(&self, id: &ExternalId) -> Result<HarnessExecution> {
            Ok(HarnessExecution {
                id: id.clone(),
                state: HarnessExecutionState::Cancelled,
                output: Some("cancelled by fake harness".to_owned()),
            })
        }
    }

    #[test]
    fn external_ids_are_opaque_and_non_empty() {
        let id = ExternalId::new("provider-repo-1").expect("non-empty id");
        assert_eq!(id.as_str(), "provider-repo-1");
        assert!(ExternalId::new("").is_none());
        assert!(ExternalId::new("   ").is_none());
    }

    #[tokio::test]
    async fn fake_provider_reads_repository_and_change() {
        let provider = FakeProvider;
        let repository_id = ExternalId::new("repo-1").expect("fixture id");
        let repository = provider
            .get_repository(&repository_id)
            .await
            .expect("fake repository");
        let change = provider
            .get_change(
                &repository,
                &ExternalId::new("change-1").expect("fixture id"),
            )
            .await
            .expect("fake change");

        assert_eq!(provider.name(), "fake-provider");
        assert_eq!(change.repository_id, repository.id);
        assert_eq!(change.state, ProviderChangeState::Open);
    }

    #[tokio::test]
    async fn fake_harness_controls_an_execution() {
        let harness = FakeHarness;
        let repository = ProviderRepository {
            id: ExternalId::new("repo-1").expect("fixture id"),
            name: "example/project".to_owned(),
            web_url: None,
        };
        let started = harness
            .start(HarnessInvocation {
                repository,
                change: None,
                prompt: "Review the change".to_owned(),
            })
            .await
            .expect("fake execution");
        let running = harness
            .get_execution(&started.id)
            .await
            .expect("fake execution lookup");
        let cancelled = harness
            .cancel(&started.id)
            .await
            .expect("fake cancellation");

        assert_eq!(harness.name(), "fake-harness");
        assert_eq!(running.state, HarnessExecutionState::Running);
        assert_eq!(cancelled.state, HarnessExecutionState::Cancelled);
    }
}
