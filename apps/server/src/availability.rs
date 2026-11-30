//! Per-operation availability accounting for the service-availability capability.
//!
//! The counters deliberately measure user-visible operation outcomes, not
//! process liveness. A health probe can stay green while one operation class
//! is failing; the class counters make that failure visible without
//! contaminating the other classes.

use axum::{
    extract::{Request, State},
    http::{header, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use std::sync::{atomic::{AtomicBool, Ordering}, Arc, Mutex};
use std::time::Duration;

use crate::state::AppState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationClass {
    RepositoryRead,
    RepositoryWrite,
    Api,
    Degraded,
}

#[derive(Debug, Clone, Copy)]
pub enum MirrorSyncDirection {
    Pull,
    Push,
}

impl MirrorSyncDirection {
    fn label(self) -> &'static str {
        match self {
            Self::Pull => "pull",
            Self::Push => "push",
        }
    }
}

const MIRROR_SYNC_DURATION_BUCKETS: [f64; 8] = [0.1, 0.5, 1.0, 5.0, 15.0, 60.0, 180.0, 300.0];

#[derive(Debug, Default)]
struct DurationHistogram {
    buckets: [u64; MIRROR_SYNC_DURATION_BUCKETS.len()],
    count: u64,
    sum_seconds: f64,
}

#[derive(Debug, Default)]
struct MirrorDurationHistograms {
    pull: DurationHistogram,
    push: DurationHistogram,
}

impl OperationClass {
    const ALL: [Self; 4] = [Self::RepositoryRead, Self::RepositoryWrite, Self::Api, Self::Degraded];

    fn index(self) -> usize {
        match self {
            Self::RepositoryRead => 0,
            Self::RepositoryWrite => 1,
            Self::Api => 2,
            Self::Degraded => 3,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::RepositoryRead => "repository_read",
            Self::RepositoryWrite => "repository_write",
            Self::Api => "api_merge_request",
            Self::Degraded => "degraded",
        }
    }

    fn slo_target(self) -> f64 {
        match self {
            Self::RepositoryRead | Self::Api => 0.9999,
            Self::RepositoryWrite => 0.9995,
            Self::Degraded => 0.995,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Counts {
    total: u64,
    successful: u64,
}

#[derive(Debug, Default)]
pub struct AvailabilityMetrics {
    counts: Mutex<[Counts; 4]>,
    identity_state_stale: AtomicBool,
    mirror_sync_durations: Mutex<MirrorDurationHistograms>,
}

impl AvailabilityMetrics {
    pub fn mark_identity_state_stale(&self, stale: bool) {
        self.identity_state_stale.store(stale, Ordering::Relaxed);
    }

    pub fn observe_mirror_sync_duration(&self, direction: MirrorSyncDirection, duration: Duration) {
        let mut histograms = self.mirror_sync_durations.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let histogram = match direction {
            MirrorSyncDirection::Pull => &mut histograms.pull,
            MirrorSyncDirection::Push => &mut histograms.push,
        };
        let seconds = duration.as_secs_f64();
        histogram.count = histogram.count.saturating_add(1);
        histogram.sum_seconds += seconds;
        for (count, bound) in histogram.buckets.iter_mut().zip(MIRROR_SYNC_DURATION_BUCKETS) {
            if seconds <= bound {
                *count = count.saturating_add(1);
            }
        }
    }

    // OperationClass exhaustively maps into the fixed count array.
    #[allow(clippy::indexing_slicing)]
    pub fn observe(&self, class: OperationClass, successful: bool) {
        let mut counts = self.counts.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let current = &mut counts[class.index()];
        current.total = current.total.saturating_add(1);
        if successful {
            current.successful = current.successful.saturating_add(1);
        }
    }

    #[cfg(test)]
    // OperationClass exhaustively maps into the fixed count array.
    #[allow(clippy::indexing_slicing)]
    pub fn availability(&self, class: OperationClass) -> f64 {
        let counts = self.counts.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let current = counts[class.index()];
        if current.total == 0 {
            1.0
        } else {
            current.successful as f64 / current.total as f64
        }
    }

    // OperationClass exhaustively maps into the fixed count array.
    #[allow(clippy::indexing_slicing)]
    pub fn render_prometheus(&self) -> String {
        let counts = self.counts.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut output = String::from(
            "# HELP platform_operation_requests_total User-visible operation outcomes.\n# TYPE platform_operation_requests_total counter\n",
        );
        for class in OperationClass::ALL {
            let current = counts[class.index()];
            output.push_str(&format!(
                "platform_operation_requests_total{{class=\"{}\",outcome=\"success\"}} {}\n",
                class.label(), current.successful
            ));
            output.push_str(&format!(
                "platform_operation_requests_total{{class=\"{}\",outcome=\"failure\"}} {}\n",
                class.label(), current.total.saturating_sub(current.successful)
            ));
        }
        output.push_str(
            "# HELP platform_identity_state_stale Whether startup used persisted identity state because the provider was unavailable.\n# TYPE platform_identity_state_stale gauge\nplatform_identity_state_stale{source=\\\"jwks\\\"} ",
        );
        output.push_str(if self.identity_state_stale.load(Ordering::Relaxed) { "1\n" } else { "0\n" });
        output.push_str(
            "# HELP platform_operation_availability_ratio Successful user-visible operations divided by all observed operations.\n# TYPE platform_operation_availability_ratio gauge\n",
        );
        for class in OperationClass::ALL {
            let current = counts[class.index()];
            let ratio = if current.total == 0 { 1.0 } else { current.successful as f64 / current.total as f64 };
            output.push_str(&format!(
                "platform_operation_availability_ratio{{class=\"{}\",window=\"process\"}} {:.6}\n",
                class.label(), ratio
            ));
            output.push_str(&format!(
                "platform_operation_slo_target{{class=\"{}\",window=\"30d\"}} {:.6}\n",
                class.label(), class.slo_target()
            ));
        }
        let durations = self.mirror_sync_durations.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        output.push_str(
            "# HELP platform_mirror_sync_duration_seconds Duration of mirror fetch and push operations.\n# TYPE platform_mirror_sync_duration_seconds histogram\n",
        );
        for (direction, histogram) in [(MirrorSyncDirection::Pull, &durations.pull), (MirrorSyncDirection::Push, &durations.push)] {
            for (bound, count) in MIRROR_SYNC_DURATION_BUCKETS.iter().zip(histogram.buckets.iter()) {
                output.push_str(&format!(
                    "platform_mirror_sync_duration_seconds_bucket{{direction=\"{}\",le=\"{bound}\"}} {count}\n",
                    direction.label()
                ));
            }
            output.push_str(&format!(
                "platform_mirror_sync_duration_seconds_bucket{{direction=\"{}\",le=\"+Inf\"}} {}\n",
                direction.label(), histogram.count
            ));
            output.push_str(&format!(
                "platform_mirror_sync_duration_seconds_sum{{direction=\"{}\"}} {:.6}\nplatform_mirror_sync_duration_seconds_count{{direction=\"{}\"}} {}\n",
                direction.label(), histogram.sum_seconds, direction.label(), histogram.count
            ));
        }
        output
    }
}

/// Maps transport paths to the user-visible operation class. Health and
/// metrics endpoints are intentionally excluded: neither is evidence that a
/// repository or API operation was successfully served.
pub fn classify_request(method: &str, path: &str) -> Option<OperationClass> {
    if matches!(path, "/healthz" | "/metrics") {
        return None;
    }
    if path.starts_with("/search/") || path.starts_with("/mcp") || path.contains("/agent-runs") || path.starts_with("/cluster/backfills") {
        return Some(OperationClass::Degraded);
    }
    if path.contains("/merge-requests") {
        return Some(OperationClass::Api);
    }
    if is_git_transport(path) {
        return Some(if is_read_method(method) { OperationClass::RepositoryRead } else { OperationClass::RepositoryWrite });
    }
    Some(OperationClass::Api)
}

fn is_git_transport(path: &str) -> bool {
    path.ends_with(".git") || path.contains(".git/")
}

fn is_read_method(method: &str) -> bool {
    matches!(method, "GET" | "HEAD")
}

/// Records the status of each real public request after the handler has run.
/// 4xx responses are handled service responses (bad credentials, missing
/// resource, invalid input); only 5xx responses count as an availability
/// failure. This keeps client mistakes from consuming the service SLO.
pub async fn observe_request(State(metrics): State<Arc<AvailabilityMetrics>>, request: Request, next: Next) -> Response {
    let class = classify_request(request.method().as_str(), request.uri().path());
    let response = next.run(request).await;
    if let Some(class) = class {
        metrics.observe(class, response.status().as_u16() < 500);
    }
    response
}

pub async fn metrics(State(state): State<AppState>) -> Response {
    let mut output = state.availability.render_prometheus();
    let queue_metrics = sqlx::query_as::<_, (i64, Option<f64>, i64, i64)>(
        "SELECT
            count(*) FILTER (WHERE due_at <= NOW())::BIGINT,
            EXTRACT(EPOCH FROM (NOW() - min(due_at) FILTER (WHERE due_at <= NOW())))::DOUBLE PRECISION,
            count(*) FILTER (WHERE lease_until > NOW())::BIGINT,
            (SELECT count(*) FROM mirror_sync_slot_lease WHERE lease_until > NOW())::BIGINT
         FROM mirror_sync_work",
    )
    .fetch_one(&state.db_pool)
    .await;
    match queue_metrics {
        Ok((backlog, oldest_lag_seconds, active_work_leases, active_slots)) => {
            output.push_str("# HELP platform_mirror_sync_queue_metrics_available Whether durable mirror queue metrics were read successfully.\\n# TYPE platform_mirror_sync_queue_metrics_available gauge\\nplatform_mirror_sync_queue_metrics_available 1\\n");
            output.push_str("# HELP platform_mirror_sync_queue_backlog_due Number of mirror work items due now.\\n# TYPE platform_mirror_sync_queue_backlog_due gauge\\n");
            output.push_str(&format!("platform_mirror_sync_queue_backlog_due {backlog}\\n"));
            output.push_str("# HELP platform_mirror_sync_queue_oldest_lag_seconds Age of the oldest due mirror work item.\\n# TYPE platform_mirror_sync_queue_oldest_lag_seconds gauge\\n");
            output.push_str(&format!("platform_mirror_sync_queue_oldest_lag_seconds {:.3}\\n", oldest_lag_seconds.unwrap_or(0.0).max(0.0)));
            output.push_str("# HELP platform_mirror_sync_queue_active_work_leases Number of currently leased mirror work items.\\n# TYPE platform_mirror_sync_queue_active_work_leases gauge\\n");
            output.push_str(&format!("platform_mirror_sync_queue_active_work_leases {active_work_leases}\\n"));
            output.push_str("# HELP platform_mirror_sync_active_slots Number of active cluster-wide mirror concurrency slots.\\n# TYPE platform_mirror_sync_active_slots gauge\\n");
            output.push_str(&format!("platform_mirror_sync_active_slots {active_slots}\\n"));
        }
        Err(error) => {
            tracing::warn!(error = %error, "metrics: failed to read mirror sync queue gauges");
            output.push_str("# HELP platform_mirror_sync_queue_metrics_available Whether durable mirror queue metrics were read successfully.\\n# TYPE platform_mirror_sync_queue_metrics_available gauge\\nplatform_mirror_sync_queue_metrics_available 0\\n");
            output.push_str("platform_mirror_sync_queue_backlog_due 0\\nplatform_mirror_sync_queue_oldest_lag_seconds 0\\nplatform_mirror_sync_queue_active_work_leases 0\\nplatform_mirror_sync_active_slots 0\\n");
        }
    }
    (StatusCode::OK, [(header::CONTENT_TYPE, "text/plain; version=0.0.4; charset=utf-8")], output).into_response()
}

#[cfg(test)]
mod tests {
    use super::{classify_request, AvailabilityMetrics, OperationClass};

    #[test]
    fn write_failures_are_isolated_from_reads_and_health_is_not_a_sample() {
        let metrics = AvailabilityMetrics::default();
        assert_eq!(classify_request("GET", "/healthz"), None);
        metrics.observe(OperationClass::RepositoryWrite, false);
        metrics.observe(OperationClass::RepositoryRead, true);
        assert_eq!(metrics.availability(OperationClass::RepositoryWrite), 0.0);
        assert_eq!(metrics.availability(OperationClass::RepositoryRead), 1.0);
    }

    #[test]
    fn search_failure_is_isolated_from_primary_operation_classes() {
        let metrics = AvailabilityMetrics::default();
        assert_eq!(classify_request("GET", "/search/code"), Some(OperationClass::Degraded));
        metrics.observe(OperationClass::Degraded, false);
        metrics.observe(OperationClass::RepositoryRead, true);
        metrics.observe(OperationClass::RepositoryWrite, true);
        assert_eq!(metrics.availability(OperationClass::Degraded), 0.0);
        assert_eq!(metrics.availability(OperationClass::RepositoryRead), 1.0);
        assert_eq!(metrics.availability(OperationClass::RepositoryWrite), 1.0);
    }

    #[test]
    fn git_read_and_write_paths_are_not_collapsed_into_http_api() {
        assert_eq!(classify_request("GET", "/unclaimed/demo.git/info/refs"), Some(OperationClass::RepositoryRead));
        assert_eq!(classify_request("POST", "/unclaimed/demo.git/git-receive-pack"), Some(OperationClass::RepositoryWrite));
        assert_eq!(classify_request("GET", "/repos/id/merge-requests"), Some(OperationClass::Api));
    }
}
