#!/bin/sh
# P2-7 live check: commit comments + task-reference extraction + a real
# TaskTrackerConnector, against the real running server. Starts the
# standalone reference-tracker double (scripts/task-tracker-reference-server.py
# -- see tasks/phase-2-context.md's P2-7 dev-target entry for why a
# reference double, not a live Jira, is this sandbox's real target) on the
# port apps/server::config's own default (APP_TASK_TRACKER_URL) already
# points at, then pushes a real commit whose message references an issue
# the double knows about and confirms: the indexer extracted a real
# task_reference row, resolved its title over real HTTP, and (since the
# commit lands on the real default branch) really transitioned the
# ticket on the double itself -- checked by querying the double, not by
# trusting the server's own claim that it called it.
#
# Usage: ./demo/scenario_task_reference.sh   (after ./demo/run-demo.sh up)

set -eu

DEMO_DIR="$(cd "$(dirname "$0")" && pwd)"
ROOT_DIR="$(cd "$DEMO_DIR/.." && pwd)"
BASE="http://127.0.0.1:8080"
KEYCLOAK_TOKEN_URL="http://127.0.0.1:8081/realms/platform/protocol/openid-connect/token"
DATABASE_URL="postgres://platform:platform@127.0.0.1:5432/platform"
TRACKER_PORT=9300
TRACKER_BASE="http://127.0.0.1:$TRACKER_PORT"

PASS=0
FAIL=0
ok() { PASS=$((PASS + 1)); echo "  PASS: $1"; }
bad() { FAIL=$((FAIL + 1)); echo "  FAIL: $1"; }

WORKDIR="$(mktemp -d)"
TRACKER_PID=""
cleanup() {
  [ -n "$TRACKER_PID" ] && kill "$TRACKER_PID" 2>/dev/null || true
  rm -rf "$WORKDIR"
}
trap cleanup EXIT

echo "== 0. starting the real reference task-tracker double on :$TRACKER_PORT, seeded with ACME-123 =="
python3 "$ROOT_DIR/scripts/task-tracker-reference-server.py" "$TRACKER_PORT" 'ACME-123=Fix the thing' \
  >"$WORKDIR/tracker.log" 2>&1 &
TRACKER_PID=$!
i=0
while [ "$i" -lt 20 ] && ! curl -s -o /dev/null "$TRACKER_BASE/issue/ACME-123"; do i=$((i + 1)); sleep 0.5; done
RESOLVE_BODY="$(curl -sf "$TRACKER_BASE/issue/ACME-123")"
[ "$(echo "$RESOLVE_BODY" | jq -r .title)" = "Fix the thing" ] && ok "reference double is up and seeded" || { bad "reference double never came up (see $WORKDIR/tracker.log)"; exit 1; }

echo "== 1. fetching a real Keycloak-signed JWT =="
OWNER_TOKEN="$(curl -sf -X POST "$KEYCLOAK_TOKEN_URL" \
  -d grant_type=client_credentials -d client_id=platform-server -d client_secret=platform-server-secret \
  | jq -r '.access_token')"
[ -n "$OWNER_TOKEN" ] && [ "$OWNER_TOKEN" != "null" ] && ok "owner JWT fetched" || { bad "owner JWT fetch"; exit 1; }

SUFFIX="$(date +%s)$$"

echo "== 2. provision a root org (owner auto-granted Owner) =="
ORG_RESP="$(curl -s -o "$WORKDIR/org.json" -w '%{http_code}' -X POST "$BASE/orgs" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d "{\"name\":\"Demo Acme\",\"slug\":\"acme_taskref_$SUFFIX\"}")"
[ "$ORG_RESP" = "201" ] && ok "POST /orgs -> 201" || { bad "POST /orgs -> $ORG_RESP"; exit 1; }
ORG_ID="$(jq -r '.id' "$WORKDIR/org.json")"
ORG_PATH="$(jq -r '.path' "$WORKDIR/org.json")"

