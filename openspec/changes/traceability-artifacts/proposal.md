# Traceable agent artifacts

## Why

The platform already keeps the specification change, repository change and
adopted task as durable records. Agent provenance keeps the action history, but
an action currently does not say which repository change or task it executed.
That makes the chain stop at “the agent called a tool” instead of proving which
commit or Merge Request came from the specification.

## What changes

- allow an agent action that creates a commit or Merge Request to carry the
  scoped `repository_change` and adopted `agent_task` identifiers;
- store the resulting commit/MR references in the immutable provenance row;
- expose one MCP read that returns requirements, scoped repositories, adopted
  tasks and traceable agent artifacts with repository ACL filtering;
- keep unlinked historical provenance rows visible, but label them as legacy
  rather than guessing their specification origin.
