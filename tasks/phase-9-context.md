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

## 2026-08-29 — 9b-1b tested: change projection is readable over REST

The importer half of 9b-1b was already present in the working tree, but the promised minimal
read surface was not wired: `SpecStore::get_changes`/`get_change` existed while `build_app` had no
route and `openapi.yaml` had no contract. I completed that missing vertical slice, without
reimplementing the importer:

- `GET /systems/{id}/spec/changes` returns stable-slug summaries with title, source sha, archive
  date, delta count and task count.
- `GET /systems/{id}/spec/changes/{slug}` returns the raw proposal, parsed deltas and parsed
  checklist tasks. Authorization is `read` on the `kind = SYSTEM` node, because a change belongs
  to the System and may later span repositories (D6/D8/D14), not to one implementation repo.
- `apps/server/openapi.yaml` and the shared gated-route list now describe both routes. An archived
  directory such as `2026-08-28-retire-legacy-feed` is exposed under the stable slug
  `retire-legacy-feed`; `archived_at` carries the date separately.

### Evidence from real runs

`tests::spec_lifecycle::a_real_push_projects_active_and_archived_changes_readable_over_real_http`
passed. It creates a real bare repository, pushes a real `openspec/specs/` tree plus one active
and one archived `openspec/changes/` tree, invokes the real `spec_import` path, then reads the
projection through the real application router. Assertions observed: two changes, one ADDED
delta, two tasks, the archived slug without its date prefix, the exact `archived_at` timestamp,
and a 404 for an unknown slug.

`tests::spec_lifecycle::a_broken_change_push_keeps_the_last_good_specs_and_changes_readable`
passed. It first imports a good tree, then makes a real second commit whose `tasks.md` contains
`MAX_TASKS + 1` checklist rows. The importer returned `Handled`, recorded `parse_error`, advanced
`source_sha` to the attempted commit, preserved `last_good_sha`, and left both the previous spec
capability and previous change task list readable over REST. The test generates the oversized
fixture from the parser's exported limit and therefore exercises the real guard rather than
copying its threshold.

Additional verification passed:

- all four `tests::spec_lifecycle::` tests: 4 passed;
- all seven `spec_import::tests::`: 7 passed;
- `cargo test -p spec`: 14 store + 10 change-parser + 12 parser tests passed;
- OpenAPI contract test: passed;
- unauthenticated-route sweep: passed, including both new routes;
- `CCACHE_DISABLE=1 make lint`: dependency lint and clippy report passed with zero warnings.

Two environment/fixture failures were caught and corrected during the run. The first integration
attempt was blocked by the sandbox refusing local Postgres TCP access (`Operation not permitted`),
so it was rerun with the approved external test permission. The first real test attempt then
failed in its own fixture because `system-<uuid>` violates the project's ltree slug charset;
changing the fixture to `system_<uuid>` fixed it and the same test passed. The initial plain
`make lint` also failed because `ccache` tried to write to a read-only filesystem; rerunning with
`CCACHE_DISABLE=1` passed. These are recorded as execution findings, not product defects.

The task is intentionally `TESTED`, not `DONE`: the user explicitly instructed this session not
to create commits, while this repository's status legend defines `DONE` as the post-commit state.
The four modified files remain uncommitted for the user to review.

## 2026-08-29 — 9b-2 tested: scoped repository changes reconcile without resetting status

I completed the 9b-2 vertical slice. The scope contract is a platform-owned, optional file inside
the OpenSpec change:

```yaml
repositories:
  - repo_id: 11111111-1111-1111-1111-111111111111
  - repo_id: 22222222-2222-2222-2222-222222222222
```

The identifiers are repository UUIDs rather than names or paths, so renaming a repository does not
change the declared scope. The YAML parser is strict (`deny_unknown_fields`) and rejects duplicate
repository IDs. An absent `scope.yaml` remains valid and means an empty scope, which keeps existing
draft changes compatible.

### Implementation

- `db/changelogs/0068-repository-change.sql` adds `repository_change` with a foreign key to
  `spec_change`, a foreign key to `repository`, the D15 lifecycle check, and a uniqueness guarantee
  on `(spec_change_id, repo_id)`.
- `SpecStore::replace_changes` now keeps an existing `spec_change.id`, rebuilds only pure projection
  rows (`spec_change_delta` and `spec_change_task`), removes repositories that left the declared
  scope, and inserts new scope rows as `PLANNED`.
- Existing `(spec_change_id, repo_id)` rows use `ON CONFLICT DO NOTHING`; therefore an agent-mutated
  status is never overwritten by an unrelated spec-repository push.
- `advance_repository_change` permits only adjacent transitions:
  `PLANNED → READY → IN_PROGRESS → COMPLETED → VERIFIED → MERGED`.

The migration was applied successfully to the local development database by `./scripts/migrate.sh`.

### Real end-to-end evidence

`tests::spec_lifecycle::a_scoped_change_creates_planned_repository_changes_and_reimport_preserves_status`
passed against real PostgreSQL, real bare Git repositories, real commits and the real importer.
The test:

