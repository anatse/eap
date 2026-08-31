# Pilot-ready agent control plane

## Pilot contract

- [ ] 1.1 Select one real three-repository pilot change and write its OpenSpec
  scenarios before implementation
- [ ] 1.2 Define the standard-Git control run and Pilot Scorecard metrics
- [ ] 1.3 Record the real external agent harness and model attribution rules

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

## Iteration and feedback

- [x] 4.1 Add `commit_workspace_changes` with multi-file operations,
  `expected_old_sha`, workspace ownership, and path/tool scope enforcement
- [x] 4.2 Preserve run, task, requirement, commit, and ref-update provenance
- [x] 4.3 Add one aggregated feedback read for MR state, stack, reviews,
  comments, checks, annotations, and Merge Gate blockers
- [x] 4.4 Route idempotent feedback events to the originating run
- [x] 4.5 Verify a failed-check, correction-commit, and successful-recheck loop

## Policy and requirement evidence

- [x] 5.1 Implement deterministic LOW/MEDIUM/HIGH risk classification from
  platform-observed facts
- [ ] 5.2 Map risk policy to allowed tools, paths, sandbox, budget, checks, and
  human gates (action/path, human approval and per-Run action-budget
  enforcement are implemented; sandbox runtime selection and required-check
  enforcement are implemented at the platform boundary, while policy-driven
  sandbox/check selection remains)
- [x] 5.3 Persist allow, deny, escalation, and gate decisions with factual reasons
  and persist human approval against the exact gated evaluation and facts hash
- [x] 5.4 Link each required OpenSpec scenario to a check context or test command
- [x] 5.5 Make missing or failed scenario evidence visible to Merge Gate

## Real pilot and release gate

- [ ] 6.1 Integrate one real Codex, Claude Code, or GigaCode harness, optionally
  using Maestro for file-based workflow and handoff, without embedding the
  solution in the demo script
- [ ] 6.2 Run two separately scoped agents over one three-repository change
- [ ] 6.3 Capture one out-of-scope denial without returning protected data
- [ ] 6.4 Produce the Pilot Scorecard and a machine-readable evidence export
- [ ] 6.5 Execute ACL leak, stale context, policy tampering, grant revocation,
  CAS conflict, required-check, and human-only approval tests
- [ ] 6.6 Bound the full test runtime and verify deployment preflight, index
  freshness, backup, and recovery for the pilot release
- [ ] 6.7 Run the control scenario and record an evidence-based go/no-go decision

## Adoption after the pilot

- [ ] 7.1 Define the smallest required adapter for the pilot company's existing
  Git provider
- [ ] 7.2 Add provider and agent-harness adapter contracts without coupling the
  Agent Run domain model to one vendor
