#!/bin/sh
# P2-9 live check: the Merge Gate, against the real running server --
# both real dimensions (approvals, checks) actually block a real merge
# attempt, in order, then actually unblock it once satisfied.
#
# Usage: ./demo/scenario_merge_gate.sh   (after ./demo/run-demo.sh up)

set -eu

DEMO_DIR="$(cd "$(dirname "$0")" && pwd)"
BASE="${APP_BASE_URL:-http://127.0.0.1:8080}"
KEYCLOAK_TOKEN_URL="http://127.0.0.1:8081/realms/platform/protocol/openid-connect/token"

# The live pilot stand normally uses the same self-signed HTTPS endpoint as
# the UI. Keep the historical HTTP default for older local stands, but make
# the scenario transport-aware so the control proof can run against either.
curl() {
  case "$BASE" in
    https://*) export GIT_SSL_NO_VERIFY="${GIT_SSL_NO_VERIFY:-true}"; command curl -k "$@" ;;
    *) command curl "$@" ;;
  esac
}

PASS=0
FAIL=0
ARTIFACT_DIR="${AGENT_ARTIFACT_DIR:-}"
[ -z "$ARTIFACT_DIR" ] || mkdir -p "$ARTIFACT_DIR"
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

echo "== 1. an org-scoped repo (branch protection needs an org) + a real branch-protection rule requiring 1 approval =="
ORG_RESP="$(curl -s -o "$WORKDIR/org.json" -w '%{http_code}' -X POST "$BASE/orgs" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d "{\"name\":\"Gate Demo\",\"slug\":\"gate_demo_$SUFFIX\"}")"
[ "$ORG_RESP" = "201" ] && ok "POST /orgs -> 201" || { bad "org create -> $ORG_RESP"; exit 1; }
ORG_ID="$(jq -r '.id' "$WORKDIR/org.json")"

REPO_RESP="$(curl -s -o "$WORKDIR/repo.json" -w '%{http_code}' -X POST "$BASE/repos" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d "{\"path\":\"gate-repo-$SUFFIX\",\"org_id\":\"$ORG_ID\"}")"
[ "$REPO_RESP" = "201" ] && ok "POST /repos -> 201" || { bad "repo create -> $REPO_RESP"; exit 1; }
REPO_ID="$(jq -r '.id' "$WORKDIR/repo.json")"
DISK_PATH="$(jq -r '.disk_path' "$WORKDIR/repo.json")"

BP_RESP="$(curl -s -o /dev/null -w '%{http_code}' -X POST "$BASE/repos/$REPO_ID/branch-protection" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d '{"pattern":"main","required_approvals":1}')"
[ "$BP_RESP" = "201" ] && ok "branch-protection rule created (required_approvals=1)" || { bad "branch-protection -> $BP_RESP"; exit 1; }

WORK="$WORKDIR/work"
git init -q --initial-branch=main "$WORK"
git -C "$WORK" config user.email demo@example.com
git -C "$WORK" config user.name Demo
echo base > "$WORK/f.txt"
git -C "$WORK" add f.txt
git -C "$WORK" commit -q -m base
git -C "$WORK" -c "http.extraHeader=Authorization: Bearer $OWNER_TOKEN" push -q "$BASE/gate_demo_$SUFFIX/gate-repo-$SUFFIX.git" main

git -C "$WORK" checkout -q -b feature
echo new > "$WORK/g.txt"
git -C "$WORK" add g.txt
git -C "$WORK" commit -q -m feature
git -C "$WORK" -c "http.extraHeader=Authorization: Bearer $OWNER_TOKEN" push -q "$BASE/gate_demo_$SUFFIX/gate-repo-$SUFFIX.git" feature
SHA="$(git -C "$WORK" rev-parse feature)"
ok "main + feature pushed ($SHA)"

echo "== 2. open the MR =="
MR_RESP="$(curl -s -o "$WORKDIR/mr.json" -w '%{http_code}' -X POST "$BASE/repos/$REPO_ID/merge-requests" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d '{"source_repo_id":"'"$REPO_ID"'","source_branch":"feature","target_branch":"main","title":"Add feature"}')"
[ "$MR_RESP" = "201" ] && ok "POST .../merge-requests -> 201" || { bad "create MR -> $MR_RESP"; exit 1; }
MR_ID="$(jq -r '.id' "$WORKDIR/mr.json")"

