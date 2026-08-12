#!/bin/sh
# P2-11 live check: the full Jenkins reference integration loop, against
# a real running Jenkins instance (demo/jenkins) and the real running
# platform server -- push -> signed webhook -> Jenkins verifies the
# signature for real -> clones via a real PAT -> runs the checked-out
# commit's own build.sh -> reports a real check run back, whose real
# exit code decides success/failure. Also proves the security property
# directly: a forged signature is rejected by Jenkins' own pipeline, not
# just documented as "should be verified."
#
# Usage: ./demo/scenario_jenkins.sh   (after ./demo/run-demo.sh up)

set -eu

DEMO_DIR="$(cd "$(dirname "$0")" && pwd)"
ROOT_DIR="$(cd "$DEMO_DIR/.." && pwd)"
BASE="http://127.0.0.1:8080"
JENKINS_BASE="http://127.0.0.1:8090"
KEYCLOAK_TOKEN_URL="http://127.0.0.1:8081/realms/platform/protocol/openid-connect/token"
DATABASE_URL="postgres://platform:platform@127.0.0.1:5432/platform"

PASS=0
FAIL=0
ok() { PASS=$((PASS + 1)); echo "  PASS: $1"; }
bad() { FAIL=$((FAIL + 1)); echo "  FAIL: $1"; }

WORKDIR="$(mktemp -d)"
trap 'rm -rf "$WORKDIR"' EXIT

SUFFIX="$(date +%s)$$"
WEBHOOK_SECRET="demo-webhook-secret-$SUFFIX"
JOB_TOKEN="demo-job-token-$SUFFIX"
JOB_NAME="platform-demo-$SUFFIX"

echo "== 0. fetching a real Keycloak-signed JWT =="
OWNER_TOKEN="$(curl -sf -X POST "$KEYCLOAK_TOKEN_URL" \
  -d grant_type=client_credentials -d client_id=platform-server -d client_secret=platform-server-secret \
  | jq -r '.access_token')"
[ -n "$OWNER_TOKEN" ] && [ "$OWNER_TOKEN" != "null" ] && ok "owner JWT fetched" || { bad "owner JWT fetch"; exit 1; }

echo "== 1. a root org + a repository inside it =="
ORG_RESP="$(curl -s -o "$WORKDIR/org.json" -w '%{http_code}' -X POST "$BASE/orgs" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d "{\"name\":\"Demo Acme\",\"slug\":\"acme_jenkins_$SUFFIX\"}")"
[ "$ORG_RESP" = "201" ] && ok "POST /orgs -> 201" || { bad "POST /orgs -> $ORG_RESP"; exit 1; }
ORG_ID="$(jq -r '.id' "$WORKDIR/org.json")"
ORG_PATH="$(jq -r '.path' "$WORKDIR/org.json")"

REPO_PATH_LEAF="jenkins-demo-$SUFFIX"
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

echo "== 2. mint a real jenkins-bot PAT (auth::pat::create, via xtask seed-pat) and onboard it into the org =="
JENKINS_PAT="$(cd "$ROOT_DIR" && cargo run -q -p xtask -- seed-pat --database-url "$DATABASE_URL" --subject jenkins-bot-demo --name p2-11-demo)"
[ -n "$JENKINS_PAT" ] && ok "jenkins-bot PAT minted" || { bad "PAT mint"; exit 1; }
# Unlike scenario_check_runs.sh's org-less repo (open to any authenticated
# caller), this repo is org-scoped -- P1-5's own authorization model means
# jenkins-bot-demo needs a real role binding before it can clone (`read`)
# or report check runs (`write`), the same onboarding step scenario.sh's
# own "alice" gets.
ROLE_RESP="$(curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE/orgs/$ORG_ID/role-bindings" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d '{"subject":"jenkins-bot-demo","role":"developer"}')"
[ "$ROLE_RESP" = "201" ] && ok "jenkins-bot-demo onboarded as a real developer role binding" || { bad "role binding -> $ROLE_RESP"; exit 1; }

