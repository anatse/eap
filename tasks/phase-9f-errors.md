# Phase 9f — Errors and limitations found during verification

This file is intentionally separate from the implementation context. It
records issues encountered while falsifying the slice, including issues in
the test harness and boundaries that are not yet product bugs.

## 2026-08-29

### 1. Manual Git probe used the wrong option position

The first `git ls-remote` probe used `git ls-remote -c ...`; `-c` belongs to
the `git` command before the subcommand. The probe failed before contacting
the server. The reproducible script uses
`git -c http.extraHeader=... ls-remote ...`.

### 2. First drift assertion was too narrow

The first manual rewrite used an orphan commit. The checker correctly
reported `artifact_commit_unresolvable` because the old artifact and the new
root had no common ancestor, while the assertion expected only
`artifact_commit_not_reachable`. The final script rewrites the review branch
from `main`, producing the more informative `artifact_commit_not_reachable`
finding. Both outcomes are valid structural findings and are accepted by the
script.

### 3. Root-commit UI limitation exposed by the first probe

The first screenshot probe pointed the commit page at the orphan drift commit;
the existing commit-diff endpoint rejects root commits with HTTP 400. This is
unrelated to `spec/traceability`, but it made that screenshot show an error.
The final scenario creates a non-root rewritten commit and the final captures
contain no such UI error.

### 4. Coverage remains change-level

The check can prove scope, task adoption, and artifact presence for every
requirement delta in a repository change. It cannot honestly say which source
file or test implements an individual requirement because no such mapping is
stored yet. The check exposes this in `details.limitations`; per-requirement
source/test links are follow-up work, not a hidden claim of 9f.
