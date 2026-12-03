## ADDED Requirements

### Requirement: An agent can compare workspace baselines
<!-- id: REQ-AGENT-SDD-024 -->
The coordinator MUST be able to compare each readable implementation
repository's current default-branch tip with the immutable snapshot recorded
for a System-level change.

#### Scenario: The workspace reports divergence
- **WHEN** an authorized agent calls `get_workspace_status`
- **THEN** each readable scoped repository includes its lifecycle status,
  baseline SHA and current SHA
- **AND** `diverged` is true when the current tip differs from the snapshot
