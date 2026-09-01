## ADDED Requirements

### Requirement: An agent can create a coordinated workspace
<!-- id: REQ-AGENT-SDD-025 -->
The platform MUST provide a durable workspace identity for a System-level
change and create one branch from the immutable snapshot baseline for each
implementation repository in scope.

#### Scenario: Repeating creation is idempotent
- **WHEN** an authorized agent requests a workspace with the same System,
  change and workspace key more than once
- **THEN** the platform returns the same workspace identity and branch names
- **AND** it does not create a second branch set

#### Scenario: Partial branch creation remains visible
- **WHEN** branch creation succeeds in one repository but fails in another
- **THEN** the workspace result records each repository independently
- **AND** the overall status is `PARTIAL` rather than falsely reporting ready
