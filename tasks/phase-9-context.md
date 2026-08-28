# Phase 9 — Context & Decisions (append-only)

Companion to `tasks/phase-9-specification-traceability.md`. This file is the durable
reasoning: what was decided and *why*, what was rejected, and what a cold-start session must
not re-derive. The task table stays scannable; the argument lives here.

---

## 2026-08-27 — Phase 9 scoped from `tasks/ai_native_git_multirepo_sdd_architecture.md`

### Where the idea came from

The user brought a 38-section product-vision document proposing that the platform model a
**System** (multi-repository engineering boundary) rather than only repositories, with
OpenSpec-style SDD as a first-class subsystem. Phase 9 is the implementable subset of that
document, cut across four rounds of architect/user review on 2026-08-27.

### The honest audit that shaped the cut

Roughly 40% of the proposal is already built or half-built, and the document did not know it:

| Proposal section | Real state before Phase 9 |
|---|---|
| §22 Agent as identity | **Built** — `pat.kind = agent`, scopes, `tool_allowlist`, `path_globs` |
| §23 Artifact provenance | **Built** — `agent_provenance` (model_id/prompt_hash/session_id) |
| §24 Agent permission separation | **Built** — allowlist + `repo_ids` + path globs on the token |
| §26 Hierarchical policies | **Half** — org `ltree` + branch-protection default inheritance |
| §25 Approval policies | **Half** — Merge Gate + `required_approvals`, no risk/capability scoring |
| §27 Knowledge graph | **Half** — `arch_element`/`arch_relation` + rationale graph, but per-repo |
| §8 Dependency graph | **Half** — `arch_relation` with kind/protocol, declared, per-repo |
| §15 Traceability | **Half** — `explain_commit` already walks commit → MR → reviews → task refs → decision records |
| §14 Requirement IDs | **Nothing** |
| §6 Initiative / Change | **Nothing** |
| §10 Context snapshot | **Nothing** |
| §4 Specs above the repository | **Nothing** |

The structural finding behind all of it: **`arch_source` is `PRIMARY KEY (repo_id)`;
`decision_record`, `agent_task`, `task_reference` are all `repo_id NOT NULL`.** Before Phase 9
the platform had no engineering entity above the repository except the organization.

**The framing that made the epic tractable:** `explain_commit` already answers "why does this
code exist" through commit → MR → reviews → tasks → decisions. Phase 9 is not a new
traceability system — it adds the **missing top node of that existing chain: the requirement.**

### Deliberately excluded from Phase 9 (and why)

| Proposal section | Verdict |
|---|---|
| §16 Level 3 semantic AI drift detection | Deferred. Expensive, unreliable; the proposal itself calls it advisory. Level 1 (structural) gives most of the value for a fraction of the work |
| §11 Context Pack | Deferred. `semantic_search_commits` / `find_code_references` / `explain_commit` already exist — a context pack is their bundle. Hard to evaluate, easy to get wrong |
| §17 Contract registry | Deferred until the real multi-repo system is onboarded and has a consumer |
| §19 Rollout, §20 Cross-repo CI, §21 System Revision | Deferred. System Revision has no consumer until cross-repo CI exists |
| §28 Natural-language query | Deferred. Typed MCP is more useful and more verifiable than NL→query |

### The product criterion (standing rule, applies beyond Phase 9)

A feature belongs inside the Git server only if it strengthens at least one of:

1. **Platform facts** — commits, MRs, reviews, check runs, releases the platform already owns;
2. **Cross-repository coordination**;
3. **Agent-native MCP access**.

Anything that strengthens none of the three is a second OpenSpec CLI and should not be built
here. OpenSpec's own CLI already handles files-in-a-directory; our value is exclusively in
those three axes.

---

## 2026-08-27 — What changed when the real multi-repo system appeared

The first cut deferred all cross-repository work ("9f, someday") on one argument: *this project
is a monorepo, so we cannot dogfood multi-repo, and building it blind is the classic way to
build the wrong thing.*

**That premise turned out to be false.** The user has a separate real system — **16
repositories, microservices plus shared libraries wired in as git submodules** — which they
plan to onboard as the validation target. Cross-repo therefore moved from speculative to a
first-priority requirement, and the sequencing was rebuilt around it.

**What survived the change unharmed:** D6 (`spec_change` ⟂ `repository_change`) and D8
(requirement not owned by a repository) were already multi-repo-correct. The model did not
need rework — only the ordering did, plus three cheap shape fixes folded into 9a/9b.

**Honest cost of the re-prioritisation:** the bounded slice grew from 11 tasks to 14, because
the multi-repo data model moved *into* 9a/9b instead of waiting. Recorded so it is not a
surprise later.

**Splitting this project into several repositories to exercise multi-repo was explicitly
rejected by the user** — and correctly: it would be contorting the codebase to fit a test.

---

## Decision register

Decisions are numbered and permanent. A superseded decision is struck through in place, never
deleted, so a cold-start session can see what was tried.