echo "== 3. provisioning the real Jenkins job (credentials, pipeline, trigger registration) =="
WEBHOOK_URL="$("$ROOT_DIR/scripts/setup-jenkins-demo.sh" \
  "$JENKINS_BASE" "http://host.docker.internal:8080" \
  "$JENKINS_PAT" "$WEBHOOK_SECRET" "$ADDRESS" "$JOB_NAME" "$JOB_TOKEN")"
[ -n "$WEBHOOK_URL" ] && ok "Jenkins job provisioned: $WEBHOOK_URL" || { bad "Jenkins job provisioning"; exit 1; }

echo "== 4. registering the webhook on the platform repo, pointed at the real Jenkins job =="
WEBHOOK_RESP="$(curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE/repos/$REPO_ID/webhooks" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d "{\"url\":\"$WEBHOOK_URL\",\"secret\":\"$WEBHOOK_SECRET\"}")"
[ "$WEBHOOK_RESP" = "201" ] && ok "POST /repos/{id}/webhooks -> 201" || { bad "webhook registration -> $WEBHOOK_RESP"; exit 1; }

echo "== 5. a real push with a passing build.sh -- the full loop, success path =="
echo 'exit 0' > "$WORK/build.sh"
git -C "$WORK" add build.sh
git -C "$WORK" commit -q -m "add a passing build.sh"
git -C "$WORK" -c "http.extraHeader=Authorization: Bearer $OWNER_TOKEN" push -q "$BASE/${ADDRESS}.git" main
SHA_PASS="$(git -C "$WORK" rev-parse main)"
ok "pushed a real commit with a passing build.sh ($SHA_PASS)"

echo "== 6. polling for the real check run Jenkins reports back (webhook delivery -> Generic Webhook Trigger -> real HMAC verify -> real clone/build/report is all async) =="
FOUND=0
i=0
while [ "$i" -lt 120 ]; do
  CONCLUSION="$(curl -sf "$BASE/repos/$REPO_ID/commits/$SHA_PASS/check-runs" -H "Authorization: Bearer $OWNER_TOKEN" 2>/dev/null | jq -r '.[0].conclusion // empty')"
  if [ "$CONCLUSION" = "success" ]; then
    FOUND=1
    break
  fi
  i=$((i + 1))
  sleep 1
done
[ "$FOUND" = "1" ] && ok "Jenkins reported a real conclusion=success check run" || { bad "no successful check run appeared within the deadline"; exit 1; }
CHECKS_BODY="$(curl -sf "$BASE/repos/$REPO_ID/commits/$SHA_PASS/check-runs" -H "Authorization: Bearer $OWNER_TOKEN")"
[ "$(echo "$CHECKS_BODY" | jq -r '.[0].context')" = "jenkins/build" ] && ok "context is jenkins/build" || bad "unexpected context: $CHECKS_BODY"
[ "$(echo "$CHECKS_BODY" | jq -r '.[0].details_json.summary')" = "build.sh passed" ] && ok "real details_json.summary from the real build.sh run" || bad "unexpected summary: $CHECKS_BODY"
echo "$CHECKS_BODY" | jq -e '.[0].target_url | test("^'"$JENKINS_BASE"'/job/")' >/dev/null && ok "target_url is a real Jenkins build URL" || bad "unexpected target_url: $CHECKS_BODY"

echo "== 7. a real push with a failing build.sh -- the failure path, plus P2-10's auto-comment riding the same route =="
echo 'exit 1' > "$WORK/build.sh"
git -C "$WORK" add build.sh
git -C "$WORK" commit -q -m "break the build"
git -C "$WORK" -c "http.extraHeader=Authorization: Bearer $OWNER_TOKEN" push -q "$BASE/${ADDRESS}.git" main
SHA_FAIL="$(git -C "$WORK" rev-parse main)"
ok "pushed a real commit with a failing build.sh ($SHA_FAIL)"