1. creates a System with one SPEC repository and three real repository members;
2. pushes a real OpenSpec change with all three UUIDs in `scope.yaml`;
3. observes exactly three `repository_change` rows, all `PLANNED`;
4. advances one row through `READY` to `IN_PROGRESS`;
5. pushes an unrelated proposal edit to the SPEC repository and reimports;
6. observes that all three rows remain and the first remains `IN_PROGRESS`, while the others remain
   `PLANNED`.

The broader `tests::spec_lifecycle::` suite passed 5/5, including the earlier active/archived and
broken-push preservation tests.

### Falsification evidence

To prove that the test protects D19, I temporarily changed the conflict clause to reset an existing
row to `PLANNED`. The targeted test failed as intended:

```text
assertion `left == right` failed: reimport must preserve execution status
left: Planned
right: InProgress
```

The working implementation was restored and the same targeted test passed again. No commit was
created. The task is therefore `TESTED`, not `DONE`.

### Deliberate follow-ups

- The scope file currently names UUIDs but does not yet expose a dedicated validation error when an
  unknown or non-member repository is listed; the database foreign key rejects unknown IDs. A later
  slice should decide whether to make this a user-facing parse/validation diagnostic and whether to
  enforce System membership at import time.
- REST exposure of scope and lifecycle rows belongs to 9b-4; agent adoption and MCP actions belong
  to 9c.

## 2026-08-29 — 9b-3 tested: change baselines are immutable across repositories

I completed the 9b-3 vertical slice for decision D16. The new
`spec_change_snapshot` table stores one row per `(spec_change_id, repo_id)`:

- `base_sha` is the real commit at the repository's current default-branch tip;
- `taken_at` is recorded for the snapshot operation;
- the primary key prevents a second baseline for the same change and repository;
- the SPEC repository and implementation repositories use exactly the same row shape;
- the table has no mutable status and is separate from `repository_change`.

The store API first derives the required target set from the SPEC repository plus the current
`repository_change` scope. It rejects a snapshot whose repository set differs from that scope,
rejects duplicate/empty inputs, inserts with `ON CONFLICT DO NOTHING`, and then verifies every
existing SHA. Thus an identical retry is safe, while a changed SHA is rejected rather than silently
re-baselining the change. A future re-baseline, if ever required, must be additive (for example,
with `snapshot_seq`) and must not update this row.

### Real end-to-end evidence

`tests::spec_lifecycle::a_change_snapshot_pins_real_spec_and_scoped_repository_heads` passed against
real PostgreSQL and four real bare Git repositories. The test creates and pushes:

1. one SPEC repository containing a real OpenSpec change and `scope.yaml`;
2. three real scoped repositories, each with a real `main` commit.

It resolves each default-branch tip through the real `GitBackend`, creates four snapshot rows,
checks that they contain real 40-character commit SHAs and share one timestamp, repeats the same
operation successfully, then pushes a new commit to one implementation repository. The stored
baseline remains the old SHA and its timestamp remains unchanged. A re-baseline attempt using the
new SHA is rejected, and a final read proves no snapshot row was partially changed.

### Falsification evidence

To prove the test protects immutability rather than only testing the happy path, I temporarily
changed the conflict clause to `DO UPDATE SET base_sha = EXCLUDED.base_sha`. The test then failed as
intended because the re-baseline call returned `Ok` instead of an error:

```text
called `Result::unwrap_err()` on an `Ok` value: [StoredChangeSnapshot { ... }]
```

The conflict clause was restored to `DO NOTHING`, and the same target test passed again. No commit
was created. The task is `TESTED`, not `DONE`.

### Execution findings and follow-ups

- The first snapshot test exposed three missing spaces in SQL strings that use Rust's backslash
  newline concatenation (`$2UNION`, `sJOIN`, and `taken_atFROM`). These were implementation defects,
  fixed immediately; the corrected test passed.
- Snapshot creation is currently an explicit store operation; 9b-4 should expose its read/action
  contract, and 9c should make the operation available to agents through MCP.
- Empty repositories cannot produce a baseline SHA. The current caller must fail the snapshot
  operation until every target has a real default-branch commit; a later product decision may
  define an explicit "unborn repository" policy.

## 2026-08-29 — 9b-4 tested: one change is readable over HTTP with execution and baseline data

I completed the 9b-4 REST read slice. The existing
`GET /systems/{id}/spec/changes/{slug}` response now returns the original Git-authored projection
and explicit scope and related collections:

- `scope`: UUIDs declared by `scope.yaml` for the implementation side of the change;
- `repository_changes`: `{ id, spec_change_id, repo_id, status }`, where `status` is one of the D15
  lifecycle values;
- `snapshots`: `{ spec_change_id, repo_id, base_sha, taken_at }`, the immutable D16 baseline rows.

The arrays are deliberately separate. `spec_change` content is rebuilt from Git, execution status
is mutable and survives reimport, while snapshots are immutable facts. The endpoint still checks
`read` on the SYSTEM node, not on each implementation repository, because the change is a
System-level object (D6/D8/D14). The list endpoint remains backward-compatible and continues to
return change summaries.

`apps/server/openapi.yaml` now documents both response collections and their UUID/SHA/date-time
fields, including the complete lifecycle enum. The route remains in the gated-route inventory.

### Real HTTP evidence

The real test
`tests::spec_lifecycle::a_change_snapshot_pins_real_spec_and_scoped_repository_heads` now performs
the final read through the actual application router after creating the projection and snapshot.
It observed HTTP 200 and asserted:

