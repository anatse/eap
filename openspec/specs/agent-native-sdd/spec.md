# Agent-native specification development

## Purpose

Дать агенту работать по спецификации системы как по маршруту: находить
требования и изменения по смыслу, видеть принятые задачи своего репозитория и
оставлять следы, по которым каждый артефакт возводится к требованию, которое
его породило.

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

### Requirement: An agent can find current files by meaning
<!-- id: REQ-AGENT-SDD-004 -->
The platform MUST expose semantic retrieval over the current text files of a
repository while retaining the exact indexed blob identity and embedding model.

#### Scenario: Semantic file search returns an inspectable source
- **WHEN** an authorized agent searches for a natural-language description of
  behavior in a repository
- **THEN** the result contains the file path, indexed blob oid and vector distance
- **AND** the agent can fetch the same blob version using the returned identity

#### Scenario: Semantic file search respects repository ACLs
- **WHEN** an agent lacks read access to a repository
- **THEN** the semantic file search is rejected before vector retrieval

### Requirement: An agent can find Merge Requests by meaning
<!-- id: REQ-AGENT-SDD-005 -->
The platform MUST expose semantic retrieval over a repository's Merge Request
title and description while retaining the embedding model and the source
branch revision captured for each result.

#### Scenario: Semantic MR search returns review context
- **WHEN** an authorized agent searches for a natural-language description of
  a change or review context
- **THEN** the result contains the Merge Request id, title, description and
  vector distance
- **AND** it contains the indexed source branch SHA when that branch revision
  was available

#### Scenario: Semantic MR search respects repository ACLs
- **WHEN** an agent lacks read access to the target repository
- **THEN** the semantic Merge Request search is rejected before vector
  retrieval

### Requirement: An agent can find OpenSpec requirements by meaning
<!-- id: REQ-AGENT-SDD-006 -->
The platform MUST expose semantic retrieval over the current projected
OpenSpec requirements while retaining the stable requirement key and the
source revision from which the requirement was indexed.

#### Scenario: Semantic requirement search returns traceable context
- **WHEN** an authorized agent searches for a natural-language description of
  required behavior
- **THEN** the result contains the capability key, stable requirement key,
  requirement text and vector distance
- **AND** it contains the source SHA of the current OpenSpec projection
<!-- verify: context=ci/spec-requirement-search; command=cargo test --locked -p server -->

#### Scenario: Semantic requirement search respects repository ACLs
- **WHEN** an agent lacks read access to the repository containing the
  OpenSpec projection
- **THEN** the semantic requirement search is rejected before vector
  retrieval

### Requirement: An agent can find architecture elements by meaning
<!-- id: REQ-AGENT-SDD-007 -->
The platform MUST expose semantic retrieval over the current projected
architecture model while retaining the author-controlled stable element ID,
element kind and source revision from which the element was indexed.

#### Scenario: Semantic architecture search returns a traceable boundary
- **WHEN** an authorized agent searches for a natural-language description of
  an architectural boundary or component
- **THEN** the result contains the element name, kind and vector distance
- **AND** it contains the stable element ID and source SHA of the current
  architecture projection

#### Scenario: Semantic architecture search respects repository ACLs
- **WHEN** an agent lacks read access to the repository containing the
  architecture model
- **THEN** the semantic architecture search is rejected before vector
  retrieval

### Requirement: An agent can find decision rationale by meaning
<!-- id: REQ-AGENT-SDD-008 -->
The platform MUST expose semantic retrieval over ADR-like decision records
while retaining their author kind and links to the commit or Merge Request
that motivated the decision.

#### Scenario: Semantic decision search returns rationale links
- **WHEN** an authorized agent searches for a natural-language description of
  a design trade-off or rationale
- **THEN** the result contains the decision title, body and vector distance
- **AND** it contains the source commit or Merge Request link when present
- **AND** it retains whether the decision was recorded by a human or an agent

#### Scenario: Semantic decision search respects repository ACLs
- **WHEN** an agent lacks read access to the repository containing a decision
- **THEN** the semantic decision search is rejected before vector retrieval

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
