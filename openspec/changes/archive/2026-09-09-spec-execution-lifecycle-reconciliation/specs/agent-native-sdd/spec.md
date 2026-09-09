## ADDED Requirements

### Requirement: OpenSpec execution status reflects durable facts
<!-- id: REQ-AGENT-SDD-027 -->
The platform MUST preserve source checklist completion when it creates adopted
agent tasks and MUST reconcile each scoped repository change from durable task,
artifact, verification, and Merge Request facts.

#### Scenario: Completed source tasks are not reopened
- **WHEN** an OpenSpec change is adopted after one or more source tasks are already marked done
- **THEN** the corresponding adopted tasks are terminal and do not return to the open queue
- **AND** re-adoption does not reopen or duplicate them

#### Scenario: A partial implementation remains visibly incomplete
- **WHEN** some adopted tasks, artifacts, checks, or Merge Requests are still incomplete or failing
- **THEN** the repository change is not reported as completed, verified, or merged
- **AND** the response names the remaining blockers

#### Scenario: A fully verified implementation reaches a terminal state
- **WHEN** all adopted tasks are done, an implementation artifact exists, required verification succeeds, and every scoped Merge Request is merged
- **THEN** the repository change advances through the valid lifecycle edges to `MERGED`
- **AND** the transition and its evidence remain visible in REST, MCP, and the specification history
