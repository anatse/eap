# Phase 8 — Architecture Model & Conformance

**Goal (`DELIVERY_PLAN.md`'s own scope, `ARCHITECTURE.md` §4.14):** turn a C4 architecture
description from a picture into a model — every element bound to a real repository/path-glob/
deployment address, so the platform can compare the declared architecture against real facts
(SCIP references, deployment inventory) instead of only rendering it. Scheduled 2026-08-25 by
the user's own explicit call, after four rounds of review (architect → developer →
tester → security → architect sweep).

**Entry criteria met:** Phase 1 (org hierarchy, `is_project`), Phase 2 (Merge Gate, check-run
API), Phase 7B (SCIP index, `intelligence::index_scip_bytes`/`find_occurrences`) all `DONE`/
`TESTED`.

**Design documents — read before touching any row below:**
- `tasks/architecture-model-plan.md` — the plan itself. §8 is the decision register (20
  accepted decisions), §10 the security requirements (14, three phase-blocking), §11 the
  architectural sweep across all four review passes.
- `tasks/architecture-model-feasibility-review.md`, `tasks/architecture-model-test-plan.md`
  (99 test cases by phase), `tasks/architecture-model-security-review.md` — the three review
  passes that produced §8/§10/§11 above.
- `tasks/architecture-model-phase-1a-prompt.md` — the standing brief for whoever picks up 8a.

**Five sub-capabilities, per `DELIVERY_PLAN.md`'s own IDs — each becomes its own top-level row
here, decomposed into sub-tasks once actually started** (same "decompose an XL only when work
begins" convention `tasks/phase-7-code-intelligence.md` already set):
- **8a** — Model & diagram (`architecture.yaml`, projection, clickable C4 render)
- **8b** — Editing (web editor, writes back through a real MR)
- **8c** — Deployment view (`ENVIRONMENT`/`DEPLOYMENT_UNIT`, inventory parsing)
- **8d** — Conformance (L2/L3 drift, `architecture/conformance` check run)
- **8e** — Diverse inventories (WASM adapter contract)

**Entry check for 8a — a real contradiction found before any code was written (2026-08-25,
recorded in full in `tasks/phase-8-context.md`):** §8.12/§8.18 of the plan cite
`apps/server/src/codeowners.rs::route()` as the precedent for both the glob **syntax** to
extract *and* the **overlap-resolution policy** to reuse. Those are two different axes.
`codeowners.rs::route()` resolves overlapping matches by **last-line-in-file wins** — proven
deliberately by its own test, `later_line_wins_even_between_two_equally_specific_rules` — not
by pattern length. `branch_protection::matching_rule`'s **longest-pattern-wins** (what §8.18
actually wants for `arch_binding`) is a *different* function, modeled on `branch_protection`,
not extracted from `codeowners.rs` at all. What genuinely extracts cleanly from
`codeowners.rs` is one level lower: `pattern_covers_path`, the "does this one glob match this
one path" primitive — real per-pattern matching, no precedence policy attached. Task 8a-4
below reflects the corrected scope; `1a-M1`'s test description in the test-plan is superseded
by this row's own DoD (fixed there too, see the context log entry).

**Status legend:** `TODO` → `DOING` → `TESTING` → `TESTED` → `DONE` · `BLOCKED`
**Context & decisions:** kept separately in [`phase-8-context.md`](./phase-8-context.md).

---

## Tasks

### 8a — Model & diagram

