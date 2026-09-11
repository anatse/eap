// `agent-call-observability` task 1.3 e2e demo marker: this write, and
// the read-only `list_capabilities` call made moments earlier through
// the same Agent Run's own grant token, both appear together in this
// run's own timeline (GET /repos/{id}/agent-runs/{run_id} -> timeline),
// proving REQ-AOBS-001/002 live on dogfood, not just in unit tests.
pub fn agent_call_observability_task1_3_demo_marker() -> bool {
    true
}
