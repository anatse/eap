# Phase 9d context — Multi-repository agent workspace

This file records the decomposition after the first real 9c dogfood run. The
implementation starts with a read-only fact because the platform already has
the two required inputs: `repository_change` lifecycle rows and immutable
`spec_change_snapshot` baselines. Branch creation is deliberately a separate
mutation step; creating a durable workspace before its cross-repository
failure semantics are defined would hide partial success.

## 9d-1 — live workspace status (`TESTED`)

The MCP tool `get_workspace_status` accepts `system_id` and a change `slug`.
For every readable implementation repository in the change scope it:

- resolves the real default branch via `GitBackend::resolve_head`;
- resolves that branch's current ref tip via `GitBackend::list_refs`;
- reads the immutable baseline from `spec_change_snapshot`;
- returns the repository-change lifecycle status and an explicit `diverged`
  boolean.

System-level visibility does not bypass repository ACLs: unreadable repository
groups are omitted. The tool intentionally reads Git at request time instead of
using the commit-search index, because a workspace status must see a push that
has not reached an asynchronous read model yet.

The real Minikube-backed scenario passed **20/20 checks** in
`demo/evidence/phase9-workspace-status-verified-1/`. It verified three real
pull mirrors, four snapshots, three current SHA values equal to their baseline,
then the existing adoption/claim/reimport/complete flow and the independent
Git mirror oracle.

The acceptance check is also covered: the scenario creates a real new commit
in one fixture upstream after the snapshot, fetches that object into the real
pull mirror, advances the mirror's default branch, and verifies through MCP
that exactly that repository reports `diverged=true`. The final independent
Git oracle confirms the mirror and upstream tips match again.

## 9d-2 — durable coordinated branches (`TESTED`)

9d-2 adds `agent_workspace` and `agent_workspace_repository`. The workspace
identity is stable for `(system, spec change, workspace_key)`; branch contents
are still real Git refs, while the database records each repository's branch,
baseline SHA, and `PENDING`/`CREATED`/`FAILED` result. The overall workspace is
`CREATING`, `READY`, `PARTIAL`, or `FAILED` and is recomputed from those
per-repository facts.

The MCP surface is:

- `create_workspace({system_id, slug, workspace_key, branch_prefix?})` — creates
  or resumes one branch per implementation repository from the immutable
  snapshot baseline;
- `get_workspace({workspace_id})` — reads the durable identity and branch
  results without repeating mutations.

Branch creation is independently attempted for every repository. A retry
recognises a branch already at the exact baseline as success, treats a branch
at a different tip as a visible failure, and does not manufacture an all-or-
nothing success around independent Git refs. The branch name is stable as
`{branch_prefix}/{change-slug}/{workspace-key}`; the UUID remains the durable
workspace identity.

### Real evidence

`demo/scenario_phase9_multirepo.sh` now exercises the complete 9d-2 path on
three real local upstream histories and three real pull mirrors:

- first call encounters a deliberately conflicting branch in repository 3;
  the MCP result is `PARTIAL` with two `CREATED` and one `FAILED` row;
- the conflict ref is removed and the exact same request is repeated;
  the workspace UUID is unchanged and the result converges to `READY` with
  three `CREATED` rows;
- `get_workspace` returns one coordinated branch name across all three repos;
- the existing post-snapshot divergence check, adoption/reimport flow, and
  independent Git mirror oracle still pass afterward.

Evidence: `demo/evidence/phase9-workspace-creation-20260829-183359/`.
The scenario completed **25 checks passed** against the release server backed
by the live Minikube infrastructure.

## Remaining 9d boundary

9d-3 is now `TESTED` through MCP `get_workspace_context`. It computes each
readable repository's diff from immutable snapshot baseline to coordinated
branch tip and returns only tasks linked to that repository's
`repository_change_id`.

The tool keeps `repo_id`, `repository_change_id`, and `branch_name` together
in every repository group. This prevents an agent from receiving a
repository-wide queue or a diff against the wrong baseline. The current
branch tip is read from Git at request time; no asynchronous index is trusted
for the changed-file result.

The live proof is in
`demo/evidence/phase9-workspace-context-20260829-184251/`. It creates a real
commit on one coordinated branch and verifies a one-file diff plus two linked
tasks, while the other two repositories remain in the response with empty
diffs. The scenario completed **27 checks passed**.

The remaining 9d work is the next operation that consumes this context, such
as opening one Merge Request per repository and preserving workspace/task
links through merge and verification.
