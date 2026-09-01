## ADDED Requirements

### Requirement: Agent-produced artifacts retain specification origin
<!-- id: REQ-AGENT-SDD-003 -->
The platform MUST be able to explain which scoped repository change and
adopted agent task produced an agent-created commit or Merge Request.

#### Scenario: A coordinator follows a change to an agent artifact
- **WHEN** an authorized coordinator reads a traceable System change
- **THEN** the response contains the requirement delta, repository change,
  adopted task, agent action and resulting commit or Merge Request references
- **AND** repositories the caller cannot read are absent from the response
