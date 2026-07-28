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

### PFIX-4 implemented and verified end-to-end (status: DONE)

- **2026-07-27.** New `outbox` table (`db/changelogs/0003-outbox.sql`): `id UUID PK`, `repo_id UUID`, `ref_name`/`old_oid`/`new_oid TEXT`, `created_at`, `sent_at NULL`, plus a partial index on unsent rows (`WHERE sent_at IS NULL`) so the relay's hot query stays cheap regardless of how many sent rows accumulate.
- **`hooks::post_receive` no longer touches Kafka at all.** It parses the push's ref-update lines and calls `outbox::record_push`, which writes every line's row inside a **single Postgres transaction** — either the whole push's ref updates land, or none do (the all-or-records-all requirement). The handler returns as soon as that transaction commits.
- **A separate relay (`outbox::spawn_relay`) delivers to Kafka**, polling every 500ms (`main.rs`), independent of any HTTP request — a Redpanda outage now delays delivery instead of losing it. `outbox::drain_once` is the actual drain logic: selects unsent rows oldest-first, publishes each, marks `sent_at` on success, and — this is the honest residual gap, not hidden — **leaves a row unsent if its publish fails**, retried on the next tick. This makes delivery **at-least-once**, not exactly-once: a crash between a successful publish and the `UPDATE ... SET sent_at` can double-publish. Matches the task file's own DoD wording exactly ("never a silent partial", not "exactly once end-to-end").
- **`X-Repo-Id` (renamed from `X-Repo-Slug` in PFIX-2) is now parsed into a real `Uuid`** at the `hooks.rs` boundary — a malformed header is a 400, not silently propagated as a string into the event.
- **`AppState` gained a raw `db_pool: sqlx::PgPool`** alongside `metadata: Arc<dyn MetadataRepository>` — the outbox needs a single transaction spanning several `INSERT`s, a shape the per-call `MetadataRepository` trait methods don't (and per its own repo-metadata focus, shouldn't) expose. Decided to keep outbox logic in `apps/server` (a new `outbox.rs` module) rather than extend the `metadata` crate — it's push-callback-specific relay/delivery plumbing, not repository metadata, and `apps/server` already depended on `sqlx` directly for pool construction.
- **A real, non-hypothetical test-design gotcha, worth carrying forward: tests that drain the outbox against the real Kafka broker can race each other.** `test_support::ephemeral_db_pool()` memoizes one database **per test binary**, not per test, so every test in `apps/server`'s binary shares the same `outbox` table — and `drain_once` is intentionally *global* (the real relay must drain every repo's rows, not filter to one). Under `cargo test`'s default concurrent execution, one test's drain call can scoop up and successfully send *another* concurrently-running test's row before that second test gets to exercise its own "not yet sent" assertion — caught by real, reproducible flakiness (a `still_unsent == 1` assertion observing `0`), not predicted in advance. Fixed two ways: (1) test assertions check the specific row's/event's own state (`WHERE repo_id = $1`, and a Kafka-receive loop that skips messages not matching the test's own `repo_id`) rather than trusting `drain_once`'s raw global return count; (2) the two tests that actually call `drain_once` against the real broker (`git_push_publishes_repository_updated_event`, `outbox_survives_the_broker_being_unreachable_at_write_time`) share a `static tokio::sync::Mutex<()>` guard so they never run concurrently with each other — no new crate (`serial_test` et al.) needed for one gotcha, `tokio::sync::Mutex::const_new` is already available via the existing `tokio` dependency.
- **The task file's named DoD test — stop Redpanda, push, start Redpanda, confirm exactly-once delivery — is simulated, not literally run**, in `outbox_survives_the_broker_being_unreachable_at_write_time`: a producer pointed at a closed local port (`127.0.0.1:1`) stands in for "Redpanda is down" (the row must stay unsent, not be lost), then a real producer against the real dev broker stands in for "Redpanda is back" (the same row now delivers). This exercises the exact mechanism the real scenario depends on (decoupled write vs. publish) without needing container control this session doesn't have. **Open item for the user:** run the literal version directly if the stronger proof matters — `podman compose stop redpanda`, push, confirm the `outbox` row stays `sent_at IS NULL`, `podman compose start redpanda`, confirm the relay (or a manual `drain_once`) delivers it.
- Full `cargo test --workspace` green, run three times in a row specifically to rule out the concurrency class of flakiness just described (all three clean). `cargo run -p xtask -- lint-deps` clean. Migration re-verified against the real dev Postgres.
- **Deliberately not touched:** `MetadataRepository::cas_update_ref`'s `NotImplemented` message — the task table's PFIX-3 line item, not PFIX-4's, and PFIX-3 is on hold (see above).

### PFIX-6 implemented and verified end-to-end (status: DONE)

