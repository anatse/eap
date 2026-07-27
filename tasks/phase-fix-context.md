# Phase FIX — Context & Decisions Log

**Append-only.** Newest at the bottom; date every entry. Task table lives in [`phase-fix-architecture-alignment.md`](./phase-fix-architecture-alignment.md). See `IMPLEMENTATION_PRINCIPLES.md` §5.

---

## Entries

- **2026-07-27 — Phase FIX created after a full cross-architecture review (Opus 5 session), run at the user's request once P1-0 and P1-1 were committed.** The review read `ARCHITECTURE.md` end to end, both plan files, all phase task/context logs, and then **verified every claim against the actual code** rather than against session memory. Four load-bearing divergences and three silently-closed DoDs came out of it. This phase exists to close them before Phase 1 continues.

### What the review confirmed is genuinely right (do NOT "fix" these)

Recorded so a later session doesn't burn time re-litigating things that are correct:

- **§4.1's dependency graph matches the code exactly.** Verified edge-by-edge from the manifests: `common → (none)`, `storage → common`, `secrets → common`, `metadata → common`, `git → common, storage`, `auth → common`, `server → auth, common, git, metadata, storage`. No forbidden edge exists, and `cargo run -p xtask -- lint-deps` was verified to actually **fail** (exit 1) on an injected `git → auth` edge, not just pass vacuously.
- **§6's two-layer git engine is being honored** — `git` binary for transport, `gix` for reads. No drift.
- **`apps/server` is a real composition root** — handlers hold `Arc<dyn Trait>`; concrete types appear only in `build_state`.
- **Real-stack-from-day-0 held** — every test drives the real `git` CLI, Postgres, Redpanda, and Keycloak. No mocks crept in.
- **`auth` has no `metadata` edge, and `server` has no `secrets` edge**, even though `ARCHITECTURE.md` §4.1 shows both. This is a **deliberate correct deferral**, not a defect: nothing calls through either yet (`IdentityProvider::user()` is `NotImplemented`; no `SecretStore` impl exists). Add each edge when the first real caller appears — P1-5 and P1-11 respectively. Adding an unused dependency now is exactly the "design for a hypothetical" §2 warns against.
- **`BlobStore` missing from `crates/storage`** is not a defect either — it is P1-9's deliverable. `storage` currently ships half of what §4.9 says that crate eventually holds, by plan.
- **`Claims.raw` being unstructured JSON** is P1-2's job (claims→identity mapping), already scheduled. Not a Phase-FIX item.
- Accepted-minor, no task: `figment` is wired for env+defaults only, though §5 describes "file + env + defaults". Add a file layer when something actually needs it.

### Finding 1 — Ref authority: the architecture's central correctness claim has no implementation, and the current transport choice structurally prevents it

**Evidence.** There is no `REF` table in `db/changelogs/`. `MetadataRepository::cas_update_ref` returns `NotImplemented`. `GitBackend::update_ref` exists with real gix CAS semantics and passing tests — and is **called by nothing outside its own tests** (verified by grep across `apps/` and `crates/`). A real push goes CGI → `git http-backend` → `receive-pack`, and `receive-pack` updates refs itself using git's on-disk lockfiles, never consulting our code.

**Why it matters.** §3.3's callout, §4.3's *entire* stateless-node argument, §4.12's shard-key list, and §9's "Ref CAS under cluster load" risk all rest on one mechanism: refs are Postgres rows CAS'd via `UPDATE ... WHERE old_oid = $1`. None of that is backed by code.

**The real tension the doc never confronted:** §6 (git binary owns transport) and §3.3 (Postgres owns ref CAS) are in **direct conflict** — `receive-pack` writes refs before we ever see them. This is not an oversight unique to us; it is why GitLab's Gitaly kept refs on disk for years.

**Where it bites:** P1-10. Git's ref locking is `O_EXCL` + rename, historically the least reliable NFS path. As built, P1-10's "concurrent multi-node access verified correct" would be testing *git's filesystem locking*, not the architecture's Postgres CAS — so a pass proves nothing about the design, and a failure surfaces three tasks late.