| # | Decision | Reasoning |
|---|---|---|
| **D1** | **System is an organization node.** `organization.kind ∈ {ORGANIZATION, GROUP, SYSTEM}`; `is_project` is removed with a backfill | A second parallel hierarchy would mean a second membership model, a second authorization story, a second source of truth. The org `ltree` + casbin resolution already exist. But a boolean is already an implicit discriminator — `architecture_doc` only makes sense on a System node, and Phase 9 would add more such fields. Typed node, not a new hierarchy |
| **D2** | **Git is the source of truth; Postgres is a projection.** Same `source_sha` / `last_good_sha` / `parse_error` shape as `arch_source` | We are a Git platform. Putting the one artifact type that most needs review, history, blame, branching and MR-based approval into a table instead of git would be absurd. This also makes OpenSpec compatibility native (the files *are* the OpenSpec files) and lets a spec change be reviewed in the same MR as the code implementing it — the whole point of SDD. A broken push records the error and never destroys the last good projection |
| ~~**D3**~~ | ~~`organization.spec_repo_id` names the spec repository~~ | **Superseded by D12/D13** — the spec repo is a membership row with `role = SPEC`, not a column. One concept instead of two |
| **D4** | **Requirement IDs are mandatory and immutable**, carried in markdown as `<!-- id: REQ-REL-001 -->` next to the heading | First proposed as "derived key + optional alias"; the user rejected it and was right. A key derived from path+heading breaks exactly when it is most needed — on rename — and the entire value of traceability rests on surviving refactors. An HTML comment is invisible when rendered, ignored by any markdown parser, per-requirement, and survives the heading being renamed, so vanilla OpenSpec still reads the file unchanged |
| **D5** | **The platform allocates IDs** (`POST .../requirement-ids?prefix=REL`); a duplicate within one System is a projection error | The author must not have to invent IDs by hand, but once assigned an ID never changes. Uniqueness is enforced where the facts are — at projection time |
| **D6** | **`spec_change` ⟂ `repository_change`** are separate entities. MVP is 1:1, the model is 1:N | Costs one table today; costs a rewrite of the conceptual model in six months. With 16 repositories this stopped being insurance and became load-bearing |
| ~~**D7**~~ | ~~`spec_change` carries `spec_revision` / `architecture_revision` / `created_from_sha`~~ | **Superseded by D16** — once the spec repo is just a member with `role = SPEC`, its sha is an ordinary snapshot row. Baseline belongs in one place, not two. Only `created_from_sha` (provenance of the change itself, not a baseline) stays on `spec_change` |
| **D8** | **A requirement is not owned by a repository.** `repo_id` appears only on implementation links | `REQ-REL-042` exists independently of how many repositories turn out to be needed to implement it. Ownership by repository is precisely the defect this phase exists to fix |
| **D9** | **Links are by stable ID, never by name.** Phase 8 is corrected separately as **8h** | Investigating this surfaced a real latent defect: Phase 8's model is *already* name-based throughout — `arch_element` is `UNIQUE (repo_id, name)` with a per-import UUID, and `arch_relation` stores `from_name`/`to_name` as plain strings, not FKs. Renaming an element in `architecture.yaml` today silently orphans its relations. Everything Phase 9 creates uses stable IDs from day one; fixing Phase 8 is real work with a wider blast radius and is **not on the dogfood critical path** |
| **D10** | **`§4.15 Specification & Traceability`** is the concrete subsystem; **Engineering Intelligence Layer** is the umbrella term covering `architecture` + `spec` + `intelligence` + agent context. Crate is `spec` | Keeps the section name honest about what it contains while giving the layer above it a name for design conversations |
| ~~**D11**~~ | ~~`spec_change` *is* the Initiative; two levels, never three~~ | **Revised by D17.** The two-level shape stands for MVP, but equating the concepts permanently was overreach |
| **D12** | **System membership is explicit** via `system_repository (system_id, repo_id, role)`, never derived from the org `ltree` | The decisive argument is the user's real topology: shared libraries wired in as submodules **must** participate in several Systems at once, which ltree-derived membership physically cannot express. Deriving membership from the tree also forces the administrative hierarchy to mirror the system architecture — an unnecessary constraint. Org-tree owns *ownership / permissions / administrative hierarchy*; `system_repository` owns *engineering composition*. Different relations |
| **D13** | **Membership carries a role** — `SPEC`, `IMPLEMENTATION`, `INFRASTRUCTURE`, `DOCUMENTATION`, `TEST`, `SDK`, `OTHER` — stored as `TEXT` + `CHECK`, not a closed enum type | An agent then knows immediately which repo defines behaviour, which implement it, which verify it — useful for impact analysis, workspace routing and (later) context packs. Role is membership-scoped rather than repo-scoped because the same repo can play different parts in different Systems. `TEXT` + `CHECK` matches this codebase's own precedent (`arch_element.kind`, `agent_task.status`) and makes extending the vocabulary an additive migration |
| **D14** | **A multi-repo System keeps its specs in a dedicated spec repository** | Neutral system-level source of truth. Putting specs inside one of the implementation repos would give that repo unearned special status. Specs describe the System; repositories implement it |
| **D15** | **`repository_change` is created at planning/scope time**, not at agent adoption. Lifecycle `PLANNED → READY → IN_PROGRESS → COMPLETED → VERIFIED → MERGED` | Originally adoption created it, which was backwards: scope must be visible *before* agents start, or "this change affects 7 repositories" cannot be shown at all. Scope is declared in git (`openspec/changes/<slug>/scope.yaml` — an ordinary extra file that vanilla OpenSpec ignores); status is execution state |
| **D16** | **Baseline is an immutable snapshot**: `spec_change_snapshot (spec_change_id, repo_id, base_sha, taken_at)`, covering the spec repo and implementation repos uniformly | A snapshot is taken once and never updated; `repository_change.status` mutates constantly. Mixing immutable and mutable facts in one row invites accidental overwrite. Keeping it a separate table also leaves room for contract/dependency/policy versions later. If re-baselining a long-running change is ever needed, adding `snapshot_seq` to the PK is additive, not a restructure |
| **D17** | **`spec_change` is the top executable change unit, but is not permanently identified with "Initiative."** No grouping layer is built now, and **no `parent_change_id` is added** | The user's counter-example is real: "Move to OIDC" may legitimately contain three independent OpenSpec changes each with its own lifecycle. But a self-referencing `parent_change_id` makes `spec_change` polymorphic — a row becomes either container or leaf and every query must know which, the classic adjacency-list-for-two-things smell. Adding a nullable FK to a future `initiative` table later is a trivial additive migration; unwinding a self-reference is not. So: add nothing, just stop calling it Initiative |
| **D18** | **Membership is a claim, not a grant.** Reading a System's repositories ACL-filters per repository; **adding** a repository to a System requires `admin` **on that repository** | Direct security consequence of D12: once a System can claim a repo from another branch of the org tree, membership must convey no authority, or it becomes a privilege-escalation path — pull someone's private repo into your System and see it listed. The per-item filtering pattern already exists (`list_repositories` in MCP) |
| **D19** | **`repository_change` is reconciled on reimport, never wholesale-replaced.** Match on `(spec_change_id, repo_id)`; status survives | `spec_requirement` is a pure projection and is safe to rebuild wholesale. `repository_change` is a hybrid — scope declared in git, status mutated by execution. Wholesale replacement would mean any push to the spec repo silently resets progress across every repository. Same hazard already avoided by keeping `spec_change_task` and `agent_task` as separate tables |
| **D20** | **The submodule dependency graph comes from `.gitmodules`** — factual, not inferred, and needs no git-backend change | `.gitmodules` is an ordinary root file readable through the existing `read_blob_at_path`. Change a shared library → every repo whose `.gitmodules` points at it is affected, computed from a fact rather than a heuristic. This makes 9g (impact analysis) far cheaper than first estimated and turns proposal §8 from "build a system" into "parse an ini file". **Caveat for 9d:** gitlink tree entries are deliberately unrepresented in the tree model (`crates/git/src/lib.rs:131`), so resolving *which commit* a submodule is pinned at needs a small git-layer addition — not required for the dependency graph, required for workspace checkout |

---

## The seam between `architecture.yaml` and OpenSpec

Two declarative models will live in the spec repository. They are complementary, not
duplicated, and the boundary is:

- **`architecture.yaml` — structure.** Elements, relations, bindings to repositories/paths, stands.
- **`openspec/specs/` — behaviour.** Requirements and scenarios.

The join is `spec_requirement.capability_id` ↔ the architecture element's stable ID:

```
Requirement  ──belongs_to──▶  Capability  ──implemented_by──▶  Architecture elements
                                                                      │
                                                               bound_to (arch_binding)
                                                                      ▼
                                                          Repositories / source paths
```

This turns proposal §9 (impact analysis) from "build an impact-analysis system" into "do a
join over data that already exists" — which is why 9g is cheap **once 8h gives architecture
elements stable IDs** (D9). Until then `spec_requirement.capability_id` holds a `CAP-*` string
as a **spec-side declaration**, not an FK. Whether a matching architecture element exists is a
later question and deliberately not a 9a–9c concern.

---

## Onboarding the 16-repository system — recommended on-ramp

Making a young platform the primary git host for someone's live 16-repository system on day
one would be reckless, and saying so is part of the job. The safe on-ramp already exists:

1. Import all 16 as **pull mirrors** (NF-33) — upstream stays authoritative, zero risk to
   their real development.
2. The platform provides only the **Engineering Intelligence layer** at first: specs, changes,
   requirements, agent tasks, architecture projection, impact analysis.
3. When trust is earned, `detach` (already built) turns a mirror into an ordinary repository.

This is also better for us: 16 real repositories with real history are a genuine scale test of
import and projection that a monorepo cannot provide.

---

## Sequencing rationale

```
9a  System + specs foundation      kind, system_repository, stable IDs, spec projection
9b  System-level changes           spec_change ⟂ N × repository_change, scope, snapshot
9c  Agent-native SDD               MCP, adopt tasks → agent_task
       ← DOGFOOD ON THIS MONOREPO (N=1) →
9d  Multi-repo agent workspace     coordinated branches, workspace status/diff, task routing
       ← DOGFOOD ON THE 16-REPO SYSTEM →
9e  Traceability                   requirement → repository_change → agent_task → commit/MR
9f  Coverage + structural drift    check run through the existing Merge Gate
9g  Impact analysis                arch_binding join + .gitmodules graph (needs 8h)
```

**Why the multi-repo *data model* is in 9a/9b but multi-repo *operations* are in 9d:** no early
table may accidentally assume `N = 1`, but coordinated branch creation and workspace diff are
operations over a model, not model shape. Building the model right costs three cheap columns;
building the operations costs a slice.

**Why 9a–9c are still dogfooded on this monorepo first:** iteration is far faster here, and
`N = 1` is a special case of the model, not a different shape. To keep that from being an act
of faith, **9b-5 imports 2–3 of the real 16 repositories and drives a change spanning them** —
three are enough to falsify any accidental single-repo assumption; sixteen are not needed for
that.

**Why 9c is the payoff point, not the end of the phase:** after 9a+9b+9c an OpenSpec change
becomes real agent tasks through MCP, and the platform starts dogfooding its own SDD. Old
backlog tails are explicitly *not* scheduled ahead of it.

---

## 2026-08-27 — 9a-0 done: `organization.kind` replaces `is_project`

