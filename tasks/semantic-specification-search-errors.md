# Semantic OpenSpec search — execution errors

## 2026-08-30 — first live showcase attempt

The OpenSpec projection endpoint became ready, but
`semantic_search_specifications` returned `{"hits":[]}` for the full 32-second polling
window. The repository update was present in the outbox and the requirement row existed,
but `spec_requirement_embedding` remained empty.

### Root cause

The semantic-spec consumer and the OpenSpec importer consume the same
`RepositoryUpdated` event independently. The semantic consumer could receive the event
first, observe that `spec_source` had not been created yet, return `Handled`, and commit the
offset. The later importer populated the projection, but no second event arrived to trigger
semantic indexing.

### Correction

The consumer now first checks the pushed default-branch tree for `openspec/specs/`. If the
tree is absent it completes immediately. If it is present, it waits for `spec_source` to
reach the event's exact `new` SHA before reading requirements; otherwise it returns a bounded
retry outcome. This preserves the normal no-OpenSpec path while making importer ordering
safe. Non-default-branch updates are ignored, matching `spec_import`'s contract.

### Re-run

After rebuilding and restarting the release server, the complete showcase passed **44/44**.
`06a-semantic-specification-search.json` contains `REQ-AUTH-001`, its semantic distance
and the 40-character projection SHA. No unresolved error remains from this run.
