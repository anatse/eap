# Phase 5 — Context & Decisions Log

Append-only. See `tasks/phase-5-geo-replication.md` for the task table and this phase's own entry-check survey (the Mirror-Service-reuse decision for Region B's `RepositoryStorage`, the `wal_level`/MinIO-replication environment findings, and the "two regions simulated on one machine, named honestly" framing) — not duplicated here.

## Phase kickoff (2026-08-16)

User picked Phase 5 directly (offered Phase 5 — Geo-Replication / Workstream B — Migration & Import, after Phase 7 was fully closed out, verified green across the whole `cargo test --workspace` suite, and live-verified tool-by-tool against the real running demo server — including a real live bug found and fixed along the way, `search_indexer`'s cold-start backfill gap).

**The one real design gap in `ARCHITECTURE.md` §4.7's own "forward-looking sketch, not a committed design" is resolved here rather than carried forward as an open question**: the sketch's own diagram never says where Region B's git *objects* (`RepositoryStorage`, distinct from `BlobStore`/LFS) come from — only Postgres and object storage cross into Region B. Reusing the Mirror Service's existing push-mirror mechanism (already built, §4.7 point 2, Phase 3) is the resolution: it needs zero new git-transport code, and it is a genuinely correct fit — a push-mirror's whole job is "keep a second location's refs/objects current with a source," which is exactly Region B's own requirement, just aimed at a Region-B-local platform instance instead of an external remote. Recorded as a real architectural decision, not deferred.

**Two real environment prerequisites found by checking directly, not assumed:**
1. The dev Postgres (`pgvector/pgvector:pg17`) currently runs with `wal_level = replica` (confirmed via `SHOW wal_level` against the live instance) — logical replication needs `wal_level = logical`, a one-line config change plus a restart, not a schema change.
2. No MinIO client is installed in this environment — `mc` resolves to `midnight commander` here, a real naming collision (not a `PATH` bug) found by running `which mc` and getting `alias mc='. /usr/libexec/mc/mc-wrapper.sh'` back. The real MinIO client is a single static binary, confirmed downloadable from `dl.min.io` (network reachable, same as every other outbound-fetch spike this project has already done).

**Both regions are simulated on this one host, named the same way `ARCHITECTURE.md` §7's P1-10 entry already named its own sshfs-for-NFS substitution**: real, separate Postgres/MinIO/platform-process instances with real network replication between them, but not real cross-continent latency or a real second failure domain. This is stated up front so no later task's own DoD accidentally implies more than what's actually been proven.

No tasks started yet — this entry records the kickoff survey only.

## P5-1 + P5-2 done: real Postgres logical replication + real MinIO cross-region bucket replication (2026-08-16, same day)

Both built and proven live in one pass, following straight from the entry-check survey above.

**P5-1**: `k8s/dev-stack/postgres.yaml` gained `wal_level=logical` (plus real sender/slot headroom) via `args`, not `command` — kept the official image's own entrypoint/first-run `initdb` behavior untouched. A genuinely separate second Postgres, `postgres-region-b` (own PVC/PV, `hostNetwork` port 5433), schema-matched via a real `pg_dump --schema-only | psql` round trip. `CREATE PUBLICATION region_b_pub FOR ALL TABLES` / `CREATE SUBSCRIPTION region_b_sub` — real logical replication, initial sync copied all 3 pre-existing repositories automatically. Lag measured for real: ~8.8ms for a single-row insert, ~8.7ms after a 50-row concurrent burst (fired via 50 parallel `psql` connections) landed, ~45ms total wall time start-to-fully-replicated.

**P5-2**: a real second MinIO, `minio-region-b` (ports 9100/9101). The real `mc` client (not installed beforehand — `mc` resolves to `midnight commander` in this environment, a genuine naming collision, not a `PATH` bug; downloaded the real static binary from `dl.min.io`) configured real server-side bucket replication: versioning enabled both sides, a replication rule (`delete,delete-marker,existing-objects` included) from region-a to region-b. A real uploaded file appeared on the target with byte-identical content in ~53ms (poll-bounded).

Both `postgres-region-b`/`minio-region-b` survived the primary Postgres's own `wal_level` restart with zero data loss (`SELECT count(*) FROM repository` unchanged, demo server `/healthz` still `ok` throughout).

## P5-3 done: git-object regional sync — a real gap found and closed, not just wired up (2026-08-16, same day)

Started from this file's own entry-check decision (reuse the Mirror Service's push-mirror mechanism for Region B's `RepositoryStorage`) — and immediately found that decision's own premise ("zero new git-transport code") was wrong. `GitBackend::push_to_remote` was a real unimplemented placeholder since P3-T7, `mirror_scheduler.rs`'s own doc had already named push-mirroring as unbuilt future scope, and the REST API had no way to ever create a push-direction mirror at all. Recorded honestly rather than silently patched over — the *decision* (reuse mirroring) was right; the *premise* (that mirroring already supported push) was not, and that distinction is worth keeping for future scoping surveys on this project: read the actual code path a "reuse existing X" decision leans on before trusting it's complete, not just that X exists.

**What got built, real not stubbed**: `push_to_remote` now runs a real `git push`, diffing the remote's own ref state before/after via a new `git ls-remote`-backed helper (there's no local view of a remote's refs the way `fetch_from_remote` has for its own repo, so the diff has to go over the wire) — mirrors `fetch_from_remote`'s own before/after shape one level removed. `apps/server::push_mirror_indexer` is a new `RepositoryUpdated`-triggered Kafka consumer (shared `group.id`, one real push per event, not N racing nodes), the concrete mechanism `ARCHITECTURE.md` §4.7's own sequence-diagram note already named ("push-mirrors ... react to `RepositoryUpdated` directly ... no polling needed") but never had code behind. `CreateMirrorRequest.direction` (`"pull"`/`"push"`, default `"pull"`, zero behavior change for any existing caller) is the one new REST surface.

**Real end-to-end proof, not a unit-level shortcut**: a real push mirror created via the real REST route, a real `git push` into the source repo through the real outbox → Kafka → `push_mirror_indexer` pipeline, landing on a real independent bare repo (standing in for a region-B platform's own git endpoint) — content read back and asserted byte-for-byte, not just a matching ref oid. `cargo test --workspace` clean (193 in `apps/server`, up from 192; 56 in `git`, up from 54), `lint-deps` clean, zero new clippy warnings.

Remaining tasks: P5-4 (region-aware request routing) and P5-5 (RPO/RTO documentation + a real promotion drill).

## P5-4 done: region-aware request routing, real reverse-proxying (2026-08-16, same day)

`region_role`/`primary_base_url` are plain strings on `AppConfig`, matching every other config field's own convention here — parsed once into a real `state::RegionRole` enum at startup, with a loud panic (not a silent fallback) on an unrecognized value or a `read_replica` node missing its forwarding target. `region_forwarding.rs`'s own outermost middleware layer is a complete no-op for `Primary` (default) nodes — checked first, before anything else.

**The one real subtlety, worked out rather than assumed**: git's smart-HTTP protocol means "is this a write" isn't just an HTTP-method question. A push's own ref-discovery preflight (`GET .../info/refs?service=git-receive-pack`) is a `GET`, but it has to land on the *same* backend the follow-up `POST` will, or a client could negotiate a push against the replica's own (potentially lagging) ref state while the real push lands on the primary. Both legs are forwarded together; a plain fetch's own preflight (`service=git-upload-pack`) stays local, a genuine read.

**Testing this honestly required working around a real, previously-known gotcha rather than a new one**: `test_support::ephemeral_db_pool()` is one database shared by every test in the binary (documented since `UI-3a`'s own entry), so a Postgres-row check can't distinguish "landed on the primary" from "landed on the replica" — both share the same table. The fix was to test with a *repository create* instead of just an org create: `git init --bare` happens on whichever process's own handler actually runs it, and each region in the test has a genuinely separate real `repo_root` tempdir — checking which region's own disk holds the real bare repo afterward is a signal Postgres-sharing can't muddy. A first draft of this test used two `test_state_real_db` calls and swapped `state.db_pool` on the second one to "reconnect" a rebuilt region-B state after simulating a primary restart — caught before landing that this doesn't actually rewire `authorizer`/`identity_provider`/etc., which hold their own `Arc<PgPool>` clones from construction time; fixed by testing "read survives an unreachable primary" and "write reaches a real live primary" as two separate tests, each building its states exactly once.

`cargo test --workspace` clean (201 in `apps/server`, up from 193), `lint-deps` clean, zero new clippy warnings. `README.md` documents `APP_REGION_ROLE`/`APP_PRIMARY_BASE_URL`.

Remaining: P5-5 (RPO/RTO documentation + a real promotion drill) — the last task in this phase's own file.

## P5-5 done: RPO/RTO measured for real, `docs/geo-replication.md` (2026-08-16, same day)

A real, timed promotion drill against the live dev-stack, not a design estimate: `DROP SUBSCRIPTION region_b_sub` on `postgres-region-b` (~26ms), then a real independent write with nowhere else to go but Region B's own database (~10ms) — confirmed present on Region B and absent from Region A via direct query on both sides. ~40ms total for the metadata store's own promotion, named honestly for what it does and doesn't cover (excludes human decision time, the platform-process redeploy step, and DNS/LB re-pointing — real, separate costs a single Postgres-level number can't capture).

Replication restored afterward, for real, so the dev-stack stays in its normal demonstrable state for future sessions: `CREATE SUBSCRIPTION ... WITH (copy_data = false)` (the publication survives a dropped subscription; a fresh full resync would hit primary-key conflicts on rows already present from before the drill) — reverified live with one more real write propagating end to end.

`docs/geo-replication.md` is the real runbook: topology, the RPO table (P5-1/P5-2's own measured lag numbers, plus an honest gap noted for git-object push-mirror lag — not independently re-measured this pass, `search_indexer`'s own ~28–32ms freshness-lag baseline offered as the closest comparable number rather than assumed equivalent), the exact promotion commands, and an explicit "what this runbook does not cover" section (object-storage/git-object promotion drills, SSH-transport write forwarding, and the restated multi-writer-stays-out-of-scope non-goal).

**This closes Phase 5's own task file — all five of P5-1 through P5-5 done, real infrastructure standing (`postgres-region-b`, `minio-region-b`, both live), real code shipped (`push_to_remote`, `push_mirror_indexer`, `region_forwarding`), and every claim in this log backed by something actually run, not estimated.**
