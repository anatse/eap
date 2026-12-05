# Geo-Replication Runbook (Phase 5)

Real, measured numbers from this dev environment's own real (if single-host-simulated — see `tasks/phase-5-geo-replication.md`'s own entry check) Region A / Region B setup, plus the exact steps a real promotion follows. Not aspirational — every number here came from actually running the commands below against `k8s/dev-stack/postgres.yaml` + `postgres-region-b.yaml` / `minio.yaml` + `minio-region-b.yaml`.

**Explicit non-goal, restated** (`DELIVERY_PLAN.md`'s own Phase 5 exit criterion): multi-writer active-active remains out of scope. This runbook describes a single-write-region topology with one promotable read region, not a live active-active cluster — promoting Region B ends Region A's own write authority for that data, it does not create two simultaneous primaries.

## Topology

- **Region A (primary)**: `postgres` (5432), `minio` (9000/9001), the platform server in `region_role: primary` (the default — `APP_REGION_ROLE` unset).
- **Region B (read replica)**: `postgres-region-b` (5433, real logical-replication subscriber of Region A's `region_b_pub`), `minio-region-b` (9100/9101, real server-side bucket replication target), a platform server started with `APP_REGION_ROLE=read_replica APP_PRIMARY_BASE_URL=<Region A's address>`.
- Git objects (`RepositoryStorage`) reach Region B via the Mirror Service's own push-mirror mechanism (P5-3), not a separate replication channel — every repository on Region A gets a `direction: "push"` mirror config pointed at Region B's own platform endpoint.

## RPO — measured replication lag

RPO (how much committed data a sudden Region A loss could cost) is bounded by how far behind Region B's own replication was at the moment of failure. Measured directly, not estimated:

| Store | Mechanism | Measured lag |
|---|---|---|
| Metadata (Postgres) | Logical replication (`CREATE PUBLICATION`/`CREATE SUBSCRIPTION`) | ~8.8ms, single-row write. ~8.7ms after a 50-row concurrent burst (fired via 50 parallel connections) finished landing — ~45ms total wall time from the first write to full replication. |
| Objects/LFS (MinIO) | Real server-side bucket replication (`mc replicate add`) | ~53ms for a real uploaded file to appear on the target bucket (poll-bounded — `mc replicate status` confirms an online link, zero queued/errored objects at rest). |
| Git objects (`RepositoryStorage`) | Push-mirror, triggered on every real `RepositoryUpdated` event | Bounded by the same outbox → Kafka → consumer pipeline every other event-driven read-model in this codebase uses (`search_indexer`'s own real, measured freshness-lag baseline is the closest comparable number, ~28–32ms push-landed-to-searchable) — not independently re-measured for push-mirroring specifically in this pass; a real, named gap, not claimed equivalent without evidence. |

Under normal operation (replication caught up, no backlog), **RPO is on the order of tens of milliseconds** — a sudden Region A loss would cost, at most, whatever writes landed in that last replication window. This degrades to "however far behind the subscription actually is" if replication itself has been lagging or stalled before the failure — the numbers above are steady-state, not a guarantee under an already-degraded link.

## RTO — a real, timed promotion drill

Performed for real against the running dev-stack (`postgres`/`postgres-region-b`), 2026-08-16:

```bash
# 1. Cut Region B off from further replication -- it stops receiving
#    updates from a primary that (in a real incident) is gone anyway.
psql -h 127.0.0.1 -p 5433 -U platform -d platform -c "DROP SUBSCRIPTION region_b_sub;"

# 2. Region B is now a genuinely independent, fully writable Postgres --
#    logical-replication subscribers are ordinary read-write databases
#    from Postgres's own point of view; the "read-only" behavior before
#    this point was enforced entirely by region_forwarding.rs (P5-4) at
#    the application layer, not by Postgres itself. Restart (or
#    reconfigure) the platform server that was pointed at Region B with
#    APP_REGION_ROLE=primary (dropping the read_replica setting) so it
#    stops forwarding and starts accepting writes directly.
```

**Measured**: `DROP SUBSCRIPTION` took ~26ms; a real independent write immediately afterward (an `INSERT` with nowhere else to go but Region B's own database) took ~10ms and was confirmed present on Region B / absent from Region A. **Total promotion time for the metadata store: ~40ms**, decision-to-promote to first independently-durable write.

This number covers the *Postgres* half of promotion only — the real, complete RTO for a production incident also includes: (a) the operational time to actually *decide* to promote (not a system latency, a human/runbook one), (b) restarting or reconfiguring the platform server processes that were pointed at Region A to instead treat Region B as primary (a deploy/rollout action, not measured here — it's ordinary process-restart time for this platform, the same as any other config change), and (c) re-pointing DNS/load-balancer/client configuration at Region B. Named explicitly so the ~40ms figure is never read as "the whole incident took 40ms."

**Restoring replication after a drill** (what this runbook's own dry run actually did afterward, to leave the dev stack in its normal state): re-create the subscription with `copy_data = false` (the publication survives a `DROP SUBSCRIPTION`; a fresh `copy_data = true` resubscribe would attempt to re-copy every already-present row and fail on primary-key conflicts) —

```bash
psql -h 127.0.0.1 -p 5433 -U platform -d platform -c "
  CREATE SUBSCRIPTION region_b_sub
    CONNECTION 'host=127.0.0.1 port=5432 user=platform password=platform dbname=platform'
    PUBLICATION region_b_pub
    WITH (copy_data = false);
"
```

## What this runbook does not cover

- **Object storage / git-object promotion drills** — P5-2/P5-3 wire real replication for both, but this pass only timed the Postgres promotion for real. A real drill for "make Region B's MinIO/`RepositoryStorage` the new write target" is real, named follow-up.
- **SSH git transport on a read replica** — `region_forwarding.rs` only forwards HTTP; an SSH push against a read-replica node's own SSH listener has no equivalent redirect today (`tasks/phase-5-context.md`'s own P5-4 entry names this explicitly).
- **Multi-writer active-active** — restated from `DELIVERY_PLAN.md`'s own exit criterion: out of scope. Promoting Region B is a cutover, not a way to run two simultaneous write regions.
