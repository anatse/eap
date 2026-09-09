## 1. File-content vector projection

- [x] 1.1 Add a model-aware `file_embedding` projection with blob identity.
- [x] 1.2 Index changed text files from push events and remove deleted files.
- [x] 1.3 Backfill current default branches asynchronously.

## 2. Agent retrieval

- [x] 2.1 Add `semantic_search_files` over MCP.
- [x] 2.2 Enforce repository read authorization before vector access.
- [x] 2.3 Add semantic sources for Merge Requests, ADRs and OpenSpec documents. — **GPT-5.6-terra**

## 3. Verification

- [x] 3.1 Prove a real live push is found by a meaning-based query and that
  an unreadable repository cannot be queried. Evidence: server integration
  test plus `demo/evidence/agent-showcase-semantic-20260830/`.