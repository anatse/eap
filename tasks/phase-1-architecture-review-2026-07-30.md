# Phase 1 — Cross-Architecture Consistency Review (2026-07-30)

**Reviewer:** Opus 5 session, run as a background subagent in an isolated worktree.
**Scope:** `ARCHITECTURE.md` vs. the code at commit `60eb226` (P1-10). Primary target: everything built since the 2026-07-28 review landed — **P1-7** (branch protection), **P1-8** (forks), **P1-9** (`BlobStore`), **P1-10** (shared FS + multi-node + the PAT auth cache). Secondary pass over the ten remediation commits (Findings 1–10) to check they still hold with four task slices built on top of them.
**Method:** read the compass, both task files, and both prior review/context logs end to end; then read every source file the four slices touched, against `ARCHITECTURE.md`'s claims rather than against the context log's summary of them. One finding (Finding 1) was proven by **running real `git`** against a throwaway repo, not by reading — see its evidence block.
**Status of this document:** findings only. **Nothing was fixed, and no source file was modified.**

---

## Summary

**Eleven findings: four auto-fixable, six need a decision, one split.** The previous review's shape does not repeat: the mechanisms that round fixed (`GATED_ROUTES`, the OpenAPI completeness derivation, mTLS on `/internal/hooks/*`, the write lease's scope, the outbox shard key) **all held under three more slices of new routes and new hook steps** — P1-7 and P1-8 each added their route registrations to `GATED_ROUTES` and `openapi.yaml` in the same commit, and I verified that by diffing `build_app`'s real `.route()` list against both, not by trusting the log. That discipline worked.

The problem this time is different and sharper: **two of the new security-relevant mechanisms don't do what their own documentation says they do, and in both cases the test that was supposed to prove it cannot distinguish the working case from the broken one.**

- **Finding 1** is the serious one. `git receive-pack` quarantines incoming objects in `objects/tmp_objdir-incoming-*` until `pre-receive` returns. The branch-protection check runs in the *server* process, which opens the bare repo by path and therefore **cannot see the pushed objects at all** — so `GitBackend::merge_base(old, new)`, the `gix` implementation P1-7 built specifically for this, fails on every real push, and every non-creation update is classified as "not fast-forward." With `block_force_push` defaulting to `true` (`branch_protection.rs:50`), a team that protects `main` with the documented defaults finds that *no non-admin can push to it at all*. I confirmed the quarantine behaviour by running real pushes through a real `pre-receive` hook on git 2.55 (evidence below). P1-7's end-to-end test walks four cells of the rejection matrix and never the one this breaks.
- **Finding 2** is the security-sensitive half of the brief. The new PAT stale-answer fallback is right in intent and its two tests are genuinely non-vacuous — but the "only when Postgres is genuinely unreachable" rule is implemented as "on any `Error::Other`", and `Error::Other` is `pat::verify`'s catch-all for *every* sqlx failure including a 5-second **pool-acquire timeout with Postgres fully up and answering**. That is the "slow Postgres, not a hard failure" window the brief asked about, and it is reachable under ordinary load, not just during an outage.

The rest are smaller: two permission-boundary interactions between P1-7/P1-8 and P1-5's deliberate `AllowedUnscoped` carry-forward (Findings 4, 5), a CI gate that cannot pass any more (Finding 6), and four documentation/compass-currency items (Findings 7–10).

**What is genuinely good, and I want to say so before the list of problems:** P1-9 is the cleanest slice in this batch — the "config-only backend selection" claim is proven the only way it can be (same test body, two real backends, nothing but a config value between them), and the streaming guarantee is verified by breaking the write loop rather than by the type signature. P1-10's honesty about the `sshfs` substitution is exemplary and is recorded in the code, the script, and both docs — including the *inconvenient* result (the corruption test passing with the lease disabled). Do not let anyone "tidy" that away.

---

## Findings

### Finding 1 — Branch protection's fast-forward detection never works on a real push: `receive-pack` quarantines the incoming objects, so the server process cannot see them

**Severity: high. Blast radius: P1-7's entire rejection matrix; `GitBackend::merge_base`, which was implemented ahead of schedule specifically for this and currently contributes nothing on the real path.**

**Evidence — code.** `apps/server/src/hooks.rs:273-285` decides fast-forward by calling back into the server's own `GitBackend`:

```rust
let is_fast_forward = if is_creation || old == new {
    true
} else {
    match (Oid::new(old.clone()), Oid::new(new.clone())) {
        (Ok(old_oid), Ok(new_oid)) => {
            match state.git_backend.merge_base(repo_id, old_oid.clone(), new_oid).await {
                Ok(base) => base == old_oid,
                Err(_) => false,          // ← every real push lands here
            }
        }
        _ => false,
    }
};
```

`GitBinaryBackend::merge_base` (`crates/git/src/git_binary.rs:363-377`) does `gix::open(&dir)` on the repository's permanent directory, inside the long-running **server** process. It has none of `receive-pack`'s environment.

**Evidence — verified by running it, not by reading.** A throwaway bare repo, a `pre-receive` hook that re-runs `git cat-file -t $new` with `GIT_QUARANTINE_PATH`/`GIT_OBJECT_DIRECTORY`/`GIT_ALTERNATE_OBJECT_DIRECTORIES`/`GIT_DIR` stripped — i.e. exactly what a separate server process sees — on git 2.55:

```
# push 1 (branch creation)
remote: HOOK: old=0000…  new=92933c9…  ref=refs/heads/main
remote: fatal: git cat-file: could not get object info
remote: HOOK: server-process CANNOT see 92933c9…
remote: HOOK: GIT_OBJECT_DIRECTORY=[…/bare.git/./objects/tmp_objdir-incoming-0lNjw2]
remote: HOOK: GIT_ALTERNATE_OBJECT_DIRECTORIES=[…/bare.git/./objects]

# push 2 (a genuine fast-forward)
remote: HOOK: old=92933c9…  new=9a5a22d…  ref=refs/heads/main
remote: fatal: git cat-file: could not get object info
remote: HOOK: server-process CANNOT see 9a5a22d…
```

