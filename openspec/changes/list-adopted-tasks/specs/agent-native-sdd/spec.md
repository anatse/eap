## ADDED Requirements

### Requirement: An agent can list adopted tasks for a change
<!-- id: REQ-AGENT-SDD-003 -->
The coordinator MUST be able to read adopted queue tasks grouped by scoped
implementation repository.

#### Scenario: The task view is grouped by repository
- **WHEN** an authorized agent calls `list_change_tasks`
- **THEN** the response contains one group per readable scoped repository
- **AND** each task carries both traceability foreign-key identifiers