- **2026-07-27.** New `apps/server/openapi.yaml` — a hand-authored OpenAPI 3.0 document covering the three real routes (`build_app`'s actual route table): `GET /healthz`, `POST /repos`, and `/{path}` (GET+POST, the git Smart HTTP surface). Deliberately **not** using `utoipa`'s attribute-macro approach — it would have meant annotating every handler signature for three endpoints' worth of value; a small static file plus a contract test that actually drives the real app is less new machinery for this size of surface, and still gets "drift fails the build."
- **The git Smart HTTP route is documented as an opaque `application/octet-stream` passthrough**, not modeled field-by-field — git's own wire protocol is the actual contract there (`crates/git::smart_http`'s own doc already says as much), and OpenAPI is the wrong tool for that surface. Only status codes (200/401/404) are asserted against it.
- **Contract test lives inline in `apps/server/src/main.rs`'s existing `mod tests`**, as a nested `mod openapi_contract`, rather than a separate `tests/` integration-test file — `apps/server` is a binary-only crate (no `lib` target), so an external `tests/*.rs` file can't reach `build_app`/`build_state`/the existing test helpers (`test_state_lazy_db`, `real_test_jwt_verifier`, etc.) without duplicating them; nesting inside the existing test module reuses all of that for free.
- **Four tests, each driving the real app** (`tower::ServiceExt::oneshot`, no mocking): (1) the spec parses as valid OpenAPI 3.0 (`openapiv3`/`serde_yaml`, two new dev-dependencies) and declares all three real paths; (2) `GET /healthz` returns 200 and the spec declares 200; (3) `POST /repos` — both the 201 success path (asserting the real JSON response has every property `RepoResponse`'s schema marks `required`) and the 400 validation-failure path, each checked against the spec's declared status codes; (4) the git route's 401 (unauthenticated) matches the spec for both GET and POST.
- **Verified the test actually catches drift, not just that it passes today:** temporarily renamed the spec's `201` response key to `299` and reran — the `create_repo_responses_match_the_spec` test failed with a clear message (`"spec doesn't declare 201 for POST /repos"`), then reverted. This is the actual point of a contract test (spec and code provably cannot silently diverge), demonstrated rather than assumed.
- Full `cargo test --workspace` green (server binary now 16 tests, up from 12), `cargo run -p xtask -- lint-deps` clean.

### PFIX-5 implemented and measured (status: TESTED, deliberately not DONE — verdict pending, see below)

- **2026-07-27.** This is `ARCHITECTURE.md` §9's **#1-ranked risk**, measured for the first time in the project's history. P0-7's gitoxide spike explicitly scoped itself to a small test repo; this is the large-repo pass that spike said was still needed.

**Corpus generator** (`scripts/bench/generate_corpus.py` + `generate_corpus.sh`): synthetic, not a downloaded real-world repo — reproducible without a network dependency, and its shape (commit count, blob size, file layout) is a parameter, not whatever a scraped mirror happens to be today. Deterministic (fixed PRNG seed `20260727`): the same invocation always produces byte-identical history. Emits a `git fast-import` stream rather than issuing 50,000 individual `git commit` invocations — the latter would cost tens of minutes of process-spawn overhead alone; `fast-import` built the whole corpus (stream generation + import) in well under a minute.

- **Corpus built:** 50,000 commits (meets the ≥50,000 DoD), linear history on `main`, 400 distinct file paths across 5 directories (`src/lib/pkg/internal/vendor`), ~30KiB of new pseudo-random content per commit. **On-disk pack: 1.45 GiB** (meets the ≥1GB DoD). Verified with `git fsck --full` — clean, 0 errors, ~5.6s to check.

**Bench** (`apps/xtask/src/bench_storage.rs`, run via `cargo run -p xtask --release -- bench-storage --corpus bench-data/corpus.git`): compares `gix` (in-process) against the real `git` binary (subprocess) on three read shapes `RepositoryStorage`/`GitBackend` actually need — full ref listing, a full graph walk from HEAD (50,000 commits), and a tree diff between two commits ~1000 apart. Peak RSS sampled every 5ms (own process for `gix`, polled `/proc/<pid>/status` for the `git` subprocess) for the duration of each operation.

**Numbers** (warm-cache steady state, release build, 3 runs, consistent within noise):

| operation | engine | wall (ms) | peak RSS (MiB) | result |
|---|---|---|---|---|
| ref listing | gix | ~0 | ~4.6–4.9 | 1 ref |
| ref listing | git | ~0–1 | ~0.4–0.7 | ok |
| graph walk, 50k commits from HEAD | gix | ~185–193 | ~1449–1494 | 50000 commits |
| graph walk (`rev-list HEAD`) | git | ~199–207 | ~1454–1494 | ok |
| tree diff, commits ~1000 apart | gix | ~3 | ~6.1 | 805 changed entries |
| tree diff (`git diff --stat`) | git | ~6 | ~0.6 | ok |

**First invocation after generation (cooler cache, single sample, not repeated — recorded because it differs meaningfully from steady state):** graph walk — gix 519ms, git 200ms; RSS already near steady-state (~1488/1454 MiB) even on this first run. No sudo in this sandbox to actually drop the OS page cache for a genuinely cold run; this is the closest available proxy.

**A real methodology bug caught and fixed while building this, not a hypothetical one:** the first working version of this bench asserted a single flat "gix RSS must stay under 300 MiB" ceiling for every operation — and it correctly *failed* on the graph walk, with gix showing ~1.49 GiB RSS. Investigating rather than just raising the ceiling to make it pass: the **real `git` binary's own RSS for the identical `rev-list HEAD` walk was ~1.45 GiB too** — both engines mmap the same 1.45 GiB packfile, and a full-history walk touches nearly every object in it, so the OS pages nearly the whole pack in as *resident, shared, evictable* memory regardless of which engine asked for it. **`VmRSS` does not distinguish "resident because it's mmap'd and touched" from "owned heap, copied out of the pack" — the actual thing §4.9/§9 care about.** A flat absolute ceiling is the wrong check for an operation whose whole point is touching most of the repo. Fixed by using two different checks depending on what the operation should actually need:
  - **Ref listing and the tree diff** (neither needs to touch most of the pack): absolute ceiling, 100 MiB — both stay in single-digit MiB, genuinely low, confirming no full-object-into-memory anti-pattern for these shapes.
  - **The full graph walk** (legitimately touches ~everything): a *relative* check instead — `gix`'s peak RSS against `git`'s own peak RSS for the identical walk, ceiling 1.5x. Measured ratio: **0.97x–1.02x** — gix is not materializing meaningfully more memory than the real git binary does for the same operation, which is the actual question worth asking here.
  - **Lesson worth carrying forward:** when benchmarking anything that mmaps a large file, RSS alone conflates "shared, evictable, OS-paged-in" with "owned, heap-allocated, duplicated out of source data." A same-shape comparison against a known-correct reference (here, the real git binary) is a more honest signal than an absolute number picked in advance.

**Other findings, recorded without editorializing about what they mean for §6:**
- **`open_pack`/`read_object_range`/`write_object`/`list_objects` on `RepositoryStorage`** weren't exercised by this bench (the `gix::open` + traversal APIs used here don't route through those methods directly — they're gitoxide's own pack access, not our trait) — worth noting as a real bridging-cleanliness question the numbers above don't answer, since the actual `RepositoryStorage` trait surface wasn't driven end-to-end here, only `gix` used standalone against the corpus directory.
- Tree diff: gix (in-process, no subprocess spawn) is consistently faster than shelling to `git diff --stat` for the same two commits (3ms vs 6ms) — expected, not surprising, but now measured rather than assumed.
- Graph walk wall time: git's own binary and gix converge to comparable wall-clock time at steady state (within ~10% of each other, well inside run-to-run noise); the first-invocation gix number (519ms) was meaningfully slower than git's own first-invocation number (200ms) — whether that gap is warm-up cost specific to gix's object/pack indexing or something else wasn't isolated further here.

