# Sizing: RAM / CPU / disk overhead per hosted repo

NF-30 (`tasks/new_features_plan.md`). Every number below is a real
measurement taken against the live production binary — none are
estimated, extrapolated from a spec sheet, or carried over from a
different project. Where a real per-repo or per-commit rate doesn't
exist (because the cost genuinely doesn't scale with repo count, or
because it depends on data this platform doesn't control), that's
stated directly rather than papered over with an invented number.

The core finding is more nuanced: **idle overhead is small, but active
historical indexing is a real, data-dependent workload.** Hosting 100 repos
does not by itself create one application object per repository, but a node
that loads the ONNX model and replays current files needs materially more RAM
than the idle process. The measurements below separate those states instead
of presenting the idle number as a production sizing promise.

## RAM

Measured via `RssAnon`/`VmRSS` from `/proc/<pid>/status`, same
methodology throughout (`NF-7`): cold-start the real release binary,
read at the instant `"SSH git transport listening"` logs — full boot,
before any request traffic.

| Configuration | `RssAnon` | `VmRSS` | Source |
|---|---|---|---|
| Default (`NF-27`'s `LazyEmbedder`, intelligence layer never yet triggered) | 26,984 KB | 61,704 KB | `NF-27`, this session, live release binary |
| `APP_INTELLIGENCE_ENABLED=false` | 25,868 KB | 60,400 KB | `NF-27`, this session, live release binary |
| Intelligence layer *in active use* (real ONNX embedder loaded) | 223,720 KB | 271,296 KB | `NF-7`, prior session |
| Demo backfill, bounded profile, after 110s (`INTRA_THREADS=4`, `BATCH_SIZE=1`) | — | 915,184–1,094,152 KB | 2026-08-31 live run; `VmData` 3,009,472–3,374,408 KB, `VmSwap=0` |
| Same demo backfill before embedding caps | — | 13,086,844 KB at 90s | 2026-08-31 live run; `VmData` 20,746,560 KB |

The ~197 MB jump between "cold, unused" and "in active use" is only the
model-load component. A historical file backfill adds a workload-dependent
working set. On the real demo corpus, the bounded profile reached roughly
0.9–1.1 GB RSS and then remained flat for the final 110-second observation
window; the uncapped profile reached 13.1 GB RSS in about 90 seconds. The
uncapped result was caused by the combination of all-host-CPU ONNX inference
and dynamic batches retaining memory patterns, not by a single repository
row being intentionally kept forever.

**Formula:**

```
RAM (VmRSS) ≈ 60 MB                                (idle baseline)
            + ~210 MB                               (model loaded, no replay)
            + data-dependent backfill working set    (measure on corpus)
            + memory-mapped search-index pages      (OS-managed/cacheable)

Demo reference: ~0.9–1.1 GB RSS after bounded semantic replay;
uncapped replay was not an acceptable deployment profile.
```

No real per-repo RAM component was found. `AppState`'s own per-request
structures (casbin's decision memo, `policy_relay`'s per-node cache,
the `repo_address_cache`) are bounded caches with TTL/size limits, not
something this exercise measured growing unboundedly with repo count —
a genuine future measurement, not assumed here.

## CPU

Measured against the live dogfood server (533 real repos' worth of
commit history already indexed), real wall-clock `utime`+`stime` deltas
read from `/proc/<pid>/stat`, `getconf CLK_TCK` for tick-to-second
conversion — no synthetic load, no other request traffic during the
window.

| Measurement | Result |
|---|---|
| Idle CPU, 10s window | 0.880s of CPU time (**8.80%** of one core) |
| Idle CPU, 30s window | 2.720s of CPU time (**9.07%** of one core) |

**This is also not a per-repo rate.** It's background polling overhead
— Kafka consumer group heartbeats/polls (seven independent consumers,
`NF-28`'s own real measurement already confirmed their *memory* cost
doesn't scale with this dev stack's real traffic; this session's CPU
reading is consistent with that same "fixed background cost" shape),
`cluster_membership`'s own heartbeat loop, the outbox relay's poll
loop. None of these loop bodies scale their frequency with repo count —
they scale with *time*, at a fixed interval, regardless of how many
repos exist.

**Formula:**

```
CPU (idle, steady state) ≈ 9% of one core                (any repo count)
                          + burst cost during active push/indexing
```

The one real per-*commit* CPU number available is indexing throughput,
not steady-state cost: tantivy commit indexing measured at
**~24,600–25,900 commits/sec** (`P3-5`'s own `xtask bench-search`
benchmark, PFIX-5's 50k-commit corpus, `--release`). That bounds a
one-time cost (e.g. a cold-start backfill, or bulk-importing history
for newly onboarded repos) — indexing 5,000,000 commits (a
10,000-repo deployment at 500 commits/repo, see the worked example
below) would cost roughly 5,000,000 ÷ 25,000 ≈ **200 seconds** of real
CPU time, once, not a recurring per-repo tax.

## Disk

The one genuinely repo/commit-count-scaling resource this exercise
found. Two components, and only one of them has a real measured rate:

**1. Commit search index (tantivy, `NF-29`'s real on-disk path).** Real
measured rate, `P3-5`'s own `bench-search` benchmark: **~205–217
bytes/commit** (~10 MiB on-disk index over a real 50,000-commit
corpus). This is the actual formula input — a real, reusable rate, not
an estimate.

**2. Git object storage (`repo_root`).** **No formula exists here, and
none is invented.** This is fundamentally repo-content-dependent — a
1,000-commit repo of small text files and a 1,000-commit repo carrying
binary assets cost wildly different amounts, and neither NF-27, NF-28,
nor NF-29 measured or bounded this (it was never in scope — these three
tasks are about the *platform's own overhead*, not the data an operator
chooses to host on it). Any number offered here would be exactly the
kind of made-up figure this document's own opening promised not to
include.

**Formula (search index only):**

```
Disk (search index) ≈ commits_total × ~211 bytes   (midpoint of the measured range)
```

## Worked examples

Stated with an explicitly labeled, clearly-flagged **assumption** (500
commits/repo — a reasonable planning figure for active internal
projects, *not* a measured number) purely to turn the real per-commit
rate above into the "per 1,000/10,000 repos" shape a demo call actually
asks for. Swap in a real average from an operator's own repos for an
accurate number; this is illustrative, not a claim about any specific
deployment.

| Repos | Commits (@ 500/repo, assumed) | Search index disk (real rate: ~211 B/commit) | RAM (idle, intelligence cold) | CPU (idle, steady state) |
|---|---|---|---|---|
| 1,000 | 500,000 | ~103 MB | ~27 MB | ~9% of one core |
| 10,000 | 5,000,000 | ~1.03 GB | ~27 MB | ~9% of one core |

The RAM and CPU columns are identical across both rows on purpose —
that flatness, not a smaller absolute number, is NF-30's actual
deliverable. The only line that grows with repo count is disk, and it
grows at a real, measured, published rate.

## Resource controls for cold-start indexing

The measurements above describe an idle server after its indexes are warm;
they do not justify starting one replay per index type on a high-core host.
The release server therefore exposes five deployment controls:

- `APP_TOKIO_WORKER_THREADS` caps Tokio workers (default: the smaller of the
  host CPU count and 16).
- `APP_INDEX_BACKFILL_CONCURRENCY` limits concurrent code/semantic replays
  (default: `1`). Raising it is a throughput choice that should be validated
  against the deployment's memory limit.
- `APP_INTELLIGENCE_BACKFILL_ENABLED=false` skips historical semantic replay
  while retaining live semantic consumers and on-demand search.
- `APP_EMBEDDING_INTRA_THREADS` caps ONNX Runtime's intra-op worker count
  (demo default: `4`; `fastembed`'s unrestricted default is all host CPUs).
- `APP_EMBEDDING_BATCH_SIZE` caps texts per ONNX inference batch (demo default:
  `1`). Increase only with a measured memory soak, because dynamic input shapes
  can retain ONNX memory patterns.

The demo also sets jemalloc's `MALLOC_CONF` to use background decay and a
bounded arena count. It is intentionally an environment-level allocator
policy, so a production deployment can choose values appropriate to its
cgroup rather than inheriting a hidden source-level limit.
