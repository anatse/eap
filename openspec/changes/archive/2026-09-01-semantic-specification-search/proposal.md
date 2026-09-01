# Semantic search over OpenSpec requirements

## Why

An agent should not need the exact wording of a requirement to use
specification-driven development. The existing OpenSpec projection already
provides stable requirement keys, scenarios and the source SHA; this change
adds a model-aware semantic index over that projection.

## What changes

- Store one embedding per projected OpenSpec requirement and model, retaining
  the capability key, stable requirement key and projection source SHA.
- Index the projection after `RepositoryUpdated` reaches the pushed SHA and
  backfill existing projections asynchronously on startup.
- Add the ACL-gated MCP tool `semantic_search_specifications`.

This source is intentionally separate from files, commits and Merge Requests:
the spec importer replaces requirement rows, so requirement identity and
freshness are governed by the OpenSpec projection rather than a Git path.
