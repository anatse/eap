#!/bin/sh
# P2-12 live check: the ArgoCD reference integration, against a real
# running instance of scripts/argocd-reference-server.py -- push ->
# signed webhook -> the double verifies the signature for real -> clones
# via a real PAT -> really validates every manifests/*.yaml file as YAML
# -> reports a real check run whose conclusion is that real validation
# result. See scripts/argocd-reference-server.py's own doc for why this
# is a reference double, not a real ArgoCD/Kubernetes cluster (recorded
# in tasks/phase-2-context.md's P2-12 scope entry, the user's own call).
#
# Usage: ./demo/scenario_argocd.sh   (after ./demo/run-demo.sh up)

set -eu

DEMO_DIR="$(cd "$(dirname "$0")" && pwd)"
ROOT_DIR="$(cd "$DEMO_DIR/.." && pwd)"
BASE="http://127.0.0.1:8080"
KEYCLOAK_TOKEN_URL="http://127.0.0.1:8081/realms/platform/protocol/openid-connect/token"
DATABASE_URL="postgres://platform:platform@127.0.0.1:5432/platform"
ARGOCD_PORT=9400
ARGOCD_BASE="http://127.0.0.1:$ARGOCD_PORT"

PASS=0
FAIL=0
ok() { PASS=$((PASS + 1)); echo "  PASS: $1"; }
bad() { FAIL=$((FAIL + 1)); echo "  FAIL: $1"; }

WORKDIR="$(mktemp -d)"
ARGOCD_PID=""
cleanup() {
  [ -n "$ARGOCD_PID" ] && kill "$ARGOCD_PID" 2>/dev/null || true
  rm -rf "$WORKDIR"
}
trap cleanup EXIT

SUFFIX="$(date +%s)$$"
WEBHOOK_SECRET="demo-argocd-secret-$SUFFIX"

echo "== 0. fetching a real Keycloak-signed JWT =="
OWNER_TOKEN="$(curl -sf -X POST "$KEYCLOAK_TOKEN_URL" \
  -d grant_type=client_credentials -d client_id=platform-server -d client_secret=platform-server-secret \
  | jq -r '.access_token')"
[ -n "$OWNER_TOKEN" ] && [ "$OWNER_TOKEN" != "null" ] && ok "owner JWT fetched" || { bad "owner JWT fetch"; exit 1; }

echo "== 1. a root org + a repository inside it =="
ORG_RESP="$(curl -s -o "$WORKDIR/org.json" -w '%{http_code}' -X POST "$BASE/orgs" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d "{\"name\":\"Demo Acme\",\"slug\":\"acme_argocd_$SUFFIX\"}")"
[ "$ORG_RESP" = "201" ] && ok "POST /orgs -> 201" || { bad "POST /orgs -> $ORG_RESP"; exit 1; }
ORG_ID="$(jq -r '.id' "$WORKDIR/org.json")"
ORG_PATH="$(jq -r '.path' "$WORKDIR/org.json")"

REPO_PATH_LEAF="argocd-demo-$SUFFIX"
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
git -C "$WORK" commit -q -m "initial commit"
git -C "$WORK" -c "http.extraHeader=Authorization: Bearer $OWNER_TOKEN" push -q "$BASE/${ADDRESS}.git" main
ok "seeded the repo with an initial commit over real Smart HTTP"

echo "== 2. mint a real argocd-bot PAT and onboard it into the org (an org-scoped repo needs a real role binding -- P2-11's own lesson) =="
ARGOCD_PAT="$(cd "$ROOT_DIR" && cargo run -q -p xtask -- seed-pat --database-url "$DATABASE_URL" --subject argocd-bot-demo --name p2-12-demo)"
[ -n "$ARGOCD_PAT" ] && ok "argocd-bot PAT minted" || { bad "PAT mint"; exit 1; }
ROLE_RESP="$(curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE/orgs/$ORG_ID/role-bindings" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d '{"subject":"argocd-bot-demo","role":"developer"}')"
[ "$ROLE_RESP" = "201" ] && ok "argocd-bot-demo onboarded as a real developer role binding" || { bad "role binding -> $ROLE_RESP"; exit 1; }

echo "== 3. starting the real ArgoCD reference double on :$ARGOCD_PORT =="
ARGOCD_LOG="$WORKDIR/argocd.log"
python3 "$ROOT_DIR/scripts/argocd-reference-server.py" \
  --port "$ARGOCD_PORT" --webhook-secret "$WEBHOOK_SECRET" \
  --platform-base "$BASE" --platform-pat "$ARGOCD_PAT" \
  >"$ARGOCD_LOG" 2>&1 &
ARGOCD_PID=$!
i=0
while [ "$i" -lt 20 ] && ! curl -s -o /dev/null "$ARGOCD_BASE/webhook"; do i=$((i + 1)); sleep 0.5; done
ok "ArgoCD reference double is up"

echo "== 4. registering the webhook on the platform repo, pointed at the double =="
WEBHOOK_RESP="$(curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE/repos/$REPO_ID/webhooks" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d "{\"url\":\"${ARGOCD_BASE}/webhook?repoAddress=${ADDRESS}\",\"secret\":\"$WEBHOOK_SECRET\"}")"
[ "$WEBHOOK_RESP" = "201" ] && ok "POST /repos/{id}/webhooks -> 201" || { bad "webhook registration -> $WEBHOOK_RESP"; exit 1; }

