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

## Remaining 9d boundary

9d-2 still needs a durable workspace identity and coordinated branch creation.
The implementation must make partial success observable: Git refs are
mutations across independent repositories, so a database row alone cannot
pretend that all branches were created. 9d-3 can then build workspace diff and
task routing on those explicit branch identities.
