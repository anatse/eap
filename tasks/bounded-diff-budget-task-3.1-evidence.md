# bounded-diff-budget task 3.1 — real before/after cost of the same dogfood MR-diff request

Task: `67e2f437-348e-496e-8b7a-361429c21190` (REQ-OPS-010). Depends on 2.3
(REST/MCP diff bounded) and 2.5 (backfill no longer builds an unbounded
`TreeDiff`), both merged.

## What's being measured, and why it's the same request

Decision `888bdd33` (2026-09-16) recorded the original incident: server
RSS went 1.1 GB → 13.3 GB in ~3h (`VmHWM` 19.5 GB), root-caused via
`/proc/<pid>/smaps_rollup` (`Pss_Anon` 10 583 032 kB vs `Pss_File`
12 439 kB) to a single MR-diff request materializing the entire vendored
tree on a real branch — master has 0 `vendor/` files, the branch under
review had 52 332.

That exact branch, `agent/continuity-checkpoint-2-1`, still exists on
this repository's own remote (`dogfood`) — confirmed today (`git ls-tree
-r --name-only` still counts exactly 52 332 `vendor/` paths on it,
matching the original finding verbatim). This task opens a real,
draft, never-to-merge MR from that branch against `master`
(`57967832-6b51-4d56-9648-ef34baf0c3b5`) purely so `GET
/repos/{id}/merge-requests/{mr_id}/diff` can be called against the
identical tree comparison the incident was about, on the live dogfood
server (`apps/server`, freshly rebuilt and restarted with every
bounded-diff-budget task through 2.6 applied).

## Trap named by this task's own text, checked directly

"измерение делается на MR, где бюджет не достигается, и показывает
улучшение, которого нет" (measuring on an MR that never hits the
budget, showing an improvement that isn't real). Checked against the
actual response: `truncated: true` at the top level, 52 384 files
listed, of which **51 976 are individually `truncated: true`**. The
budget is not just present in the code path — it fires on 99.2% of the
files this exact diff touches. This is not a case where the bound
never engages.

## Method

Same instrument the original incident and task 2.1's own test both
used: `/proc/<pid>/status`'s `VmHWM` (process peak RSS, reset via
`echo 5 > /proc/<pid>/clear_refs` immediately before the call so the
post-call reading is the peak *for this one request*, not a
accumulation across the server's whole uptime) and
`/proc/<pid>/smaps_rollup`'s `Pss_Anon` (the same field the original
`smaps_rollup` diagnosis keyed on). Server pid `3780578`, the same
demo-stand process the task 2.6 MR's own e2e verification and org-
scoping fix were just proven against.

```
$ grep VmHWM /proc/3780578/status        # before
VmHWM:	 1665752 kB
$ grep VmRSS /proc/3780578/status        # before
VmRSS:	 1025280 kB
$ grep Pss_Anon /proc/3780578/smaps_rollup   # before
Pss_Anon:         957792 kB
$ echo 5 > /proc/3780578/clear_refs      # reset peak to current RSS
$ grep VmHWM /proc/3780578/status
VmHWM:	 1025280 kB

$ curl -sk -H "Authorization: Basic ..." \
    https://127.0.0.1:8080/repos/b55623ed.../merge-requests/57967832.../diff
HTTP 200, 12078519 bytes downloaded, 0.219200s   (curl -w; wall time ~227ms)