The incoming objects live in `objects/tmp_objdir-incoming-XXXXXX`, whose *own* `info/alternates` points back at the main object store — never the reverse. So `gix::open(repo_dir)` in the server resolves `old` and fails on `new`, `merge_base` returns `Err`, and `is_fast_forward` is **`false` for every non-creation ref update that a real client ever pushes**. (The throwaway repo lives only in this session's scratchpad; nothing in the project or the dev stack was touched.)

**What it contradicts.** `ARCHITECTURE.md:755` (§4.4a) states the matrix as fact:

> *"any other update is fast-forward iff `merge_base(old, new) == old` (`GitBackend::merge_base`, real `gix` ancestry — implemented for this, ahead of its originally-guessed Phase 2 owner), and is governed by `block_direct_push` alone if fast-forward, or by `block_direct_push` **or** `block_force_push` otherwise"*

In the running system the first clause never evaluates true, so the second branch is the *only* branch. The practical consequence inverts the feature's documented default: `CreateBranchProtectionRequest::block_force_push` defaults to `true` and `block_direct_push` to `false` (`apps/server/src/branch_protection.rs:44-51`), with the doc comment *"protecting a branch usually means 'don't let it be force-pushed or deleted,' not 'nobody but an admin may touch it at all.'"* — but that is exactly what a default-configured rule now does.

Note the failure is **fail-closed**, so this is a correctness/usability defect, not a security hole. That is also why it is easy to miss.

**Why the test can't catch it.** `branch_protection_rejects_direct_and_force_pushes_unless_the_pusher_is_admin` (`apps/server/src/main.rs:1509-1613`) walks four cases against `feature/*` (`block_direct_push=false, block_force_push=true`): a **creation** by `dev` (allowed — `is_creation` short-circuits before `merge_base`), an **amended force-push** by `dev` (rejected), the same force-push by an admin (allowed), and an unprotected branch. **The one cell that distinguishes working from broken — an ordinary fast-forward push by a non-admin to a force-push-only-protected branch — is never exercised.** The context log's "verified by breaking … forcing fast-forward detection to always report `true`" is real and caught something; forcing it to always report `false` (which is what quarantine does) would have failed nothing. This is the Finding-6 class again in a new place: a test verified in one direction only.

**Recommended direction — NEEDS A DECISION.** Three genuine options, different costs:
1. **Forward the quarantine to the check.** `pre-receive` already has `GIT_OBJECT_DIRECTORY`/`GIT_ALTERNATE_OBJECT_DIRECTORIES` in its environment; pass them as headers and have `merge_base` open the repo with them applied (`gix` supports overriding the ODB paths). Keeps one authority for ancestry, costs a small `GitBackend` signature change.
2. **Do the ancestry test inside the hook**, with `git merge-base --is-ancestor "$old" "$new"` (which *does* see the quarantine, since it runs in receive-pack's environment) and send the verdict as a header. Cheapest and provably correct, but splits policy evaluation across the shell script and the server.
3. **Accept it and correct §4.4a** to say that any non-creation update is treated as non-fast-forward — honest, but it makes `block_direct_push`/`block_force_push` indistinguishable in practice and retires `merge_base`'s only caller.

I'd point at (1) or (2); (3) should not be chosen silently. **Whichever is chosen, the missing matrix cell must get a test** — a non-admin fast-forward push to a `block_force_push`-only branch that must *succeed* — or the fix is unverifiable.

---

### Finding 2 — The PAT stale-auth fallback fires on far more than "Postgres is unreachable": a revoked token can keep authenticating whenever the connection pool is merely saturated

**Severity: high (security). Blast radius: every PAT-authenticated request; the P1-3 DoD's "revoked/invalid PAT rejected immediately"; §3.3's own P1-10 correction note.**

**Evidence — code.** `crates/auth/src/lib.rs:598-611`:

```rust
match pat::verify(&self.pat_pool, &creds.secret).await {
    Ok(subject) => { self.pat_verify_cache.insert(creds.secret, subject.clone()); Ok(Claims::from_subject(subject)) }
    Err(e @ (Error::Other(_) | Error::Io(_))) => match self.pat_verify_cache.get_stale(&creds.secret) {
        Some(subject) => { tracing::warn!(...); Ok(Claims::from_subject(subject)) }
        None => Err(e),
    },
    Err(e) => Err(e),
}
```

The eligibility test is the *error variant*, and `pat::verify` funnels **every** sqlx failure into one stringly-typed `Error::Other` (`crates/auth/src/pat.rs:89`):

```rust
.map_err(|e| Error::Other(format!("failed to look up PAT: {e}")))?;
```

That single arm covers, at minimum:
- **`sqlx::Error::PoolTimedOut`** — the pool's `acquire_timeout` is 5s (`apps/server/src/main.rs:138-142`, and now `test_support` too). With Postgres **fully up and answering**, a load spike past the pool's connection ceiling produces this. Postgres would have said "revoked"; the code serves the stale success instead.
- **`PoolClosed`**, statement errors, decode errors, lock waits.
- `Error::Other` is *also* produced one line further on, from a path where Postgres answered perfectly: `PasswordHash::new(&token_hash).map_err(|e| Error::Other(format!("stored PAT hash is corrupt: {e}")))?` (`pat.rs:103`) — a corrupt stored hash falls back to a cached success, skipping argon2 verification entirely.

`Error::Io` in the fallback arm is dead: `pat::verify` never constructs it.

**What it contradicts.** `ARCHITECTURE.md:190` (§3.3), added by P1-10 itself:

> *"PAT verification needed a stricter rule than repo-address/org-path resolution: it must fall back only when Postgres is genuinely unreachable, **never** when Postgres gave a real, current answer (a revocation), or a cached success would let a revoked token keep authenticating."*

and `ARCHITECTURE.md:934` (§4.9): *"a stale-answer fallback for `auth::pat::verify` that falls back only on genuine unreachability, never on a real revocation."* The code does not implement "genuinely unreachable"; it implements "any error that isn't `InvalidInput`", which is a strictly larger set that includes Postgres being up and healthy.

**The two tests are good and still don't cover this.** `a_warm_cache_entry_does_not_let_a_revoked_pat_keep_authenticating` (`lib.rs:702-723`) is a real, non-vacuous test — it would fail immediately against a naive `get_or_refresh`, which is exactly the bug it was written for. But it only exercises **revocation with Postgres up**. `authenticate_falls_back_to_the_last_verified_answer_when_postgres_is_unreachable` (`lib.rs:672-692`) simulates the outage with `pool.close()`, which yields `PoolClosed` → `Error::Other` — so what it actually proves is "the fallback fires on `Error::Other`", which is the over-broad behaviour, not the narrow one the doc claims. **The intersection — revoked *and* a non-`InvalidInput` failure — is untested and is the exploitable case.**

**Recommended direction — NEEDS A DECISION.** This is a real security/availability tradeoff and should not be picked by a fixing session:
- **(a) Narrow the classification at the source.** Give `pat::verify` a distinct error for "could not reach the database" (match on `sqlx::Error::{Io, PoolTimedOut, PoolClosed, Tls}`) versus "the database answered and something else went wrong," and make only the former fallback-eligible. Correct, but it is a judgment call whether `PoolTimedOut` counts as unreachable — arguably it *is* unavailability from the caller's point of view, which is precisely why the choice belongs to the user.
- **(b) Bound the fallback by a health signal rather than by error shape** — e.g. only serve stale if a recent liveness probe has also failed. Stronger, more machinery.
- **(c) Accept it and correct §3.3/§4.9** to say "falls back on any backend failure, including a saturated pool," and state the revocation window that implies.

Whatever is chosen, add the missing test: revoke a token, then make the *lookup* fail with a non-`InvalidInput` error, and assert the outcome the decision picks.

---

### Finding 3 — The PAT cache is unbounded, never invalidated, and keyed by the plaintext token

**Severity: medium. Blast radius: process memory over a long-running node; the credential-hygiene posture §4.10 and P1-3's DoD establish.**

**Evidence.** `crates/auth/src/lib.rs:555` / `:560`:

```rust
pat_verify_cache: common::StaleWhileErrorCache<String, String>,
// …
Self { keycloak, pat_pool, pat_verify_cache: common::StaleWhileErrorCache::new(Duration::ZERO) }
```

Three separable properties, all confirmed by reading `crates/common/src/stale_cache.rs`:

1. **No expiry at all.** `get_stale` (`stale_cache.rs:111-113`) reads the map directly and never consults `ttl`; `insert` (`:119-121`) only resets `cached_at`, which nothing then reads on this path. The `Duration::ZERO` TTL is documented as deliberate ("irrelevant to this field") — and it is, which is the point: **an entry, once written, is valid for the life of the process.** A PAT that authenticated once on node A can keep authenticating on node A during any qualifying failure, forever after — including after it was revoked, after it expired, and after its row was deleted.
2. **No invalidation hook.** `StaleWhileErrorCache::retain` exists and is used for `org_path_cache` (`crates/auth/src/authz.rs:555-557`). Nothing anywhere calls it on `pat_verify_cache`; `pat::revoke` (`pat.rs:116-123`) is a bare `UPDATE` and knows nothing about the cache. There is no `PolicyChanged`-style event for credential revocation either.
3. **No bound on size, and the key is the credential.** `HashMap<String, String>` where the key is the full `pat_<id>_<secret>` string as presented. Growth is bounded only by the number of distinct valid PATs the node has ever served — not a DoS vector (only *successful* verifications are inserted), but genuinely unbounded over a process lifetime. More importantly, the process now holds a **long-lived plaintext credential store**: a core dump, a heap inspection, or any future debug/diagnostic dump exposes every PAT presented to that node.

**What it contradicts.** P1-3's DoD — *"DB-inspection test asserts a PAT is stored only as an argon2 hash"* — and §3.3's `argon2` (hash-at-rest) framing are about persistence, so this is not a literal violation; but §4.10's blast-radius principle (*"a compromised service that can read `SECRET` rows still only has ciphertext"*) is the same instinct applied one layer up, and this cache runs against it. Neither the P1-10 context entry nor §3.3's correction note mentions retention, bounding, or the key's contents at all.

**Recommended direction — split.**
- **AUTO-FIXABLE:** key the cache on a fast hash of the secret (SHA-256 of `creds.secret`) instead of the secret itself. Zero behaviour change, removes the plaintext-credential-in-memory property outright. Do this regardless of what happens to the rest.
- **NEEDS A DECISION:** what the maximum acceptable post-revocation window is during an outage. The current answer is "unbounded," which nobody chose. Candidates: a real staleness ceiling on the fallback (the same shape `KeycloakJwtVerifier::max_staleness` already uses, `lib.rs:321` — a precedent in this very crate for exactly this question, and it fails *closed*), and/or an LRU bound.

---

### Finding 4 — Branch protection is a complete no-op on org-less repositories, and any authenticated caller can administer its rules there

**Severity: medium. Blast radius: P1-7's whole enforcement layer on the repository shape that is still the default.**

**Evidence.** `apps/server/src/hooks.rs:294` decides the admin override with:

```rust
let is_admin = state.authorizer.enforce(&claims, Resource::Repository(repo_id), Action::Admin).await.is_ok();
```

`CasbinAuthorizer::enforce` returns `Ok(Decision::AllowedUnscoped)` — not an error — for any repository with `org_id IS NULL` (`crates/auth/src/authz.rs:495-503`). So `is_admin` is **`true` for every authenticated caller** on an org-less repo, and the loop `continue`s past every rule. The same applies to the admin API: `branch_protection::authorize` (`apps/server/src/branch_protection.rs:93-101`) uses `.map_err(authn::forbidden)?`, so `Ok(AllowedUnscoped)` passes — any authenticated caller can create, list, and delete branch-protection rules on any org-less repository.

Net effect: on an org-less repo, anyone can write rules, and the rules bind nobody. The feature presents a working admin API and silently enforces nothing.

**What it contradicts.** §4.4a's own framing of what branch protection *is* (`ARCHITECTURE.md:752`):

> *"a repository's `branch_protection` rows answer the narrower question this section always said existed one level down: 'what can they do to *this ref*,' **independent of whether they hold `write` on the repository at all**."*

Independence is the stated design property, and the implementation makes branch protection strictly subordinate to the org-role system's unscoped escape hatch. §4.4a:738 does record that org-less repos are *"outside the policy universe"* as a deliberate P1-5 carry-forward — but that note is about `ORG_ROLE_BINDING`, written before branch protection existed, and P1-7's own writeup (context log, §4.4a's `BRANCH_PROTECTION` block) never mentions the interaction.

**Recommended direction — NEEDS A DECISION.** This is a governance-semantics question, the same class as the previous review's Finding 8:
- treat branch protection as genuinely independent — evaluate rules for org-less repos and require a *real* `admin` (which no one holds on an org-less repo, i.e. the rule becomes absolute);
- or refuse to create branch-protection rules on org-less repositories at all, so the admin API stops implying enforcement that doesn't happen (cheapest, honest, and mirrors the "forbid rather than invent a rule" call made for Finding 8);
- or accept it and say so explicitly in §4.4a next to the `AllowedUnscoped` note.

At minimum, `Decision::AllowedUnscoped` should not be silently equivalent to "holds `admin`" — `.is_ok()` erases a distinction the type deliberately encodes.

---

### Finding 5 — `POST /repos/{id}/fork` with no `org_id` republishes an org-scoped repository's full history into the org-less, open-to-any-authenticated-caller space

**Severity: medium-high (confidentiality). Blast radius: §4.6's permission model; every org-scoped repository any principal holds `read` on.**

**Evidence.** `apps/server/src/repos.rs:160-173`:

```rust
if let Err(e) = state.authorizer.enforce(&claims, Resource::Repository(source_id), Action::Read).await {
    return authn::forbidden(e);
}
if let Some(org_id) = req.org_id {                       // ← the destination check is inside `if let Some`
    if let Err(e) = state.authorizer.enforce(&claims, Resource::Organization(OrgId::new(org_id)), Action::Admin).await {
        return authn::forbidden(e);
    }
}
```

`ForkRepoRequest.org_id` is `Option<Uuid>` with `#[serde(default)]` (`repos.rs:56-60`), so omitting it creates an **org-less** fork — and an org-less repository is `AllowedUnscoped` for `read` *and* `write` to any authenticated identity (`authz.rs:495-503`, §4.4a:738). The fork is not an empty shell: `create_repo_as_fork` writes `objects/info/alternates` at the network root and **seeds every ref from the source's `git for-each-ref`** (`crates/git/src/git_binary.rs:243-270`), so the fork serves the source's entire history over Smart HTTP from the moment it is created.

So a `Reader` on `acme/platform/secret-service` can, with one authenticated `POST` and no other privilege, make that repository's complete history clonable and pushable by every authenticated principal on the platform. This is structurally the same shape as the previous review's Finding 8 (a subtree escaping the org tree through a door that only checked the near side), one level down.

**What it contradicts.** §4.6's permissions bullet (`ARCHITECTURE.md:788`) covers only the write direction — *"Creating a fork never implicitly grants write access back to upstream"* — and §4.6's P1-8 block (`:797`) restates the two checks as implemented. Neither addresses whether a fork may *relax* the confidentiality of the content it shares an object store with, which is the property that actually changed. `ARCHITECTURE.md:727` (§4.4a) says repository/branch policy layers on top of the org hierarchy "as the most specific level of all"; a fork that lands outside the hierarchy has no such level.

The existing test `forking_a_repository_requires_read_on_the_source` (`main.rs:737`) correctly proves the source-side gate and, by design, says nothing about the destination.

**Recommended direction — NEEDS A DECISION.** Candidates, each a different stance:
- a fork of an org-scoped repository must name an `org_id` (no fork into the unscoped space at all);
- a fork inherits the source's `org_id` when none is given;
- forking an org-scoped repo requires `admin` (not `read`) on the source, matching "you may relocate this content" rather than "you may read it".

Related and worth deciding at the same time: the fork and its network root share one object store via `alternates`, so any future "delete the network root" or per-repo GC has to reason about a fork that may sit under different permissions. §9 already flags fork-network storage growth; it does not flag fork-network *permission* divergence.

---

### Finding 6 — `cargo test --workspace` can no longer pass in CI (or on a fresh clone): P1-9 and P1-10 added tests that hard-require resources nothing provisions

**Severity: medium. Blast radius: the "workspace green" gate every task row since P1-1 claims to have met.**

**Evidence.** `.github/workflows/ci.yml` runs exactly four steps after the stack is healthy: `./scripts/migrate.sh`, `cargo build --workspace --all-targets`, `cargo run -p xtask -- lint-deps`, `cargo test --workspace`. It never runs `scripts/init-minio-bucket.sh` (added by P1-9) or `scripts/setup-shared-fs-mount.sh` (added by P1-10). `README.md:44-45` lists only `migrate.sh` and `cargo test --workspace`.

The affected tests are **not** `#[ignore]`d, and they `assert!` rather than skip — deliberately, and the reasoning is right (`crates/storage/src/lib.rs:374-396`: *"deliberately not silently skipped, since a silently-skipped test would be a green suite that proved nothing"*). But the consequence is that they hard-fail without the manual setup:

- shared-FS mount required by `crates/storage`'s `repository_storage_contract_suite_passes_over_a_real_shared_fs_mount` (`storage/src/lib.rs:309`) and, via `shared_fs_repo_root()` (`apps/server/src/main.rs:1910-1923`), by **seven** `apps/server` tests: `concurrent_pushes_from_two_real_nodes…`, `a_second_real_nodes_push_genuinely_waits…`, `pushes_to_different_repos…`, `a_clone_from_one_node…`, `a_push_from_one_node…`, `lease_renewal_from_one_real_node…`, `fencing_on_one_real_node…`.
- MinIO `blobtest` bucket required by `contract_suite_passes_against_real_minio` and `presigned_get_and_put_round_trip_against_real_minio` (`crates/storage/src/blob.rs:222`, `:231`).

**What it contradicts.** `IMPLEMENTATION_PRINCIPLES.md` §4's DoD, and P1-1's row (*"an xtask/`cargo-deny` lint fails the build on a forbidden edge; workspace green"*) — the CI job is what makes "workspace green" a gate rather than a claim. Each of P1-7…P1-10's context entries records `cargo test --workspace` green locally, which is true on a box where the mount and bucket happen to be up.

**Recommended direction — AUTO-FIXABLE, with one small decision inside it.** Add the two provisioning steps to `ci.yml` and to `README.md`'s quick-start. The decision worth naming rather than assuming: `sshfs`/FUSE availability on a GitHub-hosted runner is not something this repo has verified (`ci.yml`'s own header already admits the workflow has never had a real green run) — if it isn't available, the shared-FS tests need a documented `--skip` in CI plus a note that they are a local/staging gate, which is a weaker claim than the task row currently makes.

---

### Finding 7 — A fresh fork's seeded refs never reach the `REF` read-model

**Severity: low-medium. Blast radius: §4.8's commit/branch index, §4.4's ERD, and anything Phase 2 builds on `REF`.**

**Evidence.** `create_repo_as_fork` seeds the fork's refs by shelling out to `git update-ref` **from the server process** (`crates/git/src/git_binary.rs:255-270`). `git update-ref` does fire the `reference-transaction` hook the fork just had installed — but that hook is guarded by `[ -n "$APP_INTERNAL_REF_CALLBACK_URL" ]` (`git_binary.rs:153`), and that variable is only ever set on the CGI subprocess by `serve_smart_http` (`crates/git/src/smart_http.rs:140`). In the server's own environment it is unset, so the hook exits 0 and mirrors nothing.

`apps/server/src/refs.rs:106`'s `reconcile` exists precisely for this class of divergence and is called from nowhere but its own test (`refs.rs:214`).

Result: every fork has a full ref set on disk and **zero rows in `REF`** until someone pushes to it.

**What it contradicts.** `ARCHITECTURE.md:184` (§3.3): *"a `reference-transaction` hook (git ≥ 2.28) fires on every ref transaction and mirrors the committed result into `REF`, lead-keyed by `repo_id` (§4.12), giving §4.4/§4.8 the queryable ref state they need."* Divergence is stated to be reconcilable, which it is — but nothing reconciles.

**Recommended direction — AUTO-FIXABLE.** Either call `refs::reconcile` from `repos::fork_repo` after `create_repo_as_fork` succeeds (`GitBackend::list_refs` already gives the truth), or set the callback env vars for the seeding subprocess. The first is cleaner: it keeps `crates/git` unaware of the read-model. Add a test asserting a fresh fork's `REF` rows match `git for-each-ref` — the existing `push_mirrors_refs_into_the_read_model_matching_git` is the exact shape to copy.

---

### Finding 8 — §3.4 (the Level-4 "Code" compass) is stale for everything P1-7 and P1-8 built

**Severity: low. Blast radius: the section `ARCHITECTURE.md` itself calls the compiler-enforced contract; a cold-start session reading §3.4 will be misled about what exists.**

**Evidence.** Four items, all in the §3.4 code block:

| `ARCHITECTURE.md` | says | reality |
|---|---|---|
| `:355` | `create_repo_as_fork(...)` — `// not yet implemented — P1-8` | implemented, `git_binary.rs:237` |
| `:366` | `merge_base(...)` — `// not yet implemented — Phase 2 review-service` | implemented, `git_binary.rs:363` (and `crates/git/src/lib.rs`'s own trait doc *was* updated — the two now disagree) |
| `:408-422` | `pub struct ForkAwareRepositoryStorage<S> { local: S, network_root: Option<S> }`, with an impl body reading `self.local` / `self.network_root` | real shape is `{ inner: S }` plus a `FORK_NETWORK_MARKER_FILE` lookup (`crates/storage/src/lib.rs:140-160`) — a *better* design (one storage instance, no `metadata` edge) that §4.6:794 describes correctly and §3.4 does not |
| `:444-454` | `MetadataRepository` trait sketch | missing `create_fork_repository` / `list_fork_network` (`crates/metadata/src/lib.rs:138`, `:154`), both added by P1-8 |

**What it contradicts.** `IMPLEMENTATION_PRINCIPLES.md` §6 (*"we update `ARCHITECTURE.md` — we don't let the code and the compass silently diverge"*), and §3.4's own preamble: *"These are the traits that the compiler uses to enforce §2's decoupling rules."* P1-8 correctly updated §4.6's prose and left §3.4's code block untouched; the two now describe different designs.

**Recommended direction — AUTO-FIXABLE.** Update the four items. The `ForkAwareRepositoryStorage` sketch in particular should be replaced with the real shape and a one-line note on *why* (a marker file rather than a second storage handle is what keeps `storage → metadata` from ever being needed) — that reasoning is load-bearing and currently lives only in the implementation.

---

### Finding 9 — §9's risk register and the Phase-1 exit criteria were not updated by P1-10, and the `sshfs` substitution leaves one exit criterion literally unmet

**Severity: low-medium. Blast radius: the risk register a future session reads to decide what is still open, and the Phase-1 exit gate.**

**Evidence.** P1-10 added a thorough block to §4.9 (`ARCHITECTURE.md:926-935`) and a correction to §3.3 (`:190`), but:

- `ARCHITECTURE.md:1229` (§9 risk #1) still reads *"**(b)** shared-filesystem behaviour is entirely unmeasured (local NVMe only) — **that is P1-10**"*, and lists `merge-base` among the unmeasured items — both now partly false.
- `ARCHITECTURE.md:1234` (§9 risk #1b) still reads *"Two things must hold and **neither is assumed**… that the lease genuinely serialises concurrent pushes from different nodes… and that a lease-holder's writes are visible to the next holder"* — P1-10 proved both (over `sshfs`) and the entry does not say so.
- `tasks/phase-1-enterprise-core.md:5` still says *"Phase 1 adds an **NFS/CephFS mount** (P1-10) … to the compose stack"*. No compose service was added (correctly — the substitute is a script), so the phase header is stale.
- `tasks/phase-1-enterprise-core.md:45` (Phase 1 Exit Criteria): *"shared `RepositoryStorage` **validated on NFS/CephFS** with latency measured against local NVMe."* It was validated on `sshfs`. The substitution is honestly recorded everywhere else — it just was not reflected back into the criterion it satisfies-or-doesn't.

**What it contradicts.** `IMPLEMENTATION_PRINCIPLES.md` §6 again, and the risk register's own purpose. To be clear: **the substitution itself is not the problem** — it is documented in the script, in both test modules' doc comments, in §4.9's P1-10 block, and in the context log, with the limits stated plainly. The problem is that the two places a future session goes to ask "is this risk still open?" say the opposite of what P1-10 established.

**Recommended direction — split.**
- **AUTO-FIXABLE:** update §9 #1's status block and #1b to record what P1-10 measured, what it measured it *on*, and what remains open (real NFS/CephFS; clone/fetch pack generation; the `RepositoryStorage` bridge, still untouched by P1-10 since the shared-FS tests drive `write_object`/`read_object_range` directly rather than through `gix`). Fix the phase header's compose sentence.
- **NEEDS A DECISION:** whether `sshfs` satisfies the *exit criterion* or whether Phase 1 exits with it explicitly carried forward. Do not let this be decided by whoever happens to write the exit note.

---

### Finding 10 — Branch protection fails **open** on an unreachable check, silently and with no compensating mechanism

**Severity: medium. Blast radius: every protected branch, whenever the internal listener or the client-cert material is unavailable.**

**Evidence.** `crates/git/src/git_binary.rs:74-85`, the second block of `PRE_RECEIVE_HOOK`:

```sh
http_code=$(curl -s -o /dev/null -w "%{http_code}" -X POST "$APP_INTERNAL_BRANCH_PROTECTION_URL" \
  --cert "$APP_INTERNAL_CLIENT_CERT" --key … --cacert … \
  -H "X-Repo-Id: $repo_id" -H "X-Pusher-Subject: $APP_INTERNAL_PUSHER_SUBJECT" --data-binary @- 2>/dev/null)
case "$http_code" in
  200|""|000) ;;        # ← "" = cert file missing/unusable; 000 = nothing listening
  *) … exit 1 ;;
esac
```

An empty `%{http_code}` means curl never dialled — which includes a **missing or unreadable client-cert file**, not just a network failure. On that path the push proceeds with branch protection entirely disabled, `curl`'s diagnostics go to `/dev/null`, the hook prints nothing, and **the server logs nothing because no request ever arrived**. There is no signal anywhere that a security control was skipped. `internal_tls::HookClientPaths::unused()` (`apps/server/src/internal_tls.rs:67-70`) demonstrates the mechanism working exactly this way — seven P1-10 multi-node tests and several older ones push with both hook checks silently disabled.

**What it contradicts — and this is the specific interaction the brief asked about.** `ARCHITECTURE.md:757` (§4.4a) justifies this by equating it with fencing:

> *"Enforced over the same internal mTLS listener as the write-lease fence check (Finding 1/4), called from `pre-receive` right after fencing passes, with the **identical fail-open-on-unreachable/fail-closed-on-a-real-answer posture — an unreachable check must not itself become a way to lock every push out of a repository, the same reasoning already accepted for fencing**."*

The reasons are **not** identical, and the asymmetry matters:
- An unreachable *fence* check degrades to the pre-Finding-4 posture, and the renewal heartbeat (`git_http.rs:129-151`) is still running — there is a second, independent mechanism covering the same property.
- An unreachable *branch-protection* check disables the control outright. There is no second mechanism. And the availability argument is much weaker here: branch protection only applies to repositories whose owners explicitly opted in, so "don't lock every push out" is a smaller cost than for a check that gates all pushes everywhere.

The **sequencing** itself is sound and I checked it specifically: fencing runs first and is read-only (`hooks::fence_check`, a single `SELECT` via `lease::is_held_by`), branch protection runs second and is read-only (`list_rules` + `enforce`), and the branch-protection `curl` is the only consumer of the hook's stdin. If fencing rejects, `exit 1` happens before stdin is read and before any side effect exists to unwind. **There is no ordering hazard between the two — the problem is only the fail-open policy of the second one.** (Note also that a *reachable* check that errors returns `500` from `branch_protection_check` and therefore fails **closed**, which is correct; only unreachability is the hole.)

**Recommended direction — NEEDS A DECISION.** Options: fail closed for branch protection specifically (accepting that a broken internal listener blocks pushes to protected branches only); keep fail-open but make it **loud** (have the hook echo a warning to the pusher's terminal and, better, have the server detect and alarm on the absence of the check); or accept and correct §4.4a to stop claiming the two checks share a justification when they share only a mechanism. Whichever is picked, §4.4a:757's "for the identical reason" should not survive unchanged.

---

### Finding 11 — The real-outage test's "restart Postgres unconditionally" is not panic-safe, and the shared-mount tests leak repositories onto the shared filesystem forever

**Severity: low. Blast radius: the shared dev stack; the shared FS mount.**

**Evidence — cleanup.** `apps/server/src/main.rs:2434-2462`. The design intent is right — the assertions were deliberately hoisted *after* the restart, and the comment says so (*"Restart unconditionally, even if the assertions below are about to fail"*). But the window between `compose stop postgres` and `compose start postgres` still contains two panic paths:

```rust
let outage_result = async {
    let dest_a = tempfile::tempdir().unwrap();   // panics
    let dest_b = tempfile::tempdir().unwrap();   // panics
    let ok_a = tokio::time::timeout(Duration::from_secs(30), try_git_clone(&url_a, …)).await.unwrap_or(false);
    …
}.await;
```

`try_git_clone` itself is `….status().await.expect("failed to spawn git clone")` (`main.rs:562-571`). `tokio::time::timeout(...).unwrap_or(false)` absorbs a *timeout*, not a panic — a panic inside the closure unwinds straight out of the test and **leaves the shared dev Postgres stopped**. The doc comment's "unconditionally" is accurate for assertion failures and not for panics. A `Drop` guard holding the restart is the standard fix and is strictly stronger than reordering.

**Evidence — leaked state.** `shared_fs_repo_root()` (`main.rs:1920-1922`) creates `<mount>/test-<uuid>` and returns a bare `PathBuf` — no `TempDir`, no cleanup, and each of the seven multi-node tests calls it per run. `crates/storage`'s contract test writes straight into the mount root (`storage/src/lib.rs:311`), leaving `<mount>/xx/yy/<uuid>.git` behind. Every `cargo test` run permanently accumulates real bare repositories on the very filesystem §9's #1 risk is about.

**Recommended direction — AUTO-FIXABLE.** A `Drop`-guard for the Postgres restart; a cleanup guard (or an explicit `remove_dir_all` in a scope guard) for the shared-FS roots. Neither changes what any test proves.

---

## Confirmed correct — do NOT "fix" these

Checked specifically this round, found sound. Recorded so a later session doesn't spend time re-deriving or "improving" them.

**The 2026-07-28 remediation held under four more slices — I verified this against the code, not the log:**
- **`GATED_ROUTES` did its job.** `build_app` (`main.rs:242-276`) registers exactly 15 gated (method, path) pairs plus `/healthz` and the git wildcard; `GATED_ROUTES` (`main.rs:360-380`) lists exactly those 15, including all three P1-7 branch-protection registrations and P1-8's `/repos/{id}/fork`. No omissions. The honest doc comment about what the constant can and cannot guarantee (`:331-348`) is still accurate and should not be re-inflated into a "sweep" claim.
- **`openapi.yaml` is complete**, including per-method coverage the completeness test doesn't check: 14 path items covering all 15 registrations plus `/healthz` and `/{path}`, with `get`+`post` on `/repos/{id}/branch-protection` and `get`+`patch` on `/orgs/{id}`. Both new slices updated it in the same commit as the routes.
- **mTLS on `/internal/hooks/*` extended cleanly.** The two new endpoints (`fence-check`, `branch-protection-check`) went onto `build_internal_app` (`main.rs:284-291`), never the public router, and the deliberate absence of `CatchPanicLayer` there is reasoned.
- **`branch_protection`'s changelog follows Finding 5's shard-key precedent** — `PRIMARY KEY (repo_id, id)`, `UNIQUE(repo_id, pattern)`, with §4.12 cited in the changelog itself.
- **`delete_rule` is scoped to `(repo_id, id)`** (`crates/metadata/src/branch_protection.rs:136-148`) and returns `NotFound` rather than a silent success — the same cross-tenant hole `role_bindings::delete_binding` closed, closed again here, and tested both ways.

**Crate boundaries:**
- **§4.1 still holds at the manifest level.** `crates/storage` gained `opendal`/`futures`/`url` (external only — `common` remains its sole workspace edge), `crates/git` gained nothing, and `xtask lint-deps`'s rules (`apps/xtask/src/main.rs:76-93`) still cover the right edges.
- **`ForkAwareRepositoryStorage` genuinely never touches `metadata`.** The `FORK_NETWORK_MARKER_FILE` design (`storage/src/lib.rs:111-160`) is what makes that true, and it is the right call — do not "simplify" it into a Postgres lookup.
- **`storage`'s fork decorator is currently dead on the hot path, and that is fine.** `repo_dir` is the only `RepositoryStorage` method `apps/server`/`crates/git` call; `open_pack`/`read_object_range`/`list_objects` have no production caller. Real fork transparency comes from `objects/info/alternates`, honored natively by `git http-backend` and `gix`. This is honestly recorded in P1-8's entry as forward-looking, and the decorator is properly tested (including that a non-fork repo's miss stays a miss, `storage/src/lib.rs:439`). Don't delete it and don't mistake it for the mechanism.
- **`AppState.storage` (fork-aware) vs `AppState.git_backend` (not)** — `main.rs:86-87`. Harmless and correct: `GitBinaryBackend` only ever calls `repo_dir`, which the decorator deliberately does not redirect. Both resolve to the same path.

**P1-9 (`BlobStore`) — the cleanest slice in this batch:**
- "Config-only backend selection" is proven the only way it can be: one contract-suite body, two real backends, one `BlobStoreConfig` value between them (`blob.rs:192-224`).
- Streaming is real, not merely typed: three separately-wrapped chunks through `put_stream`, verified by breaking the loop.
- Presigning is tested against real MinIO with a **credential-less** client, and the reason `fs` is excluded is the honest one (`opendal-service-fs` has no presign support) rather than a shortcut.
- The `.enable_virtual_host_style()` omission is deliberate and load-bearing for MinIO — the comment at `blob.rs:102-104` should stay.
- No `apps/server` wiring, and the credential-at-rest gap is named explicitly rather than glossed (`blob.rs`, §4.9:924). Correct scoping — there is no consumer yet.

**P1-10's honesty:**
- The `sshfs`-is-not-NFS caveat appears in the script, both test modules, §4.9's P1-10 block, and the context log. Consistent everywhere I checked; no overclaim found in code or docs (Finding 9 is about two places that were not *updated*, not about a false claim).
- The `/proc/mounts` guard instead of `Path::is_dir()` (`storage/src/lib.rs:386-396`, `main.rs:1910-1923`) is the right check and the reason is recorded.
- **The inconvenient result was kept.** `main.rs:2044-2056` records that the corruption test passed three times with the lease bypassed, and correctly declines to read that as "the lease is unnecessary." That is exactly the discipline this project claims; preserve it verbatim.
- The 400ms→3s checkpoint correction in `a_second_real_nodes_push_genuinely_waits…` is a real methodology fix, correctly reasoned (measured ~1.8s baseline, still far under the 30s `acquire_waiting` window).

**Read availability during a Postgres outage is now genuinely restored** — I traced the whole read path: PAT auth falls back (`auth/src/lib.rs:603`), `resolve_repository` falls back (`git_http.rs:233-248`), `org_path_of` falls back (`authz.rs:457-474`), the casbin decision itself is in-memory, and clone takes no lease (`git_http.rs:91`). With a warm per-node cache, a clone genuinely serves. §3.3's claim is true again — subject to Finding 2's caveat about *how* the PAT half decides to fall back.

**Test rigor that is real and should not be second-guessed:**
- `a_warm_cache_entry_does_not_let_a_revoked_pat_keep_authenticating` cannot pass vacuously — it fails against the naive `get_or_refresh` the first cut shipped.
- `fork_creation_time_and_marginal_storage_are_constant_across_parent_sizes` guards its own fixture (`assert!(large_parent_size > small_parent_size * 5)` fires *first* if the fixture stops being meaningful), which is what makes the marginal-storage assertion mean something; the pseudo-random-bytes helper exists because a naive fixture let delta compression erase the difference.
- `merge_base_matches_real_ancestry_including_divergent_and_unrelated_history` covers all three real relationships including `--orphan`. **The function is correct; Finding 1 is about where it is called from, not about this.**
- `matching_rule`'s longest-pattern-wins and non-`refs/heads/` exclusion are unit-tested in both directions.

---

## Notes for whoever picks this up

**Triage order I'd suggest:**

1. **Finding 1** — branch protection's core matrix is wrong on every real push, and P1-7 is marked `DONE`. Nothing else in this list changes what the system does today as much as this. Fix it *with* the missing test (non-admin fast-forward to a force-push-only branch must succeed), or the fix is unverifiable.
2. **Finding 2**, then **Finding 3's auto-fixable half** (hash the cache key — one line, do it regardless of what happens to the rest of Finding 3). These are the security-sensitive ones and Finding 2 is reachable without an outage.
3. **Findings 4 and 5** together — they are the same question asked twice ("what happens at the edge of the org tree"), and answering them separately risks two inconsistent answers. Note the family resemblance to the previous review's Finding 8, which the user answered with "forbid the operation rather than invent a governance rule"; that precedent is available but should not be assumed.
4. **Finding 6** — cheap, and until it lands, every future task row's "workspace green" claim is unverifiable by anyone but the box it was run on.
5. **Finding 10** — decide before anything else layers onto `pre-receive`.
6. The documentation set (**7, 8, 9, 11**) — mechanical, and Finding 8 in particular is cheap now and expensive to reconstruct later.

**Six findings need a user/Opus decision and must not be settled by a Sonnet fixing session:** 1 (how to reach the quarantined objects), 2 (what counts as "unreachable"), 3's second half (the maximum acceptable post-revocation window), 4 (branch protection vs. the unscoped default), 5 (may a fork leave the org tree), 10 (fail-open vs. fail-closed for a security control). Finding 3 and Finding 9 are half-and-half — one half is mechanical, the other is a real call.

**Two smaller items, not worth their own findings but worth fixing while nearby:**
- `a_push_to_a_fork_writes_only_the_forks_own_unique_objects` (`git_binary.rs:761-772`) has a comment describing a `git repack -a -d` step that the test does not actually run. The assertion happens to be right; the comment explains a step that isn't there.
- `ForkAwareRepositoryStorage::fork_network_of` (`storage/src/lib.rs:154-159`) does a blocking `std::fs::read_to_string` inside `async fn`s, on every `open_pack`/`read_object_range` miss and every `list_objects`. Harmless today (no production caller — see Confirmed Correct), but on a shared mount measured at ~250µs/op it would block a tokio worker if those methods ever go on the hot path.

**Verification method, for reproducibility.** Finding 1 was proven by running real `git push` (2.55.0) through a real `pre-receive` hook against a throwaway bare repo in this session's scratchpad, with the hook re-invoking `git cat-file` under a stripped environment to reproduce exactly what the server process sees. **Nothing in the project, the shared dev database, the shared FS mount, or any container was created, modified, stopped, or started** — no `cargo test`, no `cargo build`, no compose command was run. Every other finding is from reading the code against `ARCHITECTURE.md` and the task files.