**Verdict — deliberately not rendered here.** Per the task file's own instruction, interpreting these numbers against `ARCHITECTURE.md` §6's git-engine decision gate (how much of the launch-time `git`-binary transport gitoxide is ready to take over, and on what timeline) is an Opus call, not a Sonnet one. `PFIX-5` is marked `TESTED`, not `DONE` — flip it to `DONE` once that verdict lands and is recorded here or in `ARCHITECTURE.md` §6 directly, whichever the reviewing session judges is the right home for it.

**Reproducing this:** `./scripts/bench/generate_corpus.sh` (defaults: 50,000 commits, 400 files, 30KiB/commit, seed 20260727 — override via `--commits`/`--files`/`--blob-kb`/`--seed`), then `cargo run -p xtask --release -- bench-storage --corpus bench-data/corpus.git`. `bench-data/` is gitignored (≈1.5 GiB, never committed) — the generator, not the corpus itself, is what's committed for reproducibility.

### PFIX-5 VERDICT (Opus 5 session, 2026-07-27) — §6 decision gate: **outcome (1), conditionally**; §9 risk #1 **stays open**

Rendering the verdict the entry above deliberately deferred. I re-derived it from the code and the corpus rather than from the recorded numbers alone — which changed the answer's foundation, see the first point.

#### The metric was fixable, and fixing it changed the strength of the result

The entry above says "`VmRSS` does not distinguish 'resident because it's mmap'd and touched' from 'owned heap, copied out of the pack'." That is true of `VmRSS` **but the kernel exposes exactly that split one line below the field the bench was already parsing** — `/proc/<pid>/status` carries `RssAnon:` (heap/stack) and `RssFile:` (file-backed) alongside `VmRSS:`. `RssAnon` *is* §4.9's "never load the whole object into owned `Bytes`," measured directly. I extended `bench_storage.rs` to sample it (~30 lines) and re-ran, 3 runs:

| operation | engine | wall (ms) | total RSS (MiB) | **owned heap / `RssAnon` (MiB)** |
|---|---|---|---|---|
| ref listing | gix | ~0 | ~4.5–4.7 | **0.4** |
| ref listing | git | ~1 | ~0.2–0.5 | ~0.0 |
| graph walk, 50k commits | gix | ~199–206 | ~1452–1492 | **1.9** |
| graph walk (`rev-list HEAD`) | git | ~222–229 | ~1456–1502 | ~9.6–9.8 |
| tree diff, ~1000 commits apart | gix | ~3–4 | ~6.0–6.1 | **0.6** |
| tree diff (`git diff --stat`) | git | ~5–6 | ~0.4–0.6 | ~0.0 |