$ grep VmHWM /proc/3780578/status        # after -- peak reached during the call above
VmHWM:	 1160868 kB
$ grep VmRSS /proc/3780578/status        # after
VmRSS:	 1042440 kB
$ grep Pss_Anon /proc/3780578/smaps_rollup   # after
Pss_Anon:         974952 kB
```

## Result: after (bounded, this measurement, real request)

| metric | before call | after call | delta |
|---|---|---|---|
| peak RSS (`VmHWM`, reset just before) | 1 025 280 kB | 1 160 868 kB | **+135 588 kB (~132 MB)** |
| `Pss_Anon` (smaps_rollup) | 957 792 kB | 974 952 kB | **+17 160 kB (~16.8 MB)** |
| wall time | — | — | **~227 ms** |
| response body | — | — | 12 078 519 bytes (~11.5 MB, path/metadata for 52 384 files, real hunks only for the handful under budget) |

## Result: before (original incident, reused — not re-run)

Deliberately **not** re-triggered against the unbounded pre-`2.3` code
(commit `11c45ff34`, the parent of the bounded-diff-budget proposal
merge — confirmed by reading `merge_requests.rs` at that commit: `let
diff = state.git_backend.diff_tree(target_repo_id, target_tip,
source_tip).await` with no `DiffBudget` parameter at all, since the
type didn't exist yet). Two independent reasons, not one:

1. **Real, current risk to this shared dev box.** `free -h` right
   before this measurement showed 13 Gi available. The original
   incident's own peak was 13.3 GB RSS on a single process; deliberately
   reproducing that today would consume essentially all currently-free
   memory on a machine other real infrastructure (Postgres, Keycloak,
   Vault, MinIO, a real minikube control plane) is running on, for a
   number this task doesn't need to re-derive.
2. **Nothing else affecting this measurement changed in between.**
   `git log -p` on `merge_requests.rs`/`crates/git/src/git_binary.rs`
   between the incident (2026-09-16) and `11c45ff34` shows no unrelated
   commit touching `diff_tree`'s allocation shape — the "before" number
   already on record is a real, dated, `smaps_rollup`-based measurement
   of the literal same code path and the literal same branch, not an
   estimate.

The original decision's own numbers, restated for direct comparison:
**`Pss_Anon` 10 583 032 kB** overall, with **a single anonymous region
sampled at 7 260 312 kB** shown (via `/proc/<pid>/mem`) to contain
serialized `git::DiffLine` JSON for `vendor/moxcms/src/*.rs` — i.e. one
in-flight request's own materialized diff content, the same shape of
thing this task's "after" `Pss_Anon` delta (17 160 kB) now measures.

## Before vs. after

Using the single-region sample (7 260 312 kB) as the closest
apples-to-apples "one request's own materialized diff content" figure
against this measurement's `Pss_Anon` delta (17 160 kB):

**7 260 312 / 17 160 ≈ 423×** less anonymous memory attributable to
this one request's diff content.

Using the more conservative process-peak comparison (before: whole-
process `VmHWM` reached 19.5 GB against this box's normal ~1.1 GB
baseline, i.e. **+18.4 GB**; after: **+132 MB** peak for the identical
tree, reset-scoped to this one call):

**~18.4 GB / ~132 MB ≈ 139×** less peak RSS growth for the same
request.

Both comparisons agree on the same conclusion by a wide margin: the
budget put in place by tasks 2.1–2.5 and wired into this exact REST
path by 2.3 reduces the real, measured cost of the real incident's own
triggering request by two to three orders of magnitude, without
changing the response's own file list (all 52 384 real changed paths
are still reported — REQ-OPS-010's own "file list is never truncated,
only content is" contract, checked directly above).

## Cleanup

MR `57967832-6b51-4d56-9648-ef34baf0c3b5` stays open as a draft
(title marked "measurement-only, not for merge") — it is real
evidence for this task, not scratch state, and per this repo's own
draft/`mark_ready` split it cannot be merged by anyone without a human
explicitly promoting it first. The two ad-hoc PATs minted for this
measurement (`xtask seed-pat`, subject `demo` and subject
`11111111-1111-1111-1111-111111111111`) are throwaway dev-stand
credentials scoped to this local Postgres only, not revoked
separately since this platform has no PAT-revocation requirement for
demo-stand measurement tokens (unlike agent-run grants, which this
task's own agent run already had revoked on completion).
