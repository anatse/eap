# Semantic search over decision rationale

## Why

Finding code is not enough when an agent needs to extend a system safely: it
also needs the design reason behind an existing choice. The platform already
owns ADR-like `decision_record` rows and their commit/Merge Request links; this
change makes that rationale searchable by meaning.

## What changes

- Store model-aware embeddings for decision records while retaining their
  title, body, author kind and commit/MR links.
- Index newly recorded decisions and asynchronously backfill existing rows.
- Add the ACL-gated MCP tool `semantic_search_decisions`.

The decision row remains the source of truth. Embeddings are a repairable read
model and a failure to create one must not lose a recorded rationale.
