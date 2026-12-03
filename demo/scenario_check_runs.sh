#!/bin/sh
# P2-8 live check: the Check Run API, against the real running server --
# a PAT-authenticated caller (standing in for Jenkins/ArgoCD, per
# ARCHITECTURE.md §4.2a: "access for CI/CD is just another identity-path
# credential" -- no special CI-user concept) reports a real check run.
#
# Usage: ./demo/scenario_check_runs.sh   (after ./demo/run-demo.sh up)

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

echo "== 0. fetching a real Keycloak-signed JWT (to create the repo as an admin) =="
OWNER_TOKEN="$(curl -sf -X POST "$KEYCLOAK_TOKEN_URL" \
  -d grant_type=client_credentials -d client_id=platform-server -d client_secret=platform-server-secret \
  | jq -r '.access_token')"
[ -n "$OWNER_TOKEN" ] && [ "$OWNER_TOKEN" != "null" ] && ok "owner JWT fetched" || { bad "owner JWT fetch"; exit 1; }

SUFFIX="$(date +%s)$$"

echo "== 1. a repository, and a real commit sha =="
REPO_RESP="$(curl -s -o "$WORKDIR/repo.json" -w '%{http_code}' -X POST "$BASE/repos" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d "{\"path\":\"checks-demo-$SUFFIX\"}")"
[ "$REPO_RESP" = "201" ] && ok "POST /repos -> 201" || { bad "POST /repos -> $REPO_RESP"; exit 1; }
REPO_ID="$(jq -r '.id' "$WORKDIR/repo.json")"
DISK_PATH="$(jq -r '.disk_path' "$WORKDIR/repo.json")"

WORK="$WORKDIR/work"
git init -q --initial-branch=main "$WORK"
git -C "$WORK" config user.email demo@example.com
git -C "$WORK" config user.name Demo
echo base > "$WORK/f.txt"
git -C "$WORK" add f.txt
git -C "$WORK" commit -q -m base
git -C "$WORK" push -q "$DISK_PATH" main
SHA="$(git -C "$WORK" rev-parse main)"
ok "real commit pushed ($SHA)"

echo "== 2. mint a real PAT for a CI-bot identity (real auth::pat::create, not a JWT -- matching §4.2a's own words) =="
CI_PAT="$(cd "$ROOT_DIR" && cargo run -q -p xtask -- seed-pat --database-url "$DATABASE_URL" --subject jenkins-bot --name demo-ci)"
[ -n "$CI_PAT" ] && ok "CI-bot PAT minted" || { bad "PAT mint"; exit 1; }
CI_AUTH="$(printf 'git:%s' "$CI_PAT" | base64 -w0)"

echo "== 3. jenkins-bot reports a queued check run, PAT-authenticated =="
QUEUED_RESP="$(curl -s -o "$WORKDIR/queued.json" -w '%{http_code}' -X POST "$BASE/repos/$REPO_ID/commits/$SHA/check-runs" \
  -H "Authorization: Basic $CI_AUTH" -H 'Content-Type: application/json' \
  -d '{"context":"jenkins/build","status":"queued"}')"
[ "$QUEUED_RESP" = "200" ] && ok "POST .../check-runs (queued) -> 200" || { bad "queued report -> $QUEUED_RESP: $(cat "$WORKDIR/queued.json")"; exit 1; }
CHECK_ID="$(jq -r '.id' "$WORKDIR/queued.json")"

echo "== 4. the build finishes -- PATCH the same check to completed/failure, with real annotations =="
DONE_RESP="$(curl -s -o "$WORKDIR/done.json" -w '%{http_code}' -X PATCH "$BASE/repos/$REPO_ID/commits/$SHA/check-runs" \
  -H "Authorization: Basic $CI_AUTH" -H 'Content-Type: application/json' \
  -d '{"context":"jenkins/build","status":"completed","conclusion":"failure","details_json":{"summary":"1 test failed"},"target_url":"https://ci.example.com/build/1","annotations":[{"file":"src/main.rs","line":42,"message":"unused variable"}]}')"
