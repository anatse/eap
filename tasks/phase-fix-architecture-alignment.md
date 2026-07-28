# Phase FIX — Architecture Alignment

**Goal:** Close the gap between what `ARCHITECTURE.md` claims and what the code actually does, discovered by a full cross-architecture review on 2026-07-27 (Opus 5 session, after P1-1 landed). This is **not** a new feature phase — every task here either fixes a load-bearing divergence, or discharges a `DELIVERY_PLAN.md` DoD that Phase 0's re-slice silently dropped.

**Why it runs now, before P1-2:** three of the findings block Phase-1 tasks that are 1–3 steps away (P1-4 orgs, P1-8 forks, P1-13 audit), and every one of them is dramatically cheaper to fix before those tasks build on top of the current shape than after.

**Stack:** unchanged — Postgres, Redpanda, Keycloak, MinIO via `podman compose up -d`, then `./scripts/migrate.sh`.

**Status legend:** `TODO` → `DOING` → `TESTING` → `TESTED` → `DONE` · `BLOCKED`
(`TESTING` = writing/running the behavior test; `TESTED` = test green; `DONE` = committed. See `IMPLEMENTATION_PRINCIPLES.md` §5.)
**Context & decisions:** kept separately in [`phase-fix-context.md`](./phase-fix-context.md) — **read it before starting any task here**, it carries the reasoning and the two ratified architecture decisions.

---

## Tasks