echo "== 3. a task-reference pattern for this org (jira-style project key) =="
PATTERN_RESP="$(curl -s -o "$WORKDIR/pattern.json" -w '%{http_code}' -X POST "$BASE/orgs/$ORG_ID/task-reference-patterns" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d '{"tracker_name":"jira","pattern":"[A-Z]+-[0-9]+"}')"
[ "$PATTERN_RESP" = "201" ] && ok "POST /orgs/{id}/task-reference-patterns -> 201" || { bad "pattern create -> $PATTERN_RESP: $(cat "$WORKDIR/pattern.json")"; exit 1; }
PATTERN_ID="$(jq -r '.id' "$WORKDIR/pattern.json")"

echo "== 4. a malformed pattern is rejected at creation time =="
BAD_PATTERN_RESP="$(curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE/orgs/$ORG_ID/task-reference-patterns" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d '{"tracker_name":"jira","pattern":"[unclosed"}')"
[ "$BAD_PATTERN_RESP" = "400" ] && ok "an invalid regex is rejected with 400" || bad "expected 400, got $BAD_PATTERN_RESP"

echo "== 5. a repository inside that org, and a first commit referencing ACME-123 =="
REPO_PATH_LEAF="taskref-demo-$SUFFIX"
REPO_RESP="$(curl -s -o "$WORKDIR/repo.json" -w '%{http_code}' -X POST "$BASE/repos" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d "{\"path\":\"$REPO_PATH_LEAF\",\"org_id\":\"$ORG_ID\"}")"
[ "$REPO_RESP" = "201" ] && ok "POST /repos -> 201" || { bad "POST /repos -> $REPO_RESP"; exit 1; }
REPO_ID="$(jq -r '.id' "$WORKDIR/repo.json")"
ADDRESS="$(echo "$ORG_PATH" | tr '.' '/')/$REPO_PATH_LEAF"

WORK="$WORKDIR/work"
git init -q --initial-branch=main "$WORK"
git -C "$WORK" config user.email demo@example.com
git -C "$WORK" config user.name Demo
echo one > "$WORK/f.txt"
git -C "$WORK" add f.txt
git -C "$WORK" commit -q -m "Fixes ACME-123 for real this time"
# Pushed over the real Smart HTTP route (not straight to disk_path) --
# only a push through here runs the real post-receive hook that
# publishes RepositoryUpdated, which is what the indexer (and so
# extraction) actually reacts to.
git -C "$WORK" -c "http.extraHeader=Authorization: Bearer $OWNER_TOKEN" push -q "$BASE/${ADDRESS}.git" main
SHA="$(git -C "$WORK" rev-parse main)"
ok "pushed a real commit referencing ACME-123 to the real default branch over real Smart HTTP ($SHA)"

echo "== 6. the real indexer extracts, resolves, and (default branch) transitions -- poll for the resolved row =="
ENGINE="${CONTAINER_ENGINE:-podman}"
command -v "$ENGINE" >/dev/null 2>&1 || ENGINE=docker
PG_CONTAINER="$("$ENGINE" ps --filter "name=postgres" --format "{{.ID}}" | head -n1)"
pg_query() { "$ENGINE" exec -e PGPASSWORD=platform "$PG_CONTAINER" psql -U platform -d platform -tAc "$1"; }

FOUND=0
i=0
while [ "$i" -lt 600 ]; do
  TITLE="$(pg_query "SELECT resolved_title FROM task_reference WHERE repo_id = '$REPO_ID' AND sha = '$SHA' AND reference_text = 'ACME-123'" | tr -d '\r')"
  if [ "$TITLE" = "Fix the thing" ]; then
    FOUND=1
    break
  fi
  i=$((i + 1))
  sleep 0.5
done
[ "$FOUND" = "1" ] && ok "a real task_reference row was extracted and resolved (resolved_title = 'Fix the thing')" || { bad "task_reference for ACME-123 was never resolved within the deadline"; exit 1; }

echo "== 7. the real reference double's own state confirms transition() was actually called =="
TRACKER_STATE="$(curl -sf "$TRACKER_BASE/issue/ACME-123" | jq -r .state)"
[ "$TRACKER_STATE" = "Done" ] && ok "the reference tracker's own issue state is Done -- transition() really reached it, not just claimed to" || bad "expected the double's own state to be Done, got '$TRACKER_STATE'"

