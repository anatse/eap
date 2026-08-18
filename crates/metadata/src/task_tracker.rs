//! `TaskTrackerConnector` (P2-7, `P2-T5, part 2`, `ARCHITECTURE.md` §4.8)
//! — "a small trait — `resolve()` to fetch a human-readable title for
//! display, `transition()` to optionally close/move a ticket when the
//! referencing commit lands on the default branch." Both calls are
//! best-effort and async, per that same section: a tracker outage delays
//! a title or a transition, it never blocks indexing a commit.
//!
//! **Moved here from `apps/server` (UI-8d)**: `crates/agentgw`'s own new
//! `resolve_task_references` MCP tool needs a *live* tracker fetch, not
//! just this module's own cached `resolved_title` (a `metadata::TaskReference`
//! field, written by `apps/server::indexer`'s best-effort call at index
//! time). `agentgw` is a library crate and `apps/server` is bin-only, so
//! `agentgw` cannot depend on it at all -- `metadata` is the one crate
//! both already depend on, making it the real, minimal-new-edges home
//! for this trait, not a new shared crate.
//!
//! **Dev-target decision (recorded in `tasks/phase-2-context.md` before
//! this module was originally written, per that task's own instruction):
//! a reference HTTP double, not a real Jira instance** — this sandbox
//! has no Jira credentials or reachable instance. [`HttpTaskTrackerConnector`]
//! speaks a minimal, honestly-documented REST shape
//! (`GET /issue/{key}`, `POST /issue/{key}/transition`) — **not** a
//! byte-faithful clone of Jira's real API (which needs a transition-ID
//! lookup step, OAuth, project metadata this task's DoD doesn't ask
//! for). `scripts/task-tracker-reference-server.py` is the standalone
//! reference implementation of that shape, mirroring P1-14's own
//! `scripts/webhook-receiver-example.py` precedent; the automated test
//! suite instead spins up a real in-process `axum` server (matching how
//! P1-14's own chaos tests build their webhook receiver), since the
//! Python script has no clean per-test spawn/teardown story.
//!
//! **A single connector instance serves every `tracker_name`, a named
//! simplification.** `task_reference_pattern.tracker_name` exists so a
//! real multi-tracker deployment (Jira *and* ServiceNow, say) could
//! route by name to the right connector — this task demoes exactly one
//! real connector, so a name→connector registry is future work for
//! whoever adds the second one, not built ahead of that need.

use async_trait::async_trait;
use common::{Error, Result};

#[async_trait]
pub trait TaskTrackerConnector: Send + Sync {
    /// A human-readable title for `reference` (e.g. `"ACME-123"`), or
    /// `Ok(None)` if the tracker has no such issue — a real, ordinary
    /// answer, not an error.
    async fn resolve(&self, reference: &str) -> Result<Option<String>>;

    /// Best-effort: moves `reference` to `to_state` (e.g. `"Done"`).
    async fn transition(&self, reference: &str, to_state: &str) -> Result<()>;
}

pub struct HttpTaskTrackerConnector {
    base_url: String,
    http: reqwest::Client,
}

impl HttpTaskTrackerConnector {
    pub fn new(base_url: String) -> Self {
        Self {
            base_url,
            http: reqwest::Client::new(),
        }
    }
}

#[async_trait]
impl TaskTrackerConnector for HttpTaskTrackerConnector {
    async fn resolve(&self, reference: &str) -> Result<Option<String>> {
        let url = format!("{}/issue/{reference}", self.base_url);
        let response = self.http.get(&url).send().await.map_err(|e| {
            Error::Unavailable(format!("failed to reach task tracker at {url}: {e}"))
        })?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !response.status().is_success() {
            return Err(Error::Other(format!(
                "task tracker returned {} resolving {reference}",
                response.status()
            )));
        }
        let body: serde_json::Value = response.json().await.map_err(|e| {
            Error::Other(format!(
                "malformed task tracker response for {reference}: {e}"
            ))
        })?;
        Ok(body
            .get("title")
            .and_then(|t| t.as_str())
            .map(str::to_string))
    }

