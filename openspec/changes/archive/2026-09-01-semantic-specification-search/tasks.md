## 1. OpenSpec requirement vector projection

- [x] 1.1 Add a model-aware requirement embedding projection with stable key
  and source SHA.
- [x] 1.2 Index a pushed projection after it reaches the event's commit SHA.
- [x] 1.3 Backfill existing projected requirements asynchronously.

## 2. Agent retrieval

- [x] 2.1 Add `semantic_search_specifications` over MCP.
- [x] 2.2 Enforce repository read authorization before vector access.
- [x] 2.3 Return stable requirement context and projection SHA.

## 3. Verification

- [x] 3.1 Prove semantic requirement retrieval and ACL rejection in the
  server integration test and live showcase.