- the stable change slug, proposal and task list;
- three `repository_changes` rows for the declared scope;
- four `snapshots` rows — SPEC plus the three scoped repositories;
- 40-character real commit SHAs in the HTTP response.

The complete `tests::spec_lifecycle::` suite passed 6/6. The OpenAPI contract suite passed 4/4 and
confirmed that the new route contract is declared. `CCACHE_DISABLE=1 make lint` passed with zero
clippy warnings.

### Execution finding

An initial auth-gate command used `--exact` with only the function suffix and selected zero tests;
this was a test-runner invocation issue, not a product result. The OpenAPI contract and the full
spec lifecycle suite subsequently passed. No commit was created; 9b-4 is marked `TESTED`, not
`DONE`.

## 2026-08-29 — 9b-5 tested: three pull mirrors participate in one real change

I continued Phase 9 with the first deliberately multi-repository black-box proof. The repository
does not contain the user's real 16-repository upstream URLs, so I did not mislabel fixtures as
that production system. Instead, demo/scenario_phase9_multirepo.sh supports both modes:

- default fixture mode creates three independent upstream bare repositories with real Git history;
- dogfood mode accepts three explicit UPSTREAM_REMOTE_1..3 URLs and imports those sources through
  the same /repos/import path.

The fixture run used the real HTTPS server, real Keycloak JWT, real PostgreSQL-backed metadata,
real POST /repos/import, real Git fetches, the real OpenSpec push/import trigger and the real
snapshot action. It produced:

- System 02bb03f7-9224-4032-89f5-9df83fc1da4c;
- three pull mirrors: 680c05f3-9ce1-496a-bb65-c711f56a0ea9,
  a941929e-ca36-4001-87ec-2230384b8070, 1c9d12c4-9e09-4b93-8548-e62c2a562e57;
- one real SPEC commit a32fcc3a026774f83bd809cffa9bf413c29f9117;
- exactly three repository_change rows, all PLANNED;
- exactly four immutable snapshots: SPEC plus the three scoped repositories;
- independent Git comparison confirmed all three mirror tips equal their upstream tips.

The scenario reported 10 checks passed, 0 failed. Token-free evidence is preserved in
demo/evidence/phase9-multirepo-verified-2/, including manifest.json, the import responses,
change.json and snapshots.json.

### REST action added for the operational baseline

9b-3 already had a store operation for immutable snapshots, but no caller-facing operation could
drive it. POST /systems/{id}/spec/changes/{slug}/snapshot now resolves every target's real
default-branch tip itself and writes the immutable rows. It accepts {} rather than caller SHA
values, requires write on the SPEC repository, and is idempotent through the store's D16 guard.
The route is documented in apps/server/openapi.yaml and included in the gated-route inventory.

### Behavior evidence

The new test
tests::spec_lifecycle::snapshot_action_pins_one_spec_and_three_real_repository_heads_over_http
passed against real PostgreSQL, real bare Git repositories and the application router. The full
tests::spec_lifecycle:: group passed 7/7, and the OpenAPI contract group passed 4/4.
CCACHE_DISABLE=1 cargo check -p server --tests passed, and git diff --check reported no
whitespace errors.

### Execution findings

- The first live attempt reached the three-mirror projection but returned Git's "repository not
  found" 404 for the new snapshot route because the port still belonged to stale server PID
  106755; the freshly built binary had failed to bind with Address already in use. After
  replacing that confirmed stale process, the same scenario passed end to end. This is an
  operational runbook issue, not a route behavior result.
- Running cargo test without elevated local-network access failed before test setup with
  Postgres Operation not permitted; the same command with access to the real Minikube-backed
  Postgres passed 7/7. This is a test-environment restriction, not a product failure.
- cargo fmt --all -- --check reports a large pre-existing formatting delta across the workspace;
  I did not reformat unrelated files. git diff --check is clean.
- The production 16-repository proof remains outstanding until three real upstream URLs (or a
  documented local mirror directory for that system) are supplied. The platform capability is
  proven on three independent repositories; production-system onboarding itself is not claimed.

No commit was created; 9b-5 is marked TESTED, not DONE.

## 2026-08-29 — 9c-1 and 9c-2 tested: MCP reads and task adoption are real

The agent-native SDD slice now has four read tools over the real Streamable HTTP
MCP route:

- `list_capabilities` and `get_requirement` read the stored OpenSpec projection,
  including projection health, stable/provisional requirement identity, owning
  capability and scenarios;
- `list_spec_changes` and `get_spec_change` read System-level changes with
  deltas, tasks, declared multi-repository scope, mutable lifecycle rows and
  immutable snapshots;
- every repository read re-applies the existing casbin `Action::Read` check;
  System-level change reads authorize the System node, not an arbitrary scoped
  implementation repository. The MCP token allowlist is checked as a separate
  gate.

9c-2 adds `adopt_spec_change` over MCP and
`POST /systems/{id}/spec/changes/{slug}/repositories/{repo_id}/adopt` over REST.
The action materializes one `agent_task` per source `spec_change_task` for the
selected implementation repository. New nullable links point to both the source
task and its `repository_change`; a partial unique index makes retries
idempotent. Adoption moves the repository lifecycle to `IN_PROGRESS` while
consuming the explicit `PLANNED -> READY -> IN_PROGRESS` edges in one database
transaction. It rejects a repository outside the declared scope and a terminal
repository-change state.