echo "== 8. GET /repos/{id}/commits/{sha}/task-references over real HTTP shows the same resolved reference =="
LIST_RESP="$(curl -s -w '\n%{http_code}' "$BASE/repos/$REPO_ID/commits/$SHA/task-references" -H "Authorization: Bearer $OWNER_TOKEN")"
LIST_BODY="$(echo "$LIST_RESP" | head -n -1)"
LIST_STATUS="$(echo "$LIST_RESP" | tail -n1)"
[ "$LIST_STATUS" = "200" ] && ok "GET .../task-references -> 200" || bad "list -> $LIST_STATUS"
[ "$(echo "$LIST_BODY" | jq -r '.[0].resolved_title')" = "Fix the thing" ] && ok "the REST route shows the same resolved title" || bad "expected resolved_title 'Fix the thing', got: $LIST_BODY"

echo "== 9. commit comments: a general comment and an inline one, over real HTTP =="
GENERAL_RESP="$(curl -s -o "$WORKDIR/general.json" -w '%{http_code}' -X POST "$BASE/repos/$REPO_ID/commits/$SHA/comments" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d '{"body":"looks good"}')"
[ "$GENERAL_RESP" = "201" ] && ok "POST .../comments (general) -> 201" || bad "general comment -> $GENERAL_RESP: $(cat "$WORKDIR/general.json")"

INLINE_RESP="$(curl -s -o "$WORKDIR/inline.json" -w '%{http_code}' -X POST "$BASE/repos/$REPO_ID/commits/$SHA/comments" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d '{"body":"typo here","file_path":"f.txt","line":1}')"
[ "$INLINE_RESP" = "201" ] && ok "POST .../comments (inline) -> 201" || bad "inline comment -> $INLINE_RESP: $(cat "$WORKDIR/inline.json")"

HALF_RESP="$(curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE/repos/$REPO_ID/commits/$SHA/comments" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d '{"body":"orphan","line":1}')"
[ "$HALF_RESP" = "400" ] && ok "a half-specified inline location is rejected with 400" || bad "expected 400, got $HALF_RESP"

COMMENTS_RESP="$(curl -s -w '\n%{http_code}' "$BASE/repos/$REPO_ID/commits/$SHA/comments" -H "Authorization: Bearer $OWNER_TOKEN")"
COMMENTS_BODY="$(echo "$COMMENTS_RESP" | head -n -1)"
COMMENTS_STATUS="$(echo "$COMMENTS_RESP" | tail -n1)"
[ "$COMMENTS_STATUS" = "200" ] && ok "GET .../comments -> 200" || bad "list comments -> $COMMENTS_STATUS"
COMMENT_COUNT="$(echo "$COMMENTS_BODY" | jq 'length')"
[ "$COMMENT_COUNT" = "2" ] && ok "both real comments listed, oldest first" || bad "expected 2 comments, got $COMMENT_COUNT: $COMMENTS_BODY"
[ "$(echo "$COMMENTS_BODY" | jq -r '.[0].body')" = "looks good" ] && ok "the general comment lists first (oldest)" || bad "expected the general comment first"

echo "== 10. delete the task-reference pattern, then confirm it's gone =="
DELETE_STATUS="$(curl -s -o /dev/null -w '%{http_code}' -X DELETE "$BASE/orgs/$ORG_ID/task-reference-patterns/$PATTERN_ID" -H "Authorization: Bearer $OWNER_TOKEN")"
[ "$DELETE_STATUS" = "204" ] && ok "DELETE .../task-reference-patterns/{id} -> 204" || bad "delete -> $DELETE_STATUS"
AFTER_DELETE="$(curl -sf "$BASE/orgs/$ORG_ID/task-reference-patterns" -H "Authorization: Bearer $OWNER_TOKEN" | jq 'length')"
[ "$AFTER_DELETE" = "0" ] && ok "the pattern is really gone" || bad "expected 0 patterns after delete, got $AFTER_DELETE"

echo
echo "== summary: $PASS passed, $FAIL failed =="
[ "$FAIL" = "0" ]
