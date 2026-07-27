# Phase 1 — Enterprise Core

**Goal:** Turn the single-node spine from Phase 0 into something an enterprise can actually run: real authorization (not "any valid token can push"), hierarchical orgs, storage breadth (blob store + shared filesystem + forks), secrets at rest, branch protection, and the audit/webhook backbone with proper dead-lettering. Every slice still talks to the real stack; this phase is where the architecture's trait boundaries stop being a compass and become code, because it's where the *second implementations* first appear.

**Stack (unchanged from Phase 0, plus two additions this phase needs):** Postgres, Redpanda, Keycloak, MinIO — already up via `podman compose up`. Phase 1 adds an **NFS/CephFS mount** (P1-10) and a **dev KMS** for `SecretStore` (P1-11) to the compose stack. See the context log for the chosen dev-KMS.

**Status legend:** `TODO` → `DOING` → `TESTING` → `TESTED` → `DONE` · `BLOCKED`
(`TESTING` = writing/running the behavior test; `TESTED` = test green; `DONE` = committed. See `IMPLEMENTATION_PRINCIPLES.md` §5.)
**Context & decisions:** kept separately in [`phase-1-context.md`](./phase-1-context.md).
**Maps to `DELIVERY_PLAN.md`:** the `[P1-Tn]` tag on each row is the DELIVERY_PLAN task this slice implements (this file re-slices those into spike-sized, committable vertical slices, the same way Phase 0's `P0-n` re-sliced `P0-Tn`).

---

## Tasks

| ID | Task | Status | DoD (light) |
|---|---|---|---|
| P1-0 | Test infra: DB isolation for the growing test suite | DONE | Pure DB-unit tests roll back per test; server-integration tests get an ephemeral schema/DB per run; P0-4's manual-`DELETE` test retrofitted; `cargo test --workspace` green with zero shared-row leakage. Closes the standing open question from Phase 0. |
| P1-1 | Crate boundaries: full extraction of the target trait crates (`storage`, `auth`, `git`, `metadata`, `secrets`) + forbidden-edge lint in CI `[P0-T1 debt]` | TODO | `RepositoryStorage`, `IdentityProvider`, `GitBackend`, `MetadataRepository`, and `SecretStore` each live in their own crate (traits + Phase-0 impls moved out of `apps/server`); `apps/server` only wires them; an xtask/`cargo-deny` lint fails the build on a forbidden edge (§4.1); workspace green, all Phase-0 tests still pass unchanged. **Decision: full upfront extraction** (2026-07-27) — see context log. This is a deliberate no-new-behavior refactor task; it must stay green throughout. |
| P1-2 | Keycloak JWT hardening: JWKS periodic refresh + key rotation, `aud`/`iss` checks, claims→`Identity` mapping `[P1-T1]` | TODO | testcontainers Keycloak; rotation test (old key valid during grace window, new key adopted within a defined window); wrong `aud`/`iss` rejected; verified identity carries mapped claims; ops note in context log. (Builds on P0-6's signature+expiry gate — this is the hardening, not a rewrite.) |
| P1-3 | PAT auth for git-over-HTTPS (argon2 hash-at-rest → self-issued JWT-shaped identity) `[P1-T2, HTTPS only]` | TODO | clone/push over HTTPS+PAT succeeds; revoked/invalid PAT rejected immediately; DB-inspection test asserts a PAT is stored only as an argon2 hash. **SSH key auth deferred to Phase 3** alongside russh transport (P3-T6) — see context log for why. |
| P1-4 | Org tree: `ltree` schema + org CRUD API + move/rename path-maintenance trigger `[P1-T3a]` | TODO | changelog adds `organization(id, parent_id, path ltree, ...)`; indexed ancestor/descendant query works (`path <@ ...`); moving a subgroup rewrites all descendants' paths (test). **Postgres-only** (2026-07-27 decision) — `ltree` used directly, no SQLite fallback. |
| P1-5 | casbin RBAC/ABAC over the org tree: `ORG_ROLE_BINDING`, most-specific-wins resolution, enforced on the git route + REST `[P1-T3b]` | TODO | permission matrix (inherit-allow, override-deny, override-allow, most-specific-wins) 100% pass; unauthorized clone/push now **rejected** (closes Phase-0's "any valid token can push" posture); Postgres-backed casbin adapter |
| P1-6 | Authz decision cache + `PolicyChanged` event-driven invalidation `[P1-T3c]` | TODO | in-memory casbin enforcer reloaded on `PolicyChanged`; per-(subject,resource,action) TTL memo invalidated by an `ltree`-scoped `PolicyChanged`; a role change propagates across nodes within one bus hop (test); permission-check latency + cache-hit baselines in context log |
| P1-7 | Branch protection & repository ACLs `[P1-T7]` | TODO | protected-branch rejection matrix (direct push, force-push, documented admin override) enforced in the receive-pack path; policy/override model noted; enforcement integration tests green |
| P1-8 | Forks via `ForkAwareRepositoryStorage` (alternates-style decorator) `[P1-T4]` | TODO | fork-creation time + marginal storage ~constant across ≥2 parent-repo sizes; a fork read falls back to the network root on a miss; a push to the fork writes only fork-unique objects; `fork_parent_id`/`fork_network_id` set and queryable |
| P1-9 | `BlobStore` trait + S3/MinIO via OpenDAL (LFS/artifacts) `[P1-T5a]` | TODO | contract suite passes against MinIO (already in compose); presigned GET/PUT round-trip; streaming get/put; backend selection is config-only, proven by a config swap |
| P1-10 | Shared `RepositoryStorage` on NFS/CephFS parity + multi-node concurrency `[P1-T5b]` | TODO | P1-1's `RepositoryStorage` contract suite passes over a shared-FS mount (NFS container added to compose); concurrent multi-node access verified correct; latency vs. local NVMe measured in context log (feeds the §9 #1 risk) |
| P1-11 | `SecretStore` trait + KMS-envelope impl (audited decrypt) `[P1-T6]` | TODO | round-trip encrypt/decrypt with the KEK held outside Postgres (dev-KMS choice recorded); `SECRET` holds only ciphertext (DB-inspection test); every decrypt emits an `AUDIT_EVENT`; security-review note before phase exit |
| P1-12 | Reusable DLQ consumer wrapper + poison-message handling `[P1-T8a]` | TODO | a bounded-retry-then-`<topic>.dlq` wrapper usable by every bus consumer; poison test: a malformed event routes to the DLQ and the consumer group keeps advancing (offset not wedged) |
| P1-13 | Audit service: every domain event → `AUDIT_EVENT` + completeness gate + query API `[P1-T8b]` | TODO | audit consumer + `AUDIT_EVENT` table; paginated audit query API; build **fails** if a new domain event ships without an audit handler (completeness test) |
| P1-14 | Signed outbound webhook delivery (HMAC) with retry/backoff + dead-letter + delivery log `[P1-T9]` | TODO | notification consumer HMAC-signs the POST; chaos test: receiver fails N times then recovers → correct backoff/retry count, or correct dead-letter after max attempts; admin-visible delivery log; reference HMAC-verifying receiver script in docs |

**Notes on the decomposition (why these tasks, this size, this order):**
- **Same rule as Phase 0:** each row is an independently verifiable, committable vertical slice (~one session), talking to the real stack, ending in a working increment (`IMPLEMENTATION_PRINCIPLES.md` §2).
- **P1-0 and P1-1 come first as enablers, not features.** P1-0 discharges the DB-test-isolation debt Phase 0 explicitly deferred to "when Phase 1 is decomposed" — without it, every DB-touching Phase-1 test copy-pastes P0-4's manual-`DELETE` hack. P1-1 finally does the skipped `P0-T1` (crate boundaries + forbidden-edge lint); Phase 1 is where it pays off because this is where second implementations of `RepositoryStorage`/`IdentityProvider`/`SecretStore` land. *(Decision, 2026-07-27: **full upfront extraction** of all five target trait crates in P1-1 — see context log.)*
- **Order grows outward from the existing spine:** auth hardening (P1-2/P1-3) → authorization (P1-4→P1-5→P1-6) → the policy it enables (P1-7) → storage breadth (P1-8/P1-9/P1-10) → secrets (P1-11) → the event backbone (P1-12→P1-13→P1-14). P1-12 (the reusable DLQ wrapper) deliberately precedes both consumers that need it (P1-13 audit, P1-14 webhooks), per §4.2's "poison-message handling is mandatory for every consumer."
- **The `casbin` task (`P1-T3`, an L) is split three ways** — schema (P1-4), resolution+enforcement (P1-5), caching+invalidation (P1-6) — because each is separately verifiable and the cache is meaningless before enforcement works.
- **Three deliberate deviations from `DELIVERY_PLAN.md`, each flagged in the context log:** (1) SSH key auth is deferred from `P1-T2` to Phase 3, where the russh transport it needs actually exists; Phase 1 ships PAT-over-HTTPS only. (2) `ltree` forces an explicit Postgres-vs-SQLite metadata-backend decision (P1-4). (3) Crate extraction is done deliberately in P1-1 rather than left implicit.

## Phase 1 Exit Criteria

- An org admin can provision a hierarchical org, onboard users via Keycloak, set branch protection, fork a repo, and see every privileged action in the audit log — demonstrated end-to-end.
- Authorization is real: an unauthorized principal is rejected on clone/push and on the REST API; the Phase-0 "any valid token can do anything" posture is gone.
- `BlobStore` swappable via config across the MinIO backend; shared `RepositoryStorage` validated on NFS/CephFS with latency measured against local NVMe.
- Secrets never appear as plaintext in Postgres (DB-inspection test); every decrypt is audited; security-review note recorded.
- Every bus consumer has a dead-letter path; a poison message never wedges a consumer group.
- **Phase 0 regression suite still green** — the P0-0..P0-7 tests remain the baseline gate and must pass unchanged.

---

Context, decisions, gotchas, and the open decisions this decomposition surfaced live in [`phase-1-context.md`](./phase-1-context.md) (kept separate so this table stays scannable).
