# Pilot-ready agent control plane

## Pilot contract

- [x] 1.1 Select one real three-repository pilot change and write its OpenSpec
  scenarios before implementation
  - [x] 1.1.1 Pin System fixture
    `ef663392-39f3-4f0d-a084-589385b6fb53`, change
    `coordinate-three-services`
    (`6418e14e-6859-46ec-b6a6-5ef181674609`), and the three recorded
    implementation repository identities
  - [x] 1.1.2 Assign independent target-service, dependent-service, and
    infrastructure/test boundaries without broadening either Agent Run grant
  - [x] 1.1.3 Define executable Context Pack, two-agent, feedback/correction,
    stacked-MR, denial, revocation, and evidence acceptance scenarios
  - [x] 1.1.4 Record the coordinator's 2026-09-03 baseline result of 41 checks
    with zero failures without treating inaccessible local artifacts as current
    run evidence
  - [x] 1.1.5 Record that Context Pack v1 is single-repository and require
    ACL-filtered multi-repository aggregation as follow-up implementation
- [x] 1.2 Define the standard-Git control run and Pilot Scorecard metrics
  - [x] 1.2.1 Require the same change input, three baselines, human roles, and
    acceptance criteria for the standard-Git control
  - [x] 1.2.2 Add the versioned machine-readable scorecard schema and
    source-linked factual metric rules
  - [x] 1.2.3 Mark unavailable control metrics `unavailable`, prohibit
    estimates and platform-specific claims, and add comparison checks
- [x] 1.3 Record the real external agent harness and model attribution rules

## Agent Run and authorization

- [x] 2.1 Add Agent Run persistence, lifecycle transitions, REST/MCP contracts,
  and parent/child run relationships
- [ ] 2.2 Link runs to System, spec change, task, Context Pack, grant, actions,
  commits, merge requests, checks, human decisions, usage, and outcome
- [x] 2.3 Derive and issue run-scoped repository/path/tool grants
- [x] 2.4 Revoke the run grant on completion, cancellation, timeout, or explicit
  human revocation (terminal transition revokes it; the persisted grant is also
  bound to the exact Agent Run)
- [ ] 2.5 Add the Agent Run timeline and attribution to the UI

## Reproducible context

- [ ] 3.1 Define and persist the immutable Context Pack manifest
- [ ] 3.2 Pin authoritative entries to repository identity and source SHA
- [ ] 3.3 Apply System and repository ACL filtering before serialization
- [ ] 3.4 Distinguish authoritative requirements from semantic retrieval results
- [ ] 3.5 Expose Context Pack retrieval through MCP and its manifest hash through
  Agent Run and audit views
- [x] 3.6 Aggregate readable repositories for a multi-repository change into one
  immutable, ACL-filtered Context Pack manifest while preserving per-repository
  identity and SHA and omitting unauthorized scopes without metadata leakage

## Iteration and feedback

- [x] 4.1 Add `commit_workspace_changes` with multi-file operations,
  `expected_old_sha`, workspace ownership, and path/tool scope enforcement
- [x] 4.2 Preserve run, task, requirement, commit, and ref-update provenance
- [x] 4.3 Add one aggregated feedback read for MR state, stack, reviews,
  comments, checks, annotations, and Merge Gate blockers
- [x] 4.4 Route idempotent feedback events to the originating run
- [x] 4.5 Verify a failed-check, correction-commit, and successful-recheck loop
- [x] 4.6 Execute that loop on the selected pilot repositories and prove that
  feedback and recheck evidence are pinned to the corrected MR head SHA
- [x] 4.7 Open at least one same-repository child MR stacked on an open parent
  and expose the stack and its Merge Gate blockers in the selected pilot

## Policy and requirement evidence

- [x] 5.1 Implement deterministic LOW/MEDIUM/HIGH risk classification from
  platform-observed facts
- [ ] 5.2 Map risk policy to allowed tools, paths, sandbox, budget, checks, and
  human gates (action/path, human approval and per-Run action-budget
  enforcement are implemented; the immutable sandbox profile now selects the
  validation runtime and gated profiles fail closed without Kata)
- [x] 5.3 Persist allow, deny, escalation, and gate decisions with factual reasons
  and persist human approval against the exact gated evaluation and facts hash
- [x] 5.4 Link each required OpenSpec scenario to a check context or test command
- [x] 5.5 Make missing or failed scenario evidence visible to Merge Gate

## Real pilot and release gate

- [ ] 6.1 Integrate one real Codex, Claude Code, or GigaCode harness, optionally
  using Maestro for file-based workflow and handoff, without embedding the
  solution in the demo script
- [x] 6.2 Run two separately scoped agents over one three-repository change
  (the 2026-09-03 coordinator fixture proves two distinct repository-scoped
  runs with overlapping commits and MRs)
- [x] 6.3 Capture one out-of-scope denial without returning protected data
- [x] 6.4 Produce the Pilot Scorecard and a machine-readable evidence export
- [x] 6.5 Execute ACL leak, stale context, policy tampering, grant revocation,
  CAS conflict, required-check, and human-only approval tests
- [ ] 6.6 Bound the full test runtime and verify deployment preflight, index
  freshness, backup, and recovery for the pilot release
- [x] 6.7 Run the control scenario and record an evidence-based go/no-go decision
- [x] 6.8 Run the complete selected-pilot acceptance flow, including a real
  unfamiliar solution, multi-repository Context Pack aggregation, feedback
  correction, successful recheck, stacked MR, and human decision; attach every
  result to the reviewed SHA and machine-readable export

## Adoption after the pilot

- [ ] 7.1 Define the smallest required adapter for the pilot company's existing
  Git provider
- [ ] 7.2 Add provider and agent-harness adapter contracts without coupling the
  Agent Run domain model to one vendor

