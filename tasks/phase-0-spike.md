# Phase 0 — Spike / Walking Spine

**Goal:** Prove the single load-bearing assumption of the whole project — *we can serve `git clone` and `git push` over the wire from a Rust process* — and stand up the real target stack at the same time. When this phase is done, we have a spine: a Rust server, on real infra, that git clients actually talk to. Everything else hangs off this.

**Stack up from day 0 (per `IMPLEMENTATION_PRINCIPLES.md` §1):** Postgres, Redpanda, Keycloak, MinIO — all via `docker compose up`.

**Status legend:** `TODO` → `DOING` → `TESTING` → `TESTED` → `DONE` · `BLOCKED`
(`TESTING` = writing/running the behavior test; `TESTED` = test green; `DONE` = committed. See `IMPLEMENTATION_PRINCIPLES.md` §5.)
**Context & decisions:** kept separately in [`phase-0-context.md`](./phase-0-context.md).

---

## Tasks

| ID | Task | Status | DoD (light) |
|---|---|---|---|
| P0-0 | Repo + Cargo workspace skeleton + `docker-compose.yml` (Postgres, Redpanda, Keycloak, MinIO) | DONE | `docker compose up` → all healthy; `cargo build` green; committed |
| P0-1 | Minimal `axum` server: `/healthz`, `figment` config from env, `tracing` structured logs | DONE | `GET /healthz` → 200; logs are structured; config read from env; a test hits `/healthz` |
| P0-2 | Serve **`git clone`** over Smart HTTP by shelling to `git http-backend` behind an axum route | DONE | `git clone http://localhost:PORT/<repo>.git` succeeds against a bare repo on local FS; integration test drives the real `git` CLI |
| P0-3 | Serve **`git push`** over the same path; ref update lands on disk | DONE | clone → commit → push → fresh clone sees the commit; `git fsck` clean; integration test |
| P0-4 | Repo creation API + Postgres `repository` row (id, slug, disk path) | DONE | `POST /repos` creates a bare repo + a Postgres row; clone works addressing it by slug; test |
| P0-5 | Publish `RepositoryUpdated` to Redpanda on push (post-receive hook → producer) + tiny logging consumer | DONE | one push → exactly one event on the topic; consumer logs it; test asserts single delivery |
| P0-6 | Auth gate: verify a **Keycloak-issued JWT** on the git HTTP route | DONE | no/invalid token → 401; valid token → clone/push works; test covers both |
| P0-7 | **gitoxide read spike** (seeds the P0-T2 decision gate, `ARCHITECTURE.md` §6): open the same bare repo with `gix`, list refs + read a commit in-process | DONE | `gix` output matches `git` on a test repo; a short feasibility note appended to the context log below |

**Notes on the decomposition (why these tasks, this size):**
- Each task is independently verifiable and committable in ~one session — the §2 rule.
- The order is a spine growing end-to-end: transport first (P0-2/P0-3), then the surrounding real components one at a time (Postgres P0-4, Redpanda P0-5, Keycloak P0-6), then the first gitoxide toe-in-water (P0-7). At no point is there a big half-wired layer.
- P0-2/P0-3 use `git http-backend` deliberately: it's the fastest way to a *working* spine and it validates our transport choice (`ARCHITECTURE.md` §6, git-binary-primary) with real clients before we invest anywhere else.
- P0-7 is where we start answering "how much can gitoxide take over," on real repos, with zero pressure — exactly what the §6 decision gate wants.

## Phase 0 Exit Criteria

- A git client clones and pushes over HTTP against our Rust server, authenticated by a Keycloak JWT, with a repo row in Postgres and a `RepositoryUpdated` event on Redpanda — all on the real stack, all covered by integration tests driving the real `git` CLI.
- The gitoxide read spike (P0-7) has a written feasibility note in `phase-0-context.md`.
- `docker compose up` (or `podman compose up`) + `./scripts/migrate.sh` + `cargo test` reproduces the whole thing from a clean checkout. **Verified from genuinely fresh volumes** (`podman compose down -v`, driver-jar cache cleared, rebuilt from scratch) — found and fixed one real bug in the process (Kafka topic auto-creation race on a cold broker; see the context log), then re-verified clean twice more, including against a deliberately re-deleted topic. Criterion fully closed.

**Correction (2026-07-27, `tasks/phase-fix-*`):** the table above marks every task `DONE`, which reads as "Phase 0 fully delivered" — that overstates it. When Phase 0 was decomposed from `DELIVERY_PLAN.md`'s original `P0-Tn` tasks into this `P0-0..P0-7` re-slice, three original DoDs were dropped silently: `P0-T3a` (large-repo gitoxide/storage bench), `P0-T3c` (idempotent `update_ref` CAS + ref table), `P0-T8` (REST API + OpenAPI contract). None of the `P0-0..P0-7` tasks above actually discharge them — see `tasks/phase-0-context.md`'s carried-debt entry for the detail. They're tracked as `PFIX-5`, `PFIX-3`, and `PFIX-6` respectively in `tasks/phase-fix-architecture-alignment.md`. This phase's own tasks (`P0-0..P0-7`) remain genuinely done; it's the *coverage* claim that needed correcting.

---

Context, decisions, gotchas, and the P0-7 feasibility note live in [`phase-0-context.md`](./phase-0-context.md) (kept separate so this table stays scannable).