**gix walks 50,000 commits across a 1.45 GiB pack on 1.9 MiB of owned heap — and uses ~5x *less* owned memory than the `git` binary does for the identical walk (1.9 vs 9.6 MiB).** Stable to 0.1 MiB across runs. The ~1.49 GiB was file-backed mmap pages throughout, exactly as the previous session reasoned — but that reasoning was an inference from a ratio; this is the direct measurement, and it is a much stronger result than "not worse than git." The gate now checks `RssAnon` (256 MiB ceiling, ~135x headroom over the measured 1.9 MiB); total RSS is still printed, explicitly labelled not-gated, for context.

**Process lesson, sharper than the one already recorded:** the earlier entry's lesson ("compare against a known-correct reference instead of an absolute number") is good advice and I've kept it. But the *first* move when a metric can't distinguish the thing you care about should be to check whether a metric that can is already available — here it was, in the same file, one line away. Reaching for a comparative proxy is the right fallback, not the right first step.

#### The verdict

**Outcome (1) — "gitoxide plumbing bridges onto `RepositoryStorage` cleanly → adopt it for all read-shaped operations immediately" — is the supported answer, with one scope boundary recorded below.** Ratified as the §6 gate outcome; `ARCHITECTURE.md` §6 and §9 updated accordingly.

- **Outcome (3) is affirmatively ruled out.** Nothing in the data hints that gix can't serve reads at this scale. No escalation, no foundational finding. This was the outcome that could have cost the program real time; it's off the table.
- **Outcome (2) (server transport ready early) has _zero_ evidence either way — nothing about transport was measured.** Recorded explicitly so no later session reads "PFIX-5 passed" as transport clearance. The `git` binary remains the transport engine; §6's transport decision is untouched by this bench.

**What is now genuinely proven:** on a 50k-commit / 1.45 GiB repo, for ref reads, full-history commit-graph traversal, and tree diffing, `gix` is at wall-clock parity-or-better with the `git` binary and streams through mmap'd packs without materializing owned copies. That is §6's predicted "expected case," now measured instead of assumed, on the metric that actually tests the claim.

#### The scope boundary — why this is "conditionally" and not a clean close

**The bench measured `gix`, not the bridge.** Every operation called `gix::open(corpus)` — gitoxide's own filesystem access — and no `RepositoryStorage` trait method (`open_pack`/`read_object_range`/`write_object`/`list_objects`) was invoked. The previous entry flagged this honestly; I'm upgrading it from a footnote to the reason the gate doesn't close outright, because outcome (1)'s wording is literally *"bridges onto `RepositoryStorage`"* and §9 risk #1(a) is literally *"bridging gitoxide's object database onto the `RepositoryStorage` trait cleanly."*

This is not pedantry, and the reason is specific: **`read_object_range` returns owned `Bytes`.** Routing gix's object database through that signature is precisely the shape that could reintroduce the owned-copy cost §4.9 warns about — the 1.9 MiB figure is gix *bypassing* our trait and is not evidence the bridge would preserve it. The one number that matters most here is the one the bench structurally could not produce.

**Corpus limits that bound the claim** (verified against the pack itself with `git verify-pack -v`, not assumed):
- **Zero blob deltas.** All 50,000 blobs are stored as full objects, because the generator emits `rng.randbytes()` — incompressible and undeltifiable. The pack *does* carry 98,033 **tree** deltas spread evenly across depths 1–50 (hitting git's `pack.depth=50` default), so delta *traversal* is genuinely exercised — but only over 32–42-byte trees. The expensive half of §4.9's "delta resolution" row — reconstructing real file content through a long chain — is structurally impossible in this corpus. Worth fixing in the generator (compressible/derived content instead of random bytes) before this bench is trusted for delta-heavy conclusions.
- **1 ref.** The "ref listing" row lists a single ref; it is not a ref-listing benchmark. §4.4/§4.8 want ref queries against thousands of branches/tags.
- **400 files, linear history, no merges.** Real monorepos are 10k–100k+ paths with merge commits. **`merge-base` — named in §4.9's own hot-path diagram — was not measured at all**, and can't be on a merge-free history.
- **Clone/fetch pack generation was not measured for either engine** — that is the *first* row of §4.9's hot-path diagram ("thousands of small random object reads") and the highest-volume real workload. It stays unmeasured.

#### §9 risk #1 does **not** close

Its two named sub-risks are **(a)** the storage bridge and **(b)** shared-filesystem (CephFS/NFS) behaviour under concurrent multi-node access. This bench addressed **neither**. What it addressed is a *necessary precondition* to (a): that gix itself is fast and memory-clean at scale. That's real progress worth banking — the risk is smaller and better-characterised than it was — but "the §9 #1 risk has measured numbers" (Phase FIX's exit criterion) is now satisfied in the sense of *evidence produced*, not in the sense of *risk retired*. §9 updated to say exactly which half is measured and which half is open, so no later session mistakes one for the other.