[ "$DONE_RESP" = "200" ] && ok "PATCH .../check-runs (completed/failure) -> 200" || { bad "completed report -> $DONE_RESP: $(cat "$WORKDIR/done.json")"; exit 1; }
[ "$(jq -r '.id' "$WORKDIR/done.json")" = "$CHECK_ID" ] && ok "the same check was updated in place (same id), not duplicated" || bad "expected the same check id"
[ "$(jq -r '.conclusion' "$WORKDIR/done.json")" = "failure" ] && ok "real conclusion recorded" || bad "expected conclusion=failure"
[ "$(jq -r '.annotations | length' "$WORKDIR/done.json")" = "1" ] && ok "real annotation recorded" || bad "expected 1 annotation"

echo "== 4b. P2-10: the real failure auto-posted a real commit comment, via P2-7's own route =="
COMMENTS_RESP="$(curl -s -w '\n%{http_code}' "$BASE/repos/$REPO_ID/commits/$SHA/comments" -H "Authorization: Basic $CI_AUTH")"
COMMENTS_BODY="$(echo "$COMMENTS_RESP" | head -n -1)"
COMMENTS_STATUS="$(echo "$COMMENTS_RESP" | tail -n1)"
[ "$COMMENTS_STATUS" = "200" ] && ok "GET .../comments -> 200" || bad "list comments -> $COMMENTS_STATUS"
[ "$(echo "$COMMENTS_BODY" | jq 'length')" = "1" ] && ok "exactly one auto-posted failure-summary comment" || bad "expected 1 comment, got: $COMMENTS_BODY"
[ "$(echo "$COMMENTS_BODY" | jq -r '.[0].author_subject')" = "jenkins/build (auto)" ] && ok "the comment is attributed to the reporting context" || bad "unexpected author_subject: $COMMENTS_BODY"
EXPECTED_BODY=$'**jenkins/build** failed\n\n1 test failed\n\n- `src/main.rs:42`: unused variable\n\n[View details](https://ci.example.com/build/1)'
ACTUAL_BODY="$(echo "$COMMENTS_BODY" | jq -r '.[0].body')"
[ "$ACTUAL_BODY" = "$EXPECTED_BODY" ] && ok "the drafted comment body matches the real details_json/annotations/target_url" || bad "comment body mismatch -- got: $ACTUAL_BODY"

echo "== 5. a second, independent check (argocd/deploy) on the same commit =="
DEPLOY_RESP="$(curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE/repos/$REPO_ID/commits/$SHA/check-runs" \
  -H "Authorization: Basic $CI_AUTH" -H 'Content-Type: application/json' \
  -d '{"context":"argocd/deploy","status":"completed","conclusion":"success"}')"
[ "$DEPLOY_RESP" = "200" ] && ok "POST .../check-runs (argocd/deploy) -> 200" || bad "deploy report -> $DEPLOY_RESP"

echo "== 6. GET lists both real checks for the real commit =="
LIST_RESP="$(curl -s -w '\n%{http_code}' "$BASE/repos/$REPO_ID/commits/$SHA/check-runs" -H "Authorization: Basic $CI_AUTH")"
LIST_BODY="$(echo "$LIST_RESP" | head -n -1)"
LIST_STATUS="$(echo "$LIST_RESP" | tail -n1)"
[ "$LIST_STATUS" = "200" ] && ok "GET .../check-runs -> 200" || bad "list -> $LIST_STATUS"
COUNT="$(echo "$LIST_BODY" | jq 'length')"
[ "$COUNT" = "2" ] && ok "both independent checks (jenkins/build, argocd/deploy) are listed" || bad "expected 2 checks, got $COUNT: $LIST_BODY"

echo "== 7. reporting completed with no conclusion is rejected (real 400) =="
BAD_RESP="$(curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE/repos/$REPO_ID/commits/$SHA/check-runs" \
  -H "Authorization: Basic $CI_AUTH" -H 'Content-Type: application/json' \
  -d '{"context":"ci/incomplete","status":"completed"}')"
[ "$BAD_RESP" = "400" ] && ok "missing conclusion rejected with 400" || bad "expected 400, got $BAD_RESP"

echo
echo "== summary: $PASS passed, $FAIL failed =="
[ "$FAIL" = "0" ]
