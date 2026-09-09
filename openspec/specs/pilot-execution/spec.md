# Pilot execution

## Purpose

Держать пилотный прогон платформы проверяемым фактом, а не рассказом о нём:
выбор пилота неизменен и исполним, прогоны агентов не смешиваются между собой,
многорепозиторный контекст назван явно, а приёмка отделяет зафиксированные
факты от того, что ещё остаётся под гейтом. Сравнение с обычным Git ведётся на
сопоставимых данных, а не на удобных.

## Requirements

### Requirement: The pilot selection is immutable and executable
<!-- id: REQ-PILOT-001 -->
The pilot MUST execute OpenSpec change `coordinate-three-services`
(`6418e14e-6859-46ec-b6a6-5ef181674609`) in System fixture
`ef663392-39f3-4f0d-a084-589385b6fb53` against exactly the recorded target,
dependent, and infrastructure/test repositories.

#### Scenario: The selected repository scope is exact
- **WHEN** the coordinator resolves the selected pilot change
- **THEN** the target-service repository is
  `66112c0a-5ab5-4abc-a7f1-936c4023d38b`
- **AND** the dependent-service repository is
  `6016799b-8f98-4bb6-b42e-7ea4a989fffe`
- **AND** the infrastructure/test repository is
  `48574981-4ec1-49f6-8ba3-707f760712c9`
- **AND** each has its own repository-change row and immutable snapshot
<!-- verify: context=pilot/three-repository-selection -->

#### Scenario: Requirements and architecture determine the work
- **WHEN** the pilot workspace is prepared
- **THEN** the target release-contract requirement and dependent-service edge
  resolve from the selected change
- **AND** the infrastructure/test repository supplies the architecture binding
  and cross-service acceptance boundary
- **AND** every result retains its repository identity and source SHA
<!-- verify: context=pilot/requirements-and-architecture -->

### Requirement: Pilot Agent Runs remain independently scoped
<!-- id: REQ-PILOT-002 -->
The pilot MUST use two distinct external Agent Runs and MUST preserve separate
grants, tasks, context, branches, commits, and Merge Requests.

#### Scenario: Two agents receive disjoint implementation authority
- **WHEN** Agent Runs A and B are created for the selected change
- **THEN** Run A can act only on the adopted target-service task in
  `66112c0a-5ab5-4abc-a7f1-936c4023d38b`
- **AND** Run B can act only on the adopted dependent-service task in
  `6016799b-8f98-4bb6-b42e-7ea4a989fffe`
- **AND** neither run receives implicit write authority to
  `48574981-4ec1-49f6-8ba3-707f760712c9` or to the other run's repository
<!-- verify: context=pilot/two-scoped-agent-runs -->

#### Scenario: Parallel work remains independently reviewable
- **WHEN** both implementation runs execute
- **THEN** their run windows overlap and they produce distinct commits and MRs
- **AND** every artifact links to its run, adopted task, repository change, and
  requirement
- **AND** an attempted cross-scope read or write is denied before protected
  content or metadata is returned
<!-- verify: context=pilot/parallel-provenance-and-denial -->

### Requirement: The selected pilot closes feedback and stack loops
<!-- id: REQ-PILOT-003 -->
The pilot MUST exercise review/check feedback, a compare-and-swap correction,
a successful recheck, and at least one real same-repository stacked MR before
the final human decision.

#### Scenario: Feedback advances only the originating run's branch
- **WHEN** review or a required check reports a failure on an implementation MR
- **THEN** the originating run reads the feedback and current Merge Gate
  blockers
- **AND** an allowed correction uses the observed `expected_old_sha`
- **AND** the successful recheck is recorded for the corrected MR head SHA
- **AND** the other run's branch and grant remain unchanged
<!-- verify: context=pilot/feedback-correction-recheck -->

#### Scenario: A real MR stack exposes dependency and gates
- **WHEN** a follow-up slice depends on an open MR in the same repository
- **THEN** the child MR is opened with that parent as its stack base
- **AND** aggregated feedback exposes the parent, child, checks, reviews, and
  Merge Gate blockers
- **AND** cross-repository change order is reported separately and is not
  falsely represented as a same-repository MR stack
<!-- verify: context=pilot/stacked-merge-requests -->

#### Scenario: Terminal authority is revoked
- **WHEN** an implementation run reaches a terminal state
- **THEN** its grant is revoked as a server-confirmed fact
- **AND** the next operation with that grant is rejected
<!-- verify: context=pilot/grant-revocation -->

### Requirement: Multi-repository pilot context is explicit and truthful
<!-- id: REQ-PILOT-004 -->
Before final pilot acceptance, the platform MUST aggregate all readable
repositories required by the selected change into an immutable ACL-filtered
Context Pack, with stable repository identity and source SHA for every entry.

#### Scenario: The current single-repository pack is not overstated
- **WHEN** task 1.1 records Context Pack
  `aae6a3fc-3703-4cc1-8f57-659a0ba825ea`