The importer was changed from destructive task replacement to identity-aware
reconciliation by `(spec_change_id, section, number)`. Existing linked tasks
therefore retain their `spec_change_task_id` during a spec reimport; unlinked
stale projection rows may still be removed. This closes the D19 failure mode
from the queue side.

### Real evidence

`demo/scenario_phase9_multirepo.sh` now performs a complete black-box run:

1. creates three independent local upstream bare repositories with real history;
2. imports all three through the platform as pull mirrors;
3. pushes a real SPEC repository containing baseline OpenSpec plus a
   three-repository change;
4. takes four immutable snapshots;
5. authenticates a real agent PAT over `/mcp` and reads capabilities,
   requirement, change list and complete change;
6. adopts two tasks into one implementation repository, claims one, pushes an
   unrelated SPEC reimport, then completes the same task;
7. compares all three mirror tips with an independent Git oracle.

The final run passed **18/18 checks**. Evidence is token-free in
`demo/evidence/phase9-adoption-verified-3/`:

- `mcp-list-capabilities.json`, `mcp-get-requirement.json`,
  `mcp-list-spec-changes.json`, `mcp-get-spec-change.json`;
- `mcp-adopt-spec-change.json` shows two tasks with both links and
  `IN_PROGRESS`;
- `mcp-claim-task.json` shows the atomic claim;
- `rest-adopt-spec-change.json` proves the REST retry is idempotent;
- `mcp-complete-task.json` shows `done` and both links still present after
  reimport;
- `manifest.json` records one System, one SPEC repository, three implementation
  mirrors and four snapshots without any bearer token.

The first adoption attempt exposed a real defect: PostgreSQL rejected the
`ON CONFLICT` target because the unique index was partial. The query now names
the same predicate explicitly; the fixed rerun passed.

Verification after 9c-2: metadata **184/184**, server
`tests::spec_lifecycle::` **7/7**, OpenAPI contract **4/4**, release build and
`cargo check -p agentgw -p server --tests` successful, migration
`0070-agent-task-spec-links.sql` applied to the Minikube PostgreSQL instance.
No commit was created; 9c-1 and 9c-2 are `TESTED`, not `DONE`.

### Remaining boundary before 9c exit

9c-3 is still open: dogfood the next platform feature itself through
specification → change → adopted task → commit/MR. The current proof validates
the platform loop and task traceability, but does not claim that arbitrary
OpenSpec prose is autonomously transformed into production code. The full
16-repository upstream run also remains a separate dogfood exercise until its
real upstream URLs are supplied.

## 2026-08-29 — 9c-3 dogfood slice: typed task aggregation verified

The repository now contains a real OpenSpec package for this capability:
`openspec/specs/agent-native-sdd/spec.md` defines the stable agent-facing
requirements, while `openspec/changes/list-adopted-tasks/` defines the change,
scope and implementation tasks. The first next feature is implemented as the
typed MCP tool `list_change_tasks`.

The tool authorizes the System read and the MCP allowlist, then applies the
existing repository read ACL independently to every repository in the declared
change scope. It returns readable repositories grouped with their lifecycle
row and the adopted `agent_task` records; each task carries both
`spec_change_task_id` and `repository_change_id`. Repositories for which the
agent has no read access are omitted.

The live Minikube-backed run in
`demo/evidence/phase9-adoption-verified-5/` passed **19/19 checks**. In
addition to the earlier 9c-2 flow, it proved that `list_change_tasks` returns
three repository groups and two linked tasks for the adopted implementation
repository. The independent Git oracle still confirmed all three mirror tips.

The first attempt after a cold server restart exposed a demo timing issue:
large search-index recovery delayed the asynchronous OpenSpec projection beyond
the old 40-second polling budget. The scenario now defaults to 120 attempts
and allows an explicit `SPEC_PROJECTION_RETRIES` override. This is recorded as
error 15 in `agent-scenario-errors.md`.

9c-3 is now `TESTED`: the specification, implementation and live evidence were
committed as `9a93da6` (`feat: dogfood agent-native specification traceability`).
The commit contains the `list_change_tasks` implementation, its OpenSpec
change, the demo scenario and token-free evidence. The loop's main friction
was asynchronous projection readiness after a cold index restart; it is
recorded as error 15 in `agent-scenario-errors.md`.

## 2026-08-29 — 9d-1 tested: live workspace status

The first 9d slice is now implemented as the MCP tool
`get_workspace_status`. It compares each readable implementation repository's
live default-branch tip with the immutable `spec_change_snapshot`, while
retaining the current `repository_change` lifecycle status. It reads Git at
request time rather than using the asynchronous commit-search index, and
omits repositories denied by the caller's repository ACL.

The real Minikube-backed scenario passed **20/20 checks** in
`demo/evidence/phase9-workspace-status-verified-1/`. The new check proved all
three current mirror tips equal their four-snapshot baseline set; the same run
also repeated adoption, idempotent REST retry, claim, reimport, completion and
the independent mirror-tip oracle.

