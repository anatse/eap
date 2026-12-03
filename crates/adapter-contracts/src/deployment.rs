use async_trait::async_trait;
use common::{Error, Result};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeploymentRequest {
    pub operation_id: String,
    pub idempotency_key: String,
    pub scope: String,
    pub fencing_epoch: i64,
    pub parameters: BTreeMap<String, String>,
    pub callback_url: Option<String>,
}

impl DeploymentRequest {
    pub fn validate(&self) -> Result<()> {
        if self.operation_id.trim().is_empty() { return Err(Error::InvalidInput("deployment operation_id must not be empty".to_owned())); }
        if self.idempotency_key.trim().is_empty() { return Err(Error::InvalidInput("deployment idempotency_key must not be empty".to_owned())); }
        if self.scope.trim().is_empty() { return Err(Error::InvalidInput("deployment scope must not be empty".to_owned())); }
        if self.fencing_epoch <= 0 { return Err(Error::InvalidInput("deployment fencing_epoch must be positive".to_owned())); }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeploymentOperationRef { pub external_id: String, pub idempotency_key: String }

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DeploymentState { Queued, Running, Succeeded, Failed, Cancelled, Unknown(String) }

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeploymentOperation {
    pub reference: DeploymentOperationRef,
    pub state: DeploymentState,
    pub status_url: Option<String>,
    pub logs_url: Option<String>,
    pub deployed_versions: BTreeMap<String, String>,
    pub message: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeploymentCapabilities { pub cancel: bool, pub callbacks: bool, pub status_lookup_by_idempotency_key: bool }

impl Default for DeploymentCapabilities {
    fn default() -> Self { Self { cancel: false, callbacks: false, status_lookup_by_idempotency_key: true } }
}

/// Vendor-neutral boundary for externally-owned deployment operations.
///
/// Implementations must make trigger idempotent by idempotency_key and must
/// return Unknown when the provider cannot establish current state.
#[async_trait]
pub trait DeploymentAdapter: Send + Sync {
    fn name(&self) -> &str;
    fn capabilities(&self) -> DeploymentCapabilities;
    async fn trigger(&self, request: DeploymentRequest) -> Result<DeploymentOperation>;
    async fn status(&self, operation: &DeploymentOperationRef) -> Result<DeploymentOperation>;
    async fn status_by_idempotency_key(&self, idempotency_key: &str) -> Result<DeploymentOperation>;
    async fn cancel(&self, operation: &DeploymentOperationRef) -> Result<DeploymentOperation>;
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DeploymentVerification {
    Matched,
    Contaminated { differences: BTreeMap<String, VersionDifference> },
    Unknown { reason: String },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum VersionDifference {
    MissingActual { desired: String },
    UnexpectedActual { actual: String },
    Mismatch { desired: String, actual: String },
}

/// Compares the immutable deployment input with the provider's observed
/// versions. A successful check is possible only for an exact key/value match;
/// missing, unexpected, or changed versions contaminate the deployment session.
pub fn verify_deployed_versions(desired: &BTreeMap<String, String>, actual: Option<&BTreeMap<String, String>>) -> DeploymentVerification {
    let Some(actual) = actual else {
        return DeploymentVerification::Unknown { reason: "provider did not return actual deployed versions".to_owned() };
    };

    let has_unknown_identity = desired.iter().chain(actual.iter()).any(|(name, value)| {
        (name.ends_with("_sha") || name.ends_with("_digest") || name == "code_sha")
            && (value.trim().is_empty() || value.trim().eq_ignore_ascii_case("unknown"))
    });
    if has_unknown_identity {
        return DeploymentVerification::Unknown { reason: "a requested or observed build identity is unknown".to_owned() };
    }

    let mut differences = BTreeMap::new();
    for (name, expected) in desired {
        match actual.get(name) {
            Some(observed) if observed == expected => {}
            Some(observed) => {
                differences.insert(name.clone(), VersionDifference::Mismatch { desired: expected.clone(), actual: observed.clone() });
            }
            None => {
                differences.insert(name.clone(), VersionDifference::MissingActual { desired: expected.clone() });
            }
        }
    }
    for (name, observed) in actual {
        if !desired.contains_key(name) {
            differences.insert(name.clone(), VersionDifference::UnexpectedActual { actual: observed.clone() });
        }
    }

    if differences.is_empty() {
        DeploymentVerification::Matched
    } else {
        DeploymentVerification::Contaminated { differences }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct FaultInjectionAdapter { operations: std::sync::Mutex<BTreeMap<String, DeploymentOperation>>, unknown: bool, cancel: bool }
    impl FaultInjectionAdapter { fn new(unknown: bool, cancel: bool) -> Self { Self { operations: std::sync::Mutex::new(BTreeMap::new()), unknown, cancel } } }
    #[async_trait]
    impl DeploymentAdapter for FaultInjectionAdapter {
        fn name(&self) -> &str { "fault-injection" }
        fn capabilities(&self) -> DeploymentCapabilities { DeploymentCapabilities { cancel: self.cancel, callbacks: false, status_lookup_by_idempotency_key: true } }
        async fn trigger(&self, request: DeploymentRequest) -> Result<DeploymentOperation> {
            request.validate()?;
            let mut operations = self.operations.lock().expect("mutex is not poisoned");
            if let Some(existing) = operations.get(&request.idempotency_key) { return Ok(existing.clone()); }
            let operation = DeploymentOperation { reference: DeploymentOperationRef { external_id: format!("ref-{}", request.idempotency_key), idempotency_key: request.idempotency_key.clone() }, state: DeploymentState::Queued, status_url: None, logs_url: None, deployed_versions: request.parameters, message: None };
            operations.insert(request.idempotency_key, operation.clone());
            Ok(operation)
        }
        async fn status(&self, operation: &DeploymentOperationRef) -> Result<DeploymentOperation> {
            let operations = self.operations.lock().expect("mutex is not poisoned");
            let mut current = operations.get(&operation.idempotency_key).cloned().ok_or_else(|| Error::NotFound(format!("deployment {}", operation.external_id)))?;
            if self.unknown { current.state = DeploymentState::Unknown("provider response was lost".to_owned()); }
            Ok(current)
        }
        async fn status_by_idempotency_key(&self, key: &str) -> Result<DeploymentOperation> {
            let operation = self.operations.lock().expect("mutex is not poisoned").get(key).cloned().ok_or_else(|| Error::NotFound(format!("deployment key {key}")))?;
            self.status(&operation.reference).await
        }
        async fn cancel(&self, operation: &DeploymentOperationRef) -> Result<DeploymentOperation> {
            if !self.cancel { return Err(Error::NotImplemented("deployment adapter cancel capability")); }
            let mut operations = self.operations.lock().expect("mutex is not poisoned");
            let current = operations.get_mut(&operation.idempotency_key).ok_or_else(|| Error::NotFound(format!("deployment {}", operation.external_id)))?;
            current.state = DeploymentState::Cancelled;
            Ok(current.clone())
        }
    }
    fn request(key: &str) -> DeploymentRequest {
        DeploymentRequest { operation_id: "operation-1".to_owned(), idempotency_key: key.to_owned(), scope: "dev".to_owned(), fencing_epoch: 1, parameters: BTreeMap::from([("code_sha".to_owned(), "abc123".to_owned())]), callback_url: None }
    }
    #[test]
    fn exact_actual_versions_match_the_deployment_input() {
        let desired = BTreeMap::from([("service".to_owned(), "sha256:abc".to_owned())]);
        assert_eq!(verify_deployed_versions(&desired, Some(&desired)), DeploymentVerification::Matched);
    }

    #[test]
    fn drift_contaminates_when_a_version_changes_or_is_missing() {
        let desired = BTreeMap::from([("api".to_owned(), "sha256:abc".to_owned()), ("worker".to_owned(), "sha256:def".to_owned())]);
        let actual = BTreeMap::from([("api".to_owned(), "sha256:changed".to_owned())]);
        assert!(matches!(verify_deployed_versions(&desired, Some(&actual)), DeploymentVerification::Contaminated { differences } if differences.len() == 2));
    }

    #[test]
    fn absent_actual_versions_are_unknown_not_success() {
        let desired = BTreeMap::from([("service".to_owned(), "sha256:abc".to_owned())]);
        assert!(matches!(verify_deployed_versions(&desired, None), DeploymentVerification::Unknown { .. }));
    }

    #[test]
    fn unknown_build_identity_never_matches_itself() {
        let unknown = BTreeMap::from([("code_sha".to_owned(), "unknown".to_owned())]);
        assert!(matches!(verify_deployed_versions(&unknown, Some(&unknown)), DeploymentVerification::Unknown { .. }));
    }

    #[test]
    fn unknown_observed_build_identity_is_not_a_successful_match() {
        let desired = BTreeMap::from([("code_sha".to_owned(), "abc123".to_owned())]);
        let actual = BTreeMap::from([("code_sha".to_owned(), "unknown".to_owned())]);
        assert!(matches!(verify_deployed_versions(&desired, Some(&actual)), DeploymentVerification::Unknown { .. }));
    }

    #[tokio::test]
    async fn repeated_trigger_returns_one_external_operation() {
        let adapter = FaultInjectionAdapter::new(false, false);
        assert_eq!(adapter.trigger(request("same-key")).await.unwrap(), adapter.trigger(request("same-key")).await.unwrap());
    }
    #[tokio::test]
    async fn unknown_is_visible_and_not_promoted_to_success() {
        let adapter = FaultInjectionAdapter::new(true, false);
        let started = adapter.trigger(request("lost-response")).await.unwrap();
        assert_eq!(adapter.status(&started.reference).await.unwrap().state, DeploymentState::Unknown("provider response was lost".to_owned()));
    }
    #[tokio::test]
    async fn unsupported_cancel_is_explicit() {
        let adapter = FaultInjectionAdapter::new(false, false);
        let started = adapter.trigger(request("no-cancel")).await.unwrap();
        assert!(matches!(adapter.cancel(&started.reference).await, Err(Error::NotImplemented("deployment adapter cancel capability"))));
    }
}