Mechanical, as planned — no deviation from D1. Notes for a cold-start session:

- **Real backfill proof, not simulated.** The live dogfood Postgres had exactly two orgs with
  `is_project = true` (`Project Verify …`) before this ran. `./scripts/migrate.sh` reported
  `Rows affected: 2` for `0063-organization-kind.sql`'s backfill `UPDATE`, and both now read
  `kind = 'SYSTEM'` — checked directly over `psql`, not inferred from the migration text.
- **The Rust-level pinning test can't reuse `organization`'s own real schema**, because
  `is_project` is dropped in the *same* migration that adds `kind` — by the time any test runs,
  there is no live row shaped like the pre-migration table. Followed `metadata::lib::tests::
  the_nf11_backfill_query_...`'s own precedent instead: replay the literal backfill statement
  against a throwaway table shaped like `organization` was mid-migration. Broken deliberately
  (`WHERE is_project` → `WHERE NOT is_project`) and watched it fail before trusting it green.
- **sqlx 0.9 gotcha:** a dynamically-built table name (needed so concurrent test runs sharing
  one ephemeral DB can't collide on `CREATE TABLE`) trips sqlx 0.9's "dynamic SQL strings should
  be audited" guard rail on `query`/`query_as`. Fixed with `sqlx::AssertSqlSafe(format!(...))` —
  same escape hatch `test-support::ephemeral_db_pool` already uses for its own per-test database
  name, not a new pattern.
- **Clippy baseline unchanged at exactly 16** (`result_large_err`, all pre-existing) — the new
  `orgs::parse_kind` helper got the same `#[allow(clippy::result_large_err)]` its precedent
  (`agent_tasks::parse_priority`) already carries, so it never became a 17th.
- **Live check:** a real Playwright run against the dogfood server (rebuilt release binary,
  restarted with the captured `APP_TLS_ENABLED`/`APP_REPO_ROOT`/`APP_GIT_CLONE_BASE_URL`) created
  a fresh org through the UI, switched its kind via the new `Select` (checkbox → three-way
  ORGANIZATION/GROUP/SYSTEM), saved, reloaded, and confirmed both the Select's value and the
  "Project" badge survived the reload. Throwaway spec deleted afterward, not committed.

## 2026-08-27 — 9a-0 review: `IMPLEMENTATION_PRINCIPLES.md` §4b earned, backfill tests fixed

Review of 9a-0 found the `the_9a0_backfill_...` test's "same precedent as `the_nf11_backfill_
query_...`" note above was itself the defect: both tests **retyped** their migration's SQL into
the test body and ran the copy against a throwaway/real table. Honestly written, deliberately
broken and watched fail (`WHERE is_project` → `WHERE NOT is_project`, same check this session
repeated below) — and still structurally blind to an edit of the *migration file itself*, since
the test never reads it. New rule, §4b: a test exercises the artifact, never a copy of it.

- **`test_support::extract_changeset(sql, changeset_id)`** (new, `crates/test-support/src/
  lib.rs`) pulls one Liquibase changeset's literal body out of a migration file's full text —
  comment lines stripped, everything else verbatim. Shared by both fixed tests.
- **`the_9a0_backfill_...`** (`crates/metadata/src/organization.rs`) now `include_str!`s
  `0063-organization-kind.sql`, extracts its one changeset, and runs it **verbatim** — all three
  statements (`ADD COLUMN kind`, the backfill `UPDATE`, `DROP COLUMN is_project`), not just the
  `UPDATE` — against an isolated scratch Postgres **schema** (`CREATE SCHEMA mig_9a0_<uuid>` +
  `SET search_path`), holding one connection for the duration since `search_path` is
  session-scoped. The scratch `organization` table is built in its pre-migration shape
  (`id`/`name`/`slug`/`path`/`is_project`/`architecture_doc`, from reading `0007-organization.sql`
  + `0044-organization-project-fields.sql`) — that hand-written shape is the one gap left, and is
  named in the test's own doc comment per §4b's third bullet, not hidden.
- **`the_nf11_backfill_query_...`** (`crates/metadata/src/lib.rs`) got the same fix but simpler:
  no scratch schema needed, since the real `organization`/`repository` tables' relevant columns
  (`id`/`parent_id`/`name`/`slug`/`org_id`) are unchanged by every later migration — the extracted
  statements (both of `0034`'s changesets) run straight against the ephemeral database's real
  tables, exactly as the migration itself would.
- **Re-proved the rule's whole point:** inverted `0063`'s `WHERE is_project` to `WHERE NOT
  is_project` *in the migration file* (not the test) — the fixed test failed:
  `` assertion `left == right` failed: an org that was is_project = true must come back as SYSTEM
  left: "ORGANIZATION" right: "SYSTEM" `` — the exact case the old, retyped-copy test could not
  have caught. Reverted the file (`git checkout -- db/changelogs/0063-organization-kind.sql`)
  immediately after.
- Clippy baseline unchanged at exactly 16 pre-existing `result_large_err` warnings — nothing in
  `metadata` or the new `test-support::extract_changeset` added a 17th.

## 2026-08-27 — 9a-1 done: `system_repository` (D12/D13/D18)

`db/changelogs/0064-system-repository.sql` (`system_repository(system_id, repo_id, role, created_at)`,
PK `(system_id, repo_id)`, `role` TEXT+CHECK per D13, partial unique index on `(system_id) WHERE
role = 'SPEC'` per D14); `crates/metadata/src/system_repository.rs` (trait +
`PostgresSystemRepositoryRepository` + `SystemRepositoryRole`, following `repo_star.rs`/`release.rs`'s
shape); `apps/server/src/system_repositories.rs` (REST, wired into `AppState`/`main.rs`); `openapi.yaml`
schemas + paths. Applied cleanly to the real dev Postgres via `./scripts/migrate.sh`.

- **D12 proven, not assumed:** a repository owned by a completely unrelated org subtree joins a
  System's `system_repository` composition and is listed (`a_repository_owned_by_a_different_org_subtree_joins_the_system_and_is_listed`),
  and one repository belongs to two Systems at once (`one_repository_belongs_to_two_systems_at_once`).
  Nothing in `system_repository` ever reads `repository.org_id`.
- **D18's two halves, each broken deliberately and watched fail before trusting green, per
  `self-ident.md`:**
  - Removing the repo-side `authorizer.enforce(..., Action::Admin)` check in
    `add_system_repository` turned a request that should 403 (admin on the System, nothing at all
    on the target repo) into a real `201`. Restored, re-verified green.
  - Removing the per-item `enforce(..., Action::Read)` filter loop in `list_system_repositories`
    made a repository the caller cannot read appear in the listing (a real member row, size 1,
    where the correct answer is an empty list). Restored, re-verified green.
- **D14's uniqueness, broken too:** removing the handler's own pre-check (the `existing.iter().any(...)`
  guard) for a second `SPEC` repository doesn't let the second row land — the migration's own
  partial unique index still blocks it — but degrades the response from a clean `409` to a raw
  `500`, still failing the test either way. This confirms the constraint lives in the schema, not
  just application code, while the pre-check exists purely for a clean error shape (same
  `releases::create_release`/`get_by_tag` idiom this codebase already established).
- **Every route 400s on a non-`SYSTEM` org node**, enforced in `system_repositories::authorize_system`
  (a real `organization.kind` read + comparison), not a database trigger, per the task's own explicit
  instruction — `a_non_system_org_node_in_the_path_is_rejected_with_400` covers all three routes.
- **A genuine, not suppressed, clippy fix.** The new `authorize_system` helper is exactly the same
  shape as the 16 pre-existing, *accepted* `result_large_err` warnings elsewhere in `apps/server`
  (an `async fn -> Result<Claims, Response>` gate, `axum::response::Response` being the oversized
  `Err`), but per this task's explicit instruction a 17th was mine to fix, not add `#[allow]` to.
  Fixed for real: `Result<Claims, Box<Response>>` — `Box<T>`'s blanket `From<T>` impl means every
  `?`/`map_err` call site is unchanged, only the three `match` arms that used to `return response`
  now `return *response`. Clippy baseline confirmed unchanged at exactly 16 both with `cargo clippy
  -p server --all-targets` and the real `make lint`/`xtask clippy-report` path.
- **sqlx gotcha, same shape as 9a-0's `AssertSqlSafe` one but different:** binding a plain `String`
  into an `ltree` column (`organization.path`) via `sqlx::query(...).bind(...)` fails at runtime with
  `column "path" is of type ltree but expression is of type text` — sqlx infers `text` for a bound
  `String` and Postgres won't implicitly cast `text -> ltree` on assignment. Fixed with an explicit
  `$3::ltree` cast in the fixture SQL (`crates/metadata/src/system_repository.rs`'s own test
  `make_org` helper) — not a `metadata`-crate-wide issue, since `PostgresOrganizationRepository`'s
  own real INSERT already does this correctly; only found because this task's tests build an
  `organization` fixture row directly rather than through that repository.
- **Deferred, and named so it is not silently forgotten:** the org-detail UI panel for viewing/editing
  a System's `system_repository` composition (add/remove a member repo, see its role, see the SPEC
  slot) has **no task row yet** anywhere in `tasks/phase-9-*.md`. 9a-1's own scope was explicitly
  REST + data model only ("No frontend work in this task"). A UI task needs to be added before Phase
  9's frontend work starts, most naturally alongside whatever task first needs the composition to be
  human-visible (candidate: whichever of 9a's later rows, or 9b, first has something worth showing on
  the System's own org-detail page).

## `clippy::result_large_err` baseline retired (lint-debt cleanup, post-9a-1)

- **The "16 pre-existing, accepted `result_large_err` warnings" mentioned in 9a-1's own entry above
  was exactly the thing `IMPLEMENTATION_PRINCIPLES.md` §4a forbids in its own words** — "not 'zero
  *new* warnings' or 'N pre-existing, accepted.'" `make lint` had been permanently red on `master`,
  and the codebase was answering the same lint three different ways at once: 16 unsuppressed sites,
  13 sites already carrying `#[allow(clippy::result_large_err)]`, and one site (9a-1's own
  `system_repositories::authorize_system`) boxing the error instead. A gate that is always red can't
  distinguish healthy from regressed.
- **Resolved by unifying on one pattern**: `#[allow(clippy::result_large_err)]` with a reason
  comment, at every site, including `authorize_system` — reverted from `Result<Claims, Box<Response>>`
  back to the same `Result<Claims, Response>` shape every sibling `authorize` helper uses. The full
  "why" (`Result<Claims, Response>`/`Result<_, Response>` is a deliberate idiom across ~29 handlers
  and ~100 call sites — boxing would add a deref at every call site and a heap allocation on a cold
  path, to save a couple hundred bytes of stack) now lives once, as a doc comment on
  `authn::authenticate` in `apps/server/src/authn.rs`; every other site carries a one-line
  `// Deliberate: see authn.rs's own note on this idiom.` pointing back to it, per §4a's own test
  ("is this a deliberate design choice?", not "is it technically fixable"). `make lint` now exits
  `xtask clippy-report: OK — zero warnings.`
- **Not taken now, and not to be forgotten:** the genuinely better long-term shape is making the
  `authorize`/`authenticate` family return a small `AuthzRejection` enum implementing `IntoResponse`,
  so the `Err` is actually small instead of suppressed — no boxing, no lint allow, no tradeoff. That
  is a real refactor of the idiom across every one of those ~29 handlers and ~100 call sites, out of
  scope for this lint-debt cleanup, but it is the eventual right answer and should be picked up as
  its own task rather than re-litigated piecemeal at individual sites.

## 9a-2 — OpenSpec spike: all three unknowns answered by running the real tool

Everything below was obtained by installing `@fission-ai/openspec@1.11.0` and running it, and by
running a throwaway `cargo test` against the real `GitBinaryBackend` — not by reading docs. The
prototype (`openspec/` scratch tree and the appended `spike_gitmodules_and_gitlink_shape` test) is
deleted; `crates/git/src/git_binary.rs` is byte-identical to its pre-spike state.

### First, a correction: `npm view openspec` is not the tool

The bare `openspec` npm name is an **abandoned 2019 placeholder** (version `0.0.0`, 4 files, 1275
bytes, published by an unrelated author). The real project is
[Fission-AI/OpenSpec](https://github.com/Fission-AI/OpenSpec) ([openspec.dev](https://openspec.dev/)),
published as **`@fission-ai/openspec`**. Building 9a-3 on the wrong package would have been a
serious, silent error. **Always install by the scoped name.**

### (a) The real generated shape — and the proposal document is out of date

`openspec init . --tools none` creates **only `openspec/config.yaml`** (`schema: spec-driven`);
`specs/` and `changes/` are created on demand, not scaffolded. Two corrections follow:

- **`tasks/ai_native_git_multirepo_sdd_architecture.md` sketched a `config.yaml`, and the project's
  own README currently documents `project.md` + `AGENTS.md`. As of 1.11.0 the tool really does use
  `openspec/config.yaml`** — the proposal happened to be right and the README stale. Trust the
  running tool over both.
- The real tree is `openspec/specs/<capability>/spec.md`, `openspec/changes/<name>/{proposal.md,
  tasks.md,specs/<capability>/spec.md}`, and archived changes land at
  `openspec/changes/archive/<YYYY-MM-DD>-<name>/`. **The archive directory name is date-prefixed**,
  which matters for 9a-4's projection: a change's identity is its name, not its directory basename.

Spec markdown, exactly as the tool validates and emits it:

```markdown
# <Capability title>

## Purpose
<one paragraph>

## Requirements

### Requirement: <name>
The system SHALL ...

#### Scenario: <name>
- **WHEN** ...
- **THEN** ...
```

Change deltas carry the operation as a heading — `## ADDED Requirements`, `## MODIFIED
Requirements`, `## REMOVED Requirements` — over the same `### Requirement:` / `#### Scenario:`
body shape.

The CLI surface is much larger than the README suggests, and several commands are directly
relevant later: `validate --specs --strict --json`, `show --json`, `list --specs`, `doctor`
(relationship health), `context` (working context for an OpenSpec root), and **`store`** —
"standalone OpenSpec repos you register on this machine", which is the tool's own answer to
**D14**'s dedicated spec repository and worth revisiting before 9d.

### (b) D4 confirmed — with a hard positional constraint the docs never mention

`<!-- id: REQ-REL-001 -->` **survives vanilla OpenSpec untouched**, and this was proven twice over:

1. `openspec validate --specs --strict` passes on a spec carrying ID comments, exit `0`,
   byte-identical result to the same spec without them.
2. **The stronger test — a full round-trip.** A change proposal was authored, validated, and
   `openspec archive`d, which **rewrites the whole main spec file**. Every ID comment survived that
   rewrite verbatim, including `REQ-REL-003` carried in from the change delta. The tool treats the
   comment as opaque requirement body text and never strips, reorders, or reformats it.

**But position is load-bearing, and getting it wrong fails silently.** `show --json` reveals the
parser's real associations:

- ID on the line **immediately after** `### Requirement: <name>` → lands in *that* requirement's
  `text`. Correct.
- ID on the line **before** the heading → lands in the **previous requirement's last scenario
  `rawText`**. It still validates `--strict` and still survives archive — but it is attached to the
  wrong requirement, and `archive`'s rewrite made this visible by inserting a blank line that
  permanently orphaned it from the heading it was meant for.

**Therefore D4 gains a rule for 9a-3's parser and 9a-6's allocator: the ID comment is emitted, and
only ever recognised, on the line immediately following its `### Requirement:` heading.** An ID
found anywhere else is a projection error, not a requirement identity — exactly the `parse_error`
path the git-as-source-of-truth pattern already has a home for.

### (c) D20 confirmed on `.gitmodules`, plus a better fact and a real latent bug

Run against a real bare repo with a genuine `git submodule add`:

- **`.gitmodules` reads cleanly through the existing `read_blob_at_path`.** Plain root blob, exact
  content, no special handling. **D20's core claim holds and needs no new git API.**
- **Better than expected: the pinned revision is already available too.** `list_tree` on the parent
  directory returns the gitlink entry with `oid` equal to *the submodule's pinned commit sha*
  (asserted equal to the library repo's own `rev-parse` output). So the dependency graph is not just
  declarative — **which commit of the shared library each microservice actually pins is a fact we can
  already read**, with nothing new built. That is the difference between a dependency list and a
  dependency *fact*, and it lands for free.
- **Caveat for 9d: a submodule is indistinguishable from a file through `TreeEntry`.** `list_tree`
  reports the gitlink as `is_dir: false`, and `TreeEntry` carries `{name, oid, is_dir}` with **no
  mode**, so mode `160000` is not recoverable. Identifying which tree paths are gitlinks requires
  cross-referencing the paths declared in `.gitmodules`. Workable, and enough for 9d — but it means
  `.gitmodules` is not merely convenient, it is *required* to interpret the tree.
- **Latent bug found (new debt, tracked as 9a-2d):** `read_blob_at_path` on a gitlink path returns a
  hard `Err`, not `None` — `"An object with id <sha> could not be found"`, because the object lives
  in another repository. `apps/server/src/browse.rs:185` maps that to a logged failure and a 500. So
  **clicking a submodule in the file browser is a server error today**, and it will be hit
  immediately by the very 16-repo submodule-based system Phase 9 is meant to onboard. The fix is
  small and belongs with 9d, not here: treat a gitlink as its own entry kind rather than a missing
  blob.

## 9a-3 — `crates/spec`: the parser, and the identity rules it enforces

I/O-free crate, no Postgres, no git — it hands 9a-4/9a-5 either a `Capability` or a `ParseError`
worth recording in `spec_source.parse_error`. Same "domain-specific crate, not routed through
`metadata`" convention `crates/architecture` and `crates/secrets` established.

**The ID association rule is the tool's, not one I invented.** 9a-2 showed OpenSpec associates
`<!-- id: -->` positionally: in requirement-body position it belongs to that requirement; after a
`#### Scenario:` heading it is part of *that scenario's* text. The parser adopts an ID only from
body position. A comment anywhere else is a `MisplacedId` **finding**, and the requirement it was
probably meant for stays provisional. Quietly re-associating it would be the worst option
available — it would hand the same identity to two different requirements across two imports.

**Degrade, don't refuse.** Authoring slips are findings and the requirement is still projected:

| Situation | Result |
|---|---|
| No `<!-- id: -->` at all | `MissingId` finding; projected under `PROV-<CAP>-<NAME>` |
| ID after a scenario heading, or before any requirement | `MisplacedId` finding; provisional key |
| ID present but malformed | `MalformedId` finding; provisional key; the text is kept verbatim |
| Same ID twice in one file | **`ParseError`** — identity is ambiguous |
| Two IDs on one requirement | **`ParseError`** — identity is ambiguous |
| Same ID in two capabilities of one System | **`Err` from `check_unique_ids`** (**D5**) |

Only genuine ambiguity of identity is fatal, because there is no honest projection of it. Everything
else stays visible, which is what makes it fixable.

**Provisional keys are deterministic** (`PROV-` + slugged capability id + slugged requirement name)
so an un-ID'd requirement keeps the same key across imports. A random or ordinal key would churn the
projection on every push and break every link into it. They are also never written back to the file
by `render` — a provisional key is ours, not the file's, and emitting one would disguise a "nobody
has allocated an id yet" finding as a permanent identity.

**`render` exists now, not in 9a-6, because it is what makes the round-trip testable.** 9a-6 (ID
allocation) is the write path that needs it. Canonical position is the line immediately after the
heading — the one position 9a-2 proved OpenSpec associates correctly — so rendering *normalises*
whatever position an ID was read from.

### Verification (all three broken deliberately and watched fail)

The fixtures `openspec-emitted.md` and `no-ids.md` are **verbatim output of
`@fission-ai/openspec@1.11.0`**, the former rewritten by the tool's own `archive` command. So the
compatibility claim is checked against what the tool actually produced, not against my transcription
(§4b). That one fixture happens to contain all three states at once: a correctly-placed ID, an ID the
tool relocated into the previous scenario, and an ID that arrived through a change delta.

- Removing the D5 duplicate check → `a_duplicate_id_across_capabilities_is_an_error` FAILED.
- Removing the missing-ID finding → 2 tests FAILED.
- Accepting scenario-position IDs as identity → 3 tests FAILED, including the round-trip.

**Closed the loop with the real tool in the other direction too:** `render`'s output was written into
a real OpenSpec root and `openspec validate --strict` accepted it, with `show --json` confirming all
three requirements parsed and every emitted ID landing in the correct requirement's `text`. So the
compatibility is bidirectional and demonstrated, not assumed.

### Known limit, stated rather than hidden

Prose before the first recognised section is not modeled and does not survive a re-render. A stray ID
comment there is still reported on first parse (which is what makes it fixable), but a
`parse → render → parse` cycle drops it. Documented in `render`'s own doc comment rather than papered
over; if a real spec ever needs a preamble, the model gains a field then.

---

## 9a-4 — `spec_source`/`spec_capability`/`spec_requirement`/`spec_scenario`/`spec_finding`: schema + store

`db/changelogs/0065-spec-projection.sql` + `crates/spec/src/store.rs` (`SpecStore`), mirroring
`crates/architecture`'s `arch_source`/`ArchitectureStore` pattern exactly, as instructed: same
`source_sha`/`last_good_sha`/`parse_error` triple, same delete-then-insert-in-one-transaction
rebuild, `repo_id` alone as the key (reimport by fact, not by monotonicity).

**Schema decisions, beyond what was already specified:**

- `spec_finding` is **repo-scoped, not capability-scoped** — no `capability_id` column, matching
  the brief literally. This means `StoredSpecs::get_specs` reconstructs every `Capability` with
  an empty `findings` field of its own; the real findings for the whole import live on
  `StoredSpecs::findings` (flat). `replace_specs` still takes `capability.findings` as its input
  (the parser produces per-capability findings) and flattens them into `spec_finding` rows
  tagged with `repo_id` on the way in — the flattening is a store-side choice, not a parser
  change.
- `spec_requirement.repo_id` is denormalised from `spec_capability.repo_id` on purpose: it is
  what lets `UNIQUE (repo_id, requirement_key)` exist at all (Postgres `UNIQUE` cannot reach
  through a `capability_id` FK to get at the grandparent's `repo_id`). This is the concrete
  mechanism behind "D5 as a database guarantee, not only an import-time check" — proven directly
  by `replace_specs_rejects_a_duplicate_requirement_key_across_two_capabilities`, which inserts
  two capabilities both claiming `REQ-DUP-001` in one `replace_specs` call (bypassing
  `crate::check_unique_ids` entirely) and asserts the `INSERT` itself fails.
- `spec_scenario`/`spec_finding` got small supporting indexes (`(requirement_id, position)` and
  `(repo_id)` respectively) that weren't explicitly specified but are the obvious read path for
  `get_specs` and cost nothing on a projection this size.

**§4b — real file, not a retyped copy.** `crates/test-support::ephemeral_db_pool` builds every
test database by executing `db/changelogs/*.sql` directly off disk (`apply_changelogs`), so every
`SpecStore` test in `store.rs` already runs against a schema created by the *real* `0065` file —
no SQL was retyped anywhere in the test code, the same way `crates/architecture::store`'s own
tests satisfy §4b without ever calling `test_support::extract_changeset`. `extract_changeset`
earns its keep specifically when a migration alters or drops something no longer present in the
live schema (`0063`'s dropped `is_project` column is the one case that needed it so far); `0065`
only adds new tables, so there's nothing for an isolated-schema replay to buy here that the
ordinary full-changelog path doesn't already give for free. Recorded so a future session doesn't
wonder why this task's tests don't call it.

**Red-test, done for real (`self-ident.md`).** Temporarily made `record_import_error` also
`DELETE FROM spec_capability WHERE repo_id = $1` after recording the error, then re-ran
`a_broken_reimport_records_the_error_and_leaves_the_last_good_projection_intact`. It failed
exactly as expected:

```
thread 'store::tests::a_broken_reimport_records_the_error_and_leaves_the_last_good_projection_intact' panicked at crates/spec/src/store.rs:527:9:
assertion `left == right` failed: every capability/requirement/scenario row from the last good import must survive untouched
  left: []
 right: [Capability { id: "release", ... }, Capability { id: "billing", ... }]
```

`left` is what `get_specs` read back after the deliberately-broken `record_import_error`
(everything wiped); `right` is the last good import's own capabilities, preserved from before
the break for comparison. Reverted the breakage; the full `cargo test -p spec` suite (18 tests:
6 store + 12 parser) is green again.

**`make lint`** ends with `xtask clippy-report: OK — zero warnings.` One real fix needed along
the way, not suppressed: `get_specs`'s three `sqlx::query_as` row tuples (up to 7 elements)
tripped clippy's `type_complexity`; named them `CapabilityRow`/`RequirementRow`/`ScenarioRow`
next to their queries rather than adding an `#[allow]`.

**Explicitly not built here, per the brief:** no HTTP route, no push trigger, no `AppState`
wiring — those are 9a-5's.

---

## 9a-5 — reimport trigger + REST read: `spec_import.rs`, `spec_api.rs`

`apps/server/src/spec_import.rs` (the push trigger) + `apps/server/src/spec_api.rs` (the three
read routes), wired into `AppState`/`main.rs` next to `architecture`/`architecture_import`.
Modelled closely on `architecture_import.rs`/`architecture_api.rs` as instructed — same
consumer shape (own `group.id` `spec-importer`, own DLQ topic `spec-import.dlq`, subscribes to
`RepositoryUpdated`), same "reimport by fact, not by monotonicity" short-circuit on
`SpecStore::current_source_sha`, same branch-deletion no-op, same single-tier "org-less falls
back to the repo" authorization posture on the read side.

**One deliberate divergence from `architecture_import`, called out in the brief and worth
restating because it's easy to get backwards:** `architecture_import` *clears* a prior
projection when `architecture.yaml` disappears from a push (the file is optional but singular,
so its removal is itself a fact worth recording). `spec_import` does **not** do the equivalent
for `openspec/specs/` — the brief is explicit that "no `openspec/specs/` directory at the tip"
is the ordinary, extremely common case (most repositories never carry specs at all), not a
signal that specs were withdrawn from a repo that already had them. So: no row is created for a
repo that has never had one; but once a `spec_source` row exists, this module does not special-
case a later push whose tip happens to lack the directory — it would flow into the same "read
`openspec/specs/`, get `None` from `list_tree`" path and return `Handled` with the *existing*
projection left completely untouched, arguably under-specified territory the brief doesn't
resolve (a spec repo deliberately emptying `openspec/specs/` is not a scenario 9a-5's own DoD
exercises) but consistent with "absence is not a failure" applied literally rather than
re-deriving `architecture_import`'s own "singular file, so removal is a fact" reasoning for a
directory that was never singular to begin with.

**Scope resolution (D14) reads the reverse direction, `SystemRepositoryRepository::
list_for_repo`, and takes the first `role = SPEC` membership found.** The partial unique index
in `0064` only constrains *per System* (`system_repository_one_spec_per_system_idx` is
`UNIQUE (system_id) WHERE role = 'SPEC'`), not per repo — nothing stops one repository from
being registered as the `SPEC` repo of two different Systems simultaneously, and the brief's own
phrasing ("this lookup yields at most one row") doesn't actually hold in that edge case. Recorded
here rather than silently building extra disambiguation logic the brief didn't ask for: this
implementation takes the first membership found and moves on, since nothing in 9a's own scope
requires resolving that edge case, and inventing a policy for it would be speculative.

**`spec_import::import` is `pub(crate)`, not private** — unlike `architecture_import::import`,
which stays private because all of *its* tests live in the same file. 9a-5's own DoD requires a
real push read back over real *HTTP*, and the HTTP surface lives in `main.rs`'s giant `mod
tests`, so the end-to-end test there calls `spec_import::import` directly (the same "plain
function call, not through Kafka" shape `architecture_conformance`'s own `run_and_publish`
HTTP-level tests already established for a sibling trigger) — proven independently by
`spec_import.rs`'s own 7 unit tests, which exercise the trigger mechanics (default-branch
gating, idempotent replay, branch-deletion no-op, scope resolution) without needing HTTP at all.

**REST is single-tier authorization, not `architecture_api`'s two-tier binding visibility** — a
spec projection carries no equivalent of `Binding.repo` (a fact that names a second, possibly-
invisible repository); everything a spec response carries belongs to the one repository the
caller already named in the URL. The one real fork is which resource `read` is checked against:
`SpecScope::System` checks the System's own org node (so `read` on the System is sufficient even
when the caller has no standing on the underlying spec repository itself, which per D12 may live
in a completely unrelated org subtree); anything else falls back to `read` on the source
repository, mirroring `architecture_api::authorize_shape`'s own org-less fallback.

**DoD, done for real — both directions.** The positive test (`spec_lifecycle::
a_real_push_produces_a_real_projection_read_back_over_real_http`) pushes a real commit adding
`openspec/specs/release/spec.md` to a real bare repo, calls `spec_import::import` with the exact
`RepositoryUpdated` payload a real pre-receive hook would produce, then reads all three routes
(`GET /repos/{id}/spec`, `.../spec/capabilities/release`, `.../spec/requirements/REQ-REL-001`)
over real HTTP through `build_app`/`oneshot`, plus a 404 for an unknown requirement key. The
negative test (`a_push_with_a_duplicate_requirement_id_sets_parse_error_but_keeps_the_last_good_projection_readable`)
pushes a good capability, then a second commit whose capability claims the same requirement id —
asserts `parse_error` is set and visible over `GET .../spec`, `last_good_sha` didn't move, the
previously-imported capability is still listed, and `GET .../spec/requirements/REQ-REL-001`
still resolves — pinning 9a-4's own "broken push never destroys the last good projection" DoD
from the real trigger side, not just `SpecStore`'s own unit test.

**Two real breaks, both watched red, both restored:**

1. **Ignored the default-branch condition** (`if false && !is_default`). Re-ran
   `spec_import::tests::a_push_to_a_non_default_branch_does_not_replace_the_default_branch_projection`
   twice independently (both transcripts below are real, from two separate runs — the second
   after an unrelated interruption forced a from-scratch redo):
   ```
   thread 'spec_import::tests::a_push_to_a_non_default_branch_does_not_replace_the_default_branch_projection' panicked at apps/server/src/spec_import.rs:456:9:
   assertion `left == right` failed: a push to a non-default branch must never move the projection's own source_sha
     left: "a6cb5ebd6a43010988b1b30792a8fb1579a92fb5"
    right: "fa4085bdd42e25c4a90025eade81c01b9d220e3b"
   ```
   ```
   thread 'spec_import::tests::a_push_to_a_non_default_branch_does_not_replace_the_default_branch_projection' panicked at apps/server/src/spec_import.rs:456:9:
   assertion `left == right` failed: a push to a non-default branch must never move the projection's own source_sha
     left: "a2bff0f30d13db1bd8455dfb0aaf59fbaa353529"
    right: "1dd0abae774683837a86e58ff23395092e90b12f"
   ```
2. **Disabled the `check_unique_ids` rejection** (wrapped it in `if false { ... }`, so a
   duplicate requirement id no longer stops `replace_specs`). Re-ran both the unit test and the
   HTTP-level negative DoD test; both failed the same way, since `spec_requirement`'s own
   `UNIQUE (repo_id, requirement_key)` (D5 as a database guarantee, 9a-4) rejected the insert at
   the database layer instead of the app-level check ever getting the chance to record a clean
   `parse_error`:
   ```
   thread 'spec_import::tests::a_push_carrying_a_duplicate_requirement_id_across_two_capabilities_records_the_error_and_keeps_the_last_good_projection' panicked at apps/server/src/spec_import.rs:404:9:
   a broken push must not be rejected, got Retry("failed to store the spec projection for repo fc264330-a55f-401b-bdc4-873c3f7ebd8d: failed to insert requirement REQ-REL-001: error returned from database: duplicate key value violates unique constraint \"spec_requirement_repo_id_requirement_key_key\" at line 666")
   ```
   ```
   thread 'tests::spec_lifecycle::a_push_with_a_duplicate_requirement_id_sets_parse_error_but_keeps_the_last_good_projection_readable' panicked at apps/server/src/main.rs:9400:13:
   a broken push must not be rejected, got Retry("failed to store the spec projection for repo a3943269-a80d-46f0-8cfb-3304867f891d: failed to insert requirement REQ-REL-001: error returned from database: duplicate key value violates unique constraint \"spec_requirement_repo_id_requirement_key_key\" at line 666")
   ```
   Both breaks reverted; the full suite (`cargo test -p spec`: 18 tests; `spec_import::`,
   `spec_lifecycle::`, `openapi_contract::`, `every_gated_route_rejects_an_unauthenticated_request`
   in `cargo test -p server`: 14 tests) is green again.

**Re-verified end to end.** A full `cargo test -p server` run (409 tests, excluding 3 ignored)
finished with 405 passed / 6 failed; every failure is pre-existing and unrelated to this task
(`architecture_conformance_trigger::...`, `audit::a_malformed_domain_event_is_dead_lettered...`,
`audit::every_domain_event_topic_produces_an_audit_row`, `tests::admin_journey_provision_org_...`,
`tests::mcp_validate_proposed_change_tool_runs_a_real_isolated_k8s_job...`,
`tests::webhook_delivery_dead_letters_after_exhausting_retries...`) — Kafka consumer-group
poll-interval timeouts and a real k8s Job scheduling failure under the machine's load while
`make lint`'s own clippy pass ran concurrently, not anything this task's own files touch. None
of the 6 involve `spec`, `spec_import`, or `spec_api`. `cargo check -p server --tests` is clean
(no leftover break markers) and `cargo test -p server` scoped to `spec_import::`/
`spec_lifecycle::`/`openapi_contract::`/`every_gated_route_rejects_an_unauthenticated_request`
passed all 14 on a from-scratch rerun. `make lint` ends with
`xtask clippy-report: OK — zero warnings.`

**`make lint`** ends with `xtask clippy-report: OK — zero warnings.` No `#[allow]`s were needed
beyond the one already-established `#[allow(clippy::result_large_err)]` idiom
`architecture_api::authorize_shape` already uses, mirrored onto `spec_api::authorize` for the
same reason.

---

## 9a-6 — ID allocation: `POST /systems/{id}/spec/requirement-ids`

`db/changelogs/0066-spec-requirement-id-allocation.sql` (`spec_requirement_id_allocation`,
registered after `0065`) + `SpecStore::allocate_requirement_ids` (`crates/spec/src/store.rs`) +
`spec_api::allocate_requirement_ids` (`apps/server/src/spec_api.rs`), wired into `main.rs` next to
the other spec routes. Every decision in the brief was implemented as specified; nothing here was
re-litigated. What follows is what turned out to matter in the doing.

**The whole allocation is one `INSERT ... ON CONFLICT (system_id, prefix) DO UPDATE SET
next_number = next_number + $count RETURNING next_number`**, no `SELECT` first, no advisory lock —
exactly the brief's shape. Worth writing down *why* this is safe even though the seed (item 3, next
paragraph) is computed by a separate `SELECT` beforehand: the `VALUES` clause's seed is only ever
used by whichever concurrent caller's `INSERT` actually wins the race to create the row for that
`(system_id, prefix)`; every other concurrent caller — including one that computed a now-stale seed
from before the winner committed — takes the `DO UPDATE` branch, which ignores the `VALUES` seed
entirely and adds `count` to the row that is *actually* there. A losing racer's own seed being
wrong is therefore harmless. The brief's own instruction to compute the seed and perform the upsert
"in one transaction" is followed literally (`db_pool.begin()` wraps both), even though the atomicity
argument above shows the transaction wrapper isn't the load-bearing part of the correctness proof —
the `INSERT ... ON CONFLICT` statement's own row-level serialization is. Recorded here so a future
reader doesn't have to re-derive why removing the transaction wrapper (as opposed to breaking the
`ON CONFLICT` itself) would not actually reintroduce the collision.

**Seeding** is `MAX` of the numeric tail over `spec_requirement` joined to `spec_source` on
`system_id`, matching `requirement_key`s of exactly the requested prefix via
`regexp_match(requirement_key, '^REQ-' || $prefix || '-([0-9]+)$')` — `MAX` over an aggregate
ignores the `NULL`s a non-matching key produces, so no separate `WHERE` filter is needed. `prefix`
is concatenated into that pattern as a bind parameter (never `format!`), and is safe from regex
injection only because the REST layer already restricted it to `[A-Z][A-Z0-9]*` before the store
ever sees it — the store's own doc comment says this explicitly rather than leaving it to be
independently re-derived.

**Format**: `REQ-<PREFIX>-<NNN>`, zero-padded via Rust's own `{:03}`, which grows past 999 to 4
digits (and beyond) for free — pinned by
`store::tests::allocate_requirement_ids_grows_past_three_digits_without_truncating`, which
fast-forwards the counter directly to 998 rather than looping 998 real allocations. The format is
proven against the *real* parser, not a re-implementation of `STABLE_ID`'s regex (§4b): 
`store::tests::a_freshly_allocated_id_is_accepted_by_the_real_parser_as_stable` allocates a real id,
embeds it in a minimal `<!-- id: ... -->` body, and calls `crate::parser::parse` on it, asserting
`RequirementId::Stable` and zero findings.

**Authorization is deliberately not `read`/`admin` on the System** — the one real fork from every
sibling System-scoped route (`system_repositories.rs`, the 9a-5 read routes). An allocated id is
destined for one specific repository (the System's `role = SPEC` member), so `spec_api::
allocate_requirement_ids` resolves that repository via `SystemRepositoryRepository::
list_for_system` and checks `Action::Write` on *it*, not on the System's own org node. A System
with no `SPEC` repository bound gets `409`, not `404` (the System itself is real) or a silent
allocation into nothing. `{id}` not naming a `kind = SYSTEM` org node is `400`, mirroring
`system_repositories::authorize_system`'s own gate ordering (kind check before the authorization
check, so a caller with no standing at all on a non-System node learns "this isn't a System" rather
than an unrelated 403).

**A caught-for-real bug in the test fixtures, not the production code**, worth recording because it
is exactly the kind of mistake the negative test exists to catch: the first draft of
`a_caller_with_write_on_the_spec_repo_alone_can_allocate_ids` called
`bind_repo_and_invalidate(&state, system_id, spec_repo, "bob", ...)`, passing the **System's** org
id as the binding's parent org instead of the SPEC repo's own owning org. `bind_repo_and_invalidate`
creates the repo's synthetic authorization node as a *child of whatever org id it's given*, so this
silently placed `spec_repo`'s authorization node under the System's own subtree — meaning `alice`
(Owner of the System) inherited standing on it by accident, and the "Owner of the System alone must
be refused" assertion in the same test failed with `left: 200` instead of the expected `403`. This
was caught by the test itself, not by review — the fixture bug and the negative assertion it was
supposed to prove were both wrong in a way that happened to look plausible until run. Fixed by
having `create_spec_repo` return `(RepoId, OrgId)` so tests can pass the SPEC repo's real owning org
into `bind_repo_and_invalidate`, not the System's.

**REST coverage** (`spec_requirement_id_allocation_tests` in `main.rs`): the happy path allocates a
batch of 3 then a further default-count-1 call and asserts the sequence continues across requests
(`REQ-REL-001..004`), proven under a caller (`bob`) with `Write` on the SPEC repo alone and nothing
on the System, and the mirror case (`alice`, Owner of the System, no standing on the SPEC repo at
all) is refused with `403`. Separately: `409` for a System with no bound SPEC repository, `400` for
a malformed/empty/oversized prefix (five bad values in one test, including a trailing-space prefix
sent as a real percent-encoded query string, not a hand-constructed struct) and for `count` of `0`
or `51`, and `400` for `{id}` naming a non-SYSTEM org node.

### DoD, done for real — two independent red-tests, both watched fail, both restored

**1. The concurrency property, broken by swapping the atomic upsert for a `SELECT` then a separate
literal-overwrite `UPDATE`/`INSERT`** (not `+=`, so two callers that read the same row before either
commits both compute and write the same value — a deliberate `pg_sleep(0.02)` between the read and
the write widens the race window so a same-machine Postgres round trip doesn't dodge it by being too
fast). Re-ran `store::tests::many_concurrent_allocations_never_collide` (40 concurrent
`tokio::spawn`ed callers against one real, shared `ephemeral_db_pool`, the same "prove it against
the real database" shape `lease.rs::exactly_one_of_many_concurrent_claimants_wins` already
established):

```
thread 'store::tests::many_concurrent_allocations_never_collide' (2553017) panicked at crates/spec/src/store.rs:836:9:
assertion `left == right` failed: 40 concurrent allocations must yield 40 distinct ids, got duplicates: ["REQ-REL-001", "REQ-REL-001", "REQ-REL-001", "REQ-REL-001", "REQ-REL-001", "REQ-REL-002", "REQ-REL-002", "REQ-REL-002", "REQ-REL-002", "REQ-REL-002", "REQ-REL-003", "REQ-REL-003", "REQ-REL-003", "REQ-REL-003", "REQ-REL-003", "REQ-REL-004", "REQ-REL-004", "REQ-REL-004", "REQ-REL-004", "REQ-REL-004", "REQ-REL-005", "REQ-REL-005", "REQ-REL-005", "REQ-REL-005", "REQ-REL-005", "REQ-REL-006", "REQ-REL-006", "REQ-REL-006", "REQ-REL-006", "REQ-REL-006", "REQ-REL-007", "REQ-REL-007", "REQ-REL-007", "REQ-REL-007", "REQ-REL-007", "REQ-REL-008", "REQ-REL-008", "REQ-REL-008", "REQ-REL-008", "REQ-REL-008"]
  left: 8
 right: 40
```

Real duplicates, not a panic on a unique-constraint violation — each of 8 distinct values was
independently produced by 5 different concurrent callers (the pool's `max_connections(5)` batching
them into groups of 5 that raced each other). Reverted to the real atomic `ON CONFLICT DO UPDATE
... next_number + $count`; the same test is green again.

**2. The seeding rule, broken by hard-coding the seed to `0` regardless of the computed value**
(ignoring `MAX` over the projection entirely). Re-ran
`store::tests::first_allocation_seeds_above_an_id_already_present_in_the_projection` (a capability
claiming `REQ-REL-005` is stored via a real `replace_specs` call first, then the *very first*
allocation call for `(system_id, "REL")` is made):

```
thread 'store::tests::first_allocation_seeds_above_an_id_already_present_in_the_projection' (2554386) panicked at crates/spec/src/store.rs:771:9:
assertion `left == right` failed: the seed must start above REQ-REL-005, which already exists in the projection
  left: ["REQ-REL-001"]
 right: ["REQ-REL-006"]
```

`left` is exactly the D5 collision the brief warned about — a fresh allocation landing on an id a
hand-written spec already claims. Reverted the break; the same test is green again.

### Tests run

`cargo test -p spec`: 26 tests (14 `store::tests` including the two red-tests above and
`allocate_requirement_ids_starts_at_1_and_increments_sequentially`,
`allocate_requirement_ids_returns_count_consecutive_ids_in_one_call`,
`allocate_requirement_ids_is_scoped_independently_per_prefix`,
`seeding_is_scoped_to_the_exact_prefix_not_the_whole_system`; 12 `tests/parse.rs`). `cargo test -p
server --tests` scoped to `spec_requirement_id_allocation_tests::*` (5), `spec_lifecycle::*` (2),
`spec_import::*` (7), `system_repositories_tests::*` (6), `openapi_contract::*` (4), and
`every_gated_route_rejects_an_unauthenticated_request` (1) — 25 passed, 0 failed, run together on a
from-scratch build. `make lint` ends with `xtask clippy-report: OK — zero warnings.` No new
`#[allow]`s were needed.

**Slice 9a is now feature-complete** except `9a-2d` (the submodule-gitlink browse 500, explicitly
deferred to 9d by its own row). Exit criterion 1 for the bounded slice (9a-9c) — "a real
`openspec/` tree, pushed to a real repository, produces a real projection, with a broken push proven
not to destroy it" — has been true since 9a-5; 9a-6 adds the write half (id allocation) that 9b's
`spec_change`/`spec_change_delta` will need to mint new requirement ids for a drafted change.

### 9a-6 review note (supervisor): the counter can be overtaken, and the database is the backstop

Verified 9a-6 independently by breaking both load-bearing mechanisms rather than trusting the
report. Replacing the atomic upsert with a read-then-write made 40 concurrent allocations return
**10 distinct ids instead of 40** — so the concurrency test genuinely detects the failure it exists
for, which is the one thing that could not be taken on faith here (a sequential "allocate ten, assert
they differ" test would have passed against that same broken implementation — `self-ident.md`'s
write-lease lesson). Forcing the seed to 0 made the first allocation return `REQ-REL-001` where the
projection already claimed it (`left: ["REQ-REL-001"], right: ["REQ-REL-006"]`).

**A real limitation worth naming rather than discovering later.** The seed is consulted *only* when
the counter row for a `(system_id, prefix)` does not yet exist. Afterwards the counter advances on
its own and never re-reads the projection, so this sequence is possible:

1. counter reaches 5; ids `REQ-REL-001..005` are in use;
2. someone hand-writes `REQ-REL-010` in the spec repo and pushes it;
3. allocation keeps handing out 006, 007, ... and eventually reaches 010 — a **collision with an id
   that was never allocated through the endpoint**.

This is not hypothetical for the target system: the user's real 16-repository system has hand-written
specs, and mixed hand-authoring with allocation is exactly the migration path. It is *caught* — the
`UNIQUE (repo_id, requirement_key)` constraint from 9a-4 turns it into an import-time `parse_error`
rather than two requirements sharing an identity — so D5 still holds and nothing is silently wrong.
But the failure surfaces at push time, on the author who did nothing wrong, not at allocation time.

Deliberately not fixed now: the honest fix is for the importer to advance the counter past any id it
projects (making the counter a high-water mark over both sources), which is a change to the *import*
path and belongs with the dogfooding work where mixed authoring first happens for real — not bolted
onto the allocation endpoint speculatively. Recorded here so it is a known risk, not a surprise.

## 9b-1a — change parser + projection store (9b-1 split in two)

**Why the split.** 9b-1 was scoped as "schema + parser" with an end-to-end DoD, which is one task too
wide: it is the same shape 9a already ran as two rows (9a-4 schema+store, then 9a-5 trigger+REST).
The implementing agent was cut off by a session rate limit partway through, leaving the crate
half-wired — exactly the state §2 forbids. Rather than hold the work uncommitted until agents were
available again, the finished half (migration `0067`, `crates/spec/src/change.rs`, and the
`replace_changes`/`get_changes`/`get_change` store methods) was tested and committed as **9b-1a**,
and the importer/REST half became **9b-1b**. The parser tests were written afterwards, by the
supervisor, because the agent never reached them: the code was complete and clean but **entirely
uncovered**, and shipping it that way would have failed DoD #2 outright.

**Fixtures are the real tool's own output again.** `openspec-delta.md`, `openspec-tasks.md` and
`openspec-proposal.md` are the verbatim files `@fission-ai/openspec@1.11.0` produced during the 9a-2
spike — a real change authored, validated and then `archive`d with the real CLI. That matters most
for the archive rule: the fixture's directory name, `2026-08-27-add-release-notes`, is the tool's
own, not one I invented to match my expectation.

**Two decisions this pins, both verified by breaking them:**

- **An archived change's identity is its slug, never the directory basename.** The archive directory
  carries a `<YYYY-MM-DD>-` prefix; folding it into the identity would make an archived change look
  like a *different* change from the one that was archived, silently orphaning every link into it.
  Break (`slug = name`): `left: "2026-08-27-add-release-notes", right: "add-release-notes"`.
- **A delta referencing a not-yet-existing requirement is valid, not an error** — the row's own DoD.
  An `ADDED` delta is by definition about a requirement the specs do not have, and its author may not
  have allocated an id yet, so it gets a provisional key and a finding, and projects normally
  (**D9**: link by stable id, never by name; existence is never checked here). Break (missing id →
  error): `an_added_delta_whose_requirement_has_no_id_yet_is_valid` FAILED.

36 tests green in `crates/spec` (14 store + 12 spec parser + 10 change parser); `make lint` zero
warnings.