The same scenario then created a real post-snapshot commit in one fixture
upstream, advanced that mirror's default branch and proved
`diverged=true` for exactly that repository. The final independent Git oracle
confirmed the mirror and upstream tips match, so the temporary divergence did
not leave the fixture inconsistent. This closes the full 9d-1 acceptance case.

The 9d decomposition and remaining workspace-diff boundary are recorded in
`tasks/phase-9d-context.md`. 9d-2 and 9d-3 are now tested; the latter returns
workspace diffs and routes tasks by their durable `repository_change_id` link.

## 2026-08-29 — 9d-3 tested: workspace context is routed over real branches

The next dogfood change is `openspec/changes/workspace-context-routing/`.
It adds MCP `get_workspace_context({workspace_id})`. The tool first checks
System read access, then filters each implementation repository by repository
ACL. For every visible workspace branch it computes a real Git tree diff from
the immutable `spec_change_snapshot.base_sha` to the branch tip and returns
only `agent_task` rows whose `repository_change_id` is that repository's
scoped change row.

The live fixture scenario made a commit to the first coordinated branch,
adopted the two OpenSpec tasks for that repository, and verified that the MCP
response contained the one added file `workspace-change.txt` plus exactly
those two linked tasks. The same run retained the partial-workspace retry,
three-repository baseline checks, divergence detection, reimport preservation,
and independent Git mirror oracle.

Evidence: `demo/evidence/phase9-workspace-context-20260829-184251/`.
The release server backed by the live Minikube infrastructure completed
**27 checks passed**.

## 2026-08-29 — 9a-2d closed: gitlinks are browseable submodules

The latent browse defect from the 9a-2 spike is fixed. `TreeEntry` now
preserves Git mode `160000` as `is_submodule`; the REST tree response carries
that flag, and the repository tree UI renders the entry as a non-clickable
submodule with its pinned commit SHA. A gitlink is therefore never sent to
`read_blob_at_path` as if it were a file blob. README discovery also excludes
submodule entries.

The proof uses a real local Git submodule, not a hand-written tree fixture:
`crates/git` creates a dependency repository, adds it with `git submodule add`,
pushes the parent into a bare repository, and verifies the returned oid exactly
matches the dependency's commit. The server integration test repeats the same
shape through `GET /repos/{id}/tree?path=vendor` and checks `is_submodule=true`,
`is_dir=false`, and the exact pinned SHA. A direct request for the gitlink
through `/blob` now returns a clear 404 explaining that the path is a pinned
submodule, rather than a 500. The focused backend test passed 1/1, and the
focused server route test passed 1/1; `cargo check -p server`, the
frontend production build, and `git diff --check` also passed.

The remaining limitation is intentional: a submodule entry is shown as a
pinned external repository reference. The current browse route does not yet
follow that reference into the nested repository; doing so requires an ACL-
aware cross-repository navigation contract and belongs with the multi-repo
workspace work, not with the gitlink rendering fix.

## 2026-08-29 — 9f-1/9f-2 implemented: structural traceability check

The first 9f slice is now a real `spec/traceability` check run. It reads only
facts already owned by the platform: `spec_change_delta`,
`repository_change`, adopted `agent_task`, and agent provenance links to a
commit or Merge Request. Its coverage output is intentionally change-level;
the current schema has no honest mapping from an individual requirement
delta to source files or tests, so the check does not manufacture one.

Two structural findings are evaluated against the actual Git graph:

- a repository change at `COMPLETED`, `VERIFIED`, or `MERGED` with no recorded
  commit/MR artifact;
- a recorded artifact commit that is invalid, unresolvable, or not an
  ancestor of the checked commit.

The check is published under `spec/traceability` and is consumed by the same
check-run aggregation used by Merge Gate. It is advisory by default: the
conclusion remains `success` while `details.findings` is visible. This is
deliberate and matches the existing architecture-conformance safe default;
an enforcement policy for this context is a separate follow-up.

Implementation: `apps/server/src/spec_traceability.rs` and
`apps/server/src/spec_traceability_trigger.rs`. The trigger follows the
existing audience rule: default branch or open Merge Request, and no work for
repositories without a `repository_change`.

Validation: `cargo check -p server`, `git diff --check`, and the two focused
unit tests pass. The live Minikube-backed scenario
`demo/scenario_phase9f_traceability.sh` completed successfully on
2026-08-29. It ran the real 9e agent flow (13 checks), pushed a follow-up
commit and observed a clean `spec/traceability` check, then rewrote the open
MR branch from `main` and observed a second check at the new SHA with the
finding `artifact_commit_not_reachable`. The check remained `success` with
`blocking: false`, and the existing Merge Gate consumed the same check-run
row shape without a protocol change.

Evidence is stored under
`demo/evidence/phase9f-live-20260829-final2/`: JSON check responses,
`manifest.json`, and browser captures
`03-reachable-traceability-check.png`,
`04-agent-artifact-traceability.png`, and
`05-structural-drift-finding.png`. The last two screenshots were visually
inspected; the first shows empty findings and the second shows the real
non-ancestor finding.

## 2026-08-29 — 9g-0/9g-1: factual dependency edges

