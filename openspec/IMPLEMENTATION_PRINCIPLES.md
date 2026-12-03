# Implementation Principles — How the Two of Us Actually Build This

> **Нормативная форма — capability [`agent-working-agreement`](./specs/agent-working-agreement/spec.md)** (REQ-AWA-001…010). Здесь развёрнутые формулировки с нумерацией разделов, на которую ссылается код; при расхождении верна спека.

**Companion to:** `ARCHITECTURE.md` (the target — the compass) and `DELIVERY_PLAN.md` (the phases).
**Purpose:** the working agreement for *how* we implement, so that across many sessions — including ones where the AI author starts cold and has lost prior context — we keep moving in a straight line and don't make avoidable mistakes.

This document is short on purpose. It is the rulebook, not the plan.

---

## 1. Target architecture and target stack from day 0

We build **the real thing**, not a throwaway MVP that we later delete.

- **Real dependencies are up from the first commit**, via a single compose command (`docker compose up` or `podman compose up` — this project's dev machine runs **Podman**, and the compose file is engine-agnostic): **PostgreSQL, Redpanda (Kafka protocol), Keycloak, MinIO** (object storage), and later others. Standing these up is minutes of work; building temporary substitutes (a local table instead of the broker, SQLite instead of Postgres) costs *more* over the life of the project than just running the real component — because the substitute has to be built, worked around, and then removed.
- **The trait boundaries in `ARCHITECTURE.md` are the compass.** We keep them even before a second implementation exists — they record where we are going, not just where we are. We do not collapse `RepositoryStorage`/`BlobStore`/`GitBackend`/etc. into concrete types "for now." A boundary is introduced together with its first implementation and a contract test (ADR-V2-004): a trait with no production implementation is debt — implement it or delete it, do not leave it as a statement of direction.
- **What is incremental is the *feature set*, not the *stack*.** We do not implement all services at once. We grow the product one **vertical slice** at a time — but every slice talks to the real target components, never a fake.

## 2. Vertical slices, short-lived tasks

- Every task is **small and independently verifiable** — ideally completable and committable within one working session. If a task can't be, it is decomposed further *before* it is started.
- Every task ends in a **working, committed increment** — never a half-wired state left for "next time." This is the single most important mitigation for the AI author losing context between sessions: the repository itself is always in a known-good state, and the task files (below) say exactly where we are.
- Prefer **thin end-to-end** over thick-one-layer: a slice that goes from HTTP request to Postgres and back, however minimal, beats a fully-built layer with nothing calling it.

## 3. Spike before committing to an unknown

Where a task rests on a genuine unknown (can gitoxide do X? does this protocol path work?), the **first** thing we do is a small, throwaway spike to answer it — before building anything on top. Phase 0 exists for exactly this reason: prove we can serve git over the wire from Rust before building the platform around that assumption.

## 4. Light Definition of Done

A task is done when, and only when:

1. **It works** — the behavior exists and we've seen it work end-to-end (drove it, not just compiled it).
2. **A test pins the behavior** — at least one test that would fail if this regressed. For git operations, that means driving the real `git` CLI against our server, not mocking.
3. **It's committed** — on a branch, with a message that says what and why.

No SLOs, chaos tests, load tests, or per-phase regression-gate ceremony at this stage. Those belong to a funded product team with something to protect; we add them when there is something, and someone, to protect. (`DELIVERY_PLAN.md` keeps the heavier DoDs as the *eventual* bar; this is the *working* bar now.)

## 4a. The build is clippy-clean, always — any warning is an error

`cargo clippy --workspace --all-targets` must report **zero warnings** on `master` at all times, not "zero *new* warnings" or "N pre-existing, accepted." `make lint` (part of `make pr`, the PR gate `build.sh` runs in the real Jenkins job) runs clippy with `-D warnings`, so a warning fails the build the same as a compile error.

- When a warning can be fixed for real (an unneeded `.clone()`, a missing type alias, a genuinely simpler expression), fix it — don't suppress it.
- When the lint is firing on something that is a deliberate design choice (e.g. `too_many_arguments` on a composition-root function with dozens of call sites where a params-struct would just move the same field count into a second type), silence it with a narrowly scoped `#[allow(clippy::lint_name)]` **and a comment saying why**, not a blanket crate-level allow.
- If new warnings creep in (a dependency bump, a new clippy version, drift), fix them before or alongside the change that surfaced them — never leave `master` non-clean "for later."

## 4b. A test exercises the artifact, never a copy of it

A test that re-states the thing it checks — retyping a migration's SQL, re-declaring a config's defaults, duplicating a regex — verifies *the copy*. It is structurally blind to any edit of the original, and stays green while the real artifact rots.

**Earned 2026-08-27, task 9a-0.** The backfill test replayed migration `0063`'s `UPDATE` statement against a throwaway table. It was written honestly, it was broken deliberately and watched fail — and it still could not have noticed the migration file itself being edited. **Seeing a test go red proves it covers what it covers; it does not prove it covers the right thing.** That is precisely the blind spot this rule closes, because the red-test discipline (`self-ident.md`) looks like it should have caught this and doesn't.

- Where the artifact is a file — a migration, a schema, a policy, a fixture — **the test reads that file and exercises it**.
- Where running it in place is impractical, run it **verbatim in an isolated context** (a scratch Postgres schema, a temp directory), rather than transcribing its contents into the test.
- Where neither is possible, **say so in the test's own doc comment**. An acknowledged gap is a known risk; an unacknowledged one is a false sense of coverage.

## 5. Task & context tracking — the AI author owns this, every session

Because the AI author starts cold each session, durable, in-repo tracking is not optional — it is the memory.

- **Two files per phase**, under `tasks/`:
  - `tasks/phase-<n>-<name>.md` — the **task table**: short-lived tasks with a **status** and a light DoD each.
  - `tasks/phase-<n>-context.md` — an **append-only Context & Decisions log**, kept separate so the task table stays scannable. As work proceeds, the AI author appends: what was decided, what was tried and rejected, gotchas discovered, and anything the next session needs to not re-derive. This is our lightweight ADR + lab notebook.
- **Status set:** `TODO` → `DOING` → `TESTING` → `TESTED` → `DONE`, plus `BLOCKED` at any point.
  - `DOING` — implementing.
  - `TESTING` — implementation in place; writing/running the behavior-pinning test.
  - `TESTED` — test green, behavior verified end-to-end (DoD #1 and #2 met).
  - `DONE` — committed; fully complete (DoD #3 met).
  - `BLOCKED` — stuck; the blocker is named in the context log.
- **The AI author updates these files as part of the work**, not as an afterthought: move a task's status forward as it progresses (`DOING` when starting, through `TESTING`/`TESTED`, to `DONE` with a one-line result), and append to the *context* file whenever something non-obvious is learned. At the start of any session, the AI author reads `self-ident.md` (§7) first, then the current phase's task file *and* context file, to reload state before doing anything else.
- These durable markdown files are the source of truth. The harness's ephemeral session task tools may be used within a session, but they do **not** replace the files — anything that must survive a context reset lives in `tasks/`.
- Notable architecture-level decisions (a real change to `ARCHITECTURE.md`'s direction) are also reflected back into `ARCHITECTURE.md` so the compass stays current; small tactical decisions live in the phase context log.

## 5a. Agent work is attributed to a task and a run

A repository write made through the MCP tools with an agent token is
rejected unless it carries its trace: an Agent Run and an adopted task
(`agent-writes-carry-their-trace`, REQ-AGENT-SDD-035). This is the
platform enforcing its own premise — work traces to specification — not a
courtesy. The loop, in order:

- **Attribute the work.** A behaviour-contract change: `adopt_spec_change`
  turns the `tasks.md` lines into claimable tasks. Ad-hoc work that
  changes no contract (test fixes, infra, tooling, refactors):
  `ensure_operations_change(repo_id)` once, then `create_task` under it
  per work item — no `openspec/changes/<slug>/` directory for a one-line
  fix.
- **Open the run.** `create_agent_run` bound to that task. The agent
  opens it; a human is involved only where the risk policy needs an
  approval.
- **Carry the trace.** `propose_file_change` / `open_merge_request` pass
  `agent_run_id` + `repository_change_id` + `agent_task_id`.
- **Close it.** `complete_task` when the increment is done.

The order also lives in `openspec/config.yaml: context` (delivered to any
agent by `get_working_agreement`), so no human has to explain it.

## 6. Keep the compass current

When implementation reveals that the target architecture was wrong or incomplete, we **update `ARCHITECTURE.md`** — we don't let the code and the compass silently diverge. A design doc that no longer matches the build is worse than no design doc.

## 7. Self-identity and model selection — `self-ident.md`

The AI author carries a **persistent identity across sessions**, stored in `self-ident.md` at the repo root, so the user never has to re-prompt "play such-and-such role."

- `self-ident.md` is the **first file read at the start of every session** (before this one). It defines the role the AI adopts here, the session-bootstrap read order, and **model-selection guidance by task complexity** (Opus for hard architecture/reasoning, Sonnet for routine implementation, Haiku for mechanical work).
- It is **self-modifying (the ouroboros clause):** the AI keeps it current as it learns how to work best on this project — but only about *how it operates*, never silently changing the user's goals or the architecture direction, with every change logged in that file.
- At the start of a non-trivial task, the AI states which model it recommends for that task, so the user can switch (`/model`) if the current one doesn't fit.

This exists so that project identity, working style, and model choice **survive the AI author's context resets** the same way the task/context files do — nothing load-bearing lives only in a single session's memory.

---

## The one-paragraph version

Build the real architecture on the real stack from day 0; grow features as small vertical slices, each working and tested before the next; spike genuine unknowns first; keep every task short, committed, and recorded in per-phase task files with a running context log that the AI author maintains every session so no context reset ever costs us our place.
