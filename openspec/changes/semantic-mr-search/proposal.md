# Semantic search over Merge Requests

## Why

File and commit embeddings help an agent locate implementation details and
historical intent. Review coordination is a separate question: an agent may
need to find an earlier change about a behavior, even when the title and
description use different words. Merge Request metadata is mutable and must
therefore have its own embedding corpus and source identity.

## What changes

- Store one model-aware embedding for each Merge Request title and description,
  retaining the source branch tip captured at indexing time.
- Re-index opened and updated Merge Requests from domain events and backfill
  existing MRs asynchronously at server startup.
- Add the ACL-gated MCP tool `semantic_search_merge_requests`.

The feature deliberately searches the target repository's MRs only. ADR and
OpenSpec-document embeddings remain separate follow-up sources with their own
identity and lifecycle.
