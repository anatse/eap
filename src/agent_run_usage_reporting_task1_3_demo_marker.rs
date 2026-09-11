// `agent-run-usage-reporting` task 1.3 e2e demo marker: this write was
// proposed after a real `transition_agent_run` MCP call, made through this
// same Agent Run's own grant token against the live dogfood MCP endpoint,
// reported input_tokens=18234, output_tokens=4211, reported_cost_micros=152300,
// usage_source="claude-code-cli" on transitioning to `completed`. Those values
// round-tripped intact through `get_agent_run` (REST/MCP), proving REQ-AOBS-003
// live on dogfood, not just in unit tests.
pub fn agent_run_usage_reporting_task1_3_demo_marker() -> bool {
    true
}