**DECISION — RECOMMENDED by the review, NOT YET RATIFIED by the user as of this entry. Confirm before implementing PFIX-3; it edits `ARCHITECTURE.md`'s central correctness claim, which is the user's call, not the AI author's (`self-ident.md` guardrails).**
**Proposal: the filesystem is authoritative for refs; Postgres `REF` becomes a read-model, not the CAS boundary.**
- Rationale: git owns the write, it is correct, and it is what every shipping host does at this layer. Pretending otherwise while `receive-pack` holds the pen is the actual risk.
- The `REF` read-model is fed by git's **`reference-transaction` hook** (git ≥2.28), which fires on every ref transaction — giving the queryable ref state §4.4/§4.8 need without falsely claiming CAS ownership.
- **§4.3's stateless-node argument must be re-justified**, not deleted: correctness now comes from git's own ref locking over the shared filesystem. That makes **P1-10 more important, not less** — it is now the task that validates the actual mechanism, so its DoD should be reworded to test git ref locking under concurrent multi-node push, not a Postgres CAS.
- **Revisit when transport moves in-process** (Phase 3+, §6's gitoxide promotion): once we own the ref write, Postgres-authoritative becomes feasible and the §3.3 original design can return. Record that as the trigger, so this is a staged decision rather than a permanent retreat.
- Rejected alternative: gating pushes via `pre-receive` against a Postgres CAS, then letting git write, then mirroring. Two-phase, can diverge, and buys nothing at single-node scale.

### Finding 2 — `RepoId` = bare slug breaks at P1-4, which is two tasks away

**Evidence.** `RepoId` is a validated slug newtype. Schema is `slug TEXT NOT NULL UNIQUE` — **globally** unique, no `org_id`. `repo_dir()` resolves to a flat `<root>/<slug>.git`.

**Why it matters.** Hierarchical orgs (P1-4) require that two orgs each own a repo named `platform`, and that repos address as `acme/platform/backend`. Neither is expressible. Worse, there are now **two competing identities**: `RepoId` (slug, renameable, in every §3.4 trait signature) and `Repository.id` (UUID, the actual PK). §4.12 wants `repo_id` as the **shard key** — a renameable human string is precisely the wrong choice there.

**DECISION — RECOMMENDED by the review, pending user confirmation (lower stakes than Finding 1's: this corrects an internal identity model rather than rewriting an architectural claim, and §4.12 already implies it by naming `repo_id` the shard key).** Proposal: `RepoId` becomes an **opaque UUID**; a separate `RepoPath` newtype carries the validated human-facing path and is resolved to a `RepoId` at the edge. Uniqueness moves to `(org_id, path)`.
- Reinforcing benefit that makes this clearly right rather than merely defensible: with a UUID identity, **renaming a repo or moving it between orgs becomes a metadata-only operation that never touches the filesystem** — which is exactly why GitLab uses hashed storage paths. That is PFIX-2.
- Cost of delay: fixing this *after* P1-5 wires casbin policies to repo identity is dramatically more expensive. Hence "before P1-2", not "sometime in Phase 1".

### Finding 3 — The event log is not guaranteed complete, but three later tasks assume it is

**Evidence.** The `post-receive` hook is `curl -s` — no `-f`, exit code ignored — fired *after* refs already landed. `hooks::post_receive` returns 500 on publish failure and **nothing consumes that status**. A multi-ref push can publish 1..N-1 events and then fail, with no retry and no record.

**Why it matters.** That is a textbook dual-write with no outbox. P0-T6's own metric was "published **exactly once** per successful push" — what exists is at-most-once. Meanwhile §4.8 and §4.13 both claim their read-models are "rebuildable by replay", and **P1-13 makes audit completeness a build gate**. An audit log with silently missing entries is a compliance defect, not a bug — and it is the one class of defect that cannot be detected after the fact.

**DECISION (implement in PFIX-4):** transactional outbox. The push callback writes `OUTBOX` rows durably in Postgres; a relay drains them to Kafka and marks them sent. Residual honest gap to document, not hide: if Postgres itself is unreachable at callback time the event is still lost — a far narrower window, and reconcilable against the `REF` read-model from PFIX-3.

### Finding 4 — `RepositoryStorage` is not on the git hot path, which threatens P1-8

**Evidence.** `serve_smart_http` takes `repo_root: &Path` and hands it to git as `GIT_PROJECT_ROOT`, letting git resolve `<root>/<path>` itself. It **never calls `repo_dir()`**. So §2 principle 2 ("no component touches `std::fs` directly") holds for our Rust code but not for the actual serving path.

**Why it matters — this is the sharp one for P1-8.** §3.4 shows `ForkAwareRepositoryStorage` as a Rust read-fallback decorator. Git-binary transport will **never consult it**. Build the decorator alone and `git clone` from a fork silently misses objects. Forks must therefore be implemented as real on-disk `objects/info/alternates` — which §4.6 does explicitly bless as "the common case" — with the Rust decorator serving only our own in-process reads.

**Resolution:** PFIX-2 fixes this as a side effect of the hashed layout: once the repo dir is derived from a UUID, the CGI bridge *must* resolve it through `RepositoryStorage` rather than handing git a project root. **Write the alternates-not-decorator constraint into P1-8's DoD** when that task is picked up.

### Silently-closed DoDs (the process failure behind several of the above)

`tasks/phase-0-spike.md`'s re-slice into `P0-0..P0-7` **dropped three `DELIVERY_PLAN.md` tasks without recording that it was doing so**:
- **`P0-T3a`** — bridge gitoxide onto `RepositoryStorage`, ≥1GB / ≥50k-commit repo, bench suite, asserted memory ceiling. Never run; P0-7 tested a one-commit repo. **This is `ARCHITECTURE.md` §9's #1 risk and it has never been measured.** → PFIX-5.
- **`P0-T3c`** — idempotent `update_ref` CAS + ref table. → folded into PFIX-3.
- **`P0-T8`** — REST API **+ OpenAPI contract-tested**. No spec exists anywhere in the repo. → PFIX-6.

`phase-0-context.md` is admirably honest in places (it explicitly says P0-7 was "**not** a full P0-T2 verdict"), but the task table marks everything `DONE`, so the net record reads as "Phase 0 fully delivered". PFIX-0 corrects that. **Process lesson worth carrying forward: when a phase re-slices `P*-Tn` into smaller `P*-n` tasks, any dropped DoD must be explicitly recorded as carried debt in the same commit** — exactly how P0-T1's crate-lint debt *was* correctly carried into P1-1. That one was done right; these three were not.

### Model recommendation per task (`self-ident.md` §"Model selection")

- **PFIX-0** — trivial bookkeeping. **Haiku** is enough; Sonnet fine.
- **PFIX-1, PFIX-2** — fiddly but the decisions are already made above; multi-file mechanical refactor with a real test at the end. **Sonnet.**
- **PFIX-3** — decision is ratified; implementation (hook + read-model table) is **Sonnet**. The `ARCHITECTURE.md` §4.3 re-justification wording is worth an **Opus** read if it feels non-obvious while writing it.
- **PFIX-4** — outbox + relay is a well-known pattern, **Sonnet**; the failure-mode reasoning is already written above.
- **PFIX-5** — building the corpus generator and bench is **Sonnet**; **the verdict is an Opus call** (it feeds §6's decision gate and the §9 #1 risk). Stop at "numbers recorded" and escalate.
- **PFIX-6** — **Sonnet**, small.

### PFIX-0 done; both pending decisions resolved by the user (2026-07-27)

- **PFIX-0 (bookkeeping correction) is `DONE`** — `tasks/phase-0-context.md` and `tasks/phase-0-spike.md` now carry the carried-debt entries; see those files rather than duplicating here.
- **Finding 2's decision (RepoId → opaque UUID + `RepoPath`) is RATIFIED.** Confirmed by the user this session. `PFIX-1`/`PFIX-2` proceed as specified above.
- **Finding 1's decision (ref authority: filesystem authoritative, Postgres `REF` becomes a read-model) is REJECTED/ON HOLD.** The user explicitly declined to ratify this when asked directly — not a deferral, a "no, not yet, keep discussing the design first." **`PFIX-3` stays `BLOCKED`** in the task table; `ARCHITECTURE.md`'s §3.3/§4.3/§4.12 ref-CAS claim is **not** being edited this phase. Do not re-attempt PFIX-3 without a fresh, explicit ratification from the user — this isn't a "try again later assuming it'll be fine" situation. `PFIX-4` (transactional outbox) is unaffected — it depends only on PFIX-1 (UUID `repo_id` as the outbox's lead key), not on PFIX-3's ref-authority question, so it proceeds on schedule.

### PFIX-1 implemented and verified end-to-end (status: DONE)

- **2026-07-27.** `RepoId` (`crates/common/src/ids.rs`) is now `#[derive(Copy)]` wrapping a `uuid::Uuid`, with `new(Uuid)`, `generate()` (mints a fresh id), `as_uuid()`, `Display`. New `RepoPath` carries the old slug's exact validation (non-empty `[A-Za-z0-9_-]` segments) but is `/`-joined, so multi-segment org paths (`acme/platform/backend`) are already expressible even though nothing resolves them per-org yet.
- **Schema:** `db/changelogs/0002-repoid-uuid-and-org-scoping.sql` renames `repository.slug` → `path`, adds nullable `org_id UUID`, and replaces the single `UNIQUE(slug)` with two indexes: `UNIQUE(org_id, path) WHERE org_id IS NOT NULL` and `UNIQUE(path) WHERE org_id IS NULL` — so today's org-less repos keep exactly the old global-uniqueness behavior, and per-org scoping activates automatically the moment P1-4 starts writing `org_id`. Verified both halves with a real test (`same_path_is_unique_per_org_not_globally`): two different orgs share a path fine; the same org twice on that path is rejected; two NULL-org repos on the same path are still rejected.
- **Liquibase gotcha, worth recording:** raw-formatted-SQL changelogs can't be multi-file — `--changelog-file` takes exactly one file, and there's no native "run these `.sql` files in order" for that format. Added `db/changelogs/changelog-master.xml`, a thin root that `<include>`s each `.sql` changelog in filename order, and repointed `scripts/migrate.sh` at it. `crates/test-support`'s migration runner needed **no change** — it already globs `db/changelogs/*.sql` directly (ignores the new XML file by extension) and applies them in filename order, so it and Liquibase now genuinely run the same two files, just via different mechanisms, exactly as the module doc already claimed.
- **A real, latent bug fixed as a side effect, not a regression introduced:** `MetadataRepository::get_repository` was named for a PK lookup but queried `WHERE slug = $1` — the Explore-agent report that fed this phase's plan caught it. Now genuinely `WHERE id = $1`; the new `resolve_path` method covers the human-facing lookup direction that `get_repository` used to (incorrectly) serve.
- **Wire contract change, deliberate and scoped:** `POST /repos`'s request body is now `{ "path": string, "org_id": uuid | null }` (was `{ "slug": string }`); response gains nothing structurally but `id` is now the same `RepoId` used internally end-to-end, closing Finding 2's "two competing identities" gap. `org_id` is accepted and stored but not validated against anything — no `organization` table exists before P1-4, so `None` today still means "the one global path space," unchanged from pre-PFIX-1 behavior.
- **Test fallout, expected and scoped correctly:** every test that built a `RepoId` from a literal string (`git_binary.rs`, `storage/src/lib.rs`, `metadata/src/lib.rs`, `main.rs`) now calls `RepoId::generate()`/derives the expected on-disk dir name from the generated id's `Display`, rather than asserting a fixed slug-shaped path. One test (`create_repo_via_api_then_clone_by_its_disk_path`, formerly `..._by_slug`) now clones by the disk path the API actually returns rather than by the human `path` field — **this is expected, not a workaround**: post-PFIX-1, the human path and the on-disk directory name are no longer the same string, and the git-HTTP route doesn't yet resolve one to the other (that gap is exactly what PFIX-2 exists to close). Full `cargo test --workspace` green (all Phase-0/P1-0/P1-1 tests pass unchanged in behavior, updated only where the API shape itself changed), `cargo run -p xtask -- lint-deps` clean.
- **Left deliberately untouched, for PFIX-2:** the `post-receive` hook's `X-Repo-Slug` header and the `RepositoryUpdated.repo` field still carry whatever the on-disk dir's basename is (now a UUID string, mechanically, since `basename "$(pwd)" .git` doesn't care what the name means) — renaming that header/field to `X-Repo-Id` and making the contract change explicit is PFIX-2's job, not PFIX-1's; a test (`git_push_publishes_repository_updated_event`) now asserts against `repo_id.to_string()` directly rather than a hardcoded literal, so it won't need touching again when PFIX-2 makes the rename explicit.

### PFIX-2 implemented and verified end-to-end (status: DONE)

- **2026-07-27.** `LocalFilesystemRepositoryStorage::repo_dir` now returns a two-level hashed fanout, `<root>/<aa>/<bb>/<id>.git`, where `<aa>`/`<bb>` are the `RepoId` UUID's first two hex byte-pairs (`crates/storage/src/lib.rs`). `git init --bare` (called from `GitBinaryBackend::create_repo`) creates the missing intermediate directories itself — no explicit `create_dir_all` needed, confirmed by the real test, not assumed.
- **The git-HTTP hot path now actually resolves through `RepositoryStorage`, closing Finding 4.** `apps/server/src/git_http.rs::handler` splits the wildcard URL on the first `.git/` into `(RepoPath, remainder)`, resolves the path to a `RepoId` via `MetadataRepository::resolve_path` (404 if unresolvable — a real "repo doesn't exist," not malformed input), then gets the on-disk directory via `RepositoryStorage::repo_dir`. `crates/git/src/smart_http.rs::serve_smart_http` no longer takes a flat `GIT_PROJECT_ROOT` + raw path; it takes the **already-resolved repo directory** and derives `GIT_PROJECT_ROOT`/`PATH_INFO` from `repo_dir.parent()`/`repo_dir.file_name()` — this is exactly `git http-backend`'s own project-name-then-suffix resolution rule, just pointed at the resolved directory instead of a flat root guess. Verified against the real `git http-backend` binary, not assumed to work from reading its docs.
- **A real, load-bearing bug found and fixed while wiring this up, not a hypothetical one:** `MetadataRepository::create_repository`'s `INSERT` never bound the caller-generated `RepoId` — the `id` column's `DEFAULT gen_random_uuid()` (from the original P0-4 migration) silently minted its **own, independent** UUID every time. So the metadata row's `id` and the actual on-disk bare-repo directory (created from the `RepoId` generated in `repos.rs`/`create_test_repo`) were two different UUIDs that happened to both look valid — `POST /repos` "succeeded," the row existed, but cloning by the returned path 404'd because `resolve_path` pointed at a directory that was never created. Caught by the very first real end-to-end clone test against this new code path (`create_repo_via_api_then_clone_by_its_path`), not by inspection — the fix: `create_repository` now takes `id: RepoId` as an explicit first parameter and binds it into the `INSERT` (`INSERT INTO repository (id, org_id, path, disk_path) VALUES (...)`), so the row's PK is always the same value that determined the disk path. **Lesson worth carrying forward: a DB column default that mints an identity (`gen_random_uuid()`, `SERIAL`, etc.) is a trap the moment any other part of the system needs to have generated that same identity first** — bind explicitly whenever the ID has to agree with something outside the row itself.
- **Hook/event wire-contract rename, deliberate and scoped:** `X-Repo-Slug` → `X-Repo-Id` (the `post-receive` hook script in `git_binary.rs`, and the receiving side in `hooks.rs`) — the bare-repo dir's basename (what `basename "$(pwd)" .git` yields) has been a UUID since PFIX-1; PFIX-2 is where the header name was actually corrected to say what it carries. `RepositoryUpdated.repo` continues to carry that same UUID string — no change to `events.rs`'s wire shape, just accuracy in what feeds it.
- **`AppState.repo_root` field removed** — it existed only so `git_http.rs` could hand a raw root to `serve_smart_http`; now that the handler resolves a specific directory via `RepositoryStorage` before ever calling in, nothing reads the field. Caught by the compiler's own dead-code warning after the rewire, not left in "just in case."
- **Test fallout, larger than PFIX-1's and worth naming explicitly:** every test that clones/pushes over the real HTTP route now needs the repo actually registered in Postgres — pre-PFIX-2, several tests (`git_clone_over_smart_http_succeeds`, `git_push_over_smart_http_is_visible_to_a_fresh_clone`, `git_push_publishes_repository_updated_event`, `git_http_route_requires_a_valid_keycloak_jwt`) deliberately used a lazy/never-connected DB pool because the flat `GIT_PROJECT_ROOT` convention let `git http-backend` resolve repos without any metadata involved at all. That isolation is gone by design — the whole point of Finding 4 was that `RepositoryStorage`/metadata needed to be on this path — so all four now use `test_support::ephemeral_db_pool()` and a new shared `create_test_repo(state, path)` helper (mirrors what `repos::create_repo` does: real `GitBackend::create_repo` + real `MetadataRepository::create_repository`, both keyed by the same generated `RepoId`) instead of a bare `git init --bare <flat-name>` fixture. Not a workaround — this is the tests catching up to a real architectural tightening.
- **`create_repo_via_api_then_clone_by_its_path`** (renamed from PFIX-1's stopgap `..._by_its_disk_path`) now clones by the human `path` again, the way the original pre-PFIX-1 test did — this is the actual proof that PFIX-2 closed the gap PFIX-1 opened (cloning by disk name was never the intended end state, just an honestly-labeled interim fact).
- Full `cargo test --workspace` green (all Phase-0/P1-0/P1-1/PFIX-1 tests pass), `cargo run -p xtask -- lint-deps` clean, migration re-verified against the real dev Postgres.

### Explicitly NOT in scope for this phase

Not defects, not deferred-by-accident — leave them alone here: `BlobStore` (P1-9), claims→identity mapping (P1-2), casbin/authorization (P1-5), the `auth → metadata` and `server → secrets` edges (P1-5 / P1-11), and the `.github/workflows/ci.yml` caveat that it has never been validated against a real GitHub Actions runner (correct it from real CI results the first time it runs, per its own header comment).
