# Agent-native specification development

## Requirements

### Requirement: An agent can inspect adopted change tasks by repository
<!-- id: REQ-AGENT-SDD-001 -->
The platform MUST expose the adopted tasks of a System-level change together
with the implementation repository and lifecycle status that own each task.

#### Scenario: The coordinator sees only traceable queue items
- **WHEN** an authorized coordinator reads an adopted change
- **THEN** each visible repository contains only tasks linked to that change's
  `repository_change` row
- **AND** every returned task retains its source `spec_change_task` link

### Requirement: Repository ACLs apply to task aggregation
<!-- id: REQ-AGENT-SDD-002 -->
The platform MUST omit task groups for implementation repositories the caller
cannot read, even when the caller can read the System-level change itself.

#### Scenario: A coordinator cannot use aggregation to bypass repository ACLs
- **WHEN** the caller lacks read access to one scoped implementation repository
- **THEN** that repository's tasks are absent from the aggregated result

### Requirement: Agent-produced artifacts retain specification origin
<!-- id: REQ-AGENT-SDD-003 -->
The platform MUST be able to explain which scoped repository change and
adopted agent task produced an agent-created commit or Merge Request.

#### Scenario: A coordinator follows a change to an agent artifact
- **WHEN** an authorized coordinator reads a traceable System change
- **THEN** the response contains the requirement delta, repository change,
  adopted task, agent action and resulting commit or Merge Request references
- **AND** repositories the caller cannot read are absent from the response
