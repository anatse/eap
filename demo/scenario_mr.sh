#!/bin/sh
# P2-4 live check: exercises the real Merge Request lifecycle over real
# HTTP + real git against the actually-running `server` binary (started
# by demo/run-demo.sh) -- the same "check it for real" level scenario.sh
# already does for the P1 admin journey, extended to the new
# /repos/{id}/merge-requests routes. diff_tree (P2-3) has no REST route
# yet and so isn't checked this way; MR lifecycle does, and this is that
# check.
#
# Usage: ./demo/scenario_mr.sh   (after ./demo/run-demo.sh up)

set -eu

DEMO_DIR="$(cd "$(dirname "$0")" && pwd)"
ROOT_DIR="$(cd "$DEMO_DIR/.." && pwd)"
BASE="http://127.0.0.1:8080"
KEYCLOAK_TOKEN_URL="http://127.0.0.1:8081/realms/platform/protocol/openid-connect/token"
DATABASE_URL="postgres://platform:platform@127.0.0.1:5432/platform"

PASS=0
FAIL=0
ok() { PASS=$((PASS + 1)); echo "  PASS: $1"; }
bad() { FAIL=$((FAIL + 1)); echo "  FAIL: $1"; }

WORKDIR="$(mktemp -d)"
trap 'rm -rf "$WORKDIR"' EXIT

echo "== 0. fetching a real Keycloak-signed JWT =="
OWNER_TOKEN="$(curl -sf -X POST "$KEYCLOAK_TOKEN_URL" \
  -d grant_type=client_credentials -d client_id=platform-server -d client_secret=platform-server-secret \
  | jq -r '.access_token')"
[ -n "$OWNER_TOKEN" ] && [ "$OWNER_TOKEN" != "null" ] && ok "owner JWT fetched" || { bad "owner JWT fetch"; exit 1; }

SUFFIX="$(date +%s)$$"

echo "== 1. a repository (org-less, so 'write' is open to any authenticated caller) =="
REPO_PATH="mr-demo-$SUFFIX"
REPO_RESP="$(curl -s -o "$WORKDIR/repo.json" -w '%{http_code}' -X POST "$BASE/repos" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d "{\"path\":\"$REPO_PATH\"}")"
[ "$REPO_RESP" = "201" ] && ok "POST /repos -> 201" || { bad "POST /repos -> $REPO_RESP"; exit 1; }
REPO_ID="$(jq -r '.id' "$WORKDIR/repo.json")"
DISK_PATH="$(jq -r '.disk_path' "$WORKDIR/repo.json")"

echo "== 2. seed main + a feature branch, over real local git (not our HTTP route) =="
WORK="$WORKDIR/work"
git init -q --initial-branch=main "$WORK"
git -C "$WORK" config user.email demo@example.com
git -C "$WORK" config user.name Demo
echo "base" > "$WORK/f.txt"
git -C "$WORK" add f.txt
git -C "$WORK" commit -q -m base
git -C "$WORK" push -q "$DISK_PATH" main
BASE_OID="$(git -C "$WORK" rev-parse main)"

git -C "$WORK" checkout -q -b feature
echo "new content from the feature branch" > "$WORK/g.txt"
git -C "$WORK" add g.txt
git -C "$WORK" commit -q -m "add feature"
git -C "$WORK" push -q "$DISK_PATH" feature
FEATURE_OID="$(git -C "$WORK" rev-parse feature)"
ok "seeded main ($BASE_OID) and feature ($FEATURE_OID) on the real bare repo"

echo "== 3. open a draft MR (real POST /repos/{id}/merge-requests) =="
MR_RESP="$(curl -s -o "$WORKDIR/mr.json" -w '%{http_code}' -X POST "$BASE/repos/$REPO_ID/merge-requests" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d '{"source_repo_id":"'"$REPO_ID"'","source_branch":"feature","target_branch":"main","title":"Add feature","draft":true}')"
[ "$MR_RESP" = "201" ] && ok "POST .../merge-requests -> 201" || { bad "create MR -> $MR_RESP: $(cat "$WORKDIR/mr.json")"; exit 1; }
MR_ID="$(jq -r '.id' "$WORKDIR/mr.json")"
[ "$(jq -r '.is_draft' "$WORKDIR/mr.json")" = "true" ] && ok "MR opened as a real draft" || bad "MR should be a draft"

