# Pilot-ready agent control plane

## Why

The platform can already expose repositories and engineering context through
MCP, scope agent credentials, coordinate multi-repository workspaces, create
stacked merge requests, run checks, and trace requirements to Git artifacts.
However, it records these capabilities as separate actions. A regulated pilot
needs one durable object that proves which task an external agent executed,
which immutable context and permissions it received, how it reacted to
feedback, and what outcome a human accepted.

The current showcase uses independent shell processes with pre-authored change
payloads. It verifies platform mechanisms, but it does not yet verify a real
Codex, Claude Code, or GigaCode agent solving an unfamiliar task and closing a
CI/review correction loop. Such an agent may use Maestro for its file-based
workflow and handoff.

## What changes

- introduce a first-class Agent Run with lifecycle, attribution, usage, grant,
  context, actions, artifacts, human decisions, and outcome;
- issue a short-lived run-scoped grant derived from the OpenSpec change and
  repository task scope, and revoke it when the run ends;
- produce a reproducible, ACL-filtered Context Pack whose manifest pins every
  source to an identity and Git SHA;
- let an agent safely add later commits to its own workspace branch using a
  compare-and-swap ref update;
- aggregate MR, review, check, and Merge Gate feedback and route it back to the
  originating run;
- evaluate a deterministic risk policy and preserve every allow, deny, and
  human-gate reason;
- connect OpenSpec requirement scenarios to concrete checks or tests;
- execute the pilot through a real external agent harness and compare it with
  a control run on a standard Git service;
- generate a Pilot Scorecard with security, traceability, time, human effort,
  iteration, usage, cost, and outcome evidence.

## Ecosystem position

This change does not build another model, IDE, or universal orchestrator.
Amazon AI-DLC supplies an operating method, Maestro may supply a spec-driven
workflow and handoff, and GigaCode may act as a coding executor. The platform
is the shared control and evidence plane between those tools and corporate Git,
CI, review, policy, and human decisions.

## Pilot boundary

The first pilot covers one real change across three repositories, two real
external agent runs, parallel or stacked merge requests, one failed-check and
fix loop, one denied out-of-scope action, and a final human decision. Provider
parity, autonomous self-merge, a model marketplace, and a universal
orchestrator are out of scope.