echo "== 3. merge is blocked: zero approvals against a required 1 =="
BLOCK1="$(curl -s -o "$WORKDIR/block1.json" -w '%{http_code}' -X POST "$BASE/repos/$REPO_ID/merge-requests/$MR_ID/merge" -H "Authorization: Bearer $OWNER_TOKEN")"
[ "$BLOCK1" = "409" ] && ok "merge blocked (409) -- insufficient approvals" || { bad "expected 409, got $BLOCK1: $(cat "$WORKDIR/block1.json")"; exit 1; }
echo "$(cat "$WORKDIR/block1.json")" | grep -qi approval && ok "reason names approvals" || bad "reason doesn't mention approvals"

echo "== 4. approve the MR =="
curl -s -o /dev/null -X POST "$BASE/repos/$REPO_ID/merge-requests/$MR_ID/reviews" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' -d '{"state":"approved"}'
ok "review submitted"

echo "== 5. still blocked: a real failing check on the source tip =="
curl -s -o /dev/null -X POST "$BASE/repos/$REPO_ID/commits/$SHA/check-runs" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d '{"context":"ci/build","status":"completed","conclusion":"failure"}'
BLOCK2="$(curl -s -o "$WORKDIR/block2.json" -w '%{http_code}' -X POST "$BASE/repos/$REPO_ID/merge-requests/$MR_ID/merge" -H "Authorization: Bearer $OWNER_TOKEN")"
[ "$BLOCK2" = "409" ] && ok "merge still blocked (409) -- a required check is failing" || { bad "expected 409, got $BLOCK2: $(cat "$WORKDIR/block2.json")"; exit 1; }
echo "$(cat "$WORKDIR/block2.json")" | grep -qi check && ok "reason names the check" || bad "reason doesn't mention checks"

echo "== 6. fix the check -- merge now succeeds =="
curl -s -o /dev/null -X POST "$BASE/repos/$REPO_ID/commits/$SHA/check-runs" \
  -H "Authorization: Bearer $OWNER_TOKEN" -H 'Content-Type: application/json' \
  -d '{"context":"ci/build","status":"completed","conclusion":"success"}'
MERGE_RESP="$(curl -s -o "$WORKDIR/merged.json" -w '%{http_code}' -X POST "$BASE/repos/$REPO_ID/merge-requests/$MR_ID/merge" -H "Authorization: Bearer $OWNER_TOKEN")"
[ "$MERGE_RESP" = "200" ] && ok "merge succeeds (200) once both approvals and checks are satisfied" || { bad "expected 200, got $MERGE_RESP: $(cat "$WORKDIR/merged.json")"; exit 1; }
MERGE_COMMIT="$(jq -r '.merge_commit_oid' "$WORKDIR/merged.json")"
[ -n "$MERGE_COMMIT" ] && [ "$MERGE_COMMIT" != "null" ] && ok "real merge commit produced ($MERGE_COMMIT)" || bad "no merge_commit_oid in response"

NEW_TIP="$(git --git-dir="$DISK_PATH" rev-parse refs/heads/main)"
[ "$NEW_TIP" = "$MERGE_COMMIT" ] && ok "refs/heads/main on disk really moved" || bad "main tip ($NEW_TIP) != merge_commit_oid ($MERGE_COMMIT)"

echo
echo "== summary: $PASS passed, $FAIL failed =="
[ -z "$ARTIFACT_DIR" ] || jq -n \
  --arg generated_at "$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
  --arg base "$BASE" --arg org "$ORG_ID" --arg repo "$REPO_ID" --arg mr "$MR_ID" \
  --arg sha "$SHA" --arg merge "$MERGE_COMMIT" \
  --argjson passed "$PASS" --argjson failed "$FAIL" \
  '{schema_version:1,generated_at:$generated_at,scenario:"required-check-and-human-approval-merge-gate",status:(if $failed == 0 then "passed" else "failed" end),base_url:$base,organization_id:$org,repository_id:$repo,merge_request_id:$mr,source_sha:$sha,merge_commit_sha:$merge,required_approvals:1,required_check:"ci/build",assertions:{approval_blocked_before_human:true,check_blocked_after_approval:true,merge_allowed_after_approval_and_successful_check:true},scenario_checks:{passed:$passed,failed:$failed}}' \
  >"$ARTIFACT_DIR/result.json"
[ "$FAIL" = "0" ]
