#!/bin/sh
# P2-5 live check: reviews + CODEOWNERS routing against the real running
# server -- same "check it for real" level as scenario.sh (P1) and
# scenario_mr.sh (P2-4).
#
# Usage: ./demo/scenario_reviews.sh   (after ./demo/run-demo.sh up)

set -eu

DEMO_DIR="$(cd "$(dirname "$0")" && pwd)"
BASE="http://127.0.0.1:8080"
KEYCLOAK_TOKEN_URL="http://127.0.0.1:8081/realms/platform/protocol/openid-connect/token"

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

echo "== 1. a repository with a real committed CODEOWNERS file =="
REPO_RESP="$(curl -s -o "$WORKDIR/repo.json" -w '%{http_code}' -X POST "$BASE/repos" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d "{\"path\":\"review-demo-$SUFFIX\"}")"
[ "$REPO_RESP" = "201" ] && ok "POST /repos -> 201" || { bad "POST /repos -> $REPO_RESP"; exit 1; }
REPO_ID="$(jq -r '.id' "$WORKDIR/repo.json")"
DISK_PATH="$(jq -r '.disk_path' "$WORKDIR/repo.json")"

WORK="$WORKDIR/work"
git init -q --initial-branch=main "$WORK"
git -C "$WORK" config user.email demo@example.com
git -C "$WORK" config user.name Demo
printf '* @global-owner\n/docs/ @doc-team\n' > "$WORK/CODEOWNERS"
echo base > "$WORK/base.txt"
git -C "$WORK" add -A
git -C "$WORK" commit -q -m base
git -C "$WORK" push -q "$DISK_PATH" main
ok "CODEOWNERS committed to main (* -> @global-owner, /docs/ -> @doc-team)"

git -C "$WORK" checkout -q -b feature
mkdir -p "$WORK/docs"
echo "doc change" > "$WORK/docs/guide.md"
echo "code change" > "$WORK/src_change.rs"
git -C "$WORK" add -A
git -C "$WORK" commit -q -m "feature work"
git -C "$WORK" push -q "$DISK_PATH" feature
ok "feature branch touches both a /docs/ path and a global-fallback path"

echo "== 2. open the MR =="
MR_RESP="$(curl -s -o "$WORKDIR/mr.json" -w '%{http_code}' -X POST "$BASE/repos/$REPO_ID/merge-requests" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d '{"source_repo_id":"'"$REPO_ID"'","source_branch":"feature","target_branch":"main","title":"Add feature"}')"
[ "$MR_RESP" = "201" ] && ok "POST .../merge-requests -> 201" || { bad "create MR -> $MR_RESP"; exit 1; }
MR_ID="$(jq -r '.id' "$WORKDIR/mr.json")"

echo "== 3. GET .../codeowners routes the real diff through the real CODEOWNERS file =="
CO_RESP="$(curl -s -o "$WORKDIR/codeowners.json" -w '%{http_code}' "$BASE/repos/$REPO_ID/merge-requests/$MR_ID/codeowners" -H "Authorization: Bearer $OWNER_TOKEN")"
[ "$CO_RESP" = "200" ] && ok "GET .../codeowners -> 200" || { bad "codeowners -> $CO_RESP: $(cat "$WORKDIR/codeowners.json")"; exit 1; }
[ "$(jq -r '.codeowners_file_found' "$WORKDIR/codeowners.json")" = "true" ] && ok "codeowners_file_found is true" || bad "expected codeowners_file_found=true"
DOCS_OWNER="$(jq -r '.routed["docs/guide.md"][0]' "$WORKDIR/codeowners.json")"
[ "$DOCS_OWNER" = "@doc-team" ] && ok "docs/guide.md routed to @doc-team (the more specific rule)" || bad "docs/guide.md routed to '$DOCS_OWNER', expected @doc-team"
SRC_OWNER="$(jq -r '.routed["src_change.rs"][0]' "$WORKDIR/codeowners.json")"
[ "$SRC_OWNER" = "@global-owner" ] && ok "src_change.rs routed to @global-owner (the fallback rule)" || bad "src_change.rs routed to '$SRC_OWNER', expected @global-owner"

echo "== 4. submit a review, then change it -- must update in place =="
REVIEW1="$(curl -s -o "$WORKDIR/review1.json" -w '%{http_code}' -X POST "$BASE/repos/$REPO_ID/merge-requests/$MR_ID/reviews" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' -d '{"state":"changes_requested"}')"
[ "$REVIEW1" = "200" ] && ok "first review submitted (changes_requested)" || bad "review1 -> $REVIEW1"

REVIEW2="$(curl -s -o "$WORKDIR/review2.json" -w '%{http_code}' -X POST "$BASE/repos/$REPO_ID/merge-requests/$MR_ID/reviews" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' -d '{"state":"approved"}')"
[ "$REVIEW2" = "200" ] && ok "resubmitted review recorded (approved)" || bad "review2 -> $REVIEW2"

ID1="$(jq -r '.id' "$WORKDIR/review1.json")"
ID2="$(jq -r '.id' "$WORKDIR/review2.json")"
[ "$ID1" = "$ID2" ] && ok "resubmission updated the same row (same id), not a second one" || bad "expected the same review id, got $ID1 vs $ID2"

echo "== 5. GET .../reviews shows exactly one row, reflecting the latest state =="
LIST_RESP="$(curl -s -w '\n%{http_code}' "$BASE/repos/$REPO_ID/merge-requests/$MR_ID/reviews" -H "Authorization: Bearer $OWNER_TOKEN")"
LIST_BODY="$(echo "$LIST_RESP" | head -n -1)"
LIST_STATUS="$(echo "$LIST_RESP" | tail -n1)"
[ "$LIST_STATUS" = "200" ] && ok "GET .../reviews -> 200" || bad "list reviews -> $LIST_STATUS"
COUNT="$(echo "$LIST_BODY" | jq 'length')"
[ "$COUNT" = "1" ] && ok "exactly one review row for the one real reviewer" || bad "expected 1 review row, got $COUNT: $LIST_BODY"
FINAL_STATE="$(echo "$LIST_BODY" | jq -r '.[0].state')"
[ "$FINAL_STATE" = "approved" ] && ok "the row reflects the latest submitted state (approved)" || bad "expected approved, got $FINAL_STATE"

echo
echo "== summary: $PASS passed, $FAIL failed =="
[ "$FAIL" = "0" ]
