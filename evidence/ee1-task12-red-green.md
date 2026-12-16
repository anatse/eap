# EE-1 task 1.2 — Trusted ingestion: red→green evidence (threat-model regressions)

## What ran
10 regression tests against the real artifact
`crates/agentgw/src/verification_ingestion.rs` (threat model design.md Р3):
`crates/agentgw/tests/verification_ingestion.rs`.

The module is exercised through a local harness crate whose lib includes the
real module and the real test file **by path** (`#[path]`) — the tested code is
the artifact itself, not a copy. The full agentgw suite (including these tests)
runs authoritatively in platform validation of the MR; the harness exists only
because the full workspace build exceeds the local /tmp quota.

## RED (first run, stub module, bodies `todo!("task 1.2 red")`)
test result: FAILED. 0 passed; 10 failed (see ee1-task12-red.log)

## GREEN (after implementation)
test result: ok. 10 passed; 0 failed (see ee1-task12-green.log)
Note: two fixture defects were found and fixed in the TEST code during the red
cycle (marker lines concatenated with content by the fixture itself); no
production-code change resulted from those two.

## Behavior proven
- fabricated identity (not in the platform enumeration) → flagged, excluded from results, evidence_ok=false
- forged outcome of an expected test with matching identities+counts → completeness may hold, authenticity stays false (in-process harness residual recorded), no successful trust claim
- manifest modification → sha256 integrity binding breaks
- injected enumeration segment (completeness substitution) → completeness=false with issue
- configuration/candidate relabeling → provenance binding breaks
- conflicting results for one attempt key → detected, stored attempt never overwritten
- zero-test enumeration → ingested with explicit zero_executed marker, evidence_ok=false
- manifest carries no producer credentials
