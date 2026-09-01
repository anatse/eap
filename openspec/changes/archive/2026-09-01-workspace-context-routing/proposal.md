# Workspace context routing

## Why

An agent can now create a durable branch in every repository participating in
an OpenSpec change, but it still has to make separate calls to discover what
changed and which tasks belong to each repository. That recreates the
coordination problem outside the platform.

## What changes

- add an MCP workspace-context read that compares each coordinated branch with
  its immutable snapshot baseline;
- return only changed files and tasks linked to that repository's
  `repository_change`;
- apply repository ACL filtering after the System-level authorization check.
