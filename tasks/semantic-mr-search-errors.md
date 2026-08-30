# Semantic MR search — execution errors

## 2026-08-30 — first live showcase attempt

The run reached the MCP `open_merge_request` step successfully, but
`semantic_search_merge_requests` returned `{"hits":[]}` for 32 seconds. The MR row and
agent provenance existed, so the failure was in event-driven indexing rather than MR
creation or MCP authorization.

### Root cause

The REST MR route already called its `publish_mr_opened` helper, but the MCP
`open_merge_request` tool created the MR directly through `MergeRequestRepository` and only
recorded provenance. It therefore never inserted the `merge-request-opened` row into the
transactional outbox. The semantic-MR consumer was working as designed: there was no event
to consume. A direct database check confirmed the absent MR outbox row and absent embedding.

### Correction

The MCP tool now writes the same `merge-request-opened` outbox payload immediately after a
successful MR creation. The write remains best-effort, matching the REST path's existing
contract: a failure is logged rather than causing the caller to retry and risk creating a
duplicate MR. The normal outbox relay then delivers the event to the semantic-MR indexer.

### Re-run

After rebuilding and restarting the release server, the full live showcase passed **43/43**.
`10b-semantic-mr-search.json` contains the MR hit with title, description, cosine distance
and the indexed source SHA. No unresolved semantic-MR error remains from this run.
