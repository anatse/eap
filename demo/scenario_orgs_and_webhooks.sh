#!/bin/sh
# Full-system coverage check: closes the live-demo gap the other
# scenario scripts leave -- org tree navigation (GET/PATCH /orgs/{id},
# descendants, ancestors, move) and the webhook admin surface's own CRUD
# + delivery log (list/delete/deliveries), none of which any existing
# scenario_*.sh exercises as a first-class check (scenario_jenkins.sh
# and scenario_argocd.sh only ever *register* a webhook, as
# infrastructure for those tasks' own checks).
#
# Usage: ./demo/scenario_orgs_and_webhooks.sh   (after ./demo/run-demo.sh up)

set -eu

DEMO_DIR="$(cd "$(dirname "$0")" && pwd)"
ROOT_DIR="$(cd "$DEMO_DIR/.." && pwd)"
BASE="http://127.0.0.1:8080"
KEYCLOAK_TOKEN_URL="http://127.0.0.1:8081/realms/platform/protocol/openid-connect/token"
RECEIVER_PORT=9500

PASS=0
FAIL=0
ok() { PASS=$((PASS + 1)); echo "  PASS: $1"; }
bad() { FAIL=$((FAIL + 1)); echo "  FAIL: $1"; }

WORKDIR="$(mktemp -d)"
RECEIVER_PID=""
cleanup() {
  [ -n "$RECEIVER_PID" ] && kill "$RECEIVER_PID" 2>/dev/null || true
  rm -rf "$WORKDIR"
}
trap cleanup EXIT

SUFFIX="$(date +%s)$$"

echo "== 0. fetching a real Keycloak-signed JWT =="
OWNER_TOKEN="$(curl -sf -X POST "$KEYCLOAK_TOKEN_URL" \
  -d grant_type=client_credentials -d client_id=platform-server -d client_secret=platform-server-secret \
  | jq -r '.access_token')"
[ -n "$OWNER_TOKEN" ] && [ "$OWNER_TOKEN" != "null" ] && ok "owner JWT fetched" || { bad "owner JWT fetch"; exit 1; }

echo "== 1. org tree: create root + child, GET, PATCH (rename) =="
ROOT_RESP="$(curl -s -o "$WORKDIR/root.json" -w '%{http_code}' -X POST "$BASE/orgs" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d "{\"name\":\"Acme\",\"slug\":\"acme_orgtest_$SUFFIX\"}")"
[ "$ROOT_RESP" = "201" ] && ok "POST /orgs (root) -> 201" || { bad "POST /orgs -> $ROOT_RESP"; exit 1; }
ROOT_ID="$(jq -r '.id' "$WORKDIR/root.json")"

GET_RESP="$(curl -s -o "$WORKDIR/get_root.json" -w '%{http_code}' "$BASE/orgs/$ROOT_ID" -H "Authorization: Bearer $OWNER_TOKEN")"
[ "$GET_RESP" = "200" ] && ok "GET /orgs/{id} -> 200" || bad "GET /orgs/{id} -> $GET_RESP"
[ "$(jq -r '.slug' "$WORKDIR/get_root.json")" = "acme_orgtest_$SUFFIX" ] && ok "GET /orgs/{id} returns the real slug" || bad "unexpected slug: $(cat "$WORKDIR/get_root.json")"

NEW_SLUG="acme_renamed_$SUFFIX"
RENAME_RESP="$(curl -s -o "$WORKDIR/renamed.json" -w '%{http_code}' -X PATCH "$BASE/orgs/$ROOT_ID" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d "{\"slug\":\"$NEW_SLUG\"}")"
[ "$RENAME_RESP" = "200" ] && ok "PATCH /orgs/{id} (rename) -> 200" || bad "PATCH /orgs/{id} -> $RENAME_RESP"
[ "$(jq -r '.slug' "$WORKDIR/renamed.json")" = "$NEW_SLUG" ] && ok "the real slug changed" || bad "expected slug $NEW_SLUG, got: $(cat "$WORKDIR/renamed.json")"
[ "$(jq -r '.path' "$WORKDIR/renamed.json")" = "$NEW_SLUG" ] && ok "the org's real ltree path was rewritten to match" || bad "path did not follow the rename: $(cat "$WORKDIR/renamed.json")"

