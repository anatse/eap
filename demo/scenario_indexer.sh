#!/bin/sh
# P2-6 live check: the commit/branch indexer, against the real running
# server -- this task has no REST route (its own DoD stops at "writes
# the read-model rows"), so verification is a real push through the live
# server, then the commit_index/branch_metadata rows checked directly in
# Postgres, the same style already used for the outbox/ref checks in
# scenario_mr.sh.
#
# Usage: ./demo/scenario_indexer.sh   (after ./demo/run-demo.sh up)

set -eu

BASE="http://127.0.0.1:8080"
KEYCLOAK_TOKEN_URL="http://127.0.0.1:8081/realms/platform/protocol/openid-connect/token"

PASS=0
FAIL=0
ok() { PASS=$((PASS + 1)); echo "  PASS: $1"; }
bad() { FAIL=$((FAIL + 1)); echo "  FAIL: $1"; }

WORKDIR="$(mktemp -d)"
trap 'rm -rf "$WORKDIR"' EXIT

ENGINE="${CONTAINER_ENGINE:-podman}"
command -v "$ENGINE" >/dev/null 2>&1 || ENGINE=docker
PG_CONTAINER="$("$ENGINE" ps --filter "name=postgres" --format "{{.ID}}" | head -n1)"
pg_query() { "$ENGINE" exec -e PGPASSWORD=platform "$PG_CONTAINER" psql -U platform -d platform -tAc "$1"; }

echo "== 0. fetching a real Keycloak-signed JWT =="
OWNER_TOKEN="$(curl -sf -X POST "$KEYCLOAK_TOKEN_URL" \
  -d grant_type=client_credentials -d client_id=platform-server -d client_secret=platform-server-secret \
  | jq -r '.access_token')"
[ -n "$OWNER_TOKEN" ] && [ "$OWNER_TOKEN" != "null" ] && ok "owner JWT fetched" || { bad "owner JWT fetch"; exit 1; }

SUFFIX="$(date +%s)$$"

echo "== 1. a repository, and two real commits pushed over real HTTP =="
REPO_RESP="$(curl -s -o "$WORKDIR/repo.json" -w '%{http_code}' -X POST "$BASE/repos" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d "{\"path\":\"indexer-demo-$SUFFIX\"}")"
[ "$REPO_RESP" = "201" ] && ok "POST /repos -> 201" || { bad "POST /repos -> $REPO_RESP"; exit 1; }
REPO_ID="$(jq -r '.id' "$WORKDIR/repo.json")"

WORK="$WORKDIR/work"
git init -q --initial-branch=main "$WORK"
git -C "$WORK" config user.email demo@example.com
git -C "$WORK" config user.name Demo
echo one > "$WORK/f.txt"
git -C "$WORK" add f.txt
git -C "$WORK" commit -q -m "first commit"
git -C "$WORK" -c "http.extraHeader=Authorization: Bearer $OWNER_TOKEN" push -q "$BASE/indexer-demo-$SUFFIX.git" main
C1="$(git -C "$WORK" rev-parse main)"

echo two > "$WORK/f.txt"
git -C "$WORK" commit -q -am "second commit"
git -C "$WORK" -c "http.extraHeader=Authorization: Bearer $OWNER_TOKEN" push -q "$BASE/indexer-demo-$SUFFIX.git" main
C2="$(git -C "$WORK" rev-parse main)"
ok "pushed two real commits over real Smart HTTP ($C1, $C2)"

echo "== 2. the real dlq::run_with_dlq consumer indexes them asynchronously -- poll for it =="
FOUND=0
i=0
while [ "$i" -lt 600 ]; do
  ROW="$(pg_query "SELECT sha FROM commit_index WHERE repo_id = '$REPO_ID' AND sha = '$C2'" | tr -d '\r')"
  if [ "$ROW" = "$C2" ]; then
    FOUND=1
    break
  fi
  i=$((i + 1))
  sleep 0.5
done
[ "$FOUND" = "1" ] && ok "second commit indexed into commit_index" || { bad "commit $C2 was never indexed within the deadline"; exit 1; }

echo "== 3. both real commits are indexed, with the real parent link =="
COUNT="$(pg_query "SELECT count(*) FROM commit_index WHERE repo_id = '$REPO_ID'" | tr -d '\r')"
[ "$COUNT" = "2" ] && ok "exactly two commits indexed" || bad "expected 2 indexed commits, got $COUNT"
PARENT="$(pg_query "SELECT parents[1] FROM commit_index WHERE repo_id = '$REPO_ID' AND sha = '$C2'" | tr -d '\r')"
[ "$PARENT" = "$C1" ] && ok "the second commit's real parent link is recorded" || bad "expected parent $C1, got '$PARENT'"

echo "== 4. main is recorded as the real default branch =="
IS_DEFAULT="$(pg_query "SELECT is_default FROM branch_metadata WHERE repo_id = '$REPO_ID' AND ref_name = 'refs/heads/main'" | tr -d '\r')"
[ "$IS_DEFAULT" = "t" ] && ok "refs/heads/main recorded as the real default branch (resolve_head)" || bad "expected is_default=t, got '$IS_DEFAULT'"

echo
echo "== summary: $PASS passed, $FAIL failed =="
[ "$FAIL" = "0" ]
