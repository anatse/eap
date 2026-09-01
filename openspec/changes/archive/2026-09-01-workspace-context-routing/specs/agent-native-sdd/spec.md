## ADDED Requirements

### Requirement: An agent can receive routed workspace context
<!-- id: REQ-AGENT-SDD-026 -->
The platform MUST expose the changed files and linked agent tasks for each
readable repository in a coordinated workspace.

#### Scenario: Context follows the workspace baseline
- **WHEN** an agent changes a file on one coordinated workspace branch
- **THEN** the workspace context returns that file relative to the immutable
  snapshot baseline
- **AND** it returns tasks linked to that repository's `repository_change`

#### Scenario: Repository access remains bounded
- **WHEN** the caller can read the System but cannot read one implementation
  repository
- **THEN** that repository is omitted from workspace context
- **AND** no task or file from it is returned
