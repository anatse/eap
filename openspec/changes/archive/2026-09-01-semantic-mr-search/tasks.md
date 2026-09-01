## 1. Merge Request vector projection

- [x] 1.1 Add a model-aware `merge_request_embedding` projection with MR,
  target repository and source SHA identity.
- [x] 1.2 Re-index opened and updated MRs from Kafka events, with bounded
  retry/DLQ handling.
- [x] 1.3 Backfill existing MRs asynchronously without delaying startup.

## 2. Agent retrieval

- [x] 2.1 Add `semantic_search_merge_requests` over MCP.
- [x] 2.2 Enforce target repository read authorization before vector access.
- [x] 2.3 Return title, description, distance and the indexed source SHA so
  an agent can inspect the exact source revision.

## 3. Verification

- [x] 3.1 Prove the tool through a server integration test and the live
  parallel-agent showcase. Evidence: `demo/evidence/agent-showcase-semantic-mr-20260830/`.