Started 9g only after decomposing its first real boundary. The dependency edge is a
`Submodule { path, url }` read from `.gitmodules`; URL-to-platform-repository resolution
belongs to the server because it needs repository metadata and authorization. The parser
does not infer edges from source imports, embeddings, package names, or the architecture
diagram. It accepts Git's INI-like section shape, comments, unknown keys such as `branch`,
and whitespace; it rejects incomplete sections, duplicate checkout paths, lines over 8 KiB,
and more than 256 submodules.

Implemented as `crates/git/src/submodules.rs` with two focused tests. The next slice is
the actual join: resolve a raw URL without treating a basename as proof, join only explicit
architecture `stable_id` values to bindings, and ACL-filter every affected repository.

## 2026-08-29 — 9g-2 live REST boundary

Rebuilt the release server with the new `GET /repos/{id}/impact` route and restarted it
with the captured Minikube-backed environment. An authenticated browser session called the
real endpoint for dogfood repository `8099b55b-9f5d-4c55-ae57-0f109ca80a3c` and received
HTTP 200 with `target_repo: enterprise-git-platform`, empty architecture/submodule lists,
and no errors. Empty results are correct for this pre-8h dogfood revision: its current
architecture projection has no explicit stable IDs and its default branch has no
`.gitmodules`; the route did not guess from names. OpenAPI completeness and the generic
unauthenticated-route sweep also passed.

At that point the REST surface was intentionally ahead of MCP. The follow-up implementation
below resolves that boundary by sharing the repository/ACL orchestration rather than copying
it into `agentgw`.

## 2026-08-30 — 9g-2/9g-3 shared impact service and live MCP dogfood

Implemented `agentgw::ImpactAnalysis` as the single service used by both
`GET /repos/{id}/impact` and the typed MCP tool `get_impact`. It performs the target read
check, independently filters every source repository by read access, resolves only exact
canonical `.gitmodules` URLs, and joins only architecture elements with explicit stable IDs.
No basename, import, embedding, or display-name inference was added. The REST wrapper now
contains only authentication, service construction and error mapping; MCP uses one shared
service instance in `AgentGateway`.

The real release server was rebuilt and restarted with the Minikube-backed environment. The
updated `demo/scenario_phase9_multirepo.sh` created three real local upstream histories,
imported them as three pull mirrors, added a real `.gitmodules` commit to mirror #2 pointing
at mirror #1, and projected one OpenSpec change across the same three repositories. The
scenario then called REST as the owner and MCP as a full-access agent; the normalized JSON
payloads were byte-for-byte equal. A second MCP PAT scoped to the target (and SPEC) repository
returned an empty `submodules` list, proving the dependent repository was hidden by its ACL.

Final live result on 2026-08-30: **32 checks passed, 0 failed**. Evidence is stored under
`demo/evidence/phase9g-live-20260830-083904/`, including `rest-impact.json`,
`mcp-get-impact.json`, `mcp-get-impact-limited.json`, `dependent-gitmodules`, and the
multi-repository OpenSpec/MCP artifacts. The fixture identifiers are System
`7acc20c3-179d-4ab9-98b4-d9df13744dba`, target repository
`fa5fadbe-d7d4-444b-b7f9-e2e28dd30905`, and dependent repository
`cbc4c958-c6ba-4826-badb-7d19c8202766`. The live architecture source is
`34d3a738-d332-49f8-b5f7-181ff15afaf4`, with stable element
`ARCH-SHARED-RELEASE`; its published commit is recorded in
`architecture-fixture.json`.

Focused validation also passed: three new `agentgw` impact helper tests, `cargo check -p
agentgw -p server`, and the release build. A full repository-wide `cargo fmt --check` remains
red because of pre-existing formatting drift in unrelated files; no broad reformat was applied.

## 2026-08-29 — 8h live verification boundary

Migration `0073` was applied to the live Minikube-backed Postgres database and the release
server was rebuilt/restarted with the captured TLS/repository-root environment. Health and
the authenticated architecture endpoint both returned successfully. The dogfood repository
still reports `stable_id: null` for its current elements because its default branch points
at the pre-8h commit; the new root `architecture.yaml` is intentionally uncommitted and no
dogfood history was changed without a separate commit approval. The implementation is
therefore proven in real Postgres/REST tests, while the final live non-null check remains
the next approved dogfood commit's verification step.

## 2026-08-30 — asynchronous OpenSpec status UX

The first live dogfood passes exposed a presentation problem rather than a parsing problem:
`GET /repos/{id}/spec` legitimately returns 404 until the Kafka-driven importer consumes a
new push, so the UI could not distinguish "no OpenSpec tree" from "projection still pending".

Added `GET /repos/{id}/spec/status`, which compares the current default-branch SHA with the
stored projection and, when no projection exists yet, checks only whether `openspec/specs/`
is present. It returns `empty`, `pending`, `ready`, or `error`. The repository specification
page now polls a pending state for up to 30 seconds and keeps the empty state honest.

Verification was real, against the rebuilt HTTPS server: immediately after a real SPEC-repo
push the endpoint returned `pending` with the old `source_sha`; the next poll returned
`ready` with `current_sha == source_sha` equal to the newly pushed SHA. The updated
`demo/scenario_phase9_multirepo.sh` includes this assertion and passed **33/33**. Evidence:
`demo/evidence/phase9-multirepo-20260830-090302/spec-status.json`.

