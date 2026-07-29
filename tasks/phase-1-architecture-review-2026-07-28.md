# Phase 1 — Cross-Architecture Consistency Review (2026-07-28)

**Reviewer:** Opus 5 session, run as a background subagent of a supervising Sonnet 5 session.
**Scope:** `ARCHITECTURE.md` vs. the code at commit `d557719` (P1-6). Primary target: `P1-0`…`P1-6`, all marked `DONE`. Secondary sanity pass over `PFIX-1`…`PFIX-7` and `P1-1`/`P1-2`, since new code can drift underneath something fixed earlier.
**Method:** read the compass and every phase task/context log end to end first, then verified claims **against the code and against the running stack** — not against session memory. Ten findings below; six were confirmed by running something (a real HTTP request, a Postgres statement log, a real service outage), not by reading alone.
**Status of this document:** findings only. **Nothing was fixed, and no source file was modified.**

---

## Summary

**Ten findings: six auto-fixable, four need a decision.** The codebase is holding its architectural line **well on the things the project has deliberately reasoned about, and poorly on the things nobody has re-read since they were written.** Every deliberate deviation I checked (the `AllowedUnscoped` default, `PolicyChanged` not being outbox-backed, the ref-authority model, the `git`-binary transport split) is real, correctly implemented, honestly recorded, and should not be touched. The authorization core P1-5/P1-6 built is genuinely good work — the resolution semantics are subtle, correct, and pinned by tests that cannot pass vacuously.

The problem is a different one, and it has a single shape: **`ARCHITECTURE.md` makes three specific availability/performance guarantees that the code stopped honoring, and nobody noticed because the tests that would have noticed assert against hardcoded lists rather than against the real system.** Findings 1–3 are all instances of this. The sharpest is Finding 1: two write endpoints are exposed unauthenticated on the public router, and I injected a forged domain event onto the event bus from an anonymous `curl` to prove it. Finding 6 explains why none of this was caught: two tests whose names promise completeness (`every_gated_route_rejects_an_unauthenticated_request`, `spec_parses_as_valid_openapi_and_declares_every_real_route`) enumerate a list someone typed, so a route added later never fails them — exactly the "test that looks like it proves an architectural property but doesn't" that `self-ident.md` warns about. Findings 1, 2 and 3 each block or materially change a scheduled task (P1-13, P1-7, P1-10), the same way the original Phase FIX findings blocked P1-4/P1-8/P1-13.

---

## Findings

### Finding 1 — The two `/internal/hooks/*` endpoints are unauthenticated on the public router: any caller can forge domain events and corrupt the `REF` read-model

**RESOLVED 2026-07-29 (Sonnet 5 session).** User's call: mutual TLS, not the recommended shared-secret floor. `/internal/hooks/*` moved off the public router entirely, onto its own loopback listener (`apps/server/src/internal_tls.rs`, `main::build_internal_app`) requiring a client certificate signed by a CA minted fresh per process — the hook scripts present it via `curl --cert/--key/--cacert`, paths threaded through `HookClientPaths` (`AppState`) → `git::smart_http::HookCallbacks` → the CGI subprocess env, the same path the callback URLs themselves already travel. Verified for real: `internal_hooks_listener_requires_the_right_client_certificate` drives real `curl` TLS handshakes with no cert, a cert from an unrelated CA, and the real cert, and the two hook-outcome tests (`push_mirrors_refs_into_the_read_model_matching_git`, `git_push_publishes_repository_updated_event`) prove the real hook scripts actually authenticate successfully end to end. Full writeup in `tasks/phase-1-context.md`'s remediation entry.

**Severity: high. Blast radius: P1-13 (audit completeness), P1-14 (webhooks → external CI/CD), §4.8's commit indexer.** This is the one finding I would not let Phase 1 continue past.

**Evidence — code.** `apps/server/src/main.rs:189-190` registers both hook callbacks on the *same* `Router` as every public route:

```rust
.route("/internal/hooks/post-receive", post(hooks::post_receive))
.route("/internal/hooks/reference-transaction", post(hooks::reference_transaction))
```

`apps/server/src/hooks.rs:34` (`post_receive`) and `apps/server/src/hooks.rs:88` (`reference_transaction`) — **neither calls `authn::authenticate`**, neither checks the peer address, neither requires a shared secret. The only input validation is that `X-Repo-Id` parses as a UUID (`hooks.rs:46`, `hooks.rs:100`). The repo id is taken **from a client-supplied header**, and `REF` deliberately has no FK to `repository` (`db/changelogs/0004-ref-read-model.sql`, a correct PFIX-3 decision) so any UUID is accepted. `apps/server/src/config.rs:39` defaults `bind_addr` to `0.0.0.0:8080`, so in the §4.3 deployment (N replicas behind an ingress) these are internet-reachable unless the ingress happens to block the prefix — a control that exists nowhere in this repo.

**Evidence — verified by running it, not by reading.** Against a real server on the real dev stack, with **no `Authorization` header at all** and a `repo_id` belonging to no repository:

- `POST /internal/hooks/reference-transaction` → `200 mirrored 1 ref(s)`, and the row appeared in `REF`:
  `11111111-…-555555555555 | refs/heads/injected | deadbeef…`