#### Recommendation flagged for user ratification — **not** enacted (`self-ident.md` guardrails)

Working through the bridge question surfaced something that goes beyond the gate I was asked to decide, so I'm proposing it rather than writing it into the compass:

**§4.9's "bridge gitoxide's object database onto `RepositoryStorage`" may be over-specified, and worth narrowing before anyone builds it.** The argument:
- The *valuable* half of the bridge — resolving a `RepoId` to its on-disk directory so nothing bypasses the storage abstraction — **is already done and on the hot path as of PFIX-2**. That was Finding 4, and it's closed.
- The *expensive* half — reimplementing gix's odb over `open_pack`/`read_object_range` — buys the `ForkAwareRepositoryStorage` read-fallback decorator and a swap point for a non-POSIX backend. But **Finding 4 already established that git-binary transport will never consult a Rust decorator**, which is why forks must be real on-disk `objects/info/alternates` (§4.6 blesses this as "the common case"). gix reads `alternates` natively — it's git's own mechanism. So the decorator's main use case is served without the bridge.
- Shared-FS (CephFS/NFS) behaviour is a property of the *mount*, not of our trait — gix's mmap either works there or doesn't, and wrapping it changes nothing about that.
- Against that, the bridge's cost is real and its `Bytes`-returning signature is a live risk to the exact property just measured good.

If that reasoning holds, the honest move is to narrow §4.9's bridge language to path-resolution (done) plus our own in-process object reads, and drop "reimplement gix's odb over the trait" as a goal — which would also collapse most of §9 risk #1(a). **This is a change to architecture direction, so it's the user's call, not mine.** Left unrecorded in `ARCHITECTURE.md` pending an explicit decision — same handling as Findings 1 and 2.

#### Follow-up work this verdict implies (none blocking; not scheduled here)

1. **Corpus realism** — compressible/derived blob content so blob delta chains exist; merge commits so `merge-base` is measurable; thousands of refs so ref listing means something. Cheap generator changes, high value for any future perf claim.
2. **Measure clone/fetch pack generation** — §4.9's hottest path, currently unmeasured for either engine.
3. **The bridge question (a)** — only becomes load-bearing at P1-8 (fork alternates) and P1-10 (shared FS); fold the question into those DoDs rather than carrying it as a free-floating risk. Contingent on the ratification above.
4. **Shared-FS behaviour (b)** — P1-10, unchanged and correctly out of scope here.

`PFIX-5` → `DONE`.

### Finding 1 RATIFIED (2026-07-28) — вариант A; и опровержение части первого review

**Решение пользователя: A сейчас, B — спроектированный fallback, привязанный к результату P1-10.** `PFIX-3` разблокирован.

**Сначала — я опроверг часть собственного review от 2026-07-27.** Тот review утверждал: (i) Postgres-авторитетность refs требует отказа от git-бинарника как транспорта, и (ii) вариант с гейтом отвергнут как «two-phase, can diverge, and buys nothing at single-node scale». Оба утверждения неточны, и это проверено экспериментально (одноразовый bare-репозиторий, реальный `git push`, не по документации):

1. Хук **`reference-transaction` реально срабатывает при push через `receive-pack`**, в фазах `preparing` → `prepared` → `committed`, получая `<old> <new> <ref>` на stdin.
2. **Ненулевой выход в фазе `prepared` отменяет ref-транзакцию.** Проверено: хук с `exit 1` → `fatal: in 'prepared' phase, update aborted by the reference-transaction hook`, bare-репо осталось на старом коммите. Значит **Postgres может быть настоящим арбитром CAS, не отказываясь от §6** — утверждение (i) неверно, и речь идёт не о `pre-receive` (грубый, отдельная транзакция), а о точке, где ref-лок уже взят git'ом.
3. **Каждая фаза хука — отдельный процесс** (проверено по pid: 1324780/781/782 при общем ppid). Это решающее ограничение для B: **держать открытую транзакцию Postgres между `prepared` и `committed` из хука невозможно**, а долгоживущая сессия ради этого прямо конфликтует с PgBouncer в transaction-mode, который §4.3 выбрал сознательно. Поэтому B вынужден коммитить CAS в `prepared` и компенсировать в `aborted` — то есть **узкое окно рассинхрона и обязательная сверка остаются и в B**.

**Почему всё же A, а не B** (при том, что B теперь технически доступен):
- B страхует от ненадёжности файловых ref-локов на общей ФС — но **неизвестно, нужна ли эта страховка**. Цель по §4.9 — CephFS, а не NFS; плохая репутация `O_EXCL` построена на NFS. Это измеряет P1-10. Платить доступностью за страховку от, возможно, несуществующего риска — ровно «разработка под гипотетику», от которой предостерегает §2 принципов.
- Цена B конкретна: **Postgres на горячем пути каждого push** — БД недоступна, значит все push отклонены. Сейчас push переживает падение Postgres; PFIX-4 специально дал этот запас для событий, B его снимает.
- **Сверка нужна в обоих вариантах** (см. пункт 3), а read-model из A — именно то, что B переиспользует. **A → B это доработка, а не переделка**, дорога не закрывается.
- PFIX-5 играет туда же: gitoxide отлично читает, но transport не измерялся вообще — путь «свой `receive-pack`» (Postgres-авторитетность без хуков) не приблизился.