| ID | Task | Status | DoD (light) |
|---|---|---|---|
| PFIX-0 | Tracking correction: record that Phase 0's re-slice dropped three `P0-Tn` DoDs | DONE | `tasks/phase-0-context.md` gains an entry naming `P0-T3a`, `P0-T3c`, `P0-T8` as **carried debt, not delivered**; `phase-0-spike.md` gains a pointer to this phase. No code. Stops the next cold-start session inheriting "Phase 0 fully done" as fact. |
| PFIX-1 | `RepoId` → opaque UUID; `RepoPath` for the human-facing identifier; schema follows `[fixes Finding 2]` | DONE | `RepoId` is a UUID newtype (stable across rename/move, usable as the §4.12 shard key); new `RepoPath` newtype carries the validated, slash-separated human path; `repository` gains `org_id` (nullable until P1-4) + `path`, with uniqueness on `(org_id, path)` **not** global slug; `MetadataRepository` resolves path→`RepoId`; all Phase-0/P1-0/P1-1 tests green. Unblocks P1-4 (two orgs may both own `platform`). |
| PFIX-2 | Hashed storage layout + put `RepositoryStorage` back on the git hot path `[fixes Finding 4]` | DONE | `repo_dir()` returns a hashed-fanout path derived from the UUID (`<root>/<aa>/<bb>/<uuid>.git`) so rename/move never touches disk; `serve_smart_http` takes a **resolved repo dir**, not `GIT_PROJECT_ROOT` + raw path — the CGI bridge now goes through `RepositoryStorage`; real `git clone`/`push` still green end-to-end. Unblocks P1-8: fork alternates are only reachable if storage is on this path. |
| PFIX-3 | Ref authority: ratify the decision, mirror refs into a `REF` read-model `[fixes Finding 1, closes P0-T3c]` | DOING | **Unblocked 2026-07-28 — decision ratified (see context log): git writes refs, a Postgres lease serialises writers, `REF` is a read-model.** `ARCHITECTURE.md` §3.3/§4.3/§4.12/§9 updated ✅; a `reference-transaction` hook mirrors every ref transaction into a `REF` table lead-keyed by `repo_id`; `cas_update_ref`'s `NotImplemented` message corrected to match the new truth; test: real push → `REF` rows match `git for-each-ref`. |
| PFIX-7 | Per-repository write lease on the push path `[the arbitration half of Finding 1]` | TODO | A node accepting a push claims a Postgres lease on `repo_id` before touching the repo (`pg_try_advisory_xact_lock` + `JOB_LEASE`, the §4.3 primitive applied to push); a second concurrent push to the *same* repo waits or gets a retryable rejection; pushes to *different* repos stay parallel; clone/fetch take no lease. **Test: two concurrent pushes to one repo serialise, and neither is lost.** Split from PFIX-3 deliberately — PFIX-3 makes the document honest and adds the read-model, this adds the cluster-correctness mechanism, and they deserve separate proofs. On a single node this changes no observable behaviour, which is exactly why it needs its own concurrency test rather than riding along. |
| PFIX-4 | Transactional outbox so the event log is actually complete `[fixes Finding 3]` | DONE | `OUTBOX` table written durably on the push callback; a relay drains it to Kafka and marks rows sent; **test: stop Redpanda → push → start Redpanda → event still arrives exactly once**; multi-ref push publishes all-or-records-all, never a silent partial. Closes P0-T6's real metric ("exactly once per successful push", currently at-most-once). Must land **before P1-13** makes audit completeness a build gate. |
| PFIX-5 | P0-T3a: large-repo storage/plumbing bench — the §9 **#1 risk**, still unexercised | DONE | Synthetic corpus ≥1GB / ≥50k commits, generated reproducibly by a committed script; bench compares `gix` vs the `git` binary on graph walk, diff, ref listing; asserts a memory ceiling (no full-object-into-memory loads); **numbers recorded in the context log**. This is the highest-value *learning* task here — the risk `ARCHITECTURE.md` ranks #1 has never been measured. Verdict is an **Opus** call; building/measuring is Sonnet. |
| PFIX-6 | P0-T8: OpenAPI spec + contract test | DONE | An OpenAPI document covering the real endpoints (`/healthz`, `POST /repos`, and the git HTTP route's contract surface); a contract test asserts implementation matches spec, so drift fails the build. Small — three endpoints — but it is an unmet Phase-0 DoD carried silently. |

**Ordering & dependencies:**
- **PFIX-0 first** — pure bookkeeping, no code, removes a false premise from the record immediately.
- **PFIX-1 → PFIX-2** — identity must settle before the storage layout that derives from it. These two are the structural core of this phase and together fix Findings 2 and 4.
- **PFIX-3 and PFIX-4 both depend on PFIX-1** (`REF` and `OUTBOX` are lead-keyed by the UUID `repo_id`, per §4.12).
- **PFIX-5 and PFIX-6 are independent** — runnable any time, in parallel, by a session that wants a self-contained slice.

**Notes on the decomposition:**
- Same rules as every other phase (`IMPLEMENTATION_PRINCIPLES.md` §2/§4): independently verifiable, committable vertical slices, real stack, behavior-pinning test, committed before moving on.
- **PFIX-1 and PFIX-2 are deliberately sequenced, not merged**, even though PFIX-2 exists *because* of PFIX-1: PFIX-1 is a metadata/trait change provable by DB tests alone, PFIX-2 is a hot-path change provable only by a real `git clone`. Separate proofs, separate commits.
- **Two of these tasks are corrections to `ARCHITECTURE.md` itself**, not just code (PFIX-3 explicitly, PFIX-1 implicitly via §4.12's shard key). That is `IMPLEMENTATION_PRINCIPLES.md` §6 working as intended — the compass gets corrected when the build proves it wrong, rather than the two silently diverging.

## Phase FIX Exit Criteria

- No task in Phase 1 is blocked by a known architecture/implementation divergence — specifically P1-4 (orgs), P1-8 (forks), and P1-13 (audit) can each be built without first undoing something here.
- `ARCHITECTURE.md` §3.3/§4.3/§4.12 describe the ref model that is **actually implemented**; no load-bearing claim in the doc is unbacked by code or an explicitly-scheduled task. **Met 2026-07-28 (PFIX-3):** the doc no longer claims a Postgres ref CAS that never existed — git writes refs, `REF` is a read-model, and write serialisation is a Postgres lease owned by PFIX-7 (an explicitly-scheduled task, per this criterion's own wording).
- The `DELIVERY_PLAN.md` DoDs Phase 0 dropped (`P0-T3a`, `P0-T3c`, `P0-T8`) are either met or recorded as open with an owning task — none silently closed.
- The §9 #1 storage-physics risk has **measured numbers**, not an assumption. **Met (PFIX-5), with the distinction recorded explicitly: numbers now exist, but the risk is not retired** — the bench measured gitoxide itself, not the `RepositoryStorage` bridge, and not shared-filesystem behaviour (P1-10). See the PFIX-5 verdict in the context log and `ARCHITECTURE.md` §9 #1's status note; don't read "measured" as "closed".
- Full regression suite green: all Phase-0 tests, P1-0, and P1-1 pass unchanged.

---

Findings, reasoning, ratified decisions, and the model recommendation per task live in [`phase-fix-context.md`](./phase-fix-context.md).