- `POST /internal/hooks/post-receive` → `200 recorded 1 update(s)`, an `outbox` row appeared, and **the relay then published it to Kafka** (`sent_at IS NOT NULL` → `published = t`).

So an anonymous caller injected a fabricated `RepositoryUpdated` domain event onto the bus and wrote arbitrary ref state into the read-model. (Both injected rows were deleted afterwards; the dev DB is back to zero rows.)

**What it contradicts.** §3.3's Hook Dispatcher is drawn as an *internal* component of Git Service, reached from `receive-pack`, not as a public API. §2 principle 4 makes events the platform's state-change backbone; §4.4's ERD makes `AUDIT_EVENT` the compliance record; §4.8 and §4.13 both rest on read-models "rebuildable by replaying `RepositoryUpdated`". A replayable log that any unauthenticated party can append to is not an audit trail. **P1-13's DoD makes audit completeness a build gate** — completeness against a forgeable event stream is the wrong property to gate on. P1-14 turns these events into signed webhooks that *trigger external CI/CD*, so forged events become forged build triggers.

**Why it was missed.** Phase 0 introduced the callback when the server had no auth at all (`phase-0-context.md`, P0-5); P1-5 swept every *user-facing* route into `authn::authenticate` and these two were not in the sweep, because the sweep is a hardcoded list (Finding 6).

**Recommended direction — NEEDS A DECISION.** The fix is not mechanical, and the fork is genuine. The options, none free:
1. **Loopback-only bind for the internal routes** (a second listener on `127.0.0.1`). Matches the current reality — the hook is always a subprocess descendant on the same host (`phase-0-context.md`'s P0-5 entry reasons this out) — and costs no credential management. But it splits the server into two listeners and needs care in-cluster.
2. **A shared secret minted per process** (`AppState::node_id` already exists), injected into the hook script via the env var the callback URL already rides on, checked by the handler. Small, keeps one listener, and the secret never leaves the host.
3. **A per-repo, per-push capability token** issued when the lease is claimed. Strongest (it also binds the callback to *this* push, closing the header-spoofing half), most machinery.

I recommend (2) as the floor and (3) as the target, but **the choice is the user's/an Opus call**, not a Sonnet fix. What is *not* a judgment call: the header-supplied `repo_id` should be validated against the repository the caller is actually pushing to, under any of the three options.

---

### Finding 2 — Authorization is not "in-memory, not SQL": every check does 1–2 Postgres queries even on a cache hit

**RESOLVED 2026-07-29 (Sonnet 5 session) — both halves.** Doc half: `ARCHITECTURE.md` §4.4a corrected to state precisely what's cached (the compiled policy model, the per-decision memo) versus what still round-trips (`org_path_of`'s resource→org-path resolution) and why that used to cost a real Postgres query even on a memo hit. Code half: folded into Finding 3's fix, landed the same day — `CasbinAuthorizer.org_path_cache` (`common::StaleWhileErrorCache`) now sits in front of exactly this lookup, invalidated by the same `org_scope_match`-scoped purge the decision memo already used. Full writeup in `tasks/phase-1-context.md`'s P1-6 entry and Finding 3 entry.

**Severity: medium. Blast radius: the §4.4a performance claim, the P1-T3 latency SLO, and Finding 3's availability consequence.**

**Evidence — code.** `crates/auth/src/authz.rs:472-486`. `enforce` resolves the resource to an org path **before** consulting the memo:

```rust
async fn enforce(&self, claims: &Claims, resource: Resource, action: Action) -> Result<Decision> {
    let Some(org_path) = self.org_path_of(resource).await? else { ... };   // line 473 — SQL
    let key = (claims.subject.clone(), org_path.clone(), action.as_str());
    { let memo = self.memo.lock().await; ... }                             // line 486 — cache checked only now
```

`org_path_of` (`authz.rs:441-452`) issues `get_repository` **and** `get_organization` for a `Resource::Repository` (two queries), or `get_organization` for a `Resource::Organization` (one). Neither is cached anywhere.

**Evidence — verified by running it.** I enabled `log_statement='all'` on the `platform` role, restarted the server, and issued **three identical** authorized `GET /orgs/{id}` requests (request 1 = memo miss, 2 and 3 = memo hits, per the memo's own semantics). The Postgres log shows **six** `SELECT … FROM organization WHERE id = $1` — exactly **two per request, with no reduction on the two cache hits**. Had the memo removed SQL from the authorization path, requests 2 and 3 would have shown one each (the handler's own lookup). The setting was reverted (`ALTER ROLE platform RESET log_statement`, confirmed empty `rolconfig`).

**What it contradicts.** `ARCHITECTURE.md:738` (§4.4a) states the purpose and the outcome explicitly: *"walking the org tree from the Postgres-backed casbin adapter on every check would make Postgres the latency bottleneck… A role change thus propagates to every node within one event-bus hop, and **steady-state permission checks are in-memory, not SQL**."* They are not. What P1-6 actually removed is the per-decision `load_policy` (the expensive part, and a real win — the measured 11× is genuine); what it did **not** remove is the Postgres round-trip the section's own opening sentence names as the thing to avoid.

