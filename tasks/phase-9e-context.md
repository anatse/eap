# Phase 9e context — specification traceability

9e closes the missing top-to-bottom read path left after 9d:

```text
requirement delta → repository_change → adopted agent_task
                 → agent action → commit / Merge Request
```

The existing schema already linked `spec_change_task` to `agent_task`, and the
workspace slice already linked a coordinated branch to `repository_change`.
The missing fact was the origin of an agent-created commit or MR: provenance
only retained a free-text action/resource pair. This slice adds explicit,
nullable trace columns rather than inferring origin from branch names or event
timestamps.

## First slice

- `propose_file_change` accepts an optional `repository_change_id` and
  `agent_task_id`, validates that both belong to the requested repository and
  to the same adopted task pair, and records the resulting commit SHA.
- `open_merge_request` accepts the same links and records the created MR id.
- `get_change_trace({system_id, slug})` returns change deltas, then one group
  per readable implementation repository with its lifecycle row, adopted
  tasks, and explicitly linked agent artifacts.
- Existing provenance rows without these columns remain readable as legacy
  activity. The implementation never reconstructs a false link.

## Security boundary

The MCP tool authorizes the System first, then applies repository `Read`
authorization independently to every repository-change group. A System-level
permission must not reveal commits, tasks, or agent actions from a repository
the caller cannot read.

## Acceptance

The live fixture must create a real adopted task, call
`propose_file_change` with its trace ids, open an MR with the same trace ids,
and read both produced references through `get_change_trace`. A temporary
repository-level deny in the live run verifies that the System remains visible
while the unreadable repository group and its artifacts are omitted.

## 2026-08-29 — live 9e verification

`demo/scenario_phase9e_traceability.sh` completed **13 checks** against the
Minikube-backed PostgreSQL and the rebuilt HTTPS server. Evidence is in
`demo/evidence/phase9e-live-20260829-5/`, including the raw MCP responses:

- `08-trace-after-artifacts.json` contains the requirement delta,
  `repository_change_id`, adopted `agent_task_id`, the produced commit SHA and
  the created Merge Request id;
- `09-trace-acl-filtered.json` proves an unreadable repository group is omitted;
- `09-agent-activity.json` exposes the same explicit links through the
  repository activity read model;
- `10-agent-activity-traceability.png` is a browser capture of the human
  activity page with the linked commit, repository change and agent task;
- `11-merge-request-traceability.png` is a browser capture of the resulting
  draft Merge Request and its agent-generated commit;
- `manifest.json` records the live identifiers without storing the temporary
  PAT.

The slice is now tested end to end; no commit was created by this run.