echo "== 5. a real push with a valid manifest -- the full loop, success path =="
mkdir -p "$WORK/manifests"
cat > "$WORK/manifests/deployment.yaml" <<'YAML'
apiVersion: apps/v1
kind: Deployment
metadata:
  name: demo-app
spec:
  replicas: 2
YAML
git -C "$WORK" add manifests/deployment.yaml
git -C "$WORK" commit -q -m "add a valid manifest"
git -C "$WORK" -c "http.extraHeader=Authorization: Bearer $OWNER_TOKEN" push -q "$BASE/${ADDRESS}.git" main
SHA_PASS="$(git -C "$WORK" rev-parse main)"
ok "pushed a real commit with a valid manifest ($SHA_PASS)"

FOUND=0
i=0
while [ "$i" -lt 60 ]; do
  CONCLUSION="$(curl -sf "$BASE/repos/$REPO_ID/commits/$SHA_PASS/check-runs" -H "Authorization: Bearer $OWNER_TOKEN" 2>/dev/null | jq -r '.[0].conclusion // empty')"
  if [ "$CONCLUSION" = "success" ]; then
    FOUND=1
    break
  fi
  i=$((i + 1))
  sleep 1
done
[ "$FOUND" = "1" ] && ok "the double reported a real conclusion=success check run" || { bad "no successful check run appeared within the deadline (log: $ARGOCD_LOG)"; cat "$ARGOCD_LOG" >&2; exit 1; }
CHECKS_BODY="$(curl -sf "$BASE/repos/$REPO_ID/commits/$SHA_PASS/check-runs" -H "Authorization: Bearer $OWNER_TOKEN")"
[ "$(echo "$CHECKS_BODY" | jq -r '.[0].context')" = "argocd/sync" ] && ok "context is argocd/sync" || bad "unexpected context: $CHECKS_BODY"
echo "$CHECKS_BODY" | jq -e '.[0].details_json.manifests | index("manifests/deployment.yaml")' >/dev/null && ok "the real manifest file is named in details_json" || bad "manifest not named: $CHECKS_BODY"

echo "== 6. a real push with an invalid manifest -- the failure path, plus P2-10's auto-comment riding the same route =="
cat > "$WORK/manifests/broken.yaml" <<'YAML'
apiVersion: v1
kind: [unbalanced
YAML
git -C "$WORK" add manifests/broken.yaml
git -C "$WORK" commit -q -m "add a broken manifest"
git -C "$WORK" -c "http.extraHeader=Authorization: Bearer $OWNER_TOKEN" push -q "$BASE/${ADDRESS}.git" main
SHA_FAIL="$(git -C "$WORK" rev-parse main)"
ok "pushed a real commit with an invalid manifest ($SHA_FAIL)"

FOUND=0
i=0
while [ "$i" -lt 60 ]; do
  CONCLUSION="$(curl -sf "$BASE/repos/$REPO_ID/commits/$SHA_FAIL/check-runs" -H "Authorization: Bearer $OWNER_TOKEN" 2>/dev/null | jq -r '.[0].conclusion // empty')"
  if [ "$CONCLUSION" = "failure" ]; then
    FOUND=1
    break
  fi
  i=$((i + 1))
  sleep 1
done
[ "$FOUND" = "1" ] && ok "the double reported a real conclusion=failure check run (the real YAML really failed to parse)" || { bad "no failed check run appeared within the deadline"; exit 1; }

FOUND=0
i=0
while [ "$i" -lt 30 ]; do
  COMMENT_COUNT="$(curl -sf "$BASE/repos/$REPO_ID/commits/$SHA_FAIL/comments" -H "Authorization: Bearer $OWNER_TOKEN" 2>/dev/null | jq 'length')"
  if [ "$COMMENT_COUNT" = "1" ]; then
    FOUND=1
    break
  fi
  i=$((i + 1))
  sleep 1
done
[ "$FOUND" = "1" ] && ok "P2-10's Failure Summary Poster auto-posted a real comment for the real sync failure" || bad "no auto-posted failure comment appeared"

echo "== 7. a forged signature is rejected by the double itself, not just documented =="
FORGED_PAYLOAD="{\"repo\":\"$REPO_ID\",\"ref\":\"refs/heads/main\",\"old\":\"$SHA_PASS\",\"new\":\"$SHA_FAIL\"}"
curl -s -o /dev/null -X POST "${ARGOCD_BASE}/webhook?repoAddress=${ADDRESS}" \
  -H 'Content-Type: application/json' -H 'X-Hub-Signature-256: sha256=0000000000000000000000000000000000000000000000000000000000000000' \
  -d "$FORGED_PAYLOAD"
sleep 1
grep -q "REJECTED: signature mismatch" "$ARGOCD_LOG" && ok "the double's own log confirms it really rejected the forged signature" || bad "no rejection logged for the forged request"
CHECK_COUNT_AFTER="$(curl -sf "$BASE/repos/$REPO_ID/commits/$SHA_FAIL/check-runs" -H "Authorization: Bearer $OWNER_TOKEN" | jq 'length')"
[ "$CHECK_COUNT_AFTER" = "1" ] && ok "the forged request never reached the clone/sync stage -- still exactly one real check run" || bad "expected the forged request to add nothing, got $CHECK_COUNT_AFTER check runs"

echo
echo "== summary: $PASS passed, $FAIL failed =="
[ "$FAIL" = "0" ]
