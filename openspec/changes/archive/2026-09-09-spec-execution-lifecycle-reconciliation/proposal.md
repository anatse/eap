# Traceable OpenSpec execution lifecycle

## Why

A repository change currently records `IN_PROGRESS` at adoption, but the
platform does not advance it after its adopted tasks, artifacts, checks, and
Merge Requests reach terminal states. The UI therefore shows completed work as
active and gives no reliable answer about what remains. Re-adoption also turns
source checklist items already marked done into open queue items.

## What changes

- Preserve the source checklist state when materializing adopted agent tasks.
- Reconcile repository-change lifecycle from durable task, artifact,
  verification, and merge facts without allowing a partial change to appear
  complete.
- Expose the derived state and blockers through REST, MCP, and the existing
  specification history projection.
- Cover fresh adoption, re-import, partial merge, failed verification, and
  completed change scenarios with real database tests.

The Git-backed OpenSpec files remain the source of requirements; execution
status remains a derived operational projection and never changes the source
specification.