**Что взамен Postgres-CAS — вопрос пользователя, и это содержание переобоснования §4.3.** Отказываясь от Postgres-CAS, мы **не отказываемся от синхронизации** — мы признаём, что её уже выполняет git, и перестаём утверждать, что выполняем её мы:
- git пишет ref через `<ref>.lock`, создаваемый с `O_CREAT|O_EXCL`, затем `rename()` на место. `O_EXCL`-создание — атомарное взаимное исключение; `rename()` внутри одной ФС — атомарная подмена.
- Ожидаемое старое значение проверяется внутри самой ref-транзакции, `receive-pack` отклоняет non-fast-forward. **CAS не исчезает — он реализован git'ом поверх ФС, а не нами поверх Postgres.**
- Две ноды в один ref одновременно: первая берёт `.lock`, вторая получает `cannot lock ref` → push отклонён. Клиент видит то же, что при обычном конфликте — не новый режим отказа.
- **Условие корректности сместилось:** требуется атомарность `O_EXCL` + `rename()` **на общей ФС**. Локальная ФС и CephFS — да; NFS исторически проблемно. Отсюда: **P1-10 становится важнее, а не менее важным**, и B привязан именно к его результату.

**Триггер пересмотра (staged decision, не постоянное отступление):** вернуться к Postgres-авторитетности, когда (а) P1-10 покажет ненадёжность ref-локов на целевой ФС → включаем B, либо (б) транспорт переедет в процесс (Phase 3+, §6's gitoxide promotion) → возвращается исходный замысел §3.3 без хуков вообще.

### Finding 1 — РЕШЕНИЕ ПЕРЕСМОТРЕНО В ТОТ ЖЕ ДЕНЬ (2026-07-28): A + C, вариант B отвергнут

**Запись выше (ратификация A + B-как-fallback) устарела через час после написания.** Пользователь надавил на слабое место — «требования к ФС избыточны и ненадёжны, а если хранилище S3 или NFS, эксклюзивности нет вообще» — и был прав. Оставляю предыдущую запись как есть (лог append-only), но действующее решение — это.

**Моя ошибка: я предложил ложную дихотомию.** A и B — два способа арбитрировать *конкурентных писателей*. Индустрия решает задачу иначе: **устраняя конкурентных писателей**. Проверка того, как это сделано у других, показала, что ни один лидер не полагается на атомарность `O_EXCL` поверх сетевой ФС:

- **GitHub (DGit/Spokes):** shared FS не используется вовсе. Три реплики репозитория на **локальных** дисках, поверх — слой маршрутизации и репликации. Арбитраж вынесен в приложение.
- **GitLab (Gitaly / Gitaly Cluster):** Gitaly-узел *владеет* репозиторием на локальном диске — единственный писатель. Praefect держит метаданные в Postgres и выбирает primary на репозиторий.
- **Bitbucket DC:** shared NFS + БД — то есть примерно вариант A, и именно поэтому у них жёстко документированные требования к NFS; это их известная эксплуатационная боль, а не образец.
- **Gitea/Forgejo:** однонодовая по дизайну, настоящего HA для git-данных нет; для «кластера» рекомендуют NFS с теми же оговорками. Проблему по сути не решают.

**Вариант C, который и принят: один писатель на репозиторий, через lease в Postgres.** Нода, принявшая push, берёт lease на `repo_id`; вторая нода с push в тот же репозиторий ждёт или получает retry. Конкурентных писателей не возникает по построению.
- **Примитив уже есть в документе:** §4.3 описывает `pg_try_advisory_xact_lock(hash(repo_id))` + `JOB_LEASE` для gc/repack — тот же механизм, применённый к push. §9 уже называл «repo-affinity-to-node» известным оценённым отступлением.
- **Требования к ФС резко слабеют** — и это главный выигрыш. Атомарный кросс-нодовый `O_EXCL` больше не нужен (гонки между писателями нет), остаётся **close-to-open consistency** при передаче владения, которую NFS даёт надёжно. Возражение пользователя снимается по существу, а не оговорками в таблице.
- **Цена — только на записи.** Одна короткая транзакция на push; clone/fetch lease не берут вообще и остаются полностью stateless. Push и так занимает сотни мс, так что накладные расходы теряются на его фоне.

**Почему C, а не B** (при том, что B технически доступен и проверен): B ходит в Postgres на *каждую ref-транзакцию* внутри взятого файлового лока и тянет двухфазность, компенсацию в `aborted` и узкое окно рассинхрона. C ходит один раз на push, до начала работы, без окна. При одинаковом эффекте C на порядок дешевле и проще. **B исключён из плана**, а не отложен.

**Ограничение, зафиксированное пользователем и определившее выбор:** отказаться от shared FS нельзя — репозитории большие, полные реплики на каждой ноде экономически неподъёмны, а нод может быть тысячи (модель GitHub с тремя репликами + маршрутизацией до этого масштаба не растягивается). Поэтому путь «локальные диски + явная репликация» **не отвергнут, а вынесен в исследовательский трек** — см. ниже.

**Осознанно принятая цена:** Postgres становится зависимостью на пути записи. Недоступна БД — push отклоняются (чтения продолжают работать). Пользователь принял это явно: «даже если это создаёт дополнительные задержки, это необходимо».

**Research backlog (не Phase FIX, не Phase 1):** альтернативные механизмы синхронизации помимо БД — путь GitHub/GitLab (локальные диски + репликация с выбором primary), а также consensus-слой (etcd/Raft) как арбитр вместо Postgres. Оставлено для дальнейших исследований по прямому указанию пользователя, а не отвергнуто.

**Разбивка работы:** `PFIX-3` остаётся в рамках своего DoD — привести документ в соответствие + `REF` read-model + тест. **Lease (C) — это отдельная задача `PFIX-7`**, потому что это механизм кластеризации: на одной ноде он функционально ничего не меняет, но его можно и нужно протестировать честно (два конкурентных push в один репозиторий), и смешивать его с правкой документа в один коммит неправильно.

### PFIX-3 реализован и проверен end-to-end (статус: DONE)

- **2026-07-28.** Схема: `db/changelogs/0004-ref-read-model.sql` — таблица `ref(repo_id, name, target_oid, updated_at)`, PK `(repo_id, name)`, лид-ключ `repo_id` по §4.12. **Внешнего ключа на `repository` намеренно нет:** таблицу пишет git-хук на пути push, и зеркалирование не должно падать из-за порядка относительно строки метаданных. Осиротевшие строки — вопрос сверки, а не целостности; вся таблица восстановима из `git for-each-ref`.
- **Хук `reference-transaction` ставится рядом с `post-receive`** (`install_hook` обобщён из `install_post_receive_hook`). Срабатывает **только в фазе `committed`** — то есть после того, как git уже сделал обновление долговечным, поэтому хук физически не может отклонить push. `curl` без `-f` и без проверки кода возврата — это не небрежность, а решение: сбой зеркала не должен влиять на push.
- **`serve_smart_http` теперь принимает `HookCallbacks` вместо одного `callback_url`** — два URL легко перепутать местами, структура это исключает. Новая переменная окружения `APP_INTERNAL_REF_CALLBACK_URL` наследуется через `http-backend` → `receive-pack` → хук тем же механизмом, что и P0-5.
- **Модуль `apps/server/src/refs.rs`:** `mirror_transaction` (upsert для создания/обновления, DELETE для удаления — git обозначает удаление всеми нулями в `new`; всё одной транзакцией, чтобы multi-ref push не был виден наполовину), `list_refs`, `reconcile`. **CAS здесь намеренно нет:** это было бы второе мнение о состоянии, которое git уже зафиксировал, и проигрыш такой гонки сделал бы зеркало *более* неправильным, а не менее.
- **`list_refs`/`reconcile` пока без вызывающего в проде** — помечены `#[allow(dead_code)]` с названным будущим потребителем, по прецеденту `crates/storage` (реализовать по-настоящему, а не заглушкой). `reconcile` существует именно потому, что §3.3 письменно утверждает свойство «зеркало восстановимо» — утверждение без реализации это ровно то расхождение, которое чинит вся эта фаза.
- **`cas_update_ref`'s `NotImplemented` переписан:** было «no ref table exists yet» (звучало как «скоро сделаем»), стало «намеренно не реализовано, а не отложено», с указанием, что метод обретёт смысл только если транспорт переедет в процесс (Phase 3+, §6).
- **Поведенческий тест `push_mirrors_refs_into_the_read_model_matching_git`** — реальный push через HTTP на реальном стеке, затем сверка `REF` с **`git for-each-ref` на самом bare-репозитории**, а не с тем, что тест отправил: контракт read-model'а — «зеркалит то, что зафиксировал git», поэтому единственный осмысленный оракул это собственное представление git. Покрыты обе формы, на которых наивное зеркало молча расходится: **multi-ref push** (две ветки + тег одной транзакцией) и **удаление ref**.
- **Проверено, что тест не проходит вакуумно** (та же дисциплина, что с `lint-deps` и OpenAPI-контрактом): временно отключил установку хука → тест упал с `left: []` против трёх реальных refs от git, затем восстановил. Тест действительно ловит поломку зеркалирования, а не просто «зелёный сегодня».
- Полный `cargo test --workspace` зелёный (54 теста), прогнан дважды подряд; `cargo run -p xtask -- lint-deps` чистый; миграция применена к реальному dev-Postgres.
- **Не сделано намеренно, вынесено в PFIX-7:** сам механизм lease. На одной ноде он не меняет наблюдаемого поведения, а его честная проверка требует теста на конкурентность — смешивать это с правкой документа и read-model в один коммит неправильно.
- **P1-10's DoD переписан** (`tasks/phase-1-enterprise-core.md`): прежняя формулировка «concurrent multi-node access verified correct» проверяла бы Postgres-CAS, которого в коде никогда не было. Теперь задача — доказать, что lease реально сериализует конкурентные push с разных нод, что записи предыдущего держателя видны следующему, и что push в разные репозитории остаются параллельными. Это **гейт на кластеризацию**, а не измерение: ошибка здесь теряет ref-обновления молча.

### PFIX-7 реализован и проверен end-to-end (статус: DONE)

- **2026-07-28.** Схема: `db/changelogs/0005-job-lease.sql` — `job_lease(repo_id, job_kind, holder_node, acquired_at, expires_at)`, PK `(repo_id, job_kind)`. Лид-ключ `repo_id` по §4.12 (таблица на горячем пути записи). Generic по `job_kind` намеренно: §4.3 уже определяет этот claim-and-lease для gc/repack и планировщика зеркал — push становится третьим потребителем того же примитива, а не четвёртой подсистемой координации.
- **Одно упрощение против §4.3, отражённое обратно в документ:** §4.3 описывает claim как `pg_try_advisory_xact_lock` + запись строки lease — два шага, где advisory lock нужен только чтобы закрыть гонку «проверил–вставил». Один атомарный `INSERT ... ON CONFLICT DO UPDATE ... WHERE expires_at < now()` закрывает её сам, поэтому advisory lock здесь не нужен. Тот же паттерн, один statement вместо двух. §3.3 дополнен примечанием, чтобы документ и код не разошлись (это же тема всей фазы).
- **Область действия lease намеренно узкая:** только `POST .../git-receive-pack` — единственная операция, которая пишет. Ref-advertisement (`info/refs?service=git-receive-pack`) объявляет refs, но ничего не пишет; все пути `upload-pack` — чтения. Именно эта узость сохраняет свойство «чтения полностью stateless на всех нодах» (§4.3), а не только декларирует его.
- **`LeaseHandle` намеренно не `Drop`-guard:** освобождение требует `await`, а `Drop` не может быть async — guard пришлось бы либо блокировать, либо спавнить detached-задачу, и оба варианта прячут ошибки. Освобождение явное; `expires_at` (300s) покрывает случай, когда явное невозможно (паника, падение процесса, kill). TTL — это страховка от падения, а не штатный путь.
- **`release` ограничен держателем** (`holder_node` в `WHERE`): нода, чей lease уже протух и был перехвачен, не должна на выходе удалить claim нового держателя. Отдельный тест на это.
- **Поведение при недоступности Postgres — осознанное:** не можем взять lease → **отказываем в push** (503), а не продолжаем. Продолжить без lease — это ровно тот конкурентный сценарий, который механизм и предотвращает. Чтения при этом не затронуты. Пользователь принял эту цену явно при ратификации.
- **Тесты, и почему они такой формы.** Пять unit-тестов на реальной БД, включая ключевой `exactly_one_of_many_concurrent_claimants_wins` (8 одновременных претендентов → ровно один победитель) — свойство, ради которого всё и делается, проверяется против реального Postgres, а не рассуждением.
- **Главная ловушка, которую пришлось обойти в интеграционном тесте:** очевидный тест «два конкурентных push, ничего не потеряно» **прошёл бы и с полностью удалённым lease** — на одной ноде поверх локального NVMe собственный `O_EXCL` git'а уже корректен. Такой тест не доказывал бы ничего о добавленном механизме. Поэтому `push_waits_for_a_write_lease_held_by_another_node` вместо этого удерживает lease так, будто пушит *другая* нода, и проверяет, что push **ждёт**, а не проходит; затем отпускает lease и проверяет, что push проходит и lease возвращается, а не утекает. Плюс `clone_is_not_blocked_by_a_held_write_lease` — вторая половина решения об области действия.
- **Проверено, что тесты не проходят вакуумно:** отключил взятие lease (`if false && ...`) → `push_waits...` упал с сообщением «push completed while another node held the write lease», а `clone_is_not_blocked...` остался зелёным (он и должен — чтения lease не берут). Восстановлено.
- Полный `cargo test --workspace` зелёный: **61 тест**, прогнан дважды подряд; `lint-deps` чистый; миграция применена к реальному dev-Postgres.
- **Что этим НЕ закрыто, и это важно:** механизм проверен на одной ноде. Что lease реально сериализует push с **разных нод** и что записи предыдущего держателя видны следующему (close-to-open на общей ФС) — доказывает P1-10, чей DoD под это переписан. До того момента кластеризация не подтверждена, только спроектирована.

### Explicitly NOT in scope for this phase

Not defects, not deferred-by-accident — leave them alone here: `BlobStore` (P1-9), claims→identity mapping (P1-2), casbin/authorization (P1-5), the `auth → metadata` and `server → secrets` edges (P1-5 / P1-11), and the `.github/workflows/ci.yml` caveat that it has never been validated against a real GitHub Actions runner (correct it from real CI results the first time it runs, per its own header comment).
