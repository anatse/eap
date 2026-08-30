# Phase 9 — Specification & Traceability (SDD)

**Goal (`ARCHITECTURE.md` §4.15):** give the platform an engineering entity **above the
repository** — a System with specifications, requirements that carry stable identity, and
changes that span many repositories — so that AI agents work from the system's engineering
model instead of rebuilding system understanding from source code on every task.

**Scoped 2026-08-27** from `tasks/ai_native_git_multirepo_sdd_architecture.md` across four
rounds of architect/user review. **Read `tasks/phase-9-context.md` before touching any row
here** — it holds decisions **D1–D20**, the audit of what the proposal already had built, and
the reasoning for every shape below. Nothing in this table should be re-derived.

**Entry criteria met:** Phase 1 (org `ltree` hierarchy, casbin authorization), Phase 2 (Merge
Gate, check-run API), Phase 7 (MCP gateway, agent PATs, rationale graph), Phase 8a–8e
(architecture projection, the `source_sha`/`last_good_sha`/`parse_error` pattern this phase
copies), backlog item 9 (`agent_task` queue, the adoption target) — all `DONE`.

**The product criterion, applied to every row below** (`phase-9-context.md`): a feature belongs
here only if it strengthens **platform facts**, **cross-repo coordination**, or **agent-native
MCP**. Anything else is a second OpenSpec CLI.

---

## Slice map

| Slice | Scope | State |
|---|---|---|
| **9a** | System + specs foundation — `organization.kind`, `system_repository`, stable `REQ`/`CAP` identity, spec projection | `TODO` |
| **9b** | System-level changes — `spec_change` ⟂ N × `repository_change`, declared scope, baseline snapshot | `DOING` |
| **9c** | Agent-native SDD — MCP read tools, adopt change tasks into `agent_task` | `TESTED` |
| — | **← payoff point: dogfood on this monorepo (N=1) →** | |
| **9d** | Multi-repo agent workspace — coordinated branches, workspace status/diff, task routing | `DOING` |
| — | **← dogfood on the real 16-repository system →** | |
| **9e** | Traceability — requirement → repository_change → agent_task → commit/MR | `TESTED` |
| **9f** | Coverage + structural drift as a check run through the existing Merge Gate | `DOING` |
| **9g** | Impact analysis — `arch_binding` join + `.gitmodules` graph (8h external IDs available) | `TESTED` |

9d–9g stay undecomposed until work begins — the same "decompose an XL only when it starts"
convention Phases 7 and 8 already use, and here it is load-bearing: **9d/9e are deliberately
designed only after the real 16-repository system has been driven through 9a–9c**, so their
shape comes from experience rather than speculation.

**8h prerequisite status:** explicit external architecture IDs are now available. Legacy
relations remain name-based for compatibility; 9g's first join uses only elements with an
explicit `stable_id` and must not silently fall back to display names. A future relation
identity slice can make `from`/`to` rename-safe as a separate migration.

## 9g — Impact analysis

| # | Task | DoD | Model | Status |
|---|---|---|---|---|
| **9g-0** | Decompose the impact query and lock the factual edge shape | A change to a shared repository has an explainable source: explicit architecture binding or an ordinary `.gitmodules` edge; no semantic/import heuristic is used | Opus | `DONE` |
| **9g-1** | Parse `.gitmodules` into bounded dependency edges | Real Git INI shape, comments and extra keys accepted; incomplete sections, duplicate checkout paths, oversized lines and excessive submodule count are rejected; parser is I/O-free | Sonnet | `DONE` |
| **9g-2** | Resolve raw submodule URLs to platform repositories and join explicit architecture stable IDs to bindings | ACL-filtered impact result lists affected repositories, paths, architecture elements and evidence; unresolved/legacy names are reported as gaps, never guessed | Opus | `TESTED` |
| **9g-3** | Expose the result through REST and MCP and dogfood it on a multi-repository fixture | Same result over both agent and human surfaces; negative ACL test; one real shared-library change demonstrates the affected-repository list | Sonnet | `TESTED` |

---

## 9a — System + specs foundation

