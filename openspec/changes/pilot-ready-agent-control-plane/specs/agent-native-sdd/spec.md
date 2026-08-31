## ADDED Requirements

### Requirement: Agent work is represented by a first-class run
<!-- id: REQ-AGENT-SDD-009 -->
The platform MUST represent an external agent execution as a durable Agent Run
linked to its System, OpenSpec change, task, actor, harness, model, Context
Pack, grant, actions, Git artifacts, checks, human decisions, usage, and
outcome.

#### Scenario: One timeline explains an agent execution
- **WHEN** an agent run has proposed changes, received feedback, and finished
- **THEN** REST, MCP, and UI expose one ordered timeline of those facts
- **AND** every server-observed artifact links back to the run
- **AND** caller-reported model usage is marked as caller-reported

#### Scenario: Lifecycle transitions are explicit
- **WHEN** a run is created, started, waiting for feedback or a human, resumed,
  completed, failed, cancelled, or timed out
- **THEN** the platform records a valid state transition and its timestamp
- **AND** terminal states cannot be silently reopened or rewritten

### Requirement: An Agent Run has bounded and revocable authority
<!-- id: REQ-AGENT-SDD-010 -->
The platform MUST derive a short-lived run grant from the approved change and
task scope, including allowed repositories, paths, MCP tools, and expiration.

#### Scenario: A run receives only task-scoped authority
- **WHEN** an authorized human starts a run for one repository task
- **THEN** its grant contains no repository, path, or tool outside the task and
  applicable risk policy
- **AND** every use of that grant is attributed to the run

#### Scenario: Out-of-scope access is denied without disclosure
- **WHEN** the run attempts a forbidden repository, path, or MCP operation
- **THEN** the operation is denied before protected content is returned
- **AND** the denial and policy reason are attached to the run timeline

#### Scenario: Terminal runs lose authority
- **WHEN** a run completes, fails, is cancelled, times out, or is revoked
- **THEN** its grant can no longer authenticate a new operation
- **AND** grant revocation is recorded as a server-confirmed fact

### Requirement: Agent context is reproducible and access-filtered
<!-- id: REQ-AGENT-SDD-011 -->
The platform MUST provide an immutable Context Pack manifest that identifies
the context supplied to a run and pins each authoritative Git-backed entry to a
repository identity and source SHA.

#### Scenario: Context can be reproduced
- **WHEN** an auditor opens a completed run
- **THEN** the run exposes the Context Pack identity and manifest hash
- **AND** every included requirement, snapshot, task, decision, policy, and Git
  source has stable identity and provenance

#### Scenario: Retrieval evidence is not presented as authority
- **WHEN** semantic or code search contributes an item to the Context Pack
- **THEN** the item is labelled as a retrieval result with query and source
- **AND** it is distinguishable from an authoritative requirement or policy

#### Scenario: Context respects repository authorization
- **WHEN** the run cannot read a participating repository or path
- **THEN** no content or metadata from that scope appears in the Context Pack
- **AND** the manifest does not reveal hidden object names

### Requirement: An agent can safely iterate on its workspace branch
<!-- id: REQ-AGENT-SDD-012 -->
The platform MUST provide an MCP operation for committing subsequent multi-file
changes only to the calling run's registered workspace branch.

#### Scenario: A correction advances an owned branch atomically
- **WHEN** the run submits allowed file operations and the current
  `expected_old_sha`
- **THEN** the platform creates a commit and advances only the registered
  workspace ref with compare-and-swap semantics
- **AND** the commit links to the run, task, requirement, and repository change

#### Scenario: A stale or foreign update cannot overwrite work
- **WHEN** `expected_old_sha` is stale, the branch is not owned by the run, or
  any changed path is outside the grant
- **THEN** no commit or ref update is published
- **AND** the conflict or denial is preserved in the run timeline

#### Scenario: Protected branches remain unavailable
- **WHEN** the operation targets a default or protected branch directly
- **THEN** the platform denies the operation regardless of agent-provided input

### Requirement: Review and verification feedback closes the agent loop
<!-- id: REQ-AGENT-SDD-013 -->
The platform MUST expose aggregated merge-request, review, comment, check, and
Merge Gate feedback and route new feedback to the run that produced the
affected artifact.