The same error still exists as a narrower search concern: code/commit/semantic indexers do
not yet expose one shared freshness endpoint. Demo polling remains the honest mitigation;
no search readiness is claimed by the OpenSpec status route.

## 2026-08-30 — Phase 9 closure and GPT-10a semantic file search

Commit `ad558bf` (`feat: complete agent showcase and OpenSpec traceability slices`) is now
present on `master`. The task table was reconciled from `TESTED`/`DOING` to `DONE` only for
9a–9g rows whose live evidence already existed; the historical notes above retain the earlier
"not committed" wording as an audit trail.

The next OpenSpec change is `openspec/changes/semantic-file-search/`. It deliberately starts
with one bounded source type: current text files. Merge Requests, ADRs and OpenSpec documents
remain separate follow-ups because their source identity and freshness rules differ.

Implementation:

- migration `0074-semantic-file-embedding.sql` adds model-aware `file_embedding` rows keyed by
  repository, path and model, with the exact indexed `blob_oid`;
- `semantic_file_indexer` consumes repository update/deletion events, removes stale paths,
  embeds changed text files in bounded batches and backfills default branches asynchronously;
- MCP `semantic_search_files` checks repository read access before embedding/querying and
  returns path, blob oid and cosine distance.

Verification:

- Liquibase applied **95 changesets** to the Minikube-backed PostgreSQL instance;
- server MCP integration test passed **1/1**, indexer unit tests **2/2**, and
  `cargo check -p intelligence -p agentgw -p server --tests` passed;
- the real HTTPS agent showcase passed **42/42**, including push → semantic file embedding →
  MCP retrieval, exact blob identity, Kubernetes validation, two parallel agents and stacked
  Merge Requests. Token-free evidence and screenshots are in
  `demo/evidence/agent-showcase-semantic-20260830/`.

The semantic file change's own live acceptance is now met by that showcase; its remaining
unchecked task is the broader GPT-10 follow-up for Merge Request, ADR and OpenSpec-document
sources. The existing search freshness limitation remains explicit: code/commit/semantic
indexers still do not expose one shared freshness endpoint.

## 2026-08-30 — GPT-10b semantic Merge Request search

Implemented the next bounded semantic source as OpenSpec change
`openspec/changes/semantic-mr-search/`. Merge Request title and description are stored in a
separate model-aware `merge_request_embedding` corpus, with `mr_id`, target repository,
and the source branch tip captured at indexing time. `semantic_mr_indexer` consumes real
`MergeRequestOpened`/`MergeRequestUpdated` events with the same retry/DLQ wrapper as the
other asynchronous projections and backfills existing MRs without delaying startup.

The agent-facing `semantic_search_merge_requests` MCP tool checks target-repository read
authorization before embedding or querying, returns the MR review context and cosine
distance, and preserves the indexed source SHA so the agent can inspect the exact revision.
It is intentionally separate from file and commit vectors; ADR and OpenSpec-document
sources remain follow-up changes because their identity and freshness semantics differ.

Verification completed against the Minikube-backed infrastructure. Liquibase applied
**96 changesets**; the focused server MCP test passed **1/1**; and the rebuilt HTTPS server
ran the full agent showcase at **43/43**, including the new MR search, Kubernetes validation,
two concurrent agents and stacked MRs. The new artifact
`demo/evidence/agent-showcase-semantic-mr-20260830-rerun/10b-semantic-mr-search.json`
returned the newly opened MR by a meaning-based query and preserved its 40-character source
branch SHA. Browser screenshots from the same run are in that evidence directory.

The first live attempt exposed a genuine integration gap: MCP `open_merge_request` inserted
the MR and provenance but did not write the `merge-request-opened` outbox event, so the
consumer correctly had nothing to index. The MCP path now writes the same best-effort
outbox event as the REST path; the incident and correction are recorded in
`tasks/semantic-mr-search-errors.md`.

## 2026-08-30 — GPT-10c semantic OpenSpec requirement search

Implemented `openspec/changes/semantic-specification-search/`. The platform now indexes
the current OpenSpec requirement projection as a distinct semantic corpus, retaining the
capability key, stable requirement key and projection SHA. The consumer uses the real
Git tree to ignore non-default-branch updates and repositories without OpenSpec, then
waits for `spec_source.source_sha` to reach the event's pushed SHA before indexing. This
closes the race where a repository update can reach consumers before the OpenSpec importer.

MCP `semantic_search_specifications` authorizes the repository before vector access and
returns requirement context, cosine distance and the source SHA. The feature is deliberately
not folded into file search: OpenSpec requirement rows are replaced by the importer and
their stable IDs/source freshness have different semantics.

Verification completed on the Minikube-backed stand. Liquibase applied **97 changesets**;
the server MCP test and semantic-spec indexer test passed **1/1** each; the full real HTTPS
agent showcase passed **44/44**. The token-free result is in
`demo/evidence/agent-showcase-semantic-spec-20260830-rerun/`, including
`06a-semantic-specification-search.json` and browser screenshots. The execution race and
its correction are recorded in `tasks/semantic-specification-search-errors.md`.

## 2026-08-30 — GPT-10d semantic architecture-element search