    async fn transition(&self, reference: &str, to_state: &str) -> Result<()> {
        let url = format!("{}/issue/{reference}/transition", self.base_url);
        let response = self
            .http
            .post(&url)
            .json(&serde_json::json!({ "state": to_state }))
            .send()
            .await
            .map_err(|e| {
                Error::Unavailable(format!("failed to reach task tracker at {url}: {e}"))
            })?;
        if !response.status().is_success() {
            return Err(Error::Other(format!(
                "task tracker returned {} transitioning {reference} to {to_state:?}",
                response.status()
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        extract::Path,
        http::StatusCode,
        response::IntoResponse,
        routing::{get, post},
        Json, Router,
    };
    use std::collections::HashMap;
    use std::sync::Mutex;

    /// A real in-process HTTP double speaking this module's own minimal
    /// REST shape — the same "real bound listener, real `axum::serve`"
    /// pattern P1-14's chaos tests use for their own webhook receiver,
    /// not a mocked trait impl. In-memory issue state (title + current
    /// state), seeded by the test, mutated for real by a real `POST`.
    struct ReferenceTracker {
        base_url: String,
    }

    fn spawn_reference_tracker(issues: HashMap<String, (String, String)>) -> ReferenceTracker {
        let issues = std::sync::Arc::new(Mutex::new(issues));

        let get_issues = issues.clone();
        let get_handler = move |Path(key): Path<String>| {
            let issues = get_issues.clone();
            async move {
                let issues = issues.lock().unwrap();
                match issues.get(&key) {
                    Some((title, state)) => {
                        Json(serde_json::json!({ "key": key, "title": title, "state": state }))
                            .into_response()
                    }
                    None => StatusCode::NOT_FOUND.into_response(),
                }
            }
        };

        let post_issues = issues.clone();
        let post_handler = move |Path(key): Path<String>, Json(body): Json<serde_json::Value>| {
            let issues = post_issues.clone();
            async move {
                let mut issues = issues.lock().unwrap();
                let Some(entry) = issues.get_mut(&key) else {
                    return StatusCode::NOT_FOUND.into_response();
                };
                let Some(new_state) = body.get("state").and_then(|s| s.as_str()) else {
                    return StatusCode::BAD_REQUEST.into_response();
                };
                entry.1 = new_state.to_string();
                StatusCode::OK.into_response()
            }
        };

        let app = Router::new()
            .route("/issue/{key}", get(get_handler))
            .route("/issue/{key}/transition", post(post_handler));

        let listener = std::net::TcpListener::bind("127.0.0.1:0")
            .expect("failed to bind the reference tracker double");
        listener
            .set_nonblocking(true)
            .expect("failed to set the reference tracker double non-blocking");
        let addr = listener.local_addr().unwrap();
        let tokio_listener = tokio::net::TcpListener::from_std(listener).unwrap();
        tokio::spawn(async move {
            axum::serve(tokio_listener, app).await.unwrap();
        });

        ReferenceTracker {
            base_url: format!("http://{addr}"),
        }
    }

    #[tokio::test]
    async fn resolve_returns_the_real_title_from_a_real_http_double() {
        let tracker = spawn_reference_tracker(HashMap::from([(
            "ACME-123".to_string(),
            ("Fix the thing".to_string(), "Open".to_string()),
        )]));
        let connector = HttpTaskTrackerConnector::new(tracker.base_url);

        let title = connector.resolve("ACME-123").await.unwrap();
        assert_eq!(title, Some("Fix the thing".to_string()));
    }

    #[tokio::test]
    async fn resolve_returns_none_for_an_issue_the_tracker_does_not_have() {
        let tracker = spawn_reference_tracker(HashMap::new());
        let connector = HttpTaskTrackerConnector::new(tracker.base_url);

        assert_eq!(connector.resolve("ACME-999").await.unwrap(), None);
    }

    #[tokio::test]
    async fn transition_really_changes_the_trackers_own_state() {
        let tracker = spawn_reference_tracker(HashMap::from([(
            "ACME-123".to_string(),
            ("Fix the thing".to_string(), "Open".to_string()),
        )]));
        let connector = HttpTaskTrackerConnector::new(tracker.base_url.clone());

        connector.transition("ACME-123", "Done").await.unwrap();

        // Verified independently of the connector's own success return --
        // a real second HTTP call against the same double confirms the
        // state genuinely changed, not just that the request didn't error.
        let http = reqwest::Client::new();
        let body: serde_json::Value = http
            .get(format!("{}/issue/ACME-123", tracker.base_url))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(body["state"], "Done");
    }

    #[tokio::test]
    async fn transitioning_an_unknown_issue_is_a_real_error() {
        let tracker = spawn_reference_tracker(HashMap::new());
        let connector = HttpTaskTrackerConnector::new(tracker.base_url);
        assert!(connector.transition("ACME-404", "Done").await.is_err());
    }

    #[tokio::test]
    async fn an_unreachable_tracker_is_a_real_unavailable_error_not_a_panic() {
        // Nothing is listening on this port -- a genuinely unreachable
        // tracker, the same real-outage shape ARCHITECTURE.md's own
        // "a Jira outage delays a status transition" describes.
        let connector = HttpTaskTrackerConnector::new("http://127.0.0.1:1".to_string());
        let err = connector.resolve("ACME-1").await.unwrap_err();
        assert!(matches!(err, Error::Unavailable(_)), "got {err:?}");
    }
}