CHILD_RESP="$(curl -s -o "$WORKDIR/child.json" -w '%{http_code}' -X POST "$BASE/orgs" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d "{\"name\":\"Platform\",\"slug\":\"platform_$SUFFIX\",\"parent_id\":\"$ROOT_ID\"}")"
[ "$CHILD_RESP" = "201" ] && ok "POST /orgs (child) -> 201" || { bad "POST /orgs (child) -> $CHILD_RESP"; exit 1; }
CHILD_ID="$(jq -r '.id' "$WORKDIR/child.json")"

echo "== 2. org tree: descendants, ancestors =="
DESC_BODY="$(curl -sf "$BASE/orgs/$ROOT_ID/descendants" -H "Authorization: Bearer $OWNER_TOKEN")"
echo "$DESC_BODY" | jq -e --arg id "$CHILD_ID" 'any(.[]; .id == $id)' >/dev/null \
  && ok "GET /orgs/{root}/descendants really lists the child" || bad "child not in descendants: $DESC_BODY"

ANC_BODY="$(curl -sf "$BASE/orgs/$CHILD_ID/ancestors" -H "Authorization: Bearer $OWNER_TOKEN")"
echo "$ANC_BODY" | jq -e --arg id "$ROOT_ID" 'any(.[]; .id == $id)' >/dev/null \
  && ok "GET /orgs/{child}/ancestors really lists the root" || bad "root not in ancestors: $ANC_BODY"

echo "== 3. org tree: move (re-parent) to a second root, and confirm it really moved =="
BETA_RESP="$(curl -s -o "$WORKDIR/beta.json" -w '%{http_code}' -X POST "$BASE/orgs" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d "{\"name\":\"Beta\",\"slug\":\"beta_$SUFFIX\"}")"
[ "$BETA_RESP" = "201" ] && ok "POST /orgs (second root) -> 201" || { bad "POST /orgs (beta) -> $BETA_RESP"; exit 1; }
BETA_ID="$(jq -r '.id' "$WORKDIR/beta.json")"

MOVE_RESP="$(curl -s -o "$WORKDIR/moved.json" -w '%{http_code}' -X POST "$BASE/orgs/$CHILD_ID/move" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d "{\"parent_id\":\"$BETA_ID\"}")"
[ "$MOVE_RESP" = "200" ] && ok "POST /orgs/{id}/move -> 200" || bad "move -> $MOVE_RESP"
[ "$(jq -r '.parent_id' "$WORKDIR/moved.json")" = "$BETA_ID" ] && ok "the child's real parent_id changed to beta" || bad "unexpected parent_id: $(cat "$WORKDIR/moved.json")"

BETA_DESC="$(curl -sf "$BASE/orgs/$BETA_ID/descendants" -H "Authorization: Bearer $OWNER_TOKEN")"
echo "$BETA_DESC" | jq -e --arg id "$CHILD_ID" 'any(.[]; .id == $id)' >/dev/null \
  && ok "beta's descendants really include the moved child now" || bad "child not under beta after move: $BETA_DESC"
ROOT_DESC_AFTER="$(curl -sf "$BASE/orgs/$ROOT_ID/descendants" -H "Authorization: Bearer $OWNER_TOKEN")"
echo "$ROOT_DESC_AFTER" | jq -e --arg id "$CHILD_ID" 'any(.[]; .id == $id) | not' >/dev/null \
  && ok "the old root's descendants no longer include it" || bad "child still listed under the old root: $ROOT_DESC_AFTER"

echo "== 4. webhook admin CRUD + delivery log =="
REPO_RESP="$(curl -s -o "$WORKDIR/repo.json" -w '%{http_code}' -X POST "$BASE/repos" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d "{\"path\":\"webhook-crud-demo-$SUFFIX\"}")"
[ "$REPO_RESP" = "201" ] && ok "POST /repos -> 201" || { bad "POST /repos -> $REPO_RESP"; exit 1; }
REPO_ID="$(jq -r '.id' "$WORKDIR/repo.json")"
REPO_PATH_LEAF="webhook-crud-demo-$SUFFIX"

RECEIVER_SECRET="demo-receiver-secret-$SUFFIX"
RECEIVER_LOG="$WORKDIR/receiver.log"
python3 "$ROOT_DIR/scripts/webhook-receiver-example.py" "$RECEIVER_SECRET" "$RECEIVER_PORT" >"$RECEIVER_LOG" 2>&1 &
RECEIVER_PID=$!
i=0
while [ "$i" -lt 20 ] && ! curl -s -o /dev/null "http://127.0.0.1:$RECEIVER_PORT/"; do i=$((i + 1)); sleep 0.5; done
ok "real webhook receiver (scripts/webhook-receiver-example.py) is up"