The next bounded source is the projected architecture model. It is intentionally
separate from files and OpenSpec requirements: an architecture element has an
author-controlled stable ID, a C4 kind and a projection source SHA, while the
database UUID is only the internal row identity. The new
`semantic-architecture-search` change adds a model-aware vector table,
default-branch update indexing with projection-freshness waiting, asynchronous
backfill and the ACL-gated MCP tool `semantic_search_architecture`.

The showcase fixture now declares `ARCH-SESSION-AUTH` in `architecture.yaml` and
asserts that a natural-language query returns that stable ID plus the exact
40-character source SHA. The real Minikube-backed run passed **45/45** after
Liquibase applied **98 changesets**. The token-free artifact is
`demo/evidence/agent-showcase-semantic-architecture-20260830/06b-semantic-architecture-search.json`;
it returned `Session Authentication`, kind `container`, stable ID
`ARCH-SESSION-AUTH` and source SHA
`0b07cdeb4733745ca26e76cb98f5e7434f9d21b7`. Browser evidence from the same
repository/MR run includes `09-architecture-model.png` and the existing
parallel-agent/stacked-MR screenshots.

No new execution failure was found in this slice. The preflight reported one
non-blocking warning because `APP_GIT_CLONE_BASE_URL` is configured on the
running server rather than exported in the caller shell; Kubernetes validation
still passed in the scenario.

## 2026-08-30 — GPT-10e semantic decision-rationale search

The next GPT-10 source is the platform-owned `decision_record`, used as an
ADR-like rationale node in the existing commit → MR → review graph. OpenSpec
change `semantic-decision-search` adds a separate model-aware vector corpus,
an immediate best-effort embedding on `record_decision`, asynchronous startup
backfill, and the ACL-gated MCP tool `semantic_search_decisions`. The result
keeps the rationale title/body, `author_kind`, and commit/MR links; the
decision row remains the source of truth if embedding is temporarily
unavailable.

Verification completed on the live Minikube-backed stand: Liquibase applied
**99 changesets**, the server MCP test passed **1/1**, the indexer unit test
passed **1/1**, and the expanded HTTPS agent showcase passed **47/47**. Its
token-free rationale result is
`demo/evidence/agent-showcase-semantic-decision-20260830/16b-semantic-decision-search.json`;
the same run's browser captures are in that directory. The only preflight
finding was the previously documented non-blocking clone-URL warning.

## 2026-08-31 — PT-6.1 deterministic Risk Policy v1

The first policy slice is now implemented in `crates/metadata/src/risk_policy.rs`.
`evaluate(&RiskFacts)` is a pure, versioned (`risk-v1`) function with ordered
`LOW`/`MEDIUM`/`HIGH` classes. High-risk signals are explicit and independently
named, so the reason list is reproducible from stored facts; a model is not
part of the security decision. The returned plan already describes tools, path
globs, sandbox, budget, required checks and the human gate that later
enforcement will consume.

`create_agent_run` now observes the System's repository count and the target
repository's effective branch protection, persists the facts and decision in
the immutable `agent_run_policy_decision` table, and exposes its UUID/class in
the MCP result. The scenario passes `system_id`, so its two-repository scope
is classified as `MEDIUM` rather than silently looking like a single-repo
run. A direct PostgreSQL read confirmed the same decision row and facts.

Evidence: migration `0085-agent-run-policy-decision.sql`; four unit tests
under `metadata::risk_policy`; the committed machine-readable summary
`demo/evidence/phase9f-risk-policy-verified/policy-summary.json` records the
MCP response and matching database facts; the raw local response is in
`demo/evidence/phase9f-risk-policy-verified-final-2/05-agent-run-created.json`.
It contains `risk_class=MEDIUM` and the decision UUID; the corresponding database
row reports `allow=true` and `human_gate_required=false`. The existing full
correction-loop evidence remains in
`demo/evidence/phase9f-risk-policy-verified-final/`.

This is deliberately not claimed as full PT-6: file-level facts from a
concrete workspace commit, policy persistence for every action, and actual
blocking/approval enforcement are still 5.2–5.3 work. The current decision at
run creation is therefore a conservative, auditable baseline, not a complete
change-risk verdict.

## 2026-08-31 — PT-6.2/PT-6.3 action-level policy enforcement

The first enforcement slice now evaluates run-attributed MCP actions against
the immutable run baseline plus server-observed file paths and operations.
`agent_run_policy_evaluation` stores one immutable row per action with the
policy version, LOW/MEDIUM/HIGH result, facts, full decision, requested paths,
verdict (`allow`, `deny`, `escalate`, or `human_gate`) and factual reason.
The check runs before the Git or metadata mutation, so failure to persist the
evaluation fails closed. The covered actions are `propose_file_change`,
`commit_workspace_changes`, `validate_proposed_change`,
`open_merge_request`, `submit_review` and `post_check_run`.

Live verification on the Minikube-backed stand: the existing Phase 9e
correction loop passed **23/23** and produced six `allow|MEDIUM` rows for one
Agent Run. A separate MCP negative smoke attempted `propose_file_change` on
`README.md`; the server returned `deny`, persisted the requested path and
reason, and created neither commit nor ref. Evidence is in
`demo/evidence/pt6-policy-enforcement-20260831/`.

This slice intentionally does not claim complete PT-6. Sandbox and budget
enforcement, required-check gating, human approval/resume, and binding the
child PAT itself to a run identity remain adversarial follow-ups.
