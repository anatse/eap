# Semantic search over architecture elements

## Why

An agent needs to locate the owning system boundary or component even when the
user's wording does not match the element name. The architecture projection
already gives the platform stable element identities; this change makes that
knowledge available through the same ACL-gated semantic retrieval layer as
files, Merge Requests and OpenSpec requirements.

## What changes

- Store one embedding per projected architecture element and model, retaining
  its stable ID, kind and architecture source SHA.
- Index the projection after a default-branch `architecture.yaml` update and
  backfill existing architecture projections asynchronously on startup.
- Add the ACL-gated MCP tool `semantic_search_architecture`.

This is a platform retrieval capability, not a replacement for the
architecture parser or a separate vector database: the Git revision and
Postgres projection remain the source of truth.