**This is not an already-recorded deviation.** The §4.4a P1-6 block (`ARCHITECTURE.md:740-746`) records the memo's key choice and the org-move gap but not this; `phase-1-context.md`'s P1-6 entry does not mention it. The only acknowledgement anywhere is a code comment inside the baseline test itself (`crates/auth/tests/authz_matrix.rs:573-574`: *"`org_path_of` still does a real Postgres round trip every time, which is the bulk of this cost"*) — so the implementer knew, and the compass was never updated to match. That is precisely the silent divergence `IMPLEMENTATION_PRINCIPLES.md` §6 exists to prevent.

**Recommended direction — AUTO-FIXABLE (the doc half) / NEEDS A DECISION (the code half).** Two separable pieces:
- **Auto-fixable now:** correct §4.4a's sentence to say what is true — the *policy model* is in memory and the *decision* is memoized, while resource→org-path resolution is still one or two indexed primary-key lookups per check. Also record it in the P1-6 context entry.
- **Needs a decision:** whether to *also* cache `repo_id → org_path` (it is invalidated by the same `PolicyChanged`/move-rename path that already exists, so the machinery is there) — worth deciding **before P1-7**, which adds branch-protection checks on the same hot path and will multiply whatever the per-check cost is.

---

### Finding 3 — A Postgres outage no longer leaves reads serving: authorized reads hang, contradicting §3.3/§4.3/§4.12's central availability trade