FOUND=0
i=0
while [ "$i" -lt 120 ]; do
  CONCLUSION="$(curl -sf "$BASE/repos/$REPO_ID/commits/$SHA_FAIL/check-runs" -H "Authorization: Bearer $OWNER_TOKEN" 2>/dev/null | jq -r '.[0].conclusion // empty')"
  if [ "$CONCLUSION" = "failure" ]; then
    FOUND=1
    break
  fi
  i=$((i + 1))
  sleep 1
done
[ "$FOUND" = "1" ] && ok "Jenkins reported a real conclusion=failure check run (the real build.sh really exited 1)" || { bad "no failed check run appeared within the deadline"; exit 1; }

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
[ "$FOUND" = "1" ] && ok "P2-10's Failure Summary Poster auto-posted a real comment for Jenkins' real failure" || bad "no auto-posted failure comment appeared"

echo "== 8. a forged signature is rejected by Jenkins' own pipeline, not just documented =="
BEFORE_BUILD_NUM="$(curl -sf "$JENKINS_BASE/job/$JOB_NAME/lastBuild/buildNumber")"
FORGED_PAYLOAD="{\"repo\":\"$REPO_ID\",\"ref\":\"refs/heads/main\",\"old\":\"$SHA_PASS\",\"new\":\"$SHA_FAIL\"}"
curl -s -o /dev/null -X POST "$JENKINS_BASE/generic-webhook-trigger/invoke?token=${JOB_TOKEN}&repoAddress=${ADDRESS}" \
  -H 'Content-Type: application/json' -H 'X-Hub-Signature-256: sha256=0000000000000000000000000000000000000000000000000000000000000000' \
  -d "$FORGED_PAYLOAD"

NEW_BUILD_NUM=""
i=0
while [ "$i" -lt 30 ]; do
  CANDIDATE="$(curl -sf "$JENKINS_BASE/job/$JOB_NAME/lastBuild/buildNumber" 2>/dev/null || echo "")"
  if [ -n "$CANDIDATE" ] && [ "$CANDIDATE" != "$BEFORE_BUILD_NUM" ]; then
    RESULT="$(curl -sf "$JENKINS_BASE/job/$JOB_NAME/$CANDIDATE/api/json" 2>/dev/null | jq -r '.result // empty')"
    if [ -n "$RESULT" ]; then
      NEW_BUILD_NUM="$CANDIDATE"
      break
    fi
  fi
  i=$((i + 1))
  sleep 1
done
if [ -n "$NEW_BUILD_NUM" ]; then
  RESULT="$(curl -sf "$JENKINS_BASE/job/$JOB_NAME/$NEW_BUILD_NUM/api/json" | jq -r '.result')"
  [ "$RESULT" = "FAILURE" ] && ok "the forged-signature build really failed in Jenkins ($JENKINS_BASE/job/$JOB_NAME/$NEW_BUILD_NUM/)" || bad "expected the forged-signature build to fail, got result=$RESULT"
  CONSOLE="$(curl -sf "$JENKINS_BASE/job/$JOB_NAME/$NEW_BUILD_NUM/consoleText")"
  echo "$CONSOLE" | grep -q "signature mismatch" && ok "the pipeline's own log names the real reason: a signature mismatch" || bad "console log did not mention a signature mismatch"
else
  bad "the forged-signature request never produced a new Jenkins build"
fi
CHECK_COUNT_AFTER="$(curl -sf "$BASE/repos/$REPO_ID/commits/$SHA_FAIL/check-runs" -H "Authorization: Bearer $OWNER_TOKEN" | jq 'length')"
[ "$CHECK_COUNT_AFTER" = "1" ] && ok "the forged request never reached the clone/report stage -- still exactly one real check run" || bad "expected the forged request to add nothing, got $CHECK_COUNT_AFTER check runs"

echo
echo "== summary: $PASS passed, $FAIL failed =="
[ "$FAIL" = "0" ]
