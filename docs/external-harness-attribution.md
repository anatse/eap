# External harness attribution contract

## Purpose and boundary

The pilot's external-agent boundary is the platform's MCP endpoint (Streamable
HTTP at `POST /mcp`). Codex, Claude Code, and GigaCode may use that same
boundary; the platform does not need a vendor-specific adapter to identify an
execution as an Agent Run.

An MCP session is transport state and can contain more than one task. An
**Agent Run** is the durable, repository-scoped record for one execution. It
links the execution to its repository and, when supplied and valid, its System,
OpenSpec change, repository change, adopted task, parent run, Context Pack,
and run-scoped grant.

## Attribution: observed versus reported

| Attribution | Recorded as | Meaning |
| --- | --- | --- |
| Run ID, repository, authenticated subject, token kind, creation/start/finish times, lifecycle status | server-observed | The platform derives these from the authenticated request and accepted lifecycle transition. |
| Grant ID, policy-decision ID, risk class, policy facts/reason, and grant-revocation action | server-observed | The platform creates the scoped grant and policy record. Grant secrets are returned only when issued, never on later reads. |
| Context Pack ID, repository, pinned source SHA, manifest, and manifest hash | server-observed immutable record | The pack is attached to the run and can be checked against the hash; its current source ref may later be stale without changing the pack. |
| Harness, provider, model ID | caller-reported metadata, persisted by the server | These identify the runner and model claimed by the harness; they are not independently attested model telemetry. |
| Input tokens, output tokens, reported cost, and usage source | caller-reported when populated | Do not treat absent values as zero or as platform-measured usage. |
| Summary and outcome | caller-reported at lifecycle transition | The platform validates ownership and permitted state transition, records the terminal timestamp, and revokes the grant. It does not independently prove the meaning of an outcome string. |

For this run, the persisted attribution is `harness =
pilot-task-1-3-terra-r2`, `provider = openai`, and `model_id =
gpt-5.6-terra`. Those values are recorded metadata, not an attestation by the
model provider.

## Evidence chain for a run

1. The external harness creates or receives an Agent Run and uses its
   run-scoped MCP grant. Repository and task/change links are checked against
   the repository scope.
2. The harness reads the immutable Context Pack by its ID and uses the pinned
   source SHA and manifest hash when it needs reproducible context.
3. A successful proposal records an action against a new branch and commit.
   Opening an MR records the MR and source branch. Supplying the Agent Run and
   adopted-task references preserves the trace from task to commit and MR.
4. Validation records a check on the validated SHA. MR feedback aggregates
   reviews, comments, checks, annotations, and Merge Gate blockers; routed
   feedback facts retain their topic, SHA, check context/conclusion, and MR
   when available.
5. The harness transitions the run to a terminal status with its reported
   summary/outcome. The platform records the accepted transition and terminal
   time, then revokes the bound grant. Read the Agent Run, MR feedback, and
   check state again for the final server-observed evidence.

A check is linked first to its repository/SHA/context. An MR ID can be reported
with the check and feedback routing can also match an open MR by the source
branch tip. Therefore an operator should record the commit SHA and MR ID in
the run's activity rather than relying on a model or harness name to establish
that link.

## Control-run distinction

The adopted pilot defines the control as a **standard-Git** run. The current
Agent Run contract has no `control_run` field and does not infer control status
from `harness`, `provider`, or `model_id`.

Treat a control run as external comparison evidence: identify the same change
and task in the Pilot Scorecard, record its standard-Git path and the resulting
commits/MRs/checks, and label that comparison outside this Agent Run schema. A
run that crosses the MCP boundary is an Agent Run even if it uses the same
model as the control; a standard-Git control has no Context Pack, run-scoped
grant, or Agent Run lifecycle evidence to claim.

## Operator checklist

For Codex, Claude Code, or GigaCode using this MCP boundary:

- Create/use the intended Agent Run and retain its run ID; report harness,
  provider, and model ID accurately.
- Read the run and its Context Pack before acting; use the pinned SHA and do
  not treat retrieval results as authoritative requirements.
- Use only the scoped MCP tools and paths. On a denial or human gate, retain
  the policy-evaluation ID and stop for the required approval.
- Attach the run/task/change references when proposing commits and opening an
  MR; validate the proposed SHA and inspect MR feedback and checks.
- On completion, report a concise outcome and summary, then preserve the
  server-returned run, commit, MR, and validation/check identifiers.