**RESOLVED 2026-07-29 (Sonnet 5 session).** User's call: restore read availability, not correct the docs. A new generic `common::StaleWhileErrorCache` (refresh eagerly, fall back to the last known value on a failed refresh rather than propagate the error) now sits in front of both DB round trips the review named: `git_http::resolve_repository` (address → `RepoId`) and `CasbinAuthorizer::org_path_of` (resource → org path). The pool's `acquire_timeout` was also tightened from sqlx's 30s default to 5s, confirmed against `sqlx-core`'s own source, so the underlying hang is gone regardless of caching. Verified for real by literally stopping the shared dev Postgres container (the review's own method): a cache-warm read serves in ~12ms with Postgres down; a read whose cache entry has just expired pays one bounded refresh attempt (~10s, down from an unbounded hang) then falls back and stays fast for the rest of the TTL window. Two real bugs found only by doing this manual verification, not by reasoning about the design: a missing debounce (every request during a sustained outage was re-attempting and re-paying for the same doomed refresh) and a redundant second query in `resolve_repository` that compounded one outage into two sequential timeouts. Full writeup, including the exact before/after timings, in `tasks/phase-1-context.md`.

**Severity: high. Blast radius: P1-10 (the clustering gate), and the accepted-cost argument the whole PFIX-7 lease design was ratified on.**

**Evidence — code.** For *every* git request, including a clone, `apps/server/src/git_http.rs` does two Postgres-backed things **before any git work and before the lease is even considered**: `resolve_repository` at line 70 (a `metadata` lookup, on the read path since PFIX-2) and `state.authorizer.enforce(...)` at line 80 (Finding 2's one-to-two queries). The lease — the piece the doc names as the write-path dependency — is only taken at line 91, and correctly only for writes.

**Evidence — verified by running it.** I stopped the Postgres container and, with the server still up, issued an authorized read:

| request | Postgres up | Postgres down | after restart |
|---|---|---|---|
| `GET /orgs/{id}` (authorized read) | `200` | **`000` — hung past a 25s client timeout** | `200` |
| `GET /healthz` (no DB) | `200` | `200` | `200` |

Reads do not merely degrade — they **hang** rather than failing fast, which is operationally worse than a rejection. Postgres was restarted immediately and the stack is healthy (all four services `healthy`, dev DB back to zero rows).

**What it contradicts.** Three places, all re-affirmed *after* the code had already diverged (§4.3/§4.12 were rewritten on 2026-07-28 by PFIX-3/PFIX-7, while PFIX-2 had put `resolve_path` on the read path days earlier):
- `ARCHITECTURE.md:188` (§3.3): *"**Postgres becomes a dependency of the write path** — if it is unavailable, pushes are rejected while reads keep serving."*
- `ARCHITECTURE.md:627` (§4.3): *"**reads — clone, fetch, every API call — take no lease and remain completely stateless on any node**"* … *"if it is unavailable pushes are rejected while reads keep serving."*
- `ARCHITECTURE.md:943` (§4.12): the write-lease is *"**the only piece here that can reject a user-facing operation if the database is unavailable**."*

The narrow statement — *reads take no lease* — is true and correctly implemented (see Confirmed Correct). The broader claim built on top of it — *reads keep serving without Postgres* — is false, and it is the claim the user explicitly weighed and accepted when ratifying variant C (`phase-fix-context.md`: *"Недоступна БД — push отклоняются (чтения продолжают работать)"* — "if the DB is unavailable, pushes are rejected, reads keep working"). **The cost the user agreed to is not the cost the system now has.** That deserves to go back to them explicitly rather than being quietly corrected in the doc.

**Recommended direction — NEEDS A DECISION.** The fork, stated plainly: (a) accept it and correct §3.3/§4.3/§4.12 to say "Postgres is on both paths" — honest, but it retires a property the clustering argument leans on; or (b) restore read availability by caching what reads need (path→`RepoId` and `RepoId`→`org_path`, both invalidated by machinery that already exists) so a Postgres outage degrades to serving from cache. Independently of that choice, **the hang is its own defect** — the pool should fail fast rather than block a request for 25s+; that part is auto-fixable (an `acquire_timeout` on the pool). **P1-10's DoD should also be extended**: it currently proves the lease serialises writers, but says nothing about read availability under a database outage, which is now a materially different property than the doc claims.

---

### Finding 4 — The write lease has no renewal, so a push longer than 300s silently loses its exclusivity

**RESOLVED 2026-07-29 (Sonnet 5 session).** User's call: renewal + fencing (the recommended option). A heartbeat (`lease::RENEW_INTERVAL` = 60s, well under the 300s TTL) renews the lease from `git_http::handler` for as long as `serve_smart_http` runs. Fencing is real, not just a check that logs and continues: a new `pre-receive` hook (`crates/git::git_binary::PRE_RECEIVE_HOOK`) calls back to `hooks::fence_check` before git applies any ref update, and — unlike `reference-transaction`, which cannot reject — a non-200 response makes the hook `exit 1`, vetoing the entire push atomically. Verified end-to-end over the real internal mTLS listener (`fence_check_reflects_real_lease_state_and_rejects_once_the_lease_is_taken_over`: 409 with no lease, 200 while held, 409 again the instant another node takes over) and by breaking (forced the handler to always return 200, watched the right assertion fail, reverted). Full writeup in `tasks/phase-1-context.md`.

**Severity: medium-high. Blast radius: P1-10, which is a *gate on clustering* precisely because a failure here loses ref updates silently.**

**Evidence.** `apps/server/src/lease.rs:46` sets `LEASE_TTL = 300s`. The handle is claimed once at `git_http.rs:92` and released at `git_http.rs:141`, spanning the entire `serve_smart_http` call — the whole push, including pack transfer and `receive-pack` execution. **There is no heartbeat, no renewal, and no check on release that the lease was still held.** `try_acquire` (`lease.rs:73-102`) lets any other node take over the moment `expires_at < now()`.

So: a push that takes longer than five minutes — a large monorepo, a slow client, a saturated shared filesystem, exactly the conditions §4.9/§9 #1 flag as the target environment — has its lease taken over by a second node **while the first is still writing**. That reproduces precisely the concurrent-writer scenario the mechanism exists to prevent, and `release` (`lease.rs:129-137`, correctly scoped to `holder_node`) will then silently no-op for the evicted holder, so nothing anywhere reports that exclusivity was lost.

**What it contradicts.** §3.3: *"a node accepting a push takes a Postgres lease on `repo_id` before touching the repository… so **two writers never race in the first place** and git's on-disk locking is only ever exercised single-writer."* That guarantee is unconditional in the doc and time-bounded in the code. `lease.rs:41-45`'s own comment asserts the TTL is *"long enough that a legitimately slow push is never evicted mid-flight"* — an assertion, with no mechanism behind it and no test.

**Not already recorded.** PFIX-7's context entry is explicit and honest about what the lease does *not* yet prove (cross-node serialisation, close-to-open visibility — both deferred to P1-10), but the expiry-during-a-live-push case is not among them.

**Recommended direction — NEEDS A DECISION.** Three real options with different costs: (a) a renewal heartbeat from the request task (correct, adds a background task per push); (b) a much longer TTL (trivial, but trades crash-recovery latency for safety and never fully closes the hole); (c) fence the write — have the holder verify it still owns the lease before the ref update lands, which is the only option that fails *loudly*. I'd point at (a)+(c), but this is a cluster-correctness judgment call and belongs with P1-10's owner. **At minimum, P1-10's DoD should name this case**, since it is exactly the "loses ref updates silently" class that DoD was rewritten to catch adversarially.

---

### Finding 5 — `outbox` is the one hot write-path table not lead-keyed by `repo_id`, contradicting §4.12 and its own sibling tables

**RESOLVED 2026-07-29 (Sonnet 5 session).** `db/changelogs/0009-outbox-shard-key.sql` makes the primary key `(repo_id, id)`, `repo_id` leading, matching `job_lease`/`ref`. Applied for real against the shared dev Postgres (table was empty everywhere, so a plain `ALTER TABLE` sufficed); confirmed the resulting constraint shape with `psql \d outbox`. `outbox::drain_once`'s `UPDATE` now binds both columns. Verified via the two existing real-Postgres/real-Redpanda integration tests that exercise this code path end to end, both green against the new schema. Full writeup in `tasks/phase-1-context.md`.

**Severity: low-medium. Blast radius: P3-T9's shard-readiness audit, which is specified to *confirm* this invariant already holds.**

**Evidence.** `db/changelogs/0003-outbox.sql:14-16`:

```sql
CREATE TABLE outbox (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    repo_id UUID NOT NULL,
```

`repo_id` is a plain column: not in the primary key, and with **no index at all** (the only index, line 26, is `(created_at) WHERE sent_at IS NULL`). Compare the sibling tables written under the same rule, which both call it out explicitly: `db/changelogs/0005-job-lease.sql:18-19` (*"(repo_id, job_kind) as PK puts repo_id in the leading position, per §4.12's shard-key rule — this is a hot table on the write path"*) and `0004-ref-read-model.sql` (PK `(repo_id, name)`, cited in PFIX-3's log as *"лид-ключ `repo_id` по §4.12"*).

**What it contradicts.** `ARCHITECTURE.md:945` (§4.12): *"**Every hot table is keyed by a shard-friendly column** — `repo_id` (or its owning `org_id`) is the leading component of the primary key on `REF`, `COMMIT`, `MR_STATUS_CHECK`, `JOB_LEASE`, and friends. **Nothing hot is keyed only by a global surrogate that would force cross-shard scatter.**"* The outbox is written once per ref per push — by definition hot, on the write path — and is keyed only by a global surrogate. The relay's drain query is also globally ordered by `created_at`, which is the cross-shard scatter the section says the schema avoids.

This is a genuine oversight rather than a decision: PFIX-4's context entry documents the table and the partial index in detail and never mentions §4.12, while the two tables written immediately before and after it both do.

**Recommended direction — AUTO-FIXABLE.** A new changelog making `repo_id` the leading key component (or at minimum adding a `(repo_id, created_at)` index) plus a note in the PFIX-4 entry. Mechanical, low-risk, and much cheaper now — while the table is empty in every environment — than during P3-T9.

---

### Finding 6 — Two tests promise completeness and deliver a hardcoded list; this is why Finding 1 went unnoticed

**RESOLVED 2026-07-29 (Sonnet 5 session).** Both tests now share one `GATED_ROUTES` constant instead of independently hand-typed lists, closing the "two lists disagree with each other" failure mode (which is what actually let `/pats` slip through both). The structural gap — a route added to `build_app` but never added to this constant — cannot be closed without axum exposing route-table introspection, which it doesn't; the new doc comment says this honestly instead of repeating the old "sweep" overclaim. Verified by breaking: bypassing `pats::create_pat`'s own auth check now fails the sweep test immediately with a clear message; reverted. Full writeup in `tasks/phase-1-context.md`.

**Severity: medium (it is the reason other findings exist). Blast radius: every future route.**

**Evidence.** Both tests are named and documented as sweeps over the real system, and both iterate an array someone typed by hand:

1. `apps/server/src/main.rs:628-676`, `every_gated_route_rejects_an_unauthenticated_request`. Its doc (lines 624-627) claims: *"A sweep rather than one test per route, **so a route added later that forgets its gate shows up here**."* It cannot do that — it walks three literal arrays (`gets`, `posts`, and a method/uri pair list) and never enumerates the router. It omits `/pats` and **both `/internal/hooks/*` routes** — i.e. it would have caught Finding 1 had it done what its own comment says.
2. The OpenAPI contract test, `spec_parses_as_valid_openapi_and_declares_every_real_route` (in `main.rs`'s nested `mod openapi_contract`). Despite "every real route" in the name, it asserts `spec.paths.paths.contains_key(path)` over a hardcoded list of three paths. Adding a route never fails it.

This is the exact failure mode `self-ident.md` names — *"never trust a green test I haven't seen red"* — with a twist worth stating: these tests **were** seen red for the behavior they check (PFIX-6's log records deliberately breaking the spec to watch the contract test fail). What was never tested is the *completeness* half, because a hardcoded list cannot be made to fail by adding a route. A test can be honestly verified and still overclaim in its name.

**Recommended direction — AUTO-FIXABLE.** Axum's `Router` does not expose its route table, so the cheap, honest fix is to make the route list a single shared constant that `build_app` and both tests consume, so adding a route without touching it is a compile error rather than a silent omission. Alternatively, relax the two doc comments/names to say what they actually check. Either is a small, safe change — but the doc comments must not keep claiming a guarantee that isn't there.

---

### Finding 7 — The OpenAPI spec covers 3 of 13 routes; PFIX-6's closure of `P0-T8` has silently regressed

**RESOLVED 2026-07-29 (Sonnet 5 session).** `openapi.yaml` now documents all 11 public route registrations (`/internal/hooks/*` is deliberately excluded — its own top-level `description` explains why, tying back to Finding 1's mTLS decision: transport-authenticated, never reachable from outside the process, not part of a public contract). The completeness test now derives its path list from Finding 6's `GATED_ROUTES` rather than a third independent hand-typed list. Verified by breaking: stripped `/pats` out of the spec, confirmed the completeness test failed naming exactly that path, restored it. Full writeup in `tasks/phase-1-context.md`.

**Severity: low-medium. Blast radius: the `P0-T8` DoD Phase FIX explicitly re-opened and closed.**

**Evidence.** `apps/server/openapi.yaml` declares three paths — `/healthz` (line 16), `/repos` (line 28), `/{path}` (line 68). The real route table (`main.rs:174-191`) has thirteen route registrations. Undocumented: `POST /pats`, `POST /orgs`, `GET|PATCH /orgs/{id}`, `GET /orgs/{id}/descendants`, `GET /orgs/{id}/ancestors`, `POST /orgs/{id}/move`, `GET|POST /orgs/{id}/role-bindings`, `DELETE /orgs/{id}/role-bindings/{binding_id}`, and both `/internal/hooks/*` endpoints.

Every route added by P1-3, P1-4 and P1-5 landed without a spec entry, and nothing failed — because of Finding 6's second test. `DELIVERY_PLAN.md`'s `P0-T8` DoD is *"OpenAPI spec contract-tested against the implementation"*, and `phase-fix-architecture-alignment.md` records PFIX-6 as `DONE` against *"an OpenAPI document covering the real endpoints"*. That was true when written and is no longer true.

**Recommended direction — AUTO-FIXABLE.** Document the ten missing routes and fix Finding 6's completeness check so the spec cannot drift again. (Whether `/internal/hooks/*` belongs in a *public* API spec is itself a useful question — the answer likely falls out of Finding 1's decision.)

---

### Finding 8 — `move_org` to the root authorizes only the moved node, letting a Maintainer detach a subtree from its parent org

**RESOLVED 2026-07-29 (Sonnet 5 session).** User's call: forbid move-to-root entirely, rather than inventing a new governance rule (requiring `grant` to detach, or auto-granting `Owner` on detach). `POST /orgs/{id}/move` now rejects `{"parent_id": null}` with `400`, checked after authenticating/authorizing on the moved node itself (so an unauthorized caller still learns "forbidden," not "here's a validation rule"). A root org can now only ever be minted by `create_org`'s own bootstrap path, which is what makes a fresh root governable in the first place (the auto-`Owner` grant). Verified with `moving_an_org_to_the_root_is_rejected` (an org's own Owner still can't do it; the org provably doesn't move) and by breaking (removed the check, watched the assertion fail with `200` where `400` was expected, reverted).

**Severity: medium. Blast radius: the §4.4a inheritance model; worth settling before P1-7 layers branch protection on the same tree.**

**Evidence.** `apps/server/src/orgs.rs:229-234`:

```rust
let new_parent = req.parent_id.map(OrgId::new);
if let Some(new_parent) = new_parent {
    if let Err(e) = state.authorizer.enforce(&claims, Resource::Organization(new_parent), Action::Admin).await {
        return authn::forbidden(e);
    }
}
```

The destination check lives entirely inside `if let Some(...)`. `MoveOrgRequest.parent_id` is `Option<Uuid>` with `#[serde(default)]` (`orgs.rs:57-61`), so `{"parent_id": null}` — a move **to the root**, making the subtree a new top-level org — is authorized by `admin` on the moved node alone.

The handler's own comment (lines 220-224) reasons carefully about the destination: *"re-parenting a subtree hands every admin of the new parent authority over everything in it, so the caller must already hold that authority rather than acquiring it by the act of moving."* Sound — but it only considers gaining authority, never the symmetric case of **removing** it. A `Maintainer` of `acme.contractors` (who holds `admin` but deliberately *not* `grant`, per the role ladder) can detach that subtree to the root. `acme`'s `Owner` — whose authority over it came purely by inheritance — loses all of it. Worse, because `grant` is `Owner`-only and the detached root now has no ancestor carrying one, the subtree can end up with **no principal able to administer bindings in it at all**, and P1-4 deliberately exposes no delete.

**What it relates to.** §4.4a's inheritance model (`ARCHITECTURE.md:724`) and §4.4a's own bootstrap rule as implemented (`orgs.rs:16-28`): creating a root org auto-grants the creator `Owner`, precisely so a root is never ungoverned. Moving a node to the root creates a root org through a different door, with no equivalent guarantee.

**Not already recorded** — P1-5's context entry lists move authorization as *"`admin` on **both** the moved node and the new parent"*, which is exactly the case where a new parent exists.

**Recommended direction — NEEDS A DECISION.** This is a governance-semantics question, not a bug with one obvious fix. Candidate answers: require `grant` (not merely `admin`) on the *current* parent to detach a subtree from it; forbid move-to-root entirely; or allow it but auto-grant the mover `Owner` on the newly-rooted org, mirroring the create-root bootstrap. Each implies a different stance on who owns an org tree. Name the fork; don't let it be decided by an `if let`.

---

### Finding 9 — `crates/auth` issues its own SQL for `personal_access_token`, contradicting the boundary rule the same crate states

**STILL OPEN 2026-07-29 (Sonnet 5 session).** Not touched in the auto-fixable batch — this is a real, small decision (move PAT persistence behind a `metadata` trait, or accept `auth` owning this table and correct §4.1/`authz.rs`'s doc to say so explicitly), not a mechanical fix. Left for whoever picks up P1-11, per the review's own note that it's worth settling before `SecretStore` lands a third convention. Noted in `tasks/phase-1-context.md`.

**Severity: low, but rising — P1-11 is about to add a third SQL owner.**

**Evidence.** `crates/auth/src/pat.rs` executes raw SQL against `personal_access_token` at lines 57, 83, 117 (and 223 in tests) — `INSERT`, `SELECT`, `UPDATE`. Meanwhile `crates/auth/src/authz.rs:246-259` documents the opposite rule for the adapter sitting a few files away:

> *"…reading through `metadata`'s trait rather than issuing SQL itself — so this crate gains the intended `auth -> metadata` edge (§4.1) and **no second place in the codebase knows the table's shape**."*

Both statements are about the same crate, and they disagree. `crates/auth/Cargo.toml` carries a direct `sqlx` dependency; §4.1's graph (`ARCHITECTURE.md:504`) annotates **`metadata`** as *"MetadataRepository trait + sqlx"* and `auth` as *"IdentityProvider, casbin"*.

**This is exactly the class the brief asks about: `xtask lint-deps` cannot catch it.** I ran it (`xtask lint-deps: OK — no forbidden crate-dependency edges found`) and it is correct to pass — `auth → metadata` is an intended edge and no forbidden edge exists. The divergence is a *usage* pattern, invisible to a manifest-level lint.

**Recommended direction — NEEDS A DECISION (small, but real).** Either move PAT persistence behind a `metadata` trait (consistent with the adapter's stated rule, and with §4.1's annotation), or accept `auth` owning its own credential storage and say so explicitly in §4.1 and in `authz.rs`'s doc so the two stop contradicting each other. **Worth settling before P1-11**, which lands `SecretStore` and will otherwise establish a third convention for "which crate owns a table."

---

### Finding 10 — `policy_relay` is a shipped bus consumer with no dead-letter path, and the plan's ordering rationale is now stale

**RESOLVED 2026-07-29 (Sonnet 5 session), doc-only per its own recommendation.** `tasks/phase-1-enterprise-core.md`'s decomposition note corrected to name `policy_relay` as a pre-existing consumer, not one of the two P1-12 was ordered ahead of; P1-12's DoD row extended to require retrofitting it onto the DLQ wrapper. No code change — `policy_relay`'s current log-and-skip behavior is low-severity and self-healing (bounded by the memo TTL), so leaving it until P1-12 lands the shared wrapper is correct, not neglect.

**Severity: low.**

**Evidence.** `apps/server/src/policy_relay.rs:76` handles a malformed payload by logging and skipping:

```rust
Err(e) => tracing::error!(error = %e, "malformed PolicyChanged payload, skipping"),
```

With `enable.auto.commit = true` (line 57) the offset still advances, so — importantly — **it does not wedge the consumer group**, which is the failure §4.2 most cares about. What is missing is the rest of the mandated behavior. `ARCHITECTURE.md:566` (§4.2): *"**Poison-message handling is mandatory for every bus consumer, not just webhooks**… attempt-with-bounded-retry, then route the failing message to a dead-letter topic (`<topic>.dlq`) with the failure reason and original offset, commit the offset, and continue."* There is no `.dlq` routing and no bounded retry.

Relatedly, `tasks/phase-1-enterprise-core.md`'s decomposition note says *"P1-12 (the reusable DLQ wrapper) deliberately precedes **both** consumers that need it (P1-13 audit, P1-14 webhooks)."* That is now inaccurate — P1-6 shipped a third bus consumer ahead of P1-12, and `apps/server/src/bin/log_consumer.rs` is a fourth.

**Recommended direction — AUTO-FIXABLE.** Correct the note in the task table to name `policy_relay` as an existing consumer predating the wrapper, and add "retrofit `policy_relay` onto the DLQ wrapper" to P1-12's DoD. The low severity is real and worth stating so nobody over-reacts: a dropped `PolicyChanged` is self-healing by the memo TTL, which is the same reasoning that (correctly) makes it non-outbox-backed.

---

## Confirmed correct — do NOT "fix" these

Checked specifically, found consistent. Recorded so a later session doesn't spend time re-deriving or "improving" them.

**Deliberate deviations that are correctly implemented and correctly recorded** (re-flagging any of these would be a misread of the context logs):
- **`Decision::AllowedUnscoped`** (org-less repos open to any authenticated caller) — a distinct return value, logged, and pinned by a test that fails loudly if anyone makes it strict (`authz_matrix.rs:313`). Implemented exactly as recorded in P1-5's entry and §4.4a.
- **`PolicyChanged` is not outbox-backed** — the asymmetry with `RepositoryUpdated` is reasoned, recorded (§4.4a, P1-6 entry), and the reasoning still holds on inspection: Postgres stays the durable truth and the memo TTL bounds the staleness.
- **Ref authority** — git writes refs, `REF` is a read-model with no CAS (`refs.rs`), the `reference-transaction` hook fires only in the `committed` phase and cannot veto a push (`git_binary.rs:68-79`). Matches the ratified PFIX-3 decision precisely.
- **`GitBackend`'s `NotImplemented` methods** — each names the task that owns it. Honest deferral, per P1-1's recorded decision.
- **`git` binary for transport, `gix` for reads** (§6) — no drift.

**Authorization semantics (P1-5/P1-6) — the strongest work in this phase:**
- **Most-specific-wins** is genuinely casbin's priority effector over a SQL-ordered load (`role_binding.rs:264-283`'s `ORDER BY nlevel(o.path) DESC, (b.effect = 'deny') DESC`), and the adapter correctly preserves insertion order without sorting or deduping (`authz.rs:281-305`). The four-level test (`authz_matrix.rs:241`) has four different depths deciding four different actions — a shape no "nearest binding decides everything" or "any allow wins" implementation could reproduce. This is a test that cannot pass vacuously.
- **`org_scope_match`'s label-boundary guard** (`authz.rs:239-244`) — the trailing-`.` check that stops `acme.plat` leaking into `acme.platform`, unit-tested both ways.
- **Deny-beats-allow at equal depth** — deterministic via `ORDER BY`, not row order; tested; and the counterintuitive consequence ("read-only" is `allow Reader` *alone*) is documented where an admin will find it.
- **Closed by default** — `a_subject_with_no_bindings_is_denied` is what makes every "allowed" assertion meaningful.
- **The org move/rename invalidation gap** found during P1-6 is real, correctly fixed in both `move_org` and `rename_org`, and pinned by a regression test that the pre-existing move test provably would not have caught.
- **Cross-node propagation** (`main.rs:688`) genuinely cannot pass without a real bus hop — node B is only ever reached through its own Kafka consumer. The unique-`group.id`-per-process decision (`policy_relay.rs:48-59`) is correct and load-bearing; a shared group id would silently break it.
- **The memo caches denials as well as allows**, and `invalidate` purges only the affected subtree using the *same* `org_scope_match` the matcher uses — one function, so the two cannot drift apart.
- **`grant` is `Owner`-only**, and `delete_binding` re-checks that the binding actually lives in the org whose `grant` was checked (`role_bindings.rs:158-169`) — closing a cross-org revocation hole that an id-only lookup would have left open.
- **Root-org bootstrap** (auto-`Owner` on create) is sound and the reasoning for why a stricter rule is unbootstrappable is correct.

**Lease and events:**
- **Lease scope is exactly right** — only `POST …/git-receive-pack` takes it (`git_http.rs:91`, `is_write_operation` at `:181`), sharing one definition with the authorization action so the two cannot disagree. Clone, fetch and *both* ref advertisements take no lease, which is the §4.3 "reads take no lease" property genuinely honored. (Finding 3 is about Postgres on the read path generally, **not** about the lease.)
- **`release` is scoped to `holder_node`** so an evicted holder cannot free its successor's claim; `exactly_one_of_many_concurrent_claimants_wins` (8 concurrent claimants, real Postgres) tests the property that matters.
- **Outbox**: all-of-one-push-or-none in a single transaction (`outbox::record_push`), relay decoupled from the request, at-least-once honestly documented rather than overclaimed as exactly-once.
- **`REF` mirroring** is atomic per ref transaction, handles deletion via git's all-zero oid, and `reconcile` exists because §3.3 asserts the rebuildable property in writing.

**Crate boundaries and infrastructure:**
- **§4.1 holds at the manifest level** — `cargo run -p xtask -- lint-deps` passes, and it is not vacuous (P1-1's log records watching it fail on an injected `git → auth` edge). The only usage-level exception is Finding 9.
- **`apps/server` is a real composition root** — handlers hold `Arc<dyn Trait>`; `apps/server` owning raw SQL for `outbox`/`refs`/`job_lease` is a recorded PFIX-3/4/7 decision, not drift.
- **P1-2's JWT hardening** is implemented as ratified: the staleness ceiling is checked on *every* `verify_token` before the `kid` lookup (fails closed for the whole cache), and cooldown + single-flight fall out of one mutex held across the whole fetch. `check_aud_iss` is a pure function accepting both the string and array forms of `aud`.
- **P1-3's PAT design** — `pat_<id>_<secret>` gives an O(1) lookup so argon2 is compared once rather than against every stored hash; the `WWW-Authenticate` challenge is load-bearing for git's libcurl retry; revocation takes effect on the very next request.
- **PFIX-2 still holds** — the git-HTTP hot path resolves through `RepositoryStorage::repo_dir`, hashed fanout intact.
- **The suite is not rotting:** `cargo test --workspace` → **138 passed, 0 failed**, exactly matching the count P1-6's entry records. No skipped or `#[ignore]`d tests hiding failures.

---

## Notes for whoever picks this up

- **Triage order I'd suggest:** Finding 1 (before P1-13 or P1-14 build on the event stream), then Finding 4 and Finding 3 (both feed P1-10's DoD), then Finding 2 (before P1-7 adds to the same hot path), then the auto-fixables (5, 6, 7, 10), with 8 and 9 settled whenever the user has bandwidth for two small semantic calls.
- **Findings 6 and 7 are one work item in practice** — fixing the completeness check is what stops the spec drifting again.
- **Four findings need a user/Opus decision and must not be decided by a Sonnet fixing session:** 1 (auth mechanism for the internal endpoints), 3 (accept the availability change vs. restore read availability — and note the *user personally ratified* the property that changed), 4 (lease renewal strategy), 8 (org-detachment semantics). Finding 2 and Finding 9 are half-and-half: the documentation correction is mechanical, the code change is a judgment call.
- **Verification method, for reproducibility:** Finding 1 was proven with unauthenticated `curl` against a real server plus `psql` confirmation of the injected `ref`/`outbox` rows and `sent_at`; Finding 2 with `ALTER ROLE platform SET log_statement='all'` and query counting across three identical requests; Finding 3 by stopping the Postgres container with the server live. **All probe data was removed and all settings reverted** — the dev stack is healthy and `organization`/`ref`/`outbox`/`repository` are all back to zero rows.
