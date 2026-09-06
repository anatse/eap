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

## Selected real pilot change

The pilot selection is the coordinator-confirmed `coordinate-three-services`
OpenSpec change (`6418e14e-6859-46ec-b6a6-5ef181674609`) in System fixture
`ef663392-39f3-4f0d-a084-589385b6fb53`. The implementation scope is exactly:

| Repository | Pilot responsibility |
| --- | --- |
| `66112c0a-5ab5-4abc-a7f1-936c4023d38b` | Target-service release contract and implementation |
| `6016799b-8f98-4bb6-b42e-7ea4a989fffe` | Dependent-service adaptation to the target contract |
| `48574981-4ec1-49f6-8ba3-707f760712c9` | Infrastructure, architecture binding, and cross-service verification |

Each repository retains an immutable snapshot baseline, repository-change
lifecycle, workspace branch, ref-update history, checks, and Merge Request.
The pilot must not collapse these into a shared write scope.

### Agent ownership and dependency flow

- Agent Run A receives authority only for the target-service repository and its
  adopted task.
- Agent Run B receives authority only for the dependent-service repository and
  its adopted task.
- The infrastructure/test repository remains an independently snapshotted
  verification boundary. A coordinator may read its architecture and test
  results, but neither implementation run receives implicit write access to it.
- The dependent-service work consumes the target-service contract. That
  dependency must be visible in the coordinated workspace and MR evidence.
- After the independently reviewable implementation MRs exist, the pilot opens
  at least one child MR stacked on an open parent MR in the same repository.
  Cross-repository dependency order remains change-set evidence; it must not be
  misrepresented as a same-repository MR stack.

### Executable acceptance flow

1. Resolve the adopted requirement and three repository-change rows from their
   immutable snapshots.
2. Create separate Context Packs and grants for Agent Runs A and B, with no
   protected data from the other implementation scope.
3. Produce distinct commits and MRs while both run windows overlap.
4. Deliver review or failed-check feedback to the originating run, commit a
   compare-and-swap correction, and record a successful recheck at the new SHA.
5. Open and expose the required parent/child MR stack, including its Merge Gate
   blockers and human decision points.
6. Deny an out-of-scope repository or path operation without returning
   protected content, then prove that terminal grant revocation rejects the
   next operation.
7. Export the requirement, snapshots, run/task/grant links, commits, MRs,
   feedback, checks, policy decisions, and final outcome for the scorecard.

## Standard-Git control run and Pilot Scorecard

The control is a reproducible execution of the same
`coordinate-three-services` change using only the pilot company's standard
Git service and its ordinary branch, pull/merge-request, CI, review, and audit
facilities. It uses the same three repository identities, immutable baseline
SHAs, change input, external-agent harness/model configuration, human roles,
time window, and final acceptance criteria as the platform run. The control
does not receive a platform Context Pack, Agent Run, scoped grant, policy
decision, workspace, or platform feedback aggregation.

A designated human coordinator prepares the same input and baselines, records
start and end timestamps, performs the same required human approvals, and
retains only standard-Git-service audit, CI, review, and agent-harness evidence.
The final human decision applies the same acceptance checklist: the intended
three-repository change, repository-local review and CI evidence, one
feedback/correction/recheck loop where required, the same out-of-scope attempt
when safely reproducible, and a recorded go/no-go outcome. A standard Git
service cannot by itself establish platform-specific grant, policy, Context
Pack, workspace, or Agent Run facts.

`pilot-scorecard.schema.json` is the normative machine-readable schema for
both arms. Every populated value must link to an observed source, timestamp,
and relevant revision when one exists. If a control metric is not available
from its retained evidence, it is the literal `"unavailable"`, never an
estimate, inference, proxy, or zero. The same rule applies to unavailable
platform metrics. The 2026-09-03 coordinator result of 41 checks passed and
zero failed is platform baseline evidence only, not a control result.

## Recorded selection evidence

On 2026-09-03 the coordinator ran this real three-repository fixture and
recorded 41 checks with zero failures. The retained facts cover dependency and
architecture projections, three-repository scope and snapshots, workspace
recovery, two independent repository-scoped Agent Runs, overlapping distinct
commits and MRs, an out-of-scope denial, and grant revocation. The coordinator
retains the artifact set at
`demo/evidence/phase9-multirepo-coordinator-20260903/`; an external
repository-scoped run is not expected to read that local directory.

These facts are authoritative baseline evidence for selecting the pilot. They
do not by themselves claim completion of the real-agent unfamiliar-solution,
review/check correction, stacked-MR, multi-repository Context Pack, control-run,
or scorecard acceptance phases.

## Context Pack limitation and follow-up

Context Pack v1 currently materializes one repository. In particular, Context
Pack `aae6a3fc-3703-4cc1-8f57-659a0ba825ea` is pinned to main repository
`b55623ed-10b1-414b-8985-3f8da06df039` at
`b9836c9f7aa6867cbe9e9c313c8daeaf89fece7d`; it does not aggregate the three
fixture repositories.

Before final pilot acceptance, the platform must implement ACL-filtered
multi-repository Context Pack aggregation with a stable repository identity and
source SHA for every readable entry. Until then, the coordinator must route
narrow per-repository facts to each run and label them as such.

## Scope boundary

This change modifies the control-plane OpenSpec documentation in the main
repository only. The selected fixture belongs to a separate System and is the
execution target, not an implementation scope expansion of this adopted change.
No application source is part of tasks 1.1 or 1.2.

## Ecosystem position

This change does not build another model, IDE, or universal orchestrator.
Amazon AI-DLC supplies an operating method, Maestro may supply a spec-driven
workflow and handoff, and GigaCode may act as a coding executor. The platform
is the shared control and evidence plane between those tools and corporate Git,
CI, review, policy, and human decisions.

## Pilot boundary

The first pilot covers the selected change across exactly three repositories,
two real external agent runs, independently reviewable and stacked merge
requests, one failed-check and fix loop, one denied out-of-scope action, and a
final human decision. Provider parity, autonomous self-merge, a model
marketplace, and a universal orchestrator are out of scope.