CREATE_HOOK_RESP="$(curl -s -o "$WORKDIR/hook.json" -w '%{http_code}' -X POST "$BASE/repos/$REPO_ID/webhooks" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d "{\"url\":\"http://127.0.0.1:$RECEIVER_PORT/webhook\",\"secret\":\"$RECEIVER_SECRET\"}")"
[ "$CREATE_HOOK_RESP" = "201" ] && ok "POST /repos/{id}/webhooks -> 201" || { bad "webhook create -> $CREATE_HOOK_RESP"; exit 1; }
WEBHOOK_ID="$(jq -r '.id' "$WORKDIR/hook.json")"

LIST_HOOK_RESP="$(curl -s -o "$WORKDIR/hooks_list.json" -w '%{http_code}' "$BASE/repos/$REPO_ID/webhooks" -H "Authorization: Bearer $OWNER_TOKEN")"
[ "$LIST_HOOK_RESP" = "200" ] && ok "GET /repos/{id}/webhooks -> 200" || bad "webhook list -> $LIST_HOOK_RESP"
[ "$(jq 'length' "$WORKDIR/hooks_list.json")" = "1" ] && ok "exactly one real webhook listed" || bad "expected 1 webhook, got: $(cat "$WORKDIR/hooks_list.json")"

WORK="$WORKDIR/work"
git init -q --initial-branch=main "$WORK"
git -C "$WORK" config user.email demo@example.com
git -C "$WORK" config user.name Demo
echo one > "$WORK/f.txt"
git -C "$WORK" add f.txt
git -C "$WORK" commit -q -m "trigger a real webhook delivery"
# Over the real Smart HTTP route, not straight to disk_path -- only a
# push through here runs the real post-receive hook that publishes
# RepositoryUpdated, which webhooks::deliver actually reacts to (a real
# mistake this project already made once, in P2-7's own live-demo pass).
git -C "$WORK" -c "http.extraHeader=Authorization: Bearer $OWNER_TOKEN" push -q "$BASE/${REPO_PATH_LEAF}.git" main
ok "pushed a real commit to trigger a real webhook delivery"

FOUND=0
i=0
while [ "$i" -lt 60 ]; do
  DELIVERIES_BODY="$(curl -sf "$BASE/repos/$REPO_ID/webhooks/$WEBHOOK_ID/deliveries" -H "Authorization: Bearer $OWNER_TOKEN" 2>/dev/null || echo '[]')"
  STATUS="$(echo "$DELIVERIES_BODY" | jq -r '.[0].status // empty')"
  if [ "$STATUS" = "delivered" ]; then
    FOUND=1
    break
  fi
  i=$((i + 1))
  sleep 1
done
[ "$FOUND" = "1" ] && ok "GET /repos/{id}/webhooks/{id}/deliveries shows a real delivered delivery" || { bad "no delivered webhook delivery appeared within the deadline"; exit 1; }
grep -q "verified delivery" "$RECEIVER_LOG" && ok "the real receiver's own log confirms it verified the real HMAC signature" || bad "receiver log never confirmed verification: $(cat "$RECEIVER_LOG")"

DELETE_HOOK_RESP="$(curl -s -o /dev/null -w '%{http_code}' -X DELETE "$BASE/repos/$REPO_ID/webhooks/$WEBHOOK_ID" -H "Authorization: Bearer $OWNER_TOKEN")"
[ "$DELETE_HOOK_RESP" = "204" ] && ok "DELETE /repos/{id}/webhooks/{id} -> 204" || bad "webhook delete -> $DELETE_HOOK_RESP"
AFTER_DELETE_COUNT="$(curl -sf "$BASE/repos/$REPO_ID/webhooks" -H "Authorization: Bearer $OWNER_TOKEN" | jq 'length')"
[ "$AFTER_DELETE_COUNT" = "0" ] && ok "the webhook is really gone" || bad "expected 0 webhooks after delete, got $AFTER_DELETE_COUNT"

echo
echo "== summary: $PASS passed, $FAIL failed =="
[ "$FAIL" = "0" ]
