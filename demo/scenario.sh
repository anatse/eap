#!/bin/sh
# Exercises, over real HTTP + real `git` against the real running
# `server` binary (started by demo/run-demo.sh), the same scenario
# `apps/server/src/main.rs`'s own
# `admin_journey_provision_org_onboard_protect_fork_and_audit` integration
# test proves -- but here as an external, black-box client, not the Rust
# test harness: org + repo provisioning, branch protection actually
# blocking a non-admin's direct push and allowing the admin's, forking,
# and the push landing in the real audit log.
#
# Needs: curl, jq, git, and `cargo` (for `xtask seed-pat`, which mints
# "alice"'s PAT the same way the Rust test does -- she has no real
# Keycloak user, so she cannot self-service one via `POST /pats`).
#
# Usage: ./demo/scenario.sh   (after ./demo/run-demo.sh up)

set -eu

DEMO_DIR="$(cd "$(dirname "$0")" && pwd)"
ROOT_DIR="$(cd "$DEMO_DIR/.." && pwd)"
BASE="http://127.0.0.1:8080"
KEYCLOAK_TOKEN_URL="http://127.0.0.1:8081/realms/platform/protocol/openid-connect/token"
DATABASE_URL="postgres://platform:platform@127.0.0.1:5432/platform"

PASS=0
FAIL=0

ok() {
  PASS=$((PASS + 1))
  echo "  PASS: $1"
}
bad() {
  FAIL=$((FAIL + 1))
  echo "  FAIL: $1"
}

WORKDIR="$(mktemp -d)"
trap 'rm -rf "$WORKDIR"' EXIT

echo "== 0. fetching a real Keycloak-signed JWT (client_credentials, platform-server) =="
OWNER_TOKEN="$(curl -sf -X POST "$KEYCLOAK_TOKEN_URL" \
  -d grant_type=client_credentials -d client_id=platform-server -d client_secret=platform-server-secret \
  | jq -r '.access_token')"
if [ -n "$OWNER_TOKEN" ] && [ "$OWNER_TOKEN" != "null" ]; then ok "owner JWT fetched"; else bad "owner JWT fetch"; exit 1; fi

SUFFIX="$(date +%s)$$"

echo "== 1. provision a root org (owner auto-granted Owner) =="
ORG_RESP="$(curl -s -o "$WORKDIR/org.json" -w '%{http_code}' -X POST "$BASE/orgs" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d "{\"name\":\"Demo Acme\",\"slug\":\"acme_demo_$SUFFIX\"}")"
[ "$ORG_RESP" = "201" ] && ok "POST /orgs -> 201" || bad "POST /orgs -> $ORG_RESP (expected 201)"
ORG_ID="$(jq -r '.id' "$WORKDIR/org.json")"
ORG_PATH="$(jq -r '.path' "$WORKDIR/org.json")"

echo "== 2. a repository inside that org =="
REPO_PATH_LEAF="journey-$SUFFIX"
REPO_RESP="$(curl -s -o "$WORKDIR/repo.json" -w '%{http_code}' -X POST "$BASE/repos" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d "{\"path\":\"$REPO_PATH_LEAF\",\"org_id\":\"$ORG_ID\"}")"
[ "$REPO_RESP" = "201" ] && ok "POST /repos -> 201" || bad "POST /repos -> $REPO_RESP (expected 201)"
REPO_ID="$(jq -r '.id' "$WORKDIR/repo.json")"
ADDRESS="$(echo "$ORG_PATH" | tr '.' '/')/$REPO_PATH_LEAF"

echo "== 3. branch protection: main fully locked (block_direct_push) =="
BP_RESP="$(curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE/repos/$REPO_ID/branch-protection" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d '{"pattern":"main","block_direct_push":true}')"
[ "$BP_RESP" = "201" ] && ok "POST /repos/{id}/branch-protection -> 201" || bad "branch-protection -> $BP_RESP (expected 201)"

echo "== 4. onboard alice (developer, not admin) via a role binding =="
RB_RESP="$(curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE/orgs/$ORG_ID/role-bindings" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d '{"subject":"alice","role":"developer"}')"
[ "$RB_RESP" = "201" ] && ok "POST /orgs/{id}/role-bindings -> 201" || bad "role-bindings -> $RB_RESP (expected 201)"

echo "== 5. mint alice's PAT (auth::pat::create, via xtask seed-pat -- alice has no Keycloak user) =="
ALICE_PAT="$(cd "$ROOT_DIR" && cargo run -q -p xtask -- seed-pat --database-url "$DATABASE_URL" --subject alice --name demo-scenario)"
if [ -n "$ALICE_PAT" ]; then ok "alice PAT minted"; else bad "alice PAT mint"; exit 1; fi

echo "== 6. alice clones over real HTTP with her PAT =="
WORK="$WORKDIR/work"
if git clone "http://git:${ALICE_PAT}@127.0.0.1:8080/${ADDRESS}.git" "$WORK" >"$WORKDIR/clone.log" 2>&1; then
  ok "alice clone"
else
  bad "alice clone (see $WORKDIR/clone.log)"
fi
git -C "$WORK" symbolic-ref HEAD refs/heads/main
git -C "$WORK" config user.email demo@example.com
git -C "$WORK" config user.name "Demo"
echo "hello from the demo stand" >"$WORK/f.txt"
git -C "$WORK" add f.txt
git -C "$WORK" commit -q -m c1

echo "== 7. alice (developer, non-admin) must NOT be able to push to the protected main =="
if git -C "$WORK" push origin main >"$WORKDIR/alice_push.log" 2>&1; then
  bad "alice's direct push to protected main was accepted (should have been rejected)"
else
  ok "alice's direct push to protected main was rejected"
fi

echo "== 8. the owner (admin) pushes the same commit and succeeds =="
if git -C "$WORK" -c "http.extraHeader=Authorization: Bearer $OWNER_TOKEN" push "$BASE/${ADDRESS}.git" main >"$WORKDIR/owner_push.log" 2>&1; then
  ok "owner's push to protected main succeeded"
else
  bad "owner's push to protected main failed (see $WORKDIR/owner_push.log)"
fi

echo "== 9. fork the repo =="
FORK_RESP="$(curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE/repos/$REPO_ID/fork" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d "{\"path\":\"journey-fork-$SUFFIX\",\"org_id\":\"$ORG_ID\"}")"
[ "$FORK_RESP" = "201" ] && ok "POST /repos/{id}/fork -> 201" || bad "fork -> $FORK_RESP (expected 201)"

echo "== 10. the owner's push shows up in the real audit log (polls up to 20s -- outbox relay + Kafka consumer are async) =="
FOUND=0
i=0
while [ "$i" -lt 40 ]; do
  AUDIT_JSON="$(curl -sf "$BASE/audit-events?event_type=repository-updated&limit=200" -H "Authorization: Bearer $OWNER_TOKEN")"
  if echo "$AUDIT_JSON" | jq -e --arg repo "$REPO_ID" '.[] | select(.payload.repo == $repo and .payload.ref == "refs/heads/main")' >/dev/null 2>&1; then
    FOUND=1
    break
  fi
  i=$((i + 1))
  sleep 0.5
done
if [ "$FOUND" = "1" ]; then ok "owner's push found in the audit log"; else bad "owner's push never showed up in the audit log"; fi

echo
echo "== summary: $PASS passed, $FAIL failed =="
[ "$FAIL" = "0" ]
