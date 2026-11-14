//! What ended a failed managed Job (run-time-limits REQ-RTL-004): the kernel kill for memory, the Job's own deadline, or the
//! worker exiting with an error. The three are different faults of different owners, so the run records them under different
//! outcomes instead of one `job_failed` that hides which.

use serde_json::Value;

/// The outcome and summary a failed Job's run is closed with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FailedJobOutcome {
    pub outcome: &'static str,
    pub summary: &'static str,
}

/// `job` is the Job object, `pods` the pods of that Job, both as the cluster returns them.
///
/// A pod killed for memory ends the Job with the same `BackoffLimitExceeded` as any other crash (the Job has `backoffLimit: 0`), so the
/// pod's terminated reason is read first. The Job's own `DeadlineExceeded` has no pod left to read: Kubernetes deletes it.
pub(crate) fn failed_job_outcome(job: &Value, pods: &[Value]) -> FailedJobOutcome {
    let oom_killed = pods.iter().any(|pod| {
        pod.pointer("/status/containerStatuses").and_then(Value::as_array).is_some_and(|statuses| {
            statuses.iter().any(|status| status.pointer("/state/terminated/reason").and_then(Value::as_str) == Some("OOMKilled"))
        })
    });
    if oom_killed {
        return FailedJobOutcome { outcome: "job_oom", summary: "managed Kubernetes Job killed for memory (OOMKilled)" };
    }
    let past_deadline = job.pointer("/status/conditions").and_then(Value::as_array).is_some_and(|conditions| {
        conditions.iter().any(|condition| {
            condition.get("type").and_then(Value::as_str) == Some("Failed") && condition.get("reason").and_then(Value::as_str) == Some("DeadlineExceeded")
        })
    });
    if past_deadline {
        return FailedJobOutcome { outcome: "job_deadline", summary: "managed Kubernetes Job exceeded its active deadline" };
    }
    FailedJobOutcome { outcome: "job_failed", summary: "managed Kubernetes Job failed" }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each fixture is one real Job (and its pod) read from the platform-dev cluster on 2026-11-14 with `kubectl get -o json`, cut to
    /// metadata, `activeDeadlineSeconds`, `backoffLimit` and `status` (the pod template carries nothing the outcome reads).
    fn recorded(text: &str) -> (Value, Vec<Value>) {
        let value: Value = serde_json::from_str(text).unwrap();
        (value["job"].clone(), value["pods"].as_array().cloned().unwrap_or_default())
    }

    fn outcome_of(text: &str) -> &'static str {
        let (job, pods) = recorded(text);
        failed_job_outcome(&job, &pods).outcome
    }

    #[test]
    fn a_pod_killed_for_memory_is_job_oom() {
        assert_eq!(outcome_of(include_str!("../tests/fixtures/failed-job-oom.json")), "job_oom");
    }

    #[test]
    fn a_job_past_its_deadline_is_job_deadline() {
        assert_eq!(outcome_of(include_str!("../tests/fixtures/failed-job-deadline.json")), "job_deadline");
    }

    #[test]
    fn a_worker_that_exits_with_an_error_stays_job_failed() {
        assert_eq!(outcome_of(include_str!("../tests/fixtures/failed-job-exit1.json")), "job_failed");
    }

    /// The Job's `BackoffLimitExceeded` is what Kubernetes writes for the OOM kill too: the pod, not the Job condition, tells them apart.
    #[test]
    fn the_job_condition_alone_does_not_make_an_oom() {
        let (job, _) = recorded(include_str!("../tests/fixtures/failed-job-oom.json"));
        assert_eq!(failed_job_outcome(&job, &[]).outcome, "job_failed");
    }
}
