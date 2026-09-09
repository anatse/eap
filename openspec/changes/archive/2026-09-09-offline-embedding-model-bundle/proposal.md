# Offline embedding model bundle

## Why

The semantic indexer currently initializes `fastembed` through its Hugging
Face-backed constructor. A cold deployment therefore attempts an Internet
download when the model is absent from the cache. That is unsafe and makes the
service unusable in an Internet-isolated corporate environment.

## What changes

- Load the embedding model only from a configured local bundle.
- Support a read-only image layer or mounted volume as the deployment source.
- Fail with an actionable path error when the bundle is incomplete; never
  silently fall back to a network download.
- Verify the local loading path with real model inference and configuration
  tests.

The current vector schema remains 384-dimensional. Replacing the model with a
different dimensionality is explicitly out of scope and requires a separate
index migration proposal.