echo "== 4. merging a draft must be rejected (real 409) =="
DRAFT_MERGE="$(curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE/repos/$REPO_ID/merge-requests/$MR_ID/merge" -H "Authorization: Bearer $OWNER_TOKEN")"
[ "$DRAFT_MERGE" = "409" ] && ok "merging a draft rejected with 409" || bad "merging a draft -> $DRAFT_MERGE (expected 409)"

echo "== 5. mark ready, then merge for real =="
READY_RESP="$(curl -s -o "$WORKDIR/ready.json" -w '%{http_code}' -X POST "$BASE/repos/$REPO_ID/merge-requests/$MR_ID/mark-ready" -H "Authorization: Bearer $OWNER_TOKEN")"
[ "$READY_RESP" = "200" ] && [ "$(jq -r '.is_draft' "$WORKDIR/ready.json")" = "false" ] && ok "mark-ready cleared the draft flag" || bad "mark-ready -> $READY_RESP: $(cat "$WORKDIR/ready.json")"

MERGE_RESP="$(curl -s -o "$WORKDIR/merged.json" -w '%{http_code}' -X POST "$BASE/repos/$REPO_ID/merge-requests/$MR_ID/merge" -H "Authorization: Bearer $OWNER_TOKEN")"
[ "$MERGE_RESP" = "200" ] && ok "POST .../merge -> 200" || { bad "merge -> $MERGE_RESP: $(cat "$WORKDIR/merged.json")"; exit 1; }
MERGE_COMMIT="$(jq -r '.merge_commit_oid' "$WORKDIR/merged.json")"
[ "$(jq -r '.status' "$WORKDIR/merged.json")" = "merged" ] && ok "MR status is really 'merged'" || bad "MR status should be merged"

echo "== 6. verify against real git on the bare repo, not just the JSON response =="
NEW_TIP="$(git --git-dir="$DISK_PATH" rev-parse refs/heads/main)"
[ "$NEW_TIP" = "$MERGE_COMMIT" ] && ok "refs/heads/main on disk really points at the merge commit" || bad "main tip ($NEW_TIP) != merge_commit_oid ($MERGE_COMMIT)"

PARENTS="$(git --git-dir="$DISK_PATH" cat-file -p "$MERGE_COMMIT" | grep '^parent ' | wc -l)"
[ "$PARENTS" = "2" ] && ok "merge commit has exactly two real parents" || bad "expected 2 parents, got $PARENTS"

CONTENT="$(git --git-dir="$DISK_PATH" show "$MERGE_COMMIT:g.txt")"
[ "$CONTENT" = "new content from the feature branch" ] && ok "merged content is really present in the tree" || bad "unexpected content: $CONTENT"

echo "== 7. verify the outbox + REF read-model rows a real merge should have produced =="
ENGINE="${CONTAINER_ENGINE:-podman}"
command -v "$ENGINE" >/dev/null 2>&1 || ENGINE=docker
PG_CONTAINER="$("$ENGINE" ps --filter "name=postgres" --format "{{.ID}}" | head -n1)"
pg_query() { "$ENGINE" exec -e PGPASSWORD=platform "$PG_CONTAINER" psql -U platform -d platform -tAc "$1"; }

OUTBOX_ROW="$(pg_query "SELECT new_oid FROM outbox WHERE repo_id = '$REPO_ID' AND ref_name = 'refs/heads/main' ORDER BY id DESC LIMIT 1" | tr -d '\r')"
[ "$OUTBOX_ROW" = "$MERGE_COMMIT" ] && ok "outbox row recorded for the merge (same pipeline a real push uses)" || bad "outbox row missing/wrong: got '$OUTBOX_ROW'"

REF_ROW="$(pg_query "SELECT target_oid FROM ref WHERE repo_id = '$REPO_ID' AND name = 'refs/heads/main'" | tr -d '\r')"
[ "$REF_ROW" = "$MERGE_COMMIT" ] && ok "REF read-model reflects the merge" || bad "REF read-model missing/wrong: got '$REF_ROW'"

echo "== 8. a merged MR is terminal: closing it must be rejected =="
CLOSE_RESP="$(curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE/repos/$REPO_ID/merge-requests/$MR_ID/close" -H "Authorization: Bearer $OWNER_TOKEN")"
[ "$CLOSE_RESP" = "409" ] && ok "closing an already-merged MR rejected with 409" || bad "close after merge -> $CLOSE_RESP (expected 409)"

echo
echo "== summary: $PASS passed, $FAIL failed =="
[ "$FAIL" = "0" ]
