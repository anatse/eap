# Semantic search over repository files

## Why

Commit-message embeddings help an agent locate historical intent, but they do
not answer which current file contains the behavior it needs to change. The
platform already owns repository ACLs, blob retrieval and a local embedding
model; the next bounded slice should connect those facts without making a
second authorization path.

## What changes

- Store one model-aware embedding per current text-file path and blob oid.
- Update the store from repository push/deletion events and backfill current
  default branches without delaying server startup.
- Add the ACL-gated MCP tool `semantic_search_files`.

This proposal intentionally leaves Merge Request, ADR and OpenSpec-document
embeddings for follow-up changes with their own source identities.