| # | Task | DoD | Model | Status |
|---|---|---|---|---|
| **9a-0** | `organization.kind ∈ {ORGANIZATION, GROUP, SYSTEM}`; backfill `is_project = true → SYSTEM`; drop `is_project`. Thread through metadata/REST/OpenAPI and the web panel (`ProjectPanel.tsx` → kind selector). **Same commit updates `ARCHITECTURE.md` §4.15 and `DELIVERY_PLAN.md` Phase 9** so the compass never drifts (principle §6) | Existing project-marked orgs come back as `SYSTEM`; switching kind works in a real browser; OpenAPI contract test green | Sonnet | `DONE` |
| **9a-1** | `system_repository (system_id, repo_id, role)` with `role` as `TEXT` + `CHECK` (**D13**); REST create/list/delete. **Enforce D18:** listing ACL-filters per repository; adding a repo requires `admin` **on that repository**, not on the System | A repo in a *different* org subtree joins a System and is listed; a caller without `admin` on it is refused with 403; a caller who cannot read it never sees it in the listing (negative test, not just the happy path) | Sonnet | `DONE` |
| **9a-2** | **SPIKE (throwaway, principle §3).** Three unknowns: (a) the exact OpenSpec markdown shape as the real tool emits it; (b) that `<!-- id: REQ-... -->` survives vanilla OpenSpec tooling untouched (**D4**); (c) that `.gitmodules` reads cleanly through the existing `read_blob_at_path` (**D20**) | All three answered in writing in `phase-9-context.md`, each proven by running something, not by reading docs. Prototype code is deleted | **Opus** | `DONE` |
| **9a-2d** | **Latent bug found by the 9a-2 spike.** `read_blob_at_path` on a submodule gitlink returns a hard `Err` (the object lives in another repo), and `browse.rs:185` turns that into a 500 — so clicking a submodule in the file browser is a server error today. Treat a gitlink as its own entry kind instead of a missing blob. **Blocks nothing in 9a; do it with 9d**, which is the first slice that actually reads submodule-based repositories | A repo with a real submodule browses without a 500, and the submodule renders as a submodule (pinned sha visible), pinned by a test | Sonnet | `DONE` |
| **9a-3** | New crate `crates/spec` + parser for `openspec/specs/<capability>/spec.md` → Capability / Requirement / Scenario with stable IDs. Missing ID → a **finding** (requirement still projected under a provisional key, so it is visible); duplicate ID within a System → **error** (**D5**) | Unit tests over real fixture files, round-trip; both error paths pinned by a test that fails if the check is removed | **Opus** | `DONE` |
| **9a-4** | Schema + store: `spec_source` (PK `repo_id`, plus `system_id`, `scope ∈ {SYSTEM, REPOSITORY}`, `source_sha`, `last_good_sha`, `parse_error`), `spec_capability`, `spec_requirement`, `spec_scenario`. Pure projection — safe to rebuild wholesale (**contrast D19**) | Real Postgres; **a push of a broken spec file records the error and leaves the last good projection intact** — verified by breaking it, not assumed | Sonnet | `DONE` |
| **9a-5** | Reimport trigger on push to the System's `role = SPEC` repository's default branch (reuse the architecture-import trigger shape) + REST read: capabilities, requirements, one requirement by ID | A real push to a real repository produces a real projection, read back over real HTTP | Sonnet | `DONE` |
| **9a-6** | ID allocation: `POST /systems/{id}/spec/requirement-ids?prefix=REL` → next free `REQ-REL-00N` (**D5**) | Two concurrent allocations do not collide (real concurrent test, real Postgres) | Sonnet | `DONE` |

## 9b — System-level changes

| # | Task | DoD | Model | Status |
|---|---|---|---|---|
| **9b-1a** | Schema + parser + store for `openspec/changes/<slug>/`: `spec_change` (system-scoped, `created_from_sha`), `spec_change_delta` (`requirement_id`, `ADDED`/`MODIFIED`/`REMOVED`), `spec_change_task`. **No `parent_change_id` (D17)** | Parser tests over the real OpenSpec CLI's own output; a delta referencing a not-yet-existing requirement (`ADDED`) is valid, not an error | Sonnet | `DONE` |
| **9b-1b** | Wire change projection into the existing `spec_import.rs` push trigger (parse everything, then write — a broken change file leaves the last good projection intact) + minimal REST read so the slice is verifiable end to end | **A real push of a real `openspec/changes/<slug>/` tree projects, read back over real HTTP**; an archived change projects under its slug with `archived_at` set | Sonnet | `TESTED` |
| **9b-2** | `repository_change`: scope declared in `openspec/changes/<slug>/scope.yaml`, lifecycle `PLANNED → READY → IN_PROGRESS → COMPLETED → VERIFIED → MERGED` (**D15**). **Reconciling upsert on `(spec_change_id, repo_id)` — never wholesale replace (D19)** | A change declaring 3 repositories shows 3 `PLANNED` rows before any agent starts. **Then: advance one to `IN_PROGRESS`, push an unrelated edit to the spec repo, and prove the status survived** — this is the test that fails if D19 is violated | Sonnet | `TESTED` |
| **9b-3** | `spec_change_snapshot (spec_change_id, repo_id, base_sha, taken_at)` — immutable baseline covering the `SPEC` repo and implementation repos uniformly (**D16**) | Taking a snapshot pins every scoped repository's real current sha; a later push to any of them does not alter the recorded snapshot | Sonnet | `TESTED` |
| **9b-4** | REST read: changes, one change with its deltas, tasks, scope and snapshot | Real HTTP against a real projected change | Sonnet | `TESTED` |
| **9b-5** | **Falsification of `N = 1`.** Import 2–3 repositories from the real 16-repository system as pull mirrors; declare a `spec_change` spanning them; drive it through scope + snapshot | A change genuinely spanning three real repositories with real history projects correctly. **Any place that silently assumed a single repository is found here, not in 9d** | Sonnet | `TESTED` |