| ID | Task | Status | DoD (light) |
|---|---|---|---|
| 8a-1 | New crate `architecture` — skeleton, workspace wiring | DONE | Compiles, `cargo test -p architecture` runs (0 tests), clippy clean, `xtask lint-deps` clean. `Cargo.toml` by the `crates/intelligence`/`crates/secrets` template — depends on `common` only for now; `metadata`/`git` added when a later row actually needs them, not speculatively. |
| 8a-2 | `architecture.yaml` parser | DONE | Tests `1a-P1`..`1a-P7` + the parser-side security tests `S-16`..`S-19` (YAML-bomb/depth/size/element-count limits) green together — limits are part of the parser's own DoD, not a follow-up pass. Uses a maintained YAML crate, not `serde_yaml` (plan §10.7 — `serde_yaml` is archived, dev-dependency-only today). |
| 8a-3 | Glob-match primitive: extract `pattern_covers_path` from `codeowners.rs` | DONE | `1a-M1` (corrected scope: proves the extracted primitive reproduces `codeowners.rs`'s own fixture suite's per-pattern match results, **not** `route()`'s file-order precedence), `1a-M2`..`1a-M4`. Landed in `crates/git/src/glob.rs` (a git-shaped operation, per §6) rather than `common`, since `arch_binding` matching (8a-4) is the only other caller and `git` is already a dependency-safe home (`architecture` may depend on `git`; `lint-deps`'s forbidden edges are about what `git` itself may depend on, not who may depend on `git`). `codeowners.rs` now calls the extracted function; no second copy of the matching logic remains anywhere. |
| 8a-4 | `arch_binding` overlap resolution — longest pattern wins | DONE | New function modeled on `branch_protection::matching_rule` (not on `codeowners::route`, per the entry-check note above). `1a-I8`. `owning_element` in `crates/architecture/src/overlap.rs`, built on `git::glob::glob_covers_path`. |
| 8a-5 | Import `architecture.yaml` on push → Postgres projection | DONE | Migration `0047-arch-model.sql` (`arch_source`/`arch_element`/`arch_binding`/`arch_relation` — no separate `arch_model` header row, folded into `arch_source`; see context log). Own `RepositoryUpdated` consumer (`apps/server/src/architecture_import.rs`), not a step riding `indexer`'s own pass. Tests `1a-I1`..`1a-I7`, all real Postgres + real git, all green. |
| 8a-6 | Diagram renderer — flowchart-under-C4 with post-processed SVG links | DONE | The named component from plan §11.4: synthetic node ids → mermaid source → render → SVG walk → `<a>` injected by the platform, never `href` from file content. `securityLevel: "strict"` stays untouched. `S-8`..`S-11` are pure-function tests in `crates/architecture/src/diagram.rs` (real `cargo test`, all green). `S-12` is frontend-only and **not** automated — `web/` has no JS test runner; guarded by a code comment and a single shared `ensureInitialized` instead. A real, named gap, not silently skipped — see the context log. |
| 8a-7 | Three-tier authorization + REST read route | DONE | Plan §2.2: shape/bindings/deployment-data are three separate `read` checks, applied identically wherever the model is read (this row's own REST route now; MCP and the UI later reuse the same check, not a parallel one). `GET /repos/{id}/architecture`. Tests `1a-R1`..`1a-R3`, `S-26`..`S-28` real (real Postgres + real authorizer, including an `Effect::Deny` override proving genuine per-repo redaction, not a stub). `S-29` holds by construction (one shared function, no second caller yet to diverge) — see context log. |
| 8a-8 | Wire the diagram + read route into a real web page | DONE (2026-08-25, user-requested) | `ArchitectureDiagram.tsx` (`8a-6`) and `GET /repos/{id}/architecture` (`8a-7`) both existed but had no page ever calling them — closes that gap, not `8b`'s own write-side scope. Backend: `GET /repos/{id}/architecture` now also returns `diagram` (`architecture::render_diagram(&stored.model)`, never a second derivation), one new route test. Frontend: `RepoArchitecturePage.tsx`, wired at `/repos/:repoId/architecture`, a new nav link on the repo browse page. **A real, previously-unexercised bug in `ArchitectureDiagram.tsx` (predates this row, part of `8a-6`) was caught live and fixed**: its own SVG node-matching selector assumed mermaid's node-group id is `flowchart-<nodeId>-<counter>` (a *prefix* match); real mermaid 11 actually emits `<mermaid-render-id>-flowchart-<nodeId>-<counter>`, so the prefix match silently matched nothing and no node was ever actually clickable — exactly the class of bug `8a-6`'s own doc named as a real, live risk ("`web/` has no JS test runner... a real, named gap"). Found and fixed via a real Playwright session against the running dev server + a real backend-created repo, not by reading the diff. Confirmed live end to end: real org/repo/push through the full pipeline, diagram rendered, node click scrolled to the right element card. |

### 8b — Editing

| ID | Task | Status | DoD (light) |
|---|---|---|---|
| 8b | Web editor, writes back through a real MR | DONE | `POST /repos/{id}/architecture/edits` (`apps/server/src/architecture_edit.rs`) — reuses `write_tree_with_files`/`create_commit`/`update_ref` (the same git primitives `crates/agentgw`'s `propose_file_change`/`open_merge_request` MCP tools already use), one REST call instead of the MCP tool's own two. CAS on `source_sha` (§2.1) reuses `ArchitectureStore::current_source_sha` directly — a mismatch is a real `409`, checked before any git write. Branch-name validation (§10.11/СРЕД-4) rejects control characters, `..`, and other real `git check-ref-format` violations outright, never sanitizes. Two concurrent saves racing the *identical* branch name resolve to exactly one MR for free, via `update_ref`'s own real `old = zero` compare-and-swap — no new locking built. Branch protection (`branch_protection::evaluate_ref_updates`) applies to the branch-creation step itself, reused verbatim from `create_branch`. Frontend: an "Edit" dialog on `RepoArchitecturePage.tsx`, raw-text editing (reuses the existing blob route to load content, no new read endpoint), navigates to the real opened MR on success. All eight tests (`1b-W1`..`1b-W6`, `S-22`, `S-23`) real and green against Postgres + real git + real HTTP; `1b-W4`'s own concurrency claim is verified against a genuine `tokio::join!` race, not asserted from reading the code. Live-verified end to end via a real Playwright session against the running dev server: loaded real content, edited it, proposed changes, landed on a real MR detail page with a real diff — the existing `MergeRequestDetailPage` needed zero changes to render it. |

### 8c — Deployment view

| ID | Task | Status | DoD (light) |
|---|---|---|---|
**Entry check for 8c — a real gap in the plan, resolved before code (2026-08-25, recorded in
full in `tasks/phase-8-context.md`):** the plan decides `architecture.yaml`'s own format
(§8.11) but never decides the *inventory* file's format, nor how the platform learns which
file, in which repo, holds an environment's inventory. §2's own `deployment_unit.inventory_ref`
text ("references, doesn't parse") assumes this is already solved elsewhere in the plan; it
isn't. Resolved the same way §8.11 resolved the identical problem for `architecture.yaml`
itself ("our own minimal YAML, not someone else's DSL"): a new `environments:` section in
`architecture.yaml` declares each environment's name and its inventory file path, and the
built-in parser (8c-3) reads a small, purpose-built YAML shape at that path — not Ansible/Helm/
Kustomize (those are what 8e's plugin dialects exist to read instead).

| ID | Task | Status | DoD (light) |
|---|---|---|---|
| 8c-1 | Address normalization boundary — the one function | DONE | `crates/architecture/src/address.rs`, pure, no I/O. Strips userinfo and query/path, keeps `scheme://host:port`. Tests `S-1`, `S-2` (proxied: normalized output never contains a stripped credential substring — the finding-text property itself needs 8d's findings to exist), `S-4`, `S-30` (idempotence: normalizing an already-normalized address is a no-op, the real property behind "config side and stored side must agree"). |
| 8c-2 | `architecture.yaml`'s new `environments:` section | DONE | Parser extension (`crates/architecture/src/parser.rs`): `environments: [{name, inventory_path}]`, validated the same way `elements`/`relations` already are (`MAX_ENVIRONMENTS`, `deny_unknown_fields`, no silent duplicates, non-empty `inventory_path`). Not part of `ArchitectureStore`'s own round-trip contract — a parse-time input `8c-5`'s import step reads directly, not `arch_element`-family state. |
| 8c-3 | Built-in inventory YAML format + parser | DONE | Own minimal schema (`services: [{element, address, version}]`), real resource limits matching `8a-2`'s own discipline (smaller ceilings — one environment's service list, not a whole model), `S-3` enforced by construction (`InventoryEntry` has no field for raw content at all). Shares `yaml_errors::classify_yaml_error` with `parser.rs` rather than a second copy of the `WithSnippet`/`AliasError` unwrapping. |
| 8c-4 | `environment`/`deployment_unit` schema + store | DONE | Migration `0048-arch-deployment.sql` (`environment` project-scoped by `org_id`, `deployment_unit` repo-scoped through `element_id`'s FK). `ArchitectureStore` methods in a new `deployment_store.rs` (`ensure_environment`, `replace_deployment_units`, `get_deployment_units`), round-trip tested against real Postgres. `2-E1` real and green; an inventory entry naming an unknown element is silently skipped, per plan §4's own "stand discrepancy" finding type — proven with its own test. |
| 8c-5 | Import consumer — inventory on push → `deployment_unit` projection | DONE | Extends `architecture_import.rs`'s own `import()` (same push, same trigger, not a second consumer) — after `replace_model` succeeds, each declared environment's inventory is read, hashed, and parsed independently (`2-E2`, `2-E5`, `2-E6`, all real Postgres + real git). `2-E3` (CD override) proven at the store level (`8c-4`'s own `report_cd_version`, no live ingestion route exists to trigger it from). `2-E4` (config-vs-fact as a *finding*) correctly deferred to `8d` — findings don't exist as a concept until the sverka engine does. **Found and fixed a real pre-existing bug in `8a-5`'s own `replace_model` along the way**: it deleted and reinserted every `arch_element` row with a fresh id on *every* reimport, which cascade-deleted every `deployment_unit` row on every push, even one that never touched an element's own data — caught by `2-E6`'s own test actually failing, not by inspection. Fixed to upsert elements by `(repo_id, name)`, preserving id across a reimport; only elements no longer in the model are deleted. |

### 8d — Conformance

| ID | Task | Status | DoD (light) |
|---|---|---|---|
**Entry check for 8d — decomposed 2026-08-25, before any code, per this file's own "decompose
an XL only when work starts" convention.** The plan's own §11.6 layering ("сверка — чистая
функция в крейте; координация в apps/server") splits cleanly into two independently-buildable
halves plus two genuinely new pieces of I/O surface. Also found: the plan's own six-row
finding-type table (§4) lists "Расхождение стендов"/"Конфиг против факта" (stand discrepancy /
config-vs-fact) as L2 findings, but **no test in `3-L2-*` exercises either one** — both are
correctly left unbuilt here (a real, documented gap, not an oversight; see the context log).
`evaluate_l3`'s own DoD (`3-L3-6`) needs "no SCIP index at all" distinguishable from "indexed,
zero occurrences" *in the pure function's own return type*, not left to a caller convention —
`L3Report::IndexMissing` vs `L3Report::Findings(vec![])`.

| ID | Task | Status | DoD (light) |
|---|---|---|---|
| 8d-1 | L3 pure sverka — SCIP def↔ref self-join vs `arch_relation` | DONE | `crates/architecture/src/l3.rs`, no I/O. Reuses `overlap::owning_element` (8a-4) for path→element attribution — `3-L3-8` is `8.18` applied at the sverka level, the same function, not a second one. `L3Report::IndexMissing` vs `Findings(vec![])` in the return type itself (`3-L3-6`). All 8 tests real and green; one (`3-L3-3`) caught its own fixture under-specifying an element's own file presence, spuriously tripping `OrphanedElement` alongside — fixed in the test, not the production code. |
| 8d-2 | L2 pure sverka — resolved inventory addresses vs `arch_relation` | DONE | `crates/architecture/src/l2.rs`, same "no I/O" discipline. Takes already-normalized `Target`/`ConfigReference` facts — matched by address (`8.17`), never guessed at when unmatched (`3-L2-4`/`3-L2-5`), scoped to one environment per call so stand isolation is structural. **Where `references` (a service's own outbound config addresses) actually comes from in production is real, separate work, correctly deferred to `8d-4`** — `8c-3`'s inventory format only models an element's own inbound address today, not what its config points *at*; extending it is 8d-4's job, not this pure function's. Tests `3-L2-1`..`7`, plus one extra (`DeadRelation`) mirroring L3's own coverage. |
| 8d-3 | SCIP ingestion route — `POST /repos/{id}/commits/{sha}/code-index` | DONE | `apps/server/src/code_index.rs`, new `flate2` dependency. Streaming gzip decompression aborts mid-chunk on either the absolute uncompressed-size ceiling or an anomalous compression-ratio ceiling (§10.2) — never after full materialization. Commit-sha-exists check via `GitBackend::list_tree` at the root (`S-15`). Uploader provenance in `agent_provenance`, same shape `agentgw::record_provenance` uses (`S-14`) — real `outcome` CHECK-constraint vocabulary discovered and matched (`'completed'`/`'error: %'`), not invented. Path normalization added to `intelligence::index_scip_bytes` itself, not duplicated in the route (`S-25`). All of `3-S1`..`5`, `S-5`..`S-7`, `S-14`, `S-15`, `S-25` real and green; three genuine bugs caught by running the tests, not by inspection — see context log. |
**Entry check for 8d-4 — genuinely a separate large task, not a wire-up (2026-08-25, full
research in `tasks/phase-8-context.md`):** a real research pass before writing code found the
task table's own one-line DoD understated the scope. Decomposed into six rows rather than
attempted as one:

- `merge_gate::evaluate` has **no "required checks" concept at all** — any `CheckRun` whose
  `conclusion != Success` flips the whole gate to `Failing`. "Neutral by default" (plan §8.3)
  therefore has to *cash out* as `CheckConclusion::Success` when the new blocking setting is
  off (findings still visible via `details`), and `CheckConclusion::Failure` only when blocking
  is on and real findings exist — a real semantic decision, made and recorded in `8d-4c`'s own
  row, not left implicit.
- `l2::evaluate`'s own `ConfigReference` (an element's *outbound* config addresses) has **no
  producer anywhere** — `8c-3`'s inventory format only ever modeled an element's own *inbound*
  address. This is close to `8c-3`'s own size, not a detail (`8d-4a`).
- No existing method answers "is there an open MR for this pushed branch" (`8d-4d`), "every
  SCIP occurrence for `(repo_id, commit_sha)`" or "every repo with an architecture model"
  (`8d-4b`) — all real, missing primitives.
- `ArchitectureStore::get_model` only ever reflects the **default-branch** projection; plan
  §8.19's own "read the model from the MR's branch" requirement means an MR-triggered check
  reads `architecture.yaml` fresh off the MR's own tip via git, bypassing that store read
  entirely (`8d-4c`).
- Coalescing a push burst into one run (§10.8/`S-20`) has **no existing precedent** anywhere in
  this codebase — real new work, not a `lease.rs` call site (`8d-4e`).

| ID | Task | Status | DoD (light) |
|---|---|---|---|
| 8d-4a | L2 config-reference source | DONE | Extends `8c-3`'s inventory YAML (`services: [{..., references: [...]}]`) + parser (already-normalized, unparseable entries dropped, `MAX_REFERENCES_PER_SERVICE`) + new `deployment_reference` table (`0050-deployment-reference.sql`), written in the same transaction as `deployment_unit` from the same import. `ArchitectureStore::get_deployment_references`. All real, green. |
| 8d-4b | New read-side lookups | DONE | `ArchitectureStore::list_repos_with_model` (every `arch_source` row, including a permanently-broken parse — policy left to `8d-4c`), `CodeIntelIndex::list_occurrences_for_commit` (flat, unfiltered, distinct from `find_occurrences`'s query shape), `MergeRequestRepository::find_open_by_source` (mirror of `find_by_merge_commit`, `Vec` not `Option` — nothing stops two open MRs sharing a source branch against different targets). All real, tested against real Postgres, green. |
| 8d-4c | Blocking setting + the core conformance work function | DONE | `architecture_conformance_setting` table (`0051`, repo-scoped, absence = not blocking) + `ArchitectureStore::is_blocking`/`set_blocking`. `apps/server::architecture_conformance::run_and_publish(deps, repo_id, sha)` — reads `architecture.yaml` **fresh from `sha` via git, always**, never `get_model` (plan §8.19/§A3's own trap); runs `evaluate_l3`/`evaluate_l2` against real SCIP occurrences + deployment units/references; publishes `architecture/conformance` with `conclusion = Success` unless blocking is on and a real finding exists (never the literal `Neutral` — `merge_gate` treats any non-`Success` as blocking regardless of the setting, discovered in the entry check). `model_modified` (`S-13`) always included, comparing only `elements`/`relations` against `get_model` — not `environments`, which the stored projection never round-trips (a real false-positive trap found and avoided while writing this row). No production caller yet — `8d-4d`/`8d-4e`'s own job; `#[allow(dead_code)]` until then, matching `any_repo_readable`'s own precedent. Tests `3-C1`, `3-C5`, `3-C6`, `3-C7`, `S-13`, all real and green against Postgres + a real git repo. |
| 8d-4d | Push trigger | DONE | `apps/server::architecture_conformance_trigger` — a `RepositoryUpdated` consumer (own `group.id`/DLQ topic), wired into `main()` right after `architecture_import`'s own consumer. Reacts to a push on *any* branch (unlike `architecture_import`'s default-branch-only scope), gated by two real filters: the repo must be "bound" (a real `arch_source` row, via `get_model`), and the pushed branch must be the default branch or have a currently open MR (`find_open_by_source`, `8d-4b`) — otherwise skipped as noise with no audience. Originally published directly at `(repo_id, event.new)`; **superseded by `8d-4e`**, which changed this to marking `(repo_id, branch)` dirty instead, so a burst of pushes coalesces. Live-verified: server boots clean with the new consumer active, real historical Kafka traffic processed without a crash (a batch of pre-existing non-`RepositoryUpdated` "marker" probe messages on this topic correctly routes through the DLQ, same as any malformed payload would). Tests `3-C4` plus three more covering the filter logic itself, all real and green. |
| 8d-4e | Lease-scheduled sweep + burst coalescing | DONE | `lease::ARCH_CONFORMANCE`, one job kind shared by *both* new background loops in `apps/server::architecture_conformance_scheduler` — `run_once` (a flat `gc.rs`-style periodic sweep of every `list_repos_with_model` repo's own current default-branch tip, every 10 min) and `flush_dirty` (the coalescing half: claims `architecture_conformance_dirty` rows — `0052`, one per `(repo_id, branch)`, upserted by `8d-4d`'s push trigger instead of running directly — once they've sat untouched for `COALESCE_WINDOW`, 2s, every 3s). The claim itself (`DELETE ... WHERE marked_at = $3 RETURNING sha`) is what makes a fresh push landing mid-flush survive rather than get lost. Sharing one lease between the sweep and the flush is what makes `3-C9` true by construction. Live-verified end to end: manually marked a real bound repo dirty against the live demo server, watched the debounce flusher claim it and publish a real `mr_status_check` row (`conclusion: success`) within 5 seconds. Tests `3-C9`, `3-C10` (`CheckRunRepository`-wrapping counter, `main.rs`'s own `three_concurrent_scheduler_replicas_sync_a_mirror_exactly_once_per_tick` shape adapted since there's no HTTP call to count here), `S-20`, all real and green. |
| 8d-4f | End-to-end: merge gate + visibility | DONE | `3-C2`/`3-C3`: `run_and_publish` called directly, then a real `POST .../merge` — blocking on + a real finding is a real `409` naming the failing check; the identical finding with blocking off (the default) is a real `200`. `3-C8`: `run_and_publish` now also writes `element_repos` (element name -> its own declared binding repos, captured from the *exact* model used for that run, never `get_model`) and `org_id` into `details`; a new `architecture_conformance::redact_details_for_caller` (reusing `architecture_api.rs::binding_is_visible`, made `pub(crate)`, rather than a second visibility implementation) drops any finding naming an element bound only to a repo the caller can't read, wired into `check_runs.rs::list_check_runs` for exactly the `architecture/conformance` context — every other context's `details` still passes through unfiltered. Proven both directions (a denied caller never sees the finding; an unrestricted one does) over real HTTP with a real three-repo org fixture, the same shape `1a-R1`/`1a-R2`'s own visibility tests already use. A real fixture bug (a nested SCIP-path git filename with no parent directory) was caught and fixed by actually running `3-C2`/`3-C3`, not assumed passing. All five tests real and green; live-verified (server boots clean, all suites pass with the new redaction wiring live). This closes `8d-4`'s own six-row decomposition. |

**Delivery condition, not a detail (plan §11.3):** L3 is only meaningful on a commit CI actually
indexed — if indexing isn't wired into every CI run, L3 on an MR degrades to "almost never
fires." Recorded here so it's said once, not discovered at a demo.

### 8e — Diverse inventories

**SUPERSEDED 2026-08-26.** The single-row plan below was invented without the real product
documentation the user later provided at `tasks/pipeline_docs/pipe/documentation/` — a real
CI/CD/deploy tool's own docs, which describe a genuinely layered, multi-repo, multi-dialect
per-stand config model this row's own "one file, one dialect" framing cannot express. An Opus
architect review (spawned per the user's own explicit request, after they flagged the shipped
`8c`/`8d` inventory model as "too primitive") read that corpus in depth and produced a corrected
design: **`tasks/architecture-model-8e-correction.md`** — read that file for the real plan. It
replaces this row with a `8e`/`8f` split (`8e` = configurable multi-source/multi-dialect
inventory, `8f` = a new key-set-identity conformance kind, both broken into 9 + 3 real
sub-tasks with DoDs), names a live bug in the already-shipped `l2.rs` (`8e-1`, independent, do
first), and is explicit about what NOT to replicate from the real product (§7 of that document).
The row below is left as a historical record of the original, now-corrected plan.

| ID | Task | Status | DoD (light) |
|---|---|---|---|
| 8e | WASM adapter contract for inventory dialects (ORIGINAL, superseded) | SUPERSEDED | Full slice deferred. Adapter output goes through the same normalization boundary 8c builds (plan §10.12) — no separate trust decision for plugin-sourced data. Tests `4-P1`..`4-P5`, `S-24`. See `tasks/architecture-model-8e-correction.md` for the real plan. |

### 8e/8f — corrected plan (see `tasks/architecture-model-8e-correction.md` §6 for full detail)

| ID | Task | Status | DoD (light) |
|---|---|---|---|
| 8e-0 | Entry check / decision record | DONE (folded into 8e-1's own log entry) | Correction doc read and accepted; the shipped `8c-3`/`8d-4a` "one file, one dialect" inventory shape is now the *default* (`inventory_path: X` desugars to it), not the *only* supported shape — `8e-2` proves the desugaring is lossless. `4-P1`'s own test name (`4-P1`..`4-P5`, `S-24`, the original 8e's plugin-trust tests) is superseded by §4's corrected per-file `ConfigDocument` adapter contract, to be re-proven when `8e-9` lands. |
| 8e-1 | Fix `l2.rs`: no-inventory-yet stands report `SourcesMissing`, not `|relations| × |environments|` false `DeadRelation` findings | **DONE** | New `L2Report{SourcesMissing, Findings(Vec<L2Finding>)}` replacing the bare `Vec<L2Finding>` return of `evaluate` — mirrors `l3.rs`'s own `L3Report::IndexMissing` precedent exactly. `architecture_conformance.rs::run_and_publish` matches on it per environment, publishing `details.l2 = {"environments": {<env>: "sources_missing"\|"ok"}, "findings": [...]}` — the `findings` key's own shape is untouched, so no existing consumer (`3-C1`/`3-C2`/`3-C3`/`3-C5`..`3-C8`/`S-13`) needed a change. Two new tests in `l2.rs` (`a_stand_with_no_deployment_data_at_all_reports_sources_missing_not_dead_relations`, `a_stand_with_targets_but_no_references_still_reports_a_real_dead_relation`), one redundant old test removed. `cargo test -p architecture`: 79 passed. `cargo test -p server` (`architecture_conformance`/`architecture_conformance_trigger`/`architecture_conformance_scheduler`/merge-gate/visibility suites): 17 passed, including the pre-existing `3-C2`/`3-C3`/`with_blocking_*`/`a_finding_on_an_element_the_caller_cannot_read_is_omitted` tests unchanged. `cargo build --workspace`: clean. `make lint`: 16 diagnostics, all pre-existing `result_large_err` in unrelated `apps/server` files (`authn.rs`, `branch_protection.rs`, `branches.rs`, `browse.rs`, `commit_comments.rs`, `check_runs.rs`, `merge_requests.rs`, `mirrors.rs`, `orgs.rs`, `pats.rs`, `repo_role_bindings.rs`, `ssh_keys.rs`, `task_references.rs`, `webhooks.rs`) — zero new. |
| 8e-2 | `architecture.yaml`: `environments[].sources[]` (`{repo?, ref?, path, overlay?, dialect}`) + `rules` field; `inventory_path: X` desugars to a one-source `builtin`-dialect list | **DONE** | `crates/architecture/src/parser.rs`: `Environment` now carries `sources: Vec<EnvironmentSource>` (`{repo, git_ref, path, overlay, dialect}`) + `rules: Option<String>`, replacing the old bare `inventory_path: String`. `RawEnvironment` accepts either legacy `inventory_path: X` or explicit `sources:` (never both, never neither — `EnvironmentHasBothInventoryPathAndSources`/`EnvironmentMissingSources`); `desugar_sources` proves the two spellings identical (`inventory_path_and_an_equivalent_hand_written_sources_list_produce_the_identical_model`). New `MAX_SOURCES_PER_ENVIRONMENT` (20) + `TooManySources`/`EmptySourcePath`/`EmptySourceDialect` errors; old `EmptyInventoryPath` retired (folded into `EmptySourcePath`, now checked uniformly post-desugar). `apps/server/src/architecture_import.rs::import_environments` updated to a new `single_builtin_source` guard — deliberately still reads only the one-source/`builtin`-dialect/same-repo shape (multi-source/dialect/cross-repo ingestion is `8e-8`'s own job); anything else now records a clear, named import error instead of failing to compile or silently misreading. 7 new parser tests + 1 updated. `cargo test -p architecture`: 86 passed. `cargo test -p server` (`architecture_import`/`architecture_conformance*`/merge-gate/visibility): 27 passed (one unrelated pre-existing flake in `architecture_conformance_trigger` under `--test-threads` parallelism reproduced once, passed clean on every other run, including isolated — not a regression, not investigated further as out of this row's scope). `cargo build --workspace` clean, `make lint` unchanged at the 16 pre-existing `result_large_err` diagnostics. Repo-string/`RepoId` resolution for `sources[].repo` deliberately deferred to `8e-8` (needs `org_id`, which this pure parser doesn't have). |
| 8e-3 | `crates/architecture/src/dialect.rs`: pure `(path, bytes) -> ConfigDocument{path, format, structure}`, dialects `properties`/`yaml`/`json`/`conf_yml`/`ini_inventory`, no `raw` field | **DONE** | `decode(path, dialect, bytes) -> Result<ConfigDocument, DecodeNote>`. `properties` dot-expands `a.b.c=v` into a nested tree (Qvalidate §3.1); `yaml`/`conf_yml` share one decoder (real YAML syntax either way) but are tagged differently — `conf_yml`'s own "БЕЗ ВЛОЖЕННОСТИ" claim (migration-fp-conf.md §2.2.3) proven by a real test showing the identical dotted key stays one flat string under `conf_yml` but dot-expands under `properties`; `json` guards against a stack-overflowing bracket-nesting bomb with a linear, string-aware pre-scan *before* `serde_json` ever recurses into the bytes (serde_json's own `Value` deserialize has no built-in depth budget, unlike `serde_saphyr`'s); `ini_inventory` decodes Ansible-style `[group]`/`[group:vars]` sections into `{groups: {g: [{host, vars}]}}`, host-level vars winning over group vars, `[group:children]` refused by name rather than silently misread. `ConfigDocument` has no `raw` field (§10.1/`S-3`, same construction as `InventoryEntry`). The `"builtin"` dialect is explicitly refused here — it's `parse_inventory`'s own pre-8e format, not a canonical-document dialect. New `serde_json` dependency added to the crate (previously only used by `apps/server`). 16 new tests, all real, all green on first run. `cargo test -p architecture`: 102 passed. `cargo build --workspace` clean. `make lint`: caught and fixed one real new warning (a complex nested `HashMap` type in `decode_ini_inventory`, factored into a `HostEntry` type alias) — back to the 16 pre-existing baseline, zero new. |
| 8e-4 | `crates/architecture/src/layers.rs`: pure `overlay(layers, policy) -> Vec<EffectiveValue>`, `OverlayPolicy` scalar/map/list strategies | **DONE** | `overlay(layers: &[Vec<ConfigDocument>], policy: &OverlayPolicy) -> Vec<EffectiveValue{key, layer_index, source_ref, value}>`. A config key is always the dotted leaf-path through a decoded document's `structure` (the same convention `dialect.rs`'s own `properties` dot-expansion establishes); flattening every layer to dotted keys makes "map objects deep-merge" (`migration-fp-conf.md` §2.2.1 rule 1) fall out for free with no special-cased merge code at all — it's just the union of two flat key sets. Two policy axes, deliberately narrower than the real product's seven-valued enums (§3.3): scalars default to higher-layer-wins (`TAKE_NEW`) with an opt-in `keep`-by-dotted-key-glob escape hatch (own small `*`/`**` matcher — not `git::glob::glob_covers_path`, which is `/`-separated real paths, wrong alphabet for a config key); lists default to `TAKE_OLD` (first layer to declare wins) or `Concatenate`. Both defaults are a deliberate, documented generalization, not a literal replay of the real product's own migration semantics (which exists to protect an operator's hand-edits across re-migration — a concern that doesn't apply to a read-only conformance checker that never writes config back). 10 new tests, all real and green on first run, including the doc's own §2.2.1 worked example transcribed verbatim for the map/list axes. `cargo test -p architecture`: 112 passed. `cargo build --workspace` clean. `make lint`: caught one real new warning (`ListStrategy`'s manual `Default` impl, clippy wanted `#[derive(Default)]` + `#[default]`) — fixed, back to the 16 pre-existing baseline. |
| 8e-5 | `crates/architecture/src/rules.rs`: declarative extraction rules, reuses `git::glob::glob_covers_path`, addresses through `crate::normalize_address` | **DONE** | `parse(content) -> Result<RulesFile, RulesError>` (one YAML file, both `extract:` and `resolve:` sections — one parser owning one wire format, matching `parser.rs`'s own convention) + `extract(rules, values: &[EffectiveValue]) -> Extracted{endpoints, references, versions}`. Three rule kinds (`endpoint`/`reference`/`version`), each `{files, key, at?, value?}`; `key`'s regex must declare a named `element` capture (and `endpoint` for endpoint rules) — validated at parse time with a real, named error. `files` matches `EffectiveValue.source_ref` via `git::glob::glob_covers_path`; `at` strips a literal dotted-key prefix (e.g. a k8s ConfigMap's own `data.` wrapper) before the regex runs. **`crate::normalize_address` deliberately not called here** — §3.5 (`8e-6`) resolves `${...}` references *between* extraction and normalization, so this module returns the raw matched value; normalization is `8e-8`'s own final step, documented at length in the module doc. The doc's own §3.4 worked example (all four rules + `resolve:` settings) parses verbatim as a test fixture. 11 new tests, all real and green on first run. `cargo test -p architecture`: 123 passed. `cargo build --workspace` clean. `make lint`: unchanged, 16 pre-existing baseline, zero new. New `regex` dependency added (already used elsewhere in the workspace, same version). |
| 8e-6 | `crates/architecture/src/resolve.rs`: bounded reference substitution (`${a.b}`, `{{lookup(...)}}`, `{{a.b}}`), cycle detection, unresolved dropped+flagged | **DONE** | `resolve(raw, values: &[EffectiveValue], settings: &ResolveSettings) -> Result<serde_json::Value, Unresolved>`. Three narrow syntaxes only — `${a.b}`, `{{ lookup('custom_vars','a.b'[, default=...]) }}` (default as a literal or a nested `lookup(...)`), bare `{{ a.b }}` — never a real template engine: any other `{{ ... }}`/`{% ... %}` construct (a `\| filter`, `groups[...]` indexing, control flow) is `Unresolved::UnsupportedConstruct`, proven by dedicated tests, never silently passed through or guessed. A syntax absent from `ResolveSettings.syntaxes` (empty list = all three enabled, the zero-config default) is left as ordinary literal text, not an error — a customer's deliberate opt-out is not a failure. Resolution is recursive (a looked-up value can itself reference another key) and bounded: `max_depth` hops plus cycle detection over the chain of keys visited so far, both proven by tests (a direct self-reference, a two-hop cycle, a chain exceeding `max_depth`). A whole-value placeholder (nothing else in the string) resolves to the real JSON type (proven against the doc's own `exampleList` case, not stringified); an embedded placeholder splices a stringified form into the surrounding text. Tests reproduce both of `R1.7-yaml-migration.md` §3.1's and §3.2's own worked examples verbatim, plus the correction doc's own §1 "fatal to the shipped L2" `ledger.host`/`ledger.port` two-placeholder example, plus one true end-to-end test chaining a real `layers::overlay` output straight into `resolve`. 18 new tests, all real and green on first run. `cargo test -p architecture`: 141 passed. `cargo build --workspace` clean. `make lint`: unchanged, 16 pre-existing baseline, zero new — clean on the first pass. This closes the four independent pure-function rows (`8e-3`..`8e-6`). |
| 8e-7 | Schema: `environment_source`/`deployment_endpoint`/`config_key` tables, `deployment_reference` gains `source_id`/`config_key`/`resolved`, `architecture_conformance_setting.blocking_kinds` | **DONE** | Four migrations: `0053-environment-source.sql` (new table — plus a `declaring_repo_id` column not in the correction doc's own literal sketch, a real gap found while writing the migration: `environment_source` has no element to chain replace-scoping ownership through the way `deployment_unit`/`deployment_reference` do via `arch_element.repo_id`, so it needs its own explicit scoping column or one repo's re-import could wipe another repo's independently-declared sources for a same-named environment); `0054-deployment-endpoint-and-config-key.sql` (both new tables, `deployment_endpoint` UNIQUE `(element_id, environment_id, name)` — multiple simultaneous endpoints per element, correction doc §2 defect 4 — `config_key` UNIQUE `(source_id, key)`, `source_id` `ON DELETE CASCADE`); `0055` (`deployment_reference` + `source_id`/`config_key`/`resolved`); `0056` (`architecture_conformance_setting.blocking_kinds TEXT[]`, unused until `8f-2` wires it up — schema now, live caller later, the same precedent `report_cd_version` already set). New `crates/architecture/src/config_projection.rs`: `replace_environment_sources` (scoped by `(environment_id, declaring_repo_id)`, returns fresh ids so a caller can attach endpoints/keys to the right source within one import), `record_environment_source_import_error` (per-source, not per-environment — one bad file in a 40-file stand doesn't blank the rest), `get_environment_sources`, `replace_deployment_endpoints` (same delete-then-insert-scoped-by-element-ownership shape as `replace_deployment_units`), `get_deployment_endpoints`, `insert_config_keys` (no separate delete — relies on `source_id`'s cascade from `replace_environment_sources`, proven by a real test), `get_config_keys`. All methods are dumb persistence — repo-name resolution, dialect decoding, and extraction are `8e-8`'s own job. 9 new tests, all real against a real ephemeral Postgres, all green on first run (including the multi-repo replace-scoping test and the cascade-cleanup test). `cargo test -p architecture`: 147 passed. `cargo test -p server -- architecture`: 24 passed (existing consumers untouched). `cargo build --workspace` clean. `make lint`: unchanged, 16 pre-existing baseline, zero new. |
| 8e-8 | Rework `apps/server/src/architecture_import.rs` into the full multi-source pipeline, per-source error isolation | TODO | |
| 8e-9 | WASM dialect adapter: per-file `(path, bytes) -> ConfigDocument` contract, reuses existing `crates/plugin` ABI, bounded-shape trust check | TODO | |
| 8f-1 | `crates/architecture/src/identity.rs`: key-set sverka, `IdentityFindingKind::{MissingKey, ExtraKey, DuplicateKeyAcrossFiles}`, keys/paths only, never values | TODO | |
| 8f-2 | Per-kind blocking via `architecture_conformance_setting.blocking_kinds` | TODO | |
| 8f-3 | Visibility/redaction for 8f findings, reusing `binding_is_visible` | TODO | |

Ordering within the corrected plan: `8e-1` first, standalone (bug fix, no dependency on the
rework). `8e-2` next. `8e-3`..`8e-6` are four independent pure functions — any order, or
parallel. `8e-7`/`8e-8` need all four. `8f-1` only needs `8e-3`. `8e-9` last.

---

**Ordering:** 8a first — the model and diagram are the only slice with standalone value and no
dependency on anything else in this phase. 8c before 8d (conformance needs the inventory
parser and the normalization boundary it defines). 8b is independent of 8c/8d and can be taken
in parallel by a different session once 8a's projection exists. 8e last, deliberately — it
only replaces 8c's built-in parser with a swappable one, and doing it before a first real
customer inventory format is known is speculative.

**8a — DONE (2026-08-25), all seven rows.** `architecture.yaml` parses, projects into Postgres
on push, resolves `arch_binding` overlaps, renders a C4-styled diagram with safe clickable
links, and reads back through a three-tier-authorized REST route — the full "standalone value"
slice `tasks/architecture-model-plan.md` scoped for phase 1a. Seven commits, real Postgres/git/
Kafka/authorizer throughout, clippy at the workspace's own unchanged 16-warning baseline the
whole way. One real, named gap carried forward: `S-12` (mermaid `securityLevel: "strict"` never
weakened) has no automated frontend test — `web/` has no JS test runner today.

**8c — DONE (2026-08-25), all five rows.** Address normalization boundary, `environments:`
declared in `architecture.yaml`, a built-in inventory YAML parser, the `environment`/
`deployment_unit` schema and store, and the import consumer wiring it all together on push.
Five commits, real Postgres/git throughout, clippy unchanged. Along the way, `8c-5`'s own tests
found and fixed a real, pre-existing correctness bug in `8a-5`'s `replace_model` (see `8c-5`'s
own row and the context log's 2026-08-25 `8c-5` entry) — `arch_element` ids are now stable
across a reimport, which `deployment_unit`'s FK depends on. `2-E4` (config-vs-fact as a
*finding*) is correctly deferred to `8d`, not attempted here. 8b/8d/8e are unstarted; `8d`
(conformance) is next per the ordering note above — it needs both `8a` (model) and `8c`
(inventory + normalization), both now done.