#### Scenario: A failed check can be corrected by the same run
- **WHEN** a required check fails for an agent commit
- **THEN** the run can read the failing context, annotations, and current Merge
  Gate blockers
- **AND** a permitted correction creates a later commit in the same workspace
- **AND** the recheck result remains linked to the original run

#### Scenario: Feedback delivery is idempotent and policy-controlled
- **WHEN** the same feedback event is delivered more than once
- **THEN** it does not create duplicate run events or duplicate executions
- **AND** automatic run resumption occurs only when policy permits it

### Requirement: Risk decisions are deterministic and explainable
<!-- id: REQ-AGENT-SDD-014 -->
The platform MUST compute a minimum LOW, MEDIUM, or HIGH risk class from
server-observed change facts and apply a versioned policy to authority,
sandboxing, budgets, checks, and human gates.

#### Scenario: Platform facts determine the minimum risk
- **WHEN** a change touches sensitive paths, security or infrastructure,
  public APIs, shared dependencies, deletions, binaries, or protected branches
- **THEN** the policy evaluates those facts deterministically
- **AND** an LLM recommendation cannot lower the computed risk class

#### Scenario: A policy decision remains auditable
- **WHEN** policy allows, denies, or requires a human decision
- **THEN** the run records the policy version, evaluated facts, result, and
  reason
- **AND** policy loaded from an untrusted source branch cannot weaken the
  target-branch policy

#### Scenario: A high-risk action requires a human decision and can resume
- **WHEN** an Agent Run attempts an action whose server-observed facts raise
  the minimum risk to HIGH
- **THEN** the platform persists an `escalate` or `human_gate` evaluation and
  moves a running Agent Run to `waiting_human`
- **AND** the scoped agent grant cannot approve its own evaluation
- **WHEN** an authorized human approves that exact evaluation
- **THEN** the approval records the approver, reason, policy action, and facts
  hash
- **AND** after the Agent Run resumes, only a retry with the same action and
  facts hash is allowed to proceed

### Requirement: Requirement scenarios have executable evidence
<!-- id: REQ-AGENT-SDD-015 -->
The platform MUST link every pilot-critical OpenSpec requirement scenario to a
concrete check context or test command and expose its result to Merge Gate.

#### Scenario: Passing evidence is pinned to the reviewed revision
- **WHEN** a linked check passes for the merge-request head SHA
- **THEN** the requirement scenario displays the check identity, SHA, result,
  and evidence reference

#### Scenario: Missing or stale evidence blocks acceptance
- **WHEN** a required scenario has no result, a failed result, or a result for
  an older revision
- **THEN** Merge Gate reports the scenario as an explicit blocker
- **AND** an agent review cannot satisfy a human-only acceptance gate

### Requirement: A real external agent can execute the pilot contract
<!-- id: REQ-AGENT-SDD-016 -->
The platform MUST support at least one external agent harness that can create a
run, consume its Context Pack and grant, work through MCP, receive feedback,
and finish with an attributed outcome.

#### Scenario: The solution is produced by an external agent
- **WHEN** the pilot starts with an unfamiliar OpenSpec change
- **THEN** two separately scoped external agent runs plan or implement work in
  the three-repository fixture
- **AND** the executable demo does not contain the final code solution as a
  pre-authored payload

#### Scenario: Parallel work remains independently reviewable
- **WHEN** the two runs work on related tasks concurrently
- **THEN** their workspace commits, grants, and merge requests remain distinct
- **AND** stack dependencies and human decision points remain visible

### Requirement: The pilot produces comparable decision evidence
<!-- id: REQ-AGENT-SDD-017 -->
The platform MUST generate a Pilot Scorecard and machine-readable export for
the platform run and a control run of the same task on a standard Git service.

#### Scenario: Security and traceability are measured without estimates
- **WHEN** the pilot finishes
- **THEN** the scorecard reports trace completeness, denied operations, grant
  expiry, check enforcement, human gates, and final outcome from recorded facts

#### Scenario: Efficiency is reported without unsupported uplift claims
- **WHEN** platform and control evidence is available
- **THEN** the scorecard compares elapsed time, active human effort,
  clarifications, CI/review iterations, first-pass success, usage, and cost when
  the runtime reports it
- **AND** unavailable metrics are labelled unavailable rather than estimated
