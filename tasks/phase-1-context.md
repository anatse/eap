# Phase 1 — Context & Decisions Log

**Append-only.** The AI author writes here as work proceeds — decisions made, things tried and rejected, gotchas discovered, and anything the next (cold-start) session must not re-derive. Newest at the bottom; date every entry.

Task table lives in [`phase-1-enterprise-core.md`](./phase-1-enterprise-core.md). See `IMPLEMENTATION_PRINCIPLES.md` §5 for how this file is maintained.

---

## Entries

- **2026-07-27 — Phase 1 decomposed (Opus 4.8 session). The three surfaced decisions are now resolved (see "Decisions taken" below); still awaiting the user's go-ahead to start implementing P1-0. No Phase-1 code written yet.**
  - **Approach:** re-sliced `DELIVERY_PLAN.md`'s `P1-T1..T9` into 15 spike-sized vertical slices `P1-0..P1-14`, exactly as Phase 0 re-sliced its `P0-Tn` into `P0-n`. Each row keeps the DELIVERY_PLAN task tag for traceability. Model recommendation for the decomposition work itself: **Opus** (cross-cutting architecture + surfacing plan inconsistencies); most of the *implementation* slices are **Sonnet** work, with Opus for the authorization core (P1-5/P1-6), the secrets path (P1-11), and the shared-FS risk (P1-10).
  - **State the decomposition is grounded in (verified against the code, not memory):** Phase 0 built everything inside `apps/server/src/` as modules (`auth.rs`, `git_http.rs`, `repos.rs`, `events.rs`, `hooks.rs`, `state.rs`, `config.rs`). The only crate that exists is `crates/common`. None of the architecture's trait crates (`storage`/`auth`/`git`/`metadata`/`secrets`) exist yet, and `DELIVERY_PLAN.md`'s `P0-T1` (crate-boundary lint) was never done in the spike. P1-1 discharges that debt.
  - **P0-6 already shipped basic Keycloak JWT verification** (RS256 signature + expiry, JWKS fetched once at startup, no rotation, no `aud`/`iss`, no claims→identity mapping). So P1-2 is deliberately scoped as *hardening* on top of that, not a from-scratch build.
  - **Phase-0 authorization posture that Phase 1 must close:** right now any request bearing a valid Keycloak JWT can clone/push any repo (P0-6's gate is authentication only). P1-5 is where that becomes real authorization; called out in the exit criteria so it can't be forgotten.

## Decisions taken (2026-07-27, user-approved)

1. **Crate-extraction timing (P1-1) → FULL upfront extraction.** All five target trait crates — `storage`, `auth`, `git`, `metadata`, `secrets` — are carved in P1-1, with the Phase-0 impls moved out of `apps/server` and the forbidden-edge lint stood up, before any Phase-1 feature. (I'd recommended the lighter two-crate option; user chose full. It's the cleanest boundary and does the whole `P0-T1` debt at once — the cost is that P1-1 is a deliberate no-new-behavior refactor task, so it must stay green throughout and is the one Phase-1 task that ships no feature.) `apps/server` becomes purely a composition root. Model note: this refactor is fiddly-but-mechanical once the trait signatures are fixed — **Sonnet** work, but pin the `GitBackend`/`RepositoryStorage` trait shapes against `ARCHITECTURE.md` §3.4 first (Opus already did that read).
2. **SSH key auth → deferred to Phase 3 (P3-T6).** Phase 1 ships **PAT-over-HTTPS only** (P1-3). Recorded back into `DELIVERY_PLAN.md`: `P1-T2` retitled "PAT auth for git-over-HTTPS", `P3-T6` now also carries SSH key auth co-located with the russh transport it depends on (§6 — plan and build kept from diverging).
3. **Metadata backend → Postgres-only.** SQLite dual-support retired. `ltree` used directly for the org tree. Recorded back into `DELIVERY_PLAN.md`'s `P0-T5` row.

## Open questions / to-resolve

- **Two infra additions this phase needs (decide when P1-10/P1-11 start):** P1-10 needs an **NFS/CephFS mount** added to the compose stack (an NFS-server container is the lightest option for a dev box); P1-11 needs a **dev KMS** to hold the KEK outside Postgres — candidates: HashiCorp **Vault dev-mode Transit** (closest to the enterprise default, `SecretStore`'s eventual Vault impl reuses it), a **LocalStack KMS**, or a static dev KEK file (simplest, least realistic). Leaning Vault dev-mode for P1-11 (it dual-purposes as the future Vault-impl target). Not blocking anything before P1-10.

- **DB test isolation — now scheduled as P1-0 (was the standing Phase-0 open question).** Carried over from `phase-0-context.md`: P0-4 got by with a random-UUID slug + manual `DELETE` against the shared dev Postgres, which won't scale as Phase 1 adds many DB-touching tests. **Nuance to respect when implementing P1-0:** transaction-per-test rollback only isolates tests that share *one* connection — but our git-clone integration tests spin a real server bound to a socket, which uses its own pool on separate connections, so a rolled-back outer transaction won't contain its writes. So P1-0 likely needs **two** mechanisms: transaction-rollback for pure DB-unit tests, and a **per-run ephemeral schema/database** for server-integration tests. Decide and document in P1-0's own entry.