- **THEN** it is described as materializing only main repository
  `b55623ed-10b1-414b-8985-3f8da06df039` at
  `b9836c9f7aa6867cbe9e9c313c8daeaf89fece7d`
- **AND** it is not claimed to contain any of the three fixture repositories
<!-- verify: context=pilot/context-pack-v1-boundary -->

#### Scenario: Aggregated context remains ACL-filtered
- **WHEN** multi-repository Context Pack aggregation is implemented
- **THEN** each readable requirement, task, snapshot, architecture element, and
  Git source is pinned to its repository identity and source SHA
- **AND** unauthorized repository and path scopes are omitted without revealing
  hidden names
- **AND** the manifest hash reproduces the exact serialized context
<!-- verify: context=pilot/multi-repository-context-pack -->

### Requirement: Pilot acceptance distinguishes recorded facts from remaining gates
<!-- id: REQ-PILOT-005 -->
The pilot decision MUST separate authoritative baseline evidence from
acceptance evidence that has not yet been produced.

#### Scenario: Coordinator evidence selects the pilot without overclaiming
- **WHEN** the 2026-09-03 coordinator result is cited
- **THEN** it records 41 checks with zero failures
- **AND** it names dependency and architecture projections, three-repository
  scope and snapshots, workspace recovery, two independent scoped Agent Runs,
  overlapping distinct commits and MRs, an out-of-scope denial, and grant
  revocation
- **AND** the retained local path
  `demo/evidence/phase9-multirepo-coordinator-20260903/` is identified as
  coordinator-held evidence rather than content readable by this external run
<!-- verify: context=pilot/coordinator-baseline; command=./demo/scenario_phase9_multirepo.sh -->

#### Scenario: Final acceptance requires revision-pinned evidence
- **WHEN** the pilot is evaluated for go or no-go
- **THEN** the evidence export links requirements, repository snapshots, both
  Agent Runs, grants, commits, MRs, stack, feedback, checks, policy decisions,
  human decisions, and outcome
- **AND** missing, failed, or stale evidence is an explicit Merge Gate blocker
- **AND** the coordinator baseline alone does not satisfy unfinished real-agent,
  multi-repository context, correction-loop, stacked-MR, control-run, or
  scorecard gates
<!-- verify: context=pilot/final-acceptance-evidence -->

### Requirement: Standard-Git control and Pilot Scorecard are comparable and factual
<!-- id: REQ-PILOT-006 -->
The pilot MUST define a reproducible standard-Git control for the selected
three-repository change and serialize both arms with the versioned
`pilot-scorecard.schema.json` schema. The control MUST use the same change
input, repository identities and immutable baseline SHAs, external-agent
harness/model configuration, human coordinator and approver roles, time window,
and final acceptance criteria as the platform arm.

A scorecard metric is factual only when its source evidence, observed timestamp,
and applicable revision are retained. A metric that cannot be derived from
retained evidence MUST be the literal `"unavailable"`; it MUST NOT be
estimated, inferred from another arm, represented as zero, or populated by a
proxy. Standard-Git control evidence MUST NOT claim platform Agent Run, grant,
policy decision, Context Pack, workspace, or platform-feedback facts.

#### Scenario: The control preserves experimental parity
- **WHEN** the coordinator starts the standard-Git control
- **THEN** the control manifest records the same
  `coordinate-three-services` input, all three repository identities, and
  each immutable baseline SHA as the platform manifest
- **AND** it records the same agent harness/model configuration, human roles,
  start/end window, and acceptance checklist
- **AND** its evidence is limited to standard Git branch, commit, merge-request,
  CI, review, audit, and agent-harness records
<!-- verify: context=pilot/control-parity-manifest; command=git diff --check -->

#### Scenario: The scorecard does not invent unavailable control evidence
- **WHEN** the control scorecard is exported
- **THEN** it validates against `pilot-scorecard.schema.json`
- **AND** every unavailable security, traceability, time, human-effort,
  clarification, iteration, first-pass, denial, revocation, usage, cost, or
  outcome field is `"unavailable"`
- **AND** the 2026-09-03 platform baseline of 41 passed and zero failed checks
  is not recorded as a control result
<!-- verify: context=pilot/control-scorecard-schema; command=git diff --check -->

#### Scenario: Control and platform acceptance are compared without false equivalence
- **WHEN** the coordinator evaluates the two scorecards
- **THEN** the same final acceptance checklist is applied to both arms
- **AND** each result links the reviewed repository revision and source evidence
- **AND** only the platform arm may report platform-specific policy, grant,
  Context Pack, workspace, or routed-feedback facts
- **AND** a missing, failed, stale, or `"unavailable"` required metric is
  visible in the go/no-go decision rather than silently filled
<!-- verify: context=pilot/control-comparison-acceptance; command=git diff --check -->