## 9c — Agent-native SDD

| # | Task | DoD | Model | Status |
|---|---|---|---|---|
| **9c-1** | MCP read tools: `list_capabilities`, `get_requirement`, `list_spec_changes`, `get_spec_change` (including scope and snapshot) | A real agent PAT reads a real change over the real `/mcp` route | Sonnet | `TESTED` |
| **9c-2** | **Adoption:** `agent_task` gains a nullable link to `spec_change_task` + `repository_change`; MCP/REST action adopts a change's tasks into the repo-scoped queue and moves that `repository_change` to `IN_PROGRESS` | An agent adopts, claims, completes — links intact end to end. A reimport during the process does not disturb the queue (**D19** again, from the other side) | Sonnet | `TESTED` |
| **9c-3** | **Dogfood.** Write a real `openspec/` for this repository (specs for one existing capability + one real change), then **build the next platform feature through the loop** rather than through `tasks/*.md` | The feature ships having gone spec → change → task → commit, and the loop's real friction is written up in `phase-9-context.md` — that write-up is what shapes 9d/9e | Sonnet | `TESTED` |

## 9d — Multi-repository agent workspace

| # | Task | DoD | Model | Status |
|---|---|---|---|---|
| **9d-1** | Read-only workspace status over MCP: compare every readable implementation repository's live default-branch tip with the immutable change snapshot, retaining lifecycle state and ACL filtering | A real agent reads three repositories and gets `baseline_sha`, `current_sha`, branch and explicit `diverged`; a real post-snapshot change makes `diverged` true | Sonnet | `TESTED` |
| **9d-2** | Coordinated branch creation for a System change, with one branch per scoped repository and durable workspace identity | A real agent creates a workspace across three repositories; repeated request is idempotent and partial failure is visible, not silently reported as success | Sonnet | `TESTED` |
| **9d-3** | Workspace-level diff and task routing over the coordinated branches | A real agent receives only changed files and tasks from readable repositories, with repository and source-task links preserved | Sonnet | `TESTED` |

## 9e — Specification-to-artifact traceability

| # | Task | DoD | Model | Status |
|---|---|---|---|---|
| **9e-1** | Add explicit nullable `repository_change`, `agent_task`, commit and Merge Request references to agent provenance; validate the pair against the adopted task | Agent-created artifacts retain factual links; legacy rows remain readable without invented links | Sonnet | `TESTED` |
| **9e-2** | Add MCP `get_change_trace` with requirement deltas, repository lifecycle rows, adopted tasks and artifact rows | One read reconstructs the full chain and independently filters unreadable repository groups | Opus | `TESTED` |
| **9e-3** | Surface trace links in Agent Activity and verify the live flow | The live fixture creates a task, commit and MR through MCP, then reads all links back; evidence is stored under `demo/evidence/phase9e-live-20260829-4` | Sonnet | `TESTED` |

## 9f — Coverage + structural drift

| # | Task | DoD | Model | Status |
|---|---|---|---|---|
| **9f-1** | Project the factual coverage chain `requirement delta → repository_change → adopted agent_task → commit/MR` into a normal `spec/traceability` check run. Keep requirement coverage explicitly change-level until the data model gains requirement-to-file/test links | A check run lists every delta and its scope/task/artifact coverage; no source-to-requirement relationship is invented | Sonnet | `DONE` |
| **9f-2** | Detect structural drift from platform-owned facts: a completed repository change without a commit/MR artifact, and a recorded artifact commit that is not an ancestor of the checked commit | A real check run contains named findings for both cases; invalid/unresolvable git objects are findings, not silent green output | Opus | `DONE` |
| **9f-3** | Trigger the check on a default-branch push or an open-MR branch and feed it through the existing Merge Gate check-run aggregation | A real push produces `spec/traceability` at that push SHA; the default posture is advisory (`success` with visible findings), preserving the existing safe non-blocking policy | Sonnet | `TESTED` |

### 9f boundary

This slice proves structural coverage of the chain the platform already owns. It does not
claim that a particular source file or test implements a requirement: that relationship is
not present in the current schema. Per-requirement code/test links, contract verification,
and semantic AI review remain follow-up slices rather than hidden assumptions.

---

## Exit criteria for the bounded slice (9a–9c)

1. A real `openspec/` tree, pushed to a real repository, produces a real projection — with a
   broken push proven not to destroy it.
2. A `spec_change` spanning three real repositories from the 16-repository system shows its
   scope **before** any agent starts, and its baseline snapshot is immutable.
3. An agent, over the real `/mcp` route, reads a change, adopts its tasks, claims one and
   completes it — with the requirement still reachable from the task.
4. **The next platform feature is built through this loop.**
5. Deleting `crates/spec` and its routes leaves the rest of the platform fully functional — the
   same zero-coupling invariant every other read-model layer in this plan already proves.
