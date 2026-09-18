use async_trait::async_trait;
use common::{Error, Result};
use std::collections::BTreeMap;

const MAX_EVENTS: usize = 1_000;
const REDACTED: &str = "[REDACTED]";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ObservabilityQuery {
    pub environment: String,
    pub service: String,
    pub started_at_ms: i64,
    pub ended_at_ms: i64,
    pub correlation_id: Option<String>,
    pub query: String,
    pub max_events: usize,
}

impl ObservabilityQuery {
    pub fn validate(&self) -> Result<()> {
        if self.environment.trim().is_empty() { return Err(Error::InvalidInput("observability environment must not be empty".into())); }
        if self.service.trim().is_empty() { return Err(Error::InvalidInput("observability service must not be empty".into())); }
        if self.started_at_ms < 0 || self.ended_at_ms < self.started_at_ms { return Err(Error::InvalidInput("observability time range is invalid".into())); }
        if self.query.trim().is_empty() { return Err(Error::InvalidInput("observability query must not be empty".into())); }
        if self.max_events == 0 || self.max_events > MAX_EVENTS { return Err(Error::InvalidInput(format!("observability max_events must be between 1 and {MAX_EVENTS}"))); }
        if self.correlation_id.as_deref().is_some_and(|value| value.trim().is_empty()) { return Err(Error::InvalidInput("observability correlation_id must not be blank".into())); }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ObservabilityEvent {
    pub timestamp_ms: i64,
    pub correlation_id: Option<String>,
    pub message: String,
    pub fields: BTreeMap<String, String>,
}

impl ObservabilityEvent {
    pub fn redact(&self) -> (Self, usize) {
        let (message, mut redactions) = redact_sensitive(&self.message);
        let mut fields = BTreeMap::new();
        for (key, value) in &self.fields {
            if is_sensitive_key(key) {
                fields.insert(key.clone(), REDACTED.to_owned());
                redactions += 1;
            } else {
                let (safe, count) = redact_sensitive(value);
                fields.insert(key.clone(), safe);
                redactions += count;
            }
        }
        (Self { timestamp_ms: self.timestamp_ms, correlation_id: self.correlation_id.clone(), message, fields }, redactions)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ObservabilitySnapshot {
    pub source_url: Option<String>,
    pub request: ObservabilityQuery,
    pub events: Vec<ObservabilityEvent>,
    pub truncated: bool,
    pub redacted_fields: usize,
}

impl ObservabilitySnapshot {
    pub fn validate(&self) -> Result<()> {
        self.request.validate()?;
        if self.events.len() > self.request.max_events { return Err(Error::InvalidInput("observability adapter returned more events than requested".into())); }
        if self.events.iter().any(|event| event.timestamp_ms < self.request.started_at_ms || event.timestamp_ms > self.request.ended_at_ms) { return Err(Error::InvalidInput("observability adapter returned an event outside the requested time range".into())); }
        Ok(())
    }

    pub fn redact(&self) -> Result<Self> {
        self.validate()?;
        let mut redacted_fields = self.redacted_fields;
        let events = self.events.iter().map(|event| {
            let (event, count) = event.redact();
            redacted_fields += count;
            event
        }).collect();
        Ok(Self { source_url: self.source_url.clone(), request: self.request.clone(), events, truncated: self.truncated, redacted_fields })
    }
}

/// Observability evidence is non-authoritative and cannot replace deployment status.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ObservabilityEvidence {
    pub operation_id: String,
    pub snapshot: ObservabilitySnapshot,
    pub inference: bool,
}

impl ObservabilityEvidence {
    pub fn new(operation_id: impl Into<String>, snapshot: ObservabilitySnapshot) -> Result<Self> {
        let operation_id = operation_id.into();
        if operation_id.trim().is_empty() { return Err(Error::InvalidInput("observability evidence operation_id must not be empty".into())); }
        let snapshot = snapshot.redact()?;
        Ok(Self { operation_id, snapshot, inference: true })
    }
}

#[async_trait]
pub trait ObservabilityAdapter: Send + Sync {
    fn name(&self) -> &str;
    async fn query(&self, request: ObservabilityQuery) -> Result<ObservabilitySnapshot>;
}

fn is_sensitive_key(key: &str) -> bool {
    matches!(key.to_ascii_lowercase().as_str(), "password" | "passwd" | "secret" | "token" | "access_token" | "refresh_token" | "authorization" | "cookie" | "set-cookie")
}

pub fn redact_sensitive(input: &str) -> (String, usize) {
    let mut output = String::with_capacity(input.len());
    let mut redactions = 0;
    let mut cursor = 0;
    while cursor < input.len() {
        let rest = &input[cursor..];
        let Some((offset, marker)) = ["password=", "passwd=", "secret=", "token=", "access_token=", "refresh_token=", "authorization: bearer ", "\"password\":\"", "\"token\":\"", "\"secret\":\""]
            .iter()
            .filter_map(|marker| rest.to_ascii_lowercase().find(marker).map(|offset| (offset, *marker)))
            .min_by_key(|(offset, _)| *offset)
        else {
            output.push_str(rest);
            break;
        };
        output.push_str(&rest[..offset]);
        let value_start = offset + marker.len();
        output.push_str(&rest[offset..value_start]);
        let json_value = marker.ends_with("\":\"");
        let value_end = rest[value_start..].find(if json_value { '"' } else { ' ' })
            .map(|end| value_start + end)
            .or_else(|| rest[value_start..].find(if json_value { '}' } else { '\n' }).map(|end| value_start + end))
            .unwrap_or(rest.len());
        output.push_str(REDACTED);
        if json_value && value_end < rest.len() { output.push('"'); }
        redactions += 1;
        cursor += value_end;
    }
    (output, redactions)
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;

    struct ReferenceObservabilityAdapter;

    #[async_trait]
    impl ObservabilityAdapter for ReferenceObservabilityAdapter {
        fn name(&self) -> &str { "reference-observability" }
        async fn query(&self, request: ObservabilityQuery) -> Result<ObservabilitySnapshot> {
            request.validate()?;
            let event = ObservabilityEvent {
                timestamp_ms: request.started_at_ms,
                correlation_id: request.correlation_id.clone(),
                message: "deploy completed password=super-secret".into(),
                fields: BTreeMap::from([
                    ("environment".into(), request.environment.clone()),
                    ("service".into(), request.service.clone()),
                    ("token".into(), "should-not-leak".into()),
                ]),
            };
            ObservabilitySnapshot {
                source_url: Some("https://observability.example/query/42".into()),
                request,
                events: vec![event],
                truncated: false,
                redacted_fields: 0,
            }.redact()
        }
    }

    fn query() -> ObservabilityQuery {
        ObservabilityQuery { environment: "dev".into(), service: "api".into(), started_at_ms: 1_000, ended_at_ms: 2_000, correlation_id: Some("corr-1".into()), query: "level:error".into(), max_events: 10 }
    }

    #[tokio::test]
    async fn adapter_returns_bounded_scoped_observations() {
        let snapshot = ReferenceObservabilityAdapter.query(query()).await.unwrap();
        assert_eq!(snapshot.request.environment, "dev");
        assert_eq!(snapshot.request.service, "api");
        assert_eq!(snapshot.events.len(), 1);
        assert!(snapshot.events[0].message.contains(REDACTED));
        assert_eq!(snapshot.events[0].fields["token"], REDACTED);
    }

    #[test]
    fn evidence_retains_raw_query_and_source_link_but_is_inference() {
        let snapshot = ObservabilitySnapshot { source_url: Some("https://observability.example/query/7".into()), request: query(), events: Vec::new(), truncated: true, redacted_fields: 0 };
        let evidence = ObservabilityEvidence::new("operation-1", snapshot).unwrap();
        assert_eq!(evidence.snapshot.request.query, "level:error");
        assert_eq!(evidence.snapshot.source_url.as_deref(), Some("https://observability.example/query/7"));
        assert!(evidence.inference);
    }

    #[test]
    fn scope_and_limit_are_rejected_before_adapter_access() {
        let mut request = query();
        request.max_events = 0;
        assert!(request.validate().is_err());
        request = query();
        request.started_at_ms = 3_000;
        assert!(request.validate().is_err());
    }

    #[test]
    fn out_of_scope_events_are_rejected() {
        let snapshot = ObservabilitySnapshot { source_url: None, request: query(), events: vec![ObservabilityEvent { timestamp_ms: 2_001, correlation_id: None, message: "outside".into(), fields: BTreeMap::new() }], truncated: false, redacted_fields: 0 };
        assert!(snapshot.redact().is_err());
    }

    #[test]
    fn sensitive_text_is_redacted_without_losing_non_secret_context() {
        let (safe, count) = redact_sensitive("status=failed token=abc service=api");
        assert_eq!(safe, "status=failed token=[REDACTED] service=api");
        assert_eq!(count, 1);
    }
}