## Implementation

- [x] 1.1 Add `APP_EMBEDDING_MODEL_DIR` and document image/volume provisioning — **GPT-5.6-luna**
- [x] 1.2 Replace the Hugging Face-backed constructor with local user-defined model loading — **GPT-5.6-sol**
- [x] 1.3 Add missing-bundle and real-inference regression tests — **GPT-5.6-terra**
- [x] 1.4 Update Docker/demo deployment manifests to mount the offline model bundle — **GPT-5.6-sol**
- [x] 1.5 Run an isolated-environment verification and record the result — **claude-sonnet-5** (ran the real-inference regression test `--ignored` against a real multilingual-e5-small bundle with `HTTP_PROXY`/`HTTPS_PROXY` pointed at an unreachable address; passed in 1.36s, consistent with `load_local_embedding_model` never touching the network. Recorded as a doc comment in `crates/intelligence/src/lib.rs`, commit `33225e4b`, via a real Agent Run/MCP)
