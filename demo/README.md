# Demo stand

Runs the real `server` binary against the real target infra (Postgres,
Redpanda, Keycloak, MinIO, Vault) and exercises the platform's own
scenarios over genuine HTTP + `git`, not the Rust test harness's
testcontainers. This is the "run it for real and check it" verification
level above `cargo test`.

## Usage

```sh
./demo/run-demo.sh up      # infra + migrations/init + build + start the server
./demo/scenario.sh          # P1: admin journey, prints PASS/FAIL per step
./demo/scenario_mr.sh       # P2-4: Merge Request lifecycle, same shape
./demo/scenario_reviews.sh  # P2-5: reviews + CODEOWNERS routing, same shape
./demo/scenario_indexer.sh  # P2-6: commit/branch indexer, checked via Postgres (no REST route)
./demo/scenario_check_runs.sh  # P2-8: Check Run API, a PAT-authenticated CI-bot caller
./demo/scenario_merge_gate.sh  # P2-9: Merge Gate, approvals + checks actually blocking/unblocking
./demo/run-demo.sh down     # stop the server (tears down infra too, unless reused)
```

`run-demo.sh up` first checks whether an equivalent stack is already
listening on the expected ports (5432/9092/8081/9000/8200 — the same ones
`docker-compose.yml` at the repo root uses, since `apps/server`'s own
`AppConfig::default()` is built to match them). If so, it reuses that
stack instead of trying to start `demo/docker-compose.yml` (which would
just fail on port conflicts) — and `down` correspondingly leaves a reused
stack running rather than stopping infra this script didn't start.

`docker-compose.yml` in this directory is a self-contained copy of the
root target stack, for a machine where nothing is running yet.

## What `scenario.sh` checks

The same story `apps/server/src/main.rs`'s own
`admin_journey_provision_org_onboard_protect_fork_and_audit` integration
test proves, run here as an external black-box client instead:

1. A real Keycloak-signed JWT (client_credentials grant).
2. Provisioning a root org (auto-grants the creator `Owner`).
3. A repository inside it.
4. Branch protection locking `main` against direct pushes.
5. Onboarding a second identity ("alice", role `developer`) via a role
   binding. She has no real Keycloak user, so her PAT is minted with
   `cargo run -p xtask -- seed-pat` — the real `auth::pat::create` code
   path, not a hand-rolled credential.
6. Alice clones over real HTTP with her PAT.
7. Alice's direct push to the protected `main` is rejected.
8. The owner's (admin) push to the same branch succeeds.
9. Forking the repo.
10. The owner's push shows up in the real audit log (async: outbox relay
    → Kafka → the audit consumer — `scenario.sh` polls for it).

## What `scenario_mr.sh` checks

P2-4's Merge Request lifecycle, over real HTTP against the real server:

1. A repository, and a `main`/`feature` branch pair pushed straight to
   the bare repo over local `git` (never through our HTTP route — the
   fixture doesn't depend on the thing under test).
2. Opening a draft MR (`POST /repos/{id}/merge-requests`).
3. Merging a draft is rejected with a real `409`.
4. `mark-ready` clears the draft flag; the merge then succeeds
   (`POST .../merge`) — status `200`, a real `merge_commit_oid`.
5. Checked against real `git` on the bare repo, not just the JSON
   response: `refs/heads/main` really moved to the merge commit, the
   commit really has two parents, the feature branch's content is really
   in the tree.
6. The `outbox` and `ref` (REF read-model) Postgres rows the merge should
   have produced, queried directly — proving the merge went through the
   same durability/read-model pipeline a real `git push` uses, not a
   parallel one.
7. A merged MR is terminal: closing it afterward is rejected with `409`.

## What `scenario_reviews.sh` checks

P2-5's reviewer tracking + CODEOWNERS routing, over real HTTP:

1. A real `CODEOWNERS` file committed to `main` (`* @global-owner`,
   `/docs/ @doc-team`), and a feature branch touching both a `/docs/`
   path and a path only the global fallback covers.
2. `GET .../codeowners` routes the *real* diff (P2-3's `diff_tree`)
   through the *real* committed file (read via `GitBackend::
   read_blob_at_path`) — `docs/guide.md` → `@doc-team` (the more
   specific rule), `src_change.rs` → `@global-owner` (the fallback).
3. Submitting a review, then changing it: the resubmission updates the
   same row (same `id`) rather than creating a second one.
4. `GET .../reviews` shows exactly one row, reflecting the latest state.

## What `scenario_indexer.sh` checks

P2-6's commit/branch indexer — no REST route (this task's own DoD stops
at the read-model itself), so this pushes two real commits over real
Smart HTTP and then queries `commit_index`/`branch_metadata` in Postgres
directly:

1. Two real commits pushed to `main`.
2. Polls `commit_index` for the second commit — **on a long-running dev
   box, this can take a few minutes**, not because indexing is slow, but
   because `indexer::spawn_consumer`'s consumer group is fresh and
   `auto.offset.reset=earliest` (the correct choice for a real
   deployment — a freshly started indexer must backfill full history).
   It has to work through every `RepositoryUpdated` this session's other
   demo/test runs ever published before reaching the new one — confirmed
   live, once: 285 historical messages correctly retried and
   dead-lettered (their repos' temp directories long gone), zero panics,
   before the fresh commit landed.
3. Both commits indexed, with the real parent link between them.
4. `refs/heads/main` recorded as the real default branch (`resolve_head`,
   not a hardcoded flag).

## What `scenario_check_runs.sh` checks

P2-8's Check Run API, reported by a real PAT-authenticated caller (a
`jenkins-bot` PAT minted via `xtask seed-pat`, standing in for a real CI
system — `ARCHITECTURE.md` §4.2a: "access for CI/CD is just another
identity-path credential"):

1. A real commit, pushed for real.
2. `jenkins-bot` reports a `queued` check (`POST`).
3. The build finishes: `PATCH` the *same* route to `completed`/`failure`
   with real `details_json` and a file/line annotation — updates the
   same check (`id` unchanged), not a duplicate.
4. A second, independent check (`argocd/deploy`) on the same commit.
5. `GET` lists both.
6. `completed` with no `conclusion` is rejected with a real `400`.

## What `scenario_merge_gate.sh` checks

P2-9's Merge Gate — both real dimensions actually blocking, then
actually unblocking, the same real merge attempt:

1. An org-scoped repo (branch protection needs an org) with a real
   `branch-protection` rule requiring 1 approval.
2. An MR is opened; merging it is blocked (`409`, reason names
   approvals) with zero reviews submitted.
3. One real approval is submitted.
4. Still blocked (`409`, reason names the check this time) — a real
   `ci/build` check reported as `failure` on the MR's source-branch tip.
5. The check is re-reported as `success`; the merge now succeeds
   (`200`), a real merge commit is produced, and `refs/heads/main` on
   the bare repo actually moved to it.

Logs: `demo/server.log`. Server PID: `demo/server.pid`. Repo data:
`demo/data/repos` (kept separate from the root `./data/`, so this never
touches a non-demo dev session's own state).